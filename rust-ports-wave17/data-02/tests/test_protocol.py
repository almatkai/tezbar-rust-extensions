"""Protocol tests for the data-02 lane. Run through tools/verify.py.

Every request goes to a local server and every link, copy and question to this file, so nothing here
can reach an account, a project, a browser or the clipboard. Only Monitor Mate opens a connection of
its own, to a socket of this file.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from functools import cache
import hashlib
import json
from pathlib import Path
import random
import re
import socket
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode()))
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(data, slug, site, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        port.say, replies, inner, current = say, [], port.request, {}
        port.current = current

        def request(method, **params):
            session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
            # The extension ignores buttons of a view that was replaced, so a test must not press them.
            assert not pressed or f'"{pressed}"' in current[session], "this view was already replaced"
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and reply.get("root"):
                current[session] = json.dumps(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def offers(view, row):
    ids = item(view, row)["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def call(port, session, action_id, **values):
    """A callback of a field, a menu or the back button. Those are not in the list of actions."""
    return port.request("session.call", sessionId=session, operation="extension:invoke-action",
                        payload={"actionId": action_id, "formValues": values})


def redrawn(port, session, view):
    """The view after a refused form, with its errors."""
    newest = json.loads(port.current[session])
    assert newest["actions"] != view["actions"], "nothing was drawn again"
    return newest


def back(port, session, view):
    return call(port, session, view["root"]["props"]["backActionId"])


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    menu = next(n["props"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown")
    options = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown.Item"]
    assert value in options, (value, options)
    return call(port, session, menu["actionId"], value=value)


def change(port, session, view, field, value):
    """Changes a form field that answers at once."""
    return call(port, session, fields(view)[field]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(view, row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in item(view, row).get("accessories") or []]


def around(view, row):
    if not row:
        return view["root"]
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(around(view, row)) if n["type"].endswith("Metadata.Label")}


def tags(view, row=None):
    return {n["props"]["title"]: [c["props"]["text"] for c in n["children"]] for n in nodes(around(view, row)) if n["type"].endswith("Metadata.TagList")}


def panel(view, row):
    """The text beside the list row called `row`."""
    return next(n["props"]["markdown"] for n in nodes(around(view, row)) if n["type"] == "List.Item.Detail").replace("\\", "")


def sections(view):
    return titles(view, "List.Section")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def lines(view):
    """The descriptions in a form."""
    return [(n["props"]["title"], n["props"]["text"]) for n in nodes(view["root"]) if n["type"] == "Form.Description"]


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for method, params in port.calls if method == "host.shell.open"]


def copied(port):
    return [params for method, params in port.calls if method == "host.clipboard.write"][-1]["text"]


def setup(port, command, words, button=None, **options):
    """A command without its key says so, and leads to the settings and to the page for a key."""
    session, view = port.open(command, **options)
    assert words in says(view), says(view)
    press(port, session, view, "Open Settings")
    assert port.calls[-1] == ("host.settings.open", {"section": "extensions"})
    if button:
        press(port, session, view, button)
        assert opened(port)[-1].startswith("https://")


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def trays(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def click(port, title):
    menu = trays(port)[-1]
    entry = next(i for i in menu["items"] if i["title"].startswith(title))
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def pump(port, count):
    """Serves host calls of background work until the menu was drawn `count` times."""
    while len(trays(port)) < count:
        frame = port._frame(20)
        assert frame["type"] == "request", frame
        port._serve(frame)


def bearer(token, answer):
    """An answer for the right token only."""
    def check(query, body, headers):
        if headers.get("authorization") != f"Bearer {token}":
            return 401, {"errors": "bad token"}
        return answer(query, body, headers) if callable(answer) else answer
    return check


def time(**ahead):
    return (datetime.now(timezone.utc) + timedelta(**ahead)).strftime("%Y-%m-%dT%H:%M:%SZ")


# --- Paper Size and Minion Ipsum --------------------------------------------------------------

def test_papersize(data):
    with drive(data, "papersize", Site({})) as port:
        session, view = port.open("papersize")
        assert len(titles(view)) == 42 and titles(view)[:2] == ["A0", "A1"]
        assert extras(view, "A4") == ["Metric: 210 x 297 mm", "Imperial: 8.3 x 11.7 in"]
        assert "Metric Size Copied" in notice(press(port, session, view, "Copy Metric Size", "A4")) and copied(port) == "210 x 297 mm"
        assert "Imperial Size Copied" in notice(press(port, session, view, "Copy Imperial Size", "Legal")) and copied(port) == "8.5 x 14 in"


def test_minion_ipsum(data):
    with drive(data, "minion-ipsum", Site({}), effects={"host.window.visibility": True}) as port:
        _, reply = port.open("minion-ipsum", arguments={"numberOfParagraphs": "3"})
        text = copied(port)
        assert reply["message"].startswith("Copied") and len(text.split("\n\n")) == 3 and text.count(".") == 15
        assert port.calls[-1] == ("host.window.visibility", {"visible": False})
        port.open("minion-ipsum")
        assert "\n" not in copied(port) and copied(port) not in text
        before = len(port.calls)
        for bad in ["0", "201", "три 😀", "9" * 500]:
            port.open("minion-ipsum", arguments={"numberOfParagraphs": bad}, error="from 1 to 200")
        assert len(port.calls) == before


# --- Metabase ---------------------------------------------------------------------------------

def test_metabase(data):
    cards = [{"id": 7, "name": "Продажи 😀", "description": "За месяц", "display": "bar", "creator": {"first_name": "Анна"}, "updated_at": "2026-02-03T12:00:00Z", "dataset_query": {"native": "SELECT hidden"}},
             {"id": 8, "name": "Visitors", "description": None, "display": "map", "creator": None}, {"name": "without an id"}]
    site = Site({"GET metabase.local/bi/api/card": lambda _q, _b, headers: cards if headers.get("x-api-key") == "mb-secret" else (401, "Unauthenticated")})
    settings = {"instanceUrl": "http://metabase.local:3000/bi/", "apiToken": "mb-secret"}
    answer = {"status": "created"}
    with drive(data, "metabase", site, ["mb-secret", "SELECT hidden"], {"host.quicklinks.create": lambda _: dict(answer)}) as port:
        setup(port, "search-questions", "Metabase URL Needed")
        setup(port, "search-questions", "API Token Needed", preferences={**settings, "apiToken": " "})
        setup(port, "search-questions", "Not Signed In", preferences={**settings, "apiToken": "wrong"})
        session, view = fails_then_recovers(port, site, "search-questions", preferences=settings)
        assert titles(view) == ["Продажи 😀", "Visitors"] and extras(view, "Продажи 😀")[0] == "Анна"
        press(port, session, view, "Open in Browser", "Продажи 😀")
        assert opened(port) == ["http://metabase.local:3000/bi/question/7"]
        assert "ID Copied" in notice(press(port, session, view, "Copy ID", "Visitors")) and copied(port) == "8"
        view = press(port, session, view, "Create Quicklink", "Продажи 😀")
        assert "Quicklink Created" in notice(view) and port.calls[-1][1] == {"name": "Продажи 😀", "link": "http://metabase.local:3000/bi/question/7"}
        answer["status"] = "cancelled"
        assert not notice(press(port, session, view, "Create Quicklink", "Visitors"))
        requests = len(site.calls)
        assert titles(port.search(session, "ПРОДАЖИ анна")) == ["Продажи 😀"]
        assert "No Results" in says(port.search(session, "ничего" * 1000)) and len(site.calls) == requests
        cards.clear()
        session, view = port.open("search-questions", preferences=settings)
        assert "No Questions" in says(view)


# --- Fathom Analytics -------------------------------------------------------------------------

FATHOM = {"apiToken": "fathom-secret"}


def fathom(sites):
    def listed(query, _body, _headers):
        ids = list(sites)
        start = ids.index(query["starting_after"]) + 1 if "starting_after" in query else 0
        page = ids[start:start + 2]
        return {"data": [{"id": i, "name": sites[i], "sharing": "none"} for i in page], "has_more": start + 2 < len(ids)}

    def made(_query, body, _headers):
        if body["name"] == "taken":
            return 400, {"error": "The name is taken"}
        sites["NEW"] = body["name"]
        return 201, {"id": "NEW", **body}
    table = {"GET api.usefathom.com/v1/sites": listed, "POST api.usefathom.com/v1/sites": made}
    for known in sites:
        table[f"DELETE api.usefathom.com/v1/sites/{known}"] = lambda *_, known=known: sites.pop(known) and (204, "")
    return Site({key: bearer(FATHOM["apiToken"], answer) for key, answer in table.items()})


def test_fathom_sites(data):
    site = fathom({"AAA": "Мост 😀", "BBB": "Shop", "CCC": "Blog"})
    with drive(data, "fathom-analytics", site, ["fathom-secret"]) as port:
        setup(port, "list-sites", "API Token Needed", "Open API Settings")
        setup(port, "list-sites", "Not Signed In", preferences={"apiToken": "old"})
        # Without a valid token, Fathom sends to its sign-in page.
        site.down = (302, "", {"Location": "https://app.usefathom.com/login"})
        setup(port, "list-sites", "Not Signed In", preferences=FATHOM)
        session, view = fails_then_recovers(port, site, "list-sites", preferences=FATHOM)
        assert titles(view) == ["Мост 😀", "Shop"] and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert titles(view) == ["Мост 😀", "Shop", "Blog"] and not view["root"]["props"]["pagination"]["hasMore"]
        press(port, session, view, "Open Мост 😀 Dashboard", "Мост 😀")
        assert opened(port)[-1] == "https://app.usefathom.com/?range=last_7_days&site=AAA"
        assert titles(port.search(session, "bbb")) == ["Shop"]
        _, reply = port.open("open-dashboard")
        assert reply["mode"] == "no-view" and opened(port)[-1] == "https://app.usefathom.com/"


def test_fathom_delete(data):
    site = fathom({"AAA": "Мост 😀", "BBB": "Shop"})
    with drive(data, "fathom-analytics", site, ["fathom-secret"]) as port:
        session, view = port.open("delete-site", preferences=FATHOM)
        port.say["response"] = 0
        press(port, session, view, "Delete Site", "Мост 😀")
        assert asked(port)[-1]["title"] == "Delete Мост 😀?" and "AAA" in asked(port)[-1]["message"] and not site.sent("DELETE")
        port.say["response"] = 1
        view = press(port, session, view, "Delete Site", "Мост 😀")
        assert "Deleted Site: Мост 😀" in notice(view) and titles(view) == ["Shop"] and [c[0] for c in site.sent("DELETE")] == ["DELETE api.usefathom.com/v1/sites/AAA"]
        # A change is sent once, also when the service has trouble.
        site.down = (503, "down")
        press(port, session, view, "Delete Site", "Shop", error="HTTP 503")
        assert len(site.sent("DELETE")) == 2


def test_fathom_create(data):
    site = fathom({"AAA": "Shop"})
    with drive(data, "fathom-analytics", site, ["fathom-secret", "pass word"]) as port:
        session, view = port.open("create-site", preferences=FATHOM)
        assert set(fields(view)) == {"name", "sharing"}
        view = change(port, session, view, "sharing", "private")
        assert set(fields(view)) == {"name", "sharing", "share_password"}
        press(port, session, view, "Create Site", name=" ", sharing="private", share_password="", error="Enter a name")
        view = redrawn(port, session, view)
        assert "password" in fields(view)["share_password"]["error"] and not site.sent("POST")
        press(port, session, view, "Create Site", name="taken", sharing="private", share_password="pass word", error="The name is taken")
        view = redrawn(port, session, view)
        assert fields(view)["name"]["defaultValue"] == "taken"
        view = press(port, session, view, "Create Site", name="Сайт 😀", sharing="private", share_password="pass word")
        assert site.sent("POST")[-1][2] == {"name": "Сайт 😀", "sharing": "private", "share_password": "pass word"}
        assert "Created Site" in notice(view) and copied(port) == "NEW" and "Сайт 😀" in says(view) and facts(view) == {"Site ID": "NEW"}
        press(port, session, view, "Open Site")
        assert opened(port) == ["https://app.usefathom.com/?range=last_7_days&site=NEW"]
        assert "Site ID Copied" in notice(press(port, session, view, "Copy Site ID"))


# --- James Webb Space Telescope ---------------------------------------------------------------

def test_james_webb(data):
    key = {"apiKey": "webb-secret"}

    def shot(number, kind="jpg"):
        return {"id": f"id{number}", "observation_id": f"jw{number}", "file_type": kind, "location": f"https://files.example/{number}.{kind}",
                "details": {"mission": "JWST", "instruments": [{"instrument": "NIRCAM"}], "description": "Туманность 😀"}}

    def paged(rows):
        def answer(query, _body, _headers):
            page, size = int(query["page"]), int(query["perPage"])
            return {"statusCode": 200, "body": rows[(page - 1) * size:page * size], "error": ""}
        return answer
    table = {"program/list": {"body": [{"program": 2731}, {"program": 2733}], "error": ""}, "program/id/2731": paged([shot(n) for n in range(1, 26)]),
             "all/type/jpg": paged([shot(1)]), "all/type/fits": paged([shot(5, "fits")]), "program/id/2733": {"body": [], "error": ""}}

    def keyed(answer):
        def check(query, body, headers):
            if headers.get("x-api-key") != key["apiKey"]:
                return 401, {"error": "no key"}
            return answer(query, body, headers) if callable(answer) else answer
        return check
    site = Site({f"GET api.jwstapi.com/{path}": keyed(answer) for path, answer in table.items()})
    with drive(data, "james-webb-space-telescope", site, ["webb-secret"]) as port:
        setup(port, "james-webb-space-telescope", "API Key Needed", "Get a Free Key")
        setup(port, "james-webb-space-telescope", "Key Not Accepted", preferences={"apiKey": "old"})
        session, view = fails_then_recovers(port, site, "james-webb-space-telescope", preferences=key)
        assert titles(view)[1:] == ["Program #2731", "Program #2733"]
        view = press(port, session, view, "View Program", "Program #2731")
        assert len(titles(view)) == 20 and titles(view)[0] == "1. Observation jw1" and extras(view, "1. Observation jw1") == ["jpg"]
        view = more(port, session)
        assert len(titles(view)) == 25 and titles(view)[-1] == "25. Observation jw25" and not view["root"]["props"]["pagination"]["hasMore"]
        press(port, session, view, "Open File in Browser", "2. Observation jw2")
        assert opened(port)[-1] == "https://files.example/2.jpg"
        view = press(port, session, view, "View Observation", "2. Observation jw2")
        assert "Туманность 😀" in says(view) and "![Image](<https://files.example/2.jpg>)" in says(view)
        assert facts(view)["Mission"] == "JWST" and tags(view) == {"Instruments": ["NIRCAM"]}
        assert "File Link Copied" in notice(press(port, session, view, "Copy File Link")) and copied(port) == "https://files.example/2.jpg"
        view = back(port, session, back(port, session, view))
        assert "No Observations" in says(press(port, session, view, "View Program", "Program #2733"))
        session, view = port.open("james-webb-space-telescope", preferences=key)
        view = press(port, session, view, "View Data", titles(view)[0])
        assert titles(view) == ["1. Observation jw1"]
        view = choose(port, session, view, "fits")
        assert titles(view) == ["1. Observation jw5"]
        assert "![" not in says(press(port, session, view, "View Observation", "1. Observation jw5"))


# --- SEC Filings ------------------------------------------------------------------------------

def test_sec_filings(data):
    hits = {"BRK-B": [], "Berkshire": [{"_id": "0001067983", "_source": {"tickers": "BRK-A, BRK-B"}}, {"_id": "0000000009", "_source": {"tickers": "BRKX"}}]}
    recent = {"form": ["8-K", "4", "10-K"], "accessionNumber": ["0001-26-000002", "0001-26-000009", "0001-26-000001"],
              "filingDate": ["2026-03-04", "2026-03-01", "2026-02-03"], "primaryDocument": ["a.htm", "b.htm", "год 1.htm"]}
    site = Site({
        "GET ticker-2e1ica8b9.now.sh/keyword/brk": [{"symbol": "BRK.B", "name": "Berkshire"}, {"symbol": "ZZZ", "name": "Фонд 😀"}],
        "GET ticker-2e1ica8b9.now.sh/keyword/нет 😀": [],
        "GET efts.sec.gov/LATEST/search-index": lambda query, *_: {"hits": {"hits": hits.get(query["keysTyped"], [])}},
        "GET data.sec.gov/submissions/CIK0001067983.json": {"filings": {"recent": recent}},
    })
    with drive(data, "sec-filings-search", site) as port:
        session, view = port.open("index")
        assert "Enter a ticker" in says(view) and "Enter a ticker" in says(port.search(session, "b")) and not site.calls
        for down, words in [((503, "<h1>x</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, "", {"Retry-After": "60"}), "limits")]:
            site.down = down
            view = port.search(session, "brk")
            assert words in says(view) and "<h1>" not in json.dumps(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Berkshire", "Фонд 😀"]
        assert "No Results" in says(port.search(session, "нет 😀"))
        view = port.search(session, "brk")
        site.calls.clear()
        view = press(port, session, view, "Show Filings", "Berkshire")
        assert titles(view) == ["BRK.B - Form 8-K", "BRK.B - Form 10-K"] and item(view, "BRK.B - Form 10-K")["subtitle"] == "Feb 03, 2026"
        # Two questions for the number of the company and one for its filings, and no person named.
        assert len(site.calls) == 3 and all(c[3]["user-agent"].startswith("Tezbar") and "@" not in c[3]["user-agent"] for c in site.calls)
        assert "annual report" in panel(view, "BRK.B - Form 10-K")
        press(port, session, view, "Open in Browser", "BRK.B - Form 10-K")
        assert unquote(opened(port)[-1]) == "https://www.sec.gov/Archives/edgar/data/1067983/000126000001/год 1.htm"
        assert "Link Copied" in notice(press(port, session, view, "Copy Link", "BRK.B - Form 8-K")) and copied(port).endswith("/000126000002/a.htm")
        assert titles(port.search(session, "10-k feb")) == ["BRK.B - Form 10-K"]
        site.down = (403, "Undeclared Automated Tool")
        view = press(port, session, port.search(session, ""), "Refresh", "BRK.B - Form 8-K")
        assert "Wait ten minutes" in says(view)
        site.down = None
        assert len(titles(press(port, session, view, "Refresh"))) == 2
        session, _ = port.open("index")
        view = press(port, session, port.search(session, "brk"), "Show Filings", "Фонд 😀")
        assert "no company with the ticker ZZZ" in says(view)


# --- Abstract API -----------------------------------------------------------------------------

ABSTRACT = {name: f"key-of-{name}" for name in ["ipGeolocationApiKey", "holidaysApiKey", "exchangeRatesApiKey", "companyEnrichmentApiKey", "timezoneApiKey", "avatarsApiKey", "screenshotApiKey", "scrapeApiKey"]}
PNG = b"\x89PNG\r\n\x1a\n" + b"\0" * 20


def abstract(answers):
    """Every service takes only its own key. An answer gets the query without the key."""
    def service(name, answer):
        def reply(query, _body, _headers):
            if query.pop("api_key", None) != ABSTRACT[name]:
                return 401, {"error": {"message": "Invalid API key", "code": "unauthorized"}}
            return answer(query) if callable(answer) else answer
        return reply
    return Site({f"GET {path}": service(name, answer) for path, (name, answer) in answers.items()})


def test_abstract_lookups(data):
    seen = []

    def noted(answer):
        return lambda query: seen.append(query) or answer
    site = abstract({
        "ipgeolocation.abstractapi.com/v1/": ("ipGeolocationApiKey", noted({"ip_address": "2001:db8::1", "city": "Алматы", "country_is_eu": False, "security": {"is_vpn": True}, "connection": None})),
        "holidays.abstractapi.com/v1/": ("holidaysApiKey", noted([{"name": "Nauryz", "name_local": "Наурыз 😀", "date": "03/21/2026"}])),
        "exchange-rates.abstractapi.com/v1/live/": ("exchangeRatesApiKey", noted({"base": "USD", "last_updated": 1767225600, "exchange_rates": {"EUR": 0.9, "KZT": 500}})),
        "companyenrichment.abstractapi.com/v2/": ("companyEnrichmentApiKey", noted({"company_name": "Мост", "domain": "example.com", "employee_count": 12})),
        "timezone.abstractapi.com/v1/current_time/": ("timezoneApiKey", noted({"timezone_location": "Europe/London", "gmt_offset": 0, "is_dst": False})),
    })
    cases = [
        ("ip-geolocation", "Geolocate", {"ipAddress": "2001:db8::1"}, {"ip_address": "2001:db8::1"}, [("City", "Алматы"), ("Country Is EU", "No"), ("Is VPN", "Yes"), ("Region", "-")]),
        ("holidays", "Get Holidays", {"country": "kz", "date": "2026-03-21"}, {"country": "KZ", "year": "2026", "month": "3", "day": "21"}, [("Name Local", "Наурыз 😀")]),
        ("exchange-rates", "Get Exchange Rates", {"base": "usd", "target": "eur,kzt"}, {"base": "USD", "target": "EUR,KZT"}, [("EUR", "0.9"), ("KZT", "500")]),
        ("company-enrichment", "Get Enrichment Data", {"domain": "example.com"}, {"domain": "example.com"}, [("Name", "Мост"), ("Employees Count", "12"), ("Industry", "-")]),
        ("timezone", "Get Timezone", {"location": "London, Соединённое"}, {"location": "London, Соединённое"}, [("Timezone Location", "Europe/London"), ("GMT Offset", "0")]),
    ]
    with drive(data, "abstract-api", site, ABSTRACT.values()) as port:
        for command, button, values, query, shown in cases:
            setup(port, command, "API Key Needed", "Open Abstract API")
            session, view = port.open(command, preferences=ABSTRACT)
            assert "Copy Result as JSON" not in [a["title"] for a in view["actions"]]
            view = press(port, session, view, button, **values)
            assert "retrieved" in notice(view) and seen[-1] == query and set(shown) <= set(lines(view)), (command, lines(view))
            assert {name: fields(view)[name]["defaultValue"] for name in values} == values
            press(port, session, view, "Copy Result as JSON")
            json.loads(copied(port))


def test_abstract_failures(data):
    site = abstract({"ipgeolocation.abstractapi.com/v1/": ("ipGeolocationApiKey", {"city": "Алматы"}),
                     "holidays.abstractapi.com/v1/": ("holidaysApiKey", [])})
    with drive(data, "abstract-api", site, ABSTRACT.values()) as port:
        session, view = port.open("ip-geolocation", preferences=ABSTRACT)
        for bad, words in [("", "required"), ("1.2.3.400", "Invalid IP"), ("адрес 😀" * 500, "Invalid IP")]:
            press(port, session, view, "Geolocate", ipAddress=bad, error=words)
            view = redrawn(port, session, view)
        assert not site.calls and "Invalid IP" in fields(view)["ipAddress"]["error"]
        for down, words in [((503, "<h1>x</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, "", {"Retry-After": "60"}), "limits"),
                            ((400, {"error": {"message": "Bad address for key-of-ipGeolocationApiKey"}}), "Bad address for …"), ((422, ""), "no requests left"), ((204, ""), "knows nothing")]:
            site.down = down
            press(port, session, view, "Geolocate", ipAddress="192.0.2.1", error=words)
            view = redrawn(port, session, view)
        site.down = None
        view = press(port, session, view, "Geolocate", ipAddress="192.0.2.1")
        assert ("City", "Алматы") in lines(view)
        session, view = port.open("ip-geolocation", preferences={"ipGeolocationApiKey": "other"})
        press(port, session, view, "Geolocate", ipAddress="192.0.2.1", error="did not accept the IP Geolocation API Key")
        session, view = port.open("holidays", preferences=ABSTRACT)
        assert "no public holiday" in dict(lines(press(port, session, view, "Get Holidays", country="KZ", date="2026-03-22")))["Result"]


def test_abstract_address(data):
    # The two actions that hand over the address with the key do so only when pressed.
    site = abstract({"timezone.abstractapi.com/v1/current_time/": ("timezoneApiKey", {"timezone_location": "Asia/Almaty"})})
    with drive(data, "abstract-api", site) as port:
        session, view = port.open("timezone", preferences=ABSTRACT)
        view = press(port, session, view, "Get Timezone", location="Алматы")
        assert "key-of" not in json.dumps([view, port.calls])
        press(port, session, view, "Open in Browser")
        address = "https://timezone.abstractapi.com/v1/current_time/?api_key=key-of-timezoneApiKey&location=Алматы"
        assert unquote(opened(port)[-1]) == address
        view = press(port, session, view, "Copy Address with API Key")
        assert "contains your API key" in notice(view) and unquote(copied(port)) == address


def test_abstract_files(data):
    folder = data / "Downloads"
    folder.mkdir()
    site = abstract({"avatars.abstractapi.com/v1/": ("avatarsApiKey", lambda query: (200, PNG if query == {"name": "Анна Ли 😀", "image_format": "png"} else b"?")),
                     "screenshot.abstractapi.com/v1/": ("screenshotApiKey", lambda query: (200, PNG if query == {"url": "https://example.com/a?b=1", "export_format": "png"} else b"?")),
                     "scrape.abstractapi.com/v1/": ("scrapeApiKey", lambda query: (200, json.dumps("<p>Привет</p>", ensure_ascii=False)))})
    with drive(data, "abstract-api", site, ABSTRACT.values(), env={"TEZBAR_W17_DOWNLOADS": str(folder)}) as port:
        for command, values, name, content in [("avatars", {"name": "Анна Ли 😀"}, "Анна_Ли_😀.png", PNG), ("screenshot", {"websiteUrl": "https://example.com/a?b=1"}, "example.com.png", PNG),
                                               ("scrape", {"websiteUrl": "https://example.com/a?b=1"}, "example.com.html", "<p>Привет</p>".encode())]:
            setup(port, command, "API Key Needed")
            session, view = port.open(command, preferences=ABSTRACT)
            view = press(port, session, view, "Download", **values)
            assert "saved to downloads" in notice(view) and (folder / name).read_bytes() == content
            view = press(port, session, view, "Download", **values)
            assert (folder / name.replace(".png", " 2.png").replace(".html", " 2.html")).is_file()
            site.down = (500, "down")
            calls = len(site.calls)
            press(port, session, view, "Download", **values, error="HTTP 500")
            assert len(site.calls) == calls + 1, "every request costs one of the plan"
            site.down = None
        press(port, session, redrawn(port, session, view), "Download", websiteUrl="file:///etc/hosts", error="starts with https://")
        site.down = (200, "an error page")
        session, view = port.open("avatars", preferences=ABSTRACT)
        press(port, session, view, "Download", name="A", error="No Picture")
        assert len(list(folder.iterdir())) == 6
    with drive(data, "abstract-api", site, env={"TEZBAR_W17_DOWNLOADS": str(folder)}) as port:
        session, view = port.open("avatars", preferences=ABSTRACT)
        press(port, session, view, "Open in Browser", name="A B")
        assert opened(port) == ["https://avatars.abstractapi.com/v1/?api_key=key-of-avatarsApiKey&name=A%20B&image_format=png"]


# --- Monitor Mate -----------------------------------------------------------------------------

def test_monitor_mate(data):
    sound = data / "alarm.txt"
    server = socket.create_server(("127.0.0.1", 0))
    number = str(server.getsockname()[1])
    with drive(data, "monitor-mate", Site({}), env={"TEZBAR_PORT_SOUNDS": str(sound)}) as port:
        assert "No resources to check" in port.open("check-status")[1]["message"]
        session, view = port.open("add-resource")
        assert list(fields(view)) == ["url", "type", "port0"] and fields(view)["port0"]["defaultValue"] == "80"
        view = change(port, session, view, "type", "https")
        assert fields(view)["port1"]["defaultValue"] == "443", "a new field, so the app shows the new port"
        view = change(port, session, view, "port1", "22")
        assert fields(view)["type"]["value"] == "ssh" and "port1" in fields(view)
        press(port, session, view, "Add Resource", url=" ", type="ssh", port1="порт", error="valid URL")
        view = redrawn(port, session, view)
        assert "valid port" in fields(view)["port1"]["error"]
        view = press(port, session, view, "Add Resource", url="127.0.0.1", type="other", port1=number)
        assert f"Added Resource: 127.0.0.1:{number} is up" in notice(view) and "Up" in extras(view, "127.0.0.1")

        session, view = port.open("index")
        assert titles(view) == ["127.0.0.1", "Add Resource"] and item(view, "127.0.0.1")["subtitle"] == f"Port: {number}"
        form = press(port, session, view, "Add Resource", "Add Resource")
        press(port, session, form, "Add Resource", url="127.0.0.1", type="other", port0=number, error="already exists")
        view = back(port, session, redrawn(port, session, form))
        assert "All" not in port.open("check-status")[1]["message"] and "up" in port.open("check-status")[1]["message"]
        view = press(port, session, view, "Details", "127.0.0.1")
        assert "![Status history](data:image/svg+xml;base64," in says(view) and "Down in 0 of the last 3 checks" in facts(view)["Status History"] and tags(view) == {"Current Status": ["Up"]}

        # Nobody listens any more.
        server.close()
        assert f"Not reachable: 127.0.0.1:{number}" in port.open("check-status")[1]["message"] and not sound.exists()
        assert "Not reachable" in port.open("check-status", preferences={"alertSound": True})[1]["message"] and sound.read_text() == "alarm"
        view = press(port, session, view, "Refresh")
        assert "Down in 2 of the last 5 checks" in facts(view)["Status History"]
        view = press(port, session, view, "Edit")
        assert fields(view)["url"]["defaultValue"] == "127.0.0.1" and fields(view)["port0"]["defaultValue"] == number
        view = press(port, session, view, "Update Resource", url="http://127.0.0.1:1/мир?a", type="other", port0=number)
        assert "Updated Resource" in notice(view) and "not reachable" in notice(view)
        view = press(port, session, view, "Delete")
        assert "Deleted Resource" in notice(view) and titles(view) == ["Add Resource"]


# --- Firebase ---------------------------------------------------------------------------------

STORE = "projects/demo-1/databases/(default)/documents"
FIRESTORE = f"firestore.googleapis.com/v1/{STORE}"
GOOGLE = "ya29.google-secret"
MAIL = "robot@demo-1.example"


@cache
def rsa():
    """A throwaway key, the same in every run: (n, e, the key as a file has it)."""
    source, small = random.Random(17), [p for p in range(3, 2000, 2) if all(p % q for q in range(3, int(p ** 0.5) + 1, 2))]

    def prime():
        while True:
            n = source.getrandbits(1024) | 3 << 1022 | 1
            if all(n % p for p in small) and (n - 1) % 65537 and pow(2, n - 1, n) == 1:
                return n

    def der(tag, *parts):
        body = b"".join(parts)
        size = len(body).to_bytes((len(body).bit_length() + 7) // 8 or 1, "big")
        return bytes([tag]) + (size if len(body) < 128 else bytes([128 + len(size)]) + size) + body

    def whole(n):
        return der(2, n.to_bytes(n.bit_length() // 8 + 1, "big"))
    q, p = sorted([prime(), prime()])
    n, e = p * q, 65537
    d = pow(e, -1, (p - 1) * (q - 1))
    inner = der(0x30, *map(whole, [0, n, e, d, p, q, d % (p - 1), d % (q - 1), pow(q, -1, p)]))
    outer = der(0x30, whole(0), der(0x30, bytes.fromhex("06092a864886f70d010101"), b"\x05\x00"), der(4, inner))
    text = base64.encodebytes(outer).decode()
    return n, e, "-----BEGIN " + "PRIVATE KEY-----\n" + text + "-----END " + "PRIVATE KEY-----\n"


def unpacked(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


class Firestore(Site):
    """A small Firestore: documents by path, one document a page, and it checks the sign-in."""

    def __init__(self, docs):
        super().__init__(self)
        self.docs, self.refuse = docs, None

    def get(self, key):
        path = key.split(" ", 1)[1]
        if path == "oauth2.googleapis.com/token":
            return self.token
        place, _, verb = path.removeprefix(FIRESTORE).strip("/").partition(":")
        return bearer(GOOGLE, lambda query, body, _: self.answer(place, verb, query, body))

    def token(self, _query, body, _headers):
        said, signature = body["assertion"].rsplit(".", 1)
        claims = json.loads(unpacked(said.split(".")[1]))
        assert body["grant_type"].endswith("jwt-bearer") and claims["iss"] == MAIL and claims["exp"] - claims["iat"] == 3600
        n, e, _ = rsa()
        digest = bytes.fromhex("3031300d060960864801650304020105000420") + hashlib.sha256(said.encode()).digest()
        assert pow(int.from_bytes(unpacked(signature), "big"), e, n).to_bytes(256, "big") == b"\0\1" + b"\xff" * (253 - len(digest)) + b"\0" + digest
        return {"access_token": GOOGLE, "expires_in": 3599}

    def answer(self, place, verb, query, body):
        if verb == "listCollectionIds":
            above = f"{place}/" if place else ""
            found = sorted({doc[len(above):].split("/")[0] for doc in self.docs if doc.startswith(above)})
            return {"collectionIds": found} if found else {}
        if verb == "batchGet":
            assert body["mask"] == {"fieldPaths": ["__name__"]}
            return [{"found": {"name": name}} if name.removeprefix(f"{STORE}/") in self.docs else {"missing": name} for name in body["documents"]]
        if verb == "commit":
            if self.refuse:
                return self.refuse
            for write in body["writes"]:
                self.docs[write["update"]["name"].removeprefix(f"{STORE}/")] = write["update"]["fields"]
            return {"writeResults": []}
        ids = sorted(doc for doc in self.docs if doc.rsplit("/", 1)[0] == place)
        start = int(query.get("pageToken") or 0)
        page = [{"name": f"{STORE}/{doc}", **({"fields": self.docs[doc]} if self.docs[doc] else {})} for doc in ids[start:start + 1]]
        return {"documents": page, **({"nextPageToken": str(start + 1)} if start + 1 < len(ids) else {})}


def account(data):
    file = data / "account.json"
    file.write_text(json.dumps({"type": "service_account", "project_id": "demo-1", "client_email": MAIL, "private_key": rsa()[2]}), encoding="utf-8")
    return {"firebaseAuth": str(file)}


def test_firebase_export(data):
    site = Firestore({"users/1": {"name": {"stringValue": "Анна 😀"}, "visits": {"integerValue": "7"}, "since": {"timestampValue": "2026-01-02T03:04:05Z"}, "best": {"referenceValue": f"{STORE}/города/а"}},
                      "users/2": {}, "users/1/orders/9": {"total": {"doubleValue": 1.5}}, "города/а": {"open": {"booleanValue": True}}})
    folder = data / "out"
    folder.mkdir()
    settings = {**account(data), "exportFileStorage": str(folder)}
    revealed = []
    with drive(data, "firebase-import-export", site, [GOOGLE], {"host.shell.reveal": lambda params: revealed.append(Path(params["path"])) or True}) as port:
        port.open("firebase-export", preferences={**settings, "exportFileStorage": str(data / "none")}, error="Folder Needed")
        port.open("firebase-export", preferences={**settings, "firebaseAuth": ""}, error="Check the Firebase Authentication File")
        port.open("firebase-export", preferences={**settings, "firebaseAuth": str(folder)}, error="Check the Firebase Authentication File")
        port.open("firebase-export", preferences={**settings, "collectionList": "users, a/b"}, error="Unknown Collection")
        for down, words in [((503, "<h1>x</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, "", {"Retry-After": "60"}), "limits"), ((400, {"error": "invalid_grant"}), "did not accept the key")]:
            site.down = down
            port.open("firebase-export", preferences=settings, error=words)
        site.down = None
        assert not list(folder.iterdir()) and not revealed
        _, reply = port.open("firebase-export", preferences=settings)
        file = revealed[-1]
        assert reply["message"] == f"Exported 4 documents to {file.name}" and re.fullmatch(r"backup_\d{4}-\d\d-\d\d_\d{3,4}\.json", file.name), reply
        assert json.loads(file.read_text(encoding="utf-8")) == {
            "users": {"1": {"name": "Анна 😀", "visits": 7, "since": {"_seconds": 1767323045, "_nanoseconds": 0}, "best": {"_path": {"segments": ["города", "а"]}},
                            "subCollection": {"users/1/orders": {"9": {"total": 1.5}}}}, "2": {}},
            "города": {"а": {"open": True}}}
        _, reply = port.open("firebase-export", preferences={**settings, "collectionList": " users , города", "fileByCollection": True, "limitDocumentExport": "1"})
        assert reply["message"] == "Exported 3 documents to 2 files"
        assert {f.name.split("_")[0] for f in folder.iterdir()} == {"backup", "users", "города"} and len(list(folder.iterdir())) == 3
        port.open("firebase-export", preferences={**settings, "collectionList": "empty"}, error="Nothing to Export")
        assert not site.sent(":commit") and "PRIVATE" not in json.dumps(port.calls)


def test_firebase_import(data):
    site = Firestore({"users/1": {"name": {"stringValue": "Old"}}, "users/9": {}})
    settings, chosen = account(data), []

    def write(name, content, encoding="utf-8"):
        file = data / name
        file.write_text(content if isinstance(content, str) else json.dumps(content, ensure_ascii=False), encoding=encoding)
        return str(file)
    first = write("a.json", {"users": {"1": {"name": "Новая 😀", "best": {"_path": {"segments": ["города", "б"]}}}, "3": {"since": {"_seconds": 1767323045, "_nanoseconds": 0}}}})
    second = write("b.json", {"города": {"б": {"subCollection": {"города/б/улицы": {"1": {"n": 1.5}}}}}}, "utf-8-sig")
    with drive(data, "firebase-import-export", site, [GOOGLE], {"host.selection.read": lambda _: list(chosen)}) as port:
        port.open("firebase-import", preferences=settings, error="No File Selected")
        assert port.calls[-1] == ("host.selection.read", {"kind": "files"})
        for name, content, words in [("c.json", "{", "is not a JSON file"), ("d.json", {"a": 1}, "holds no documents"), ("e.json", {"a": {"1": {"x": [[1]]}}}, "list directly inside a list"), ("f.json", {}, "contain no documents")]:
            chosen[:] = [first, write(name, content)] if name != "f.json" else [write(name, content)]
            port.open("firebase-import", preferences=settings, error=words)
        assert not site.calls and not asked(port), "nothing is sent for files that cannot be used"

        chosen[:] = [first, second]
        port.say["response"] = 0
        _, reply = port.open("firebase-import", preferences=settings)
        question = asked(port)[-1]
        assert reply["message"] == "Import cancelled. Nothing was written." and not site.sent(":commit")
        assert question["title"] == "Import 4 documents into demo-1?" and "users (2), города (2)" in question["message"] and "1 of them already exist" in question["message"]

        port.say["response"] = 1
        site.refuse = (403, {"error": {"message": "Missing permissions"}})
        port.open("firebase-import", preferences=settings, error="Missing permissions. Nothing was written before this.")
        site.refuse = (503, "down")
        port.open("firebase-import", preferences=settings, error="Import Stopped")
        assert len(site.sent(":commit")) == 2, "one press sends one request"
        site.refuse = None
        _, reply = port.open("firebase-import", preferences=settings)
        assert reply["message"] == "Imported 4 documents into demo-1" and len(site.sent(":commit")) == 3
        assert site.docs["users/1"] == {"name": {"stringValue": "Новая 😀"}, "best": {"referenceValue": f"{STORE}/города/б"}}
        assert site.docs["users/3"] == {"since": {"timestampValue": "2026-01-02T03:04:05.000000000Z"}} and site.docs["города/б/улицы/1"] == {"n": {"doubleValue": 1.5}}

        chosen[:] = [write("many.json", {"many": {str(n): {"n": n} for n in range(301)}})]
        port.open("firebase-import", preferences=settings)
        assert [len(c[2]["writes"]) for c in site.sent(":commit")[3:]] == [300, 1]
        site.down = (503, "down")
        port.open("firebase-import", preferences=settings, error="HTTP 503")


# --- Better Uptime ----------------------------------------------------------------------------

STACK = "incidents.betterstack.com/api"
UPTIME = {"apiKey": "stack-secret"}


def stacked(table):
    return Site({key: bearer(UPTIME["apiKey"], answer) for key, answer in table.items()})


def listed(rows, size=100):
    """A list in pages. `rows` are the attributes by ID and may change later."""
    def answer(query, _body, _headers):
        page, every = int(query["page"]), [{"id": key, "attributes": value} for key, value in rows.items()]
        return {"data": every[(page - 1) * size:page * size], "pagination": {"next": "more" if page * size < len(every) else None}}
    return answer


def managed(path, rows, size=100):
    """The routes to list, add, pause and delete monitors or heartbeats."""
    def added(_query, body, _headers):
        if "refused" in json.dumps(body):
            return 422, {"errors": {"base": ["URL is invalid."]}}
        rows["new"] = {"status": "pending", **body}
        return 201, {"data": {"id": "new"}}
    table = {f"GET {STACK}{path}": listed(rows, size), f"POST {STACK}{path}": added}
    for key in rows:
        table[f"PATCH {STACK}{path}/{key}"] = lambda _q, body, _h, key=key: rows[key].update(body, status="paused" if body["paused"] else "up") or {}
        table[f"DELETE {STACK}{path}/{key}"] = lambda *_, key=key: rows.pop(key) and (204, "")
    return table


def test_better_uptime_monitors(data):
    rows = {"1": {"url": "https://example.com/a", "pronounceable_name": "Сайт 😀", "monitor_type": "status", "status": "up", "monitor_group_id": 7, "check_frequency": 180, "email": True, "regions": ["eu"], "http_method": "get", "paused_at": None},
            "2": {"url": "db.example.com", "pronounceable_name": "", "monitor_type": "tcp", "port": "5432", "status": "down", "monitor_group_id": None},
            "3": {"url": "https://example.org", "pronounceable_name": "Pages", "monitor_type": "keyword", "status": "paused", "required_keyword": "Привет", "monitor_group_id": 7}}
    site = stacked({**managed("/v4/monitors", rows, 2), f"GET {STACK}/v3/monitor-groups": listed({"7": {"name": "Группа"}})})
    with drive(data, "better-uptime", site, ["stack-secret"]) as port:
        setup(port, "monitors", "API Token Needed", "Open API Tokens")
        setup(port, "monitors", "Not Signed In", preferences={"apiKey": "old"})
        session, view = fails_then_recovers(port, site, "monitors", preferences=UPTIME)
        assert titles(view) == ["db.example.com", "Сайт 😀", "Pages"] and sections(view) == ["", "Группа"]
        assert facts(view, "db.example.com") | {"Port": "5432", "Type": "TCP Port", "Host": "db.example.com"} == facts(view, "db.example.com")
        assert facts(view, "Сайт 😀")["Check Frequency"] == "Every 3 minutes" and tags(view, "Сайт 😀") == {"Status": ["Up"], "Regions": ["EU"], "Notifications": ["Email"]}
        assert "Open URL in Browser" not in offers(view, "db.example.com")
        press(port, session, view, "Open in Better Stack", "Сайт 😀")
        assert opened(port)[-1] == "https://incidents.betterstack.com/team/0/monitors/1"
        press(port, session, view, "Copy Host", "db.example.com")
        assert copied(port) == "db.example.com"

        port.say["response"] = 0
        press(port, session, view, "Pause Monitor", "Сайт 😀")
        press(port, session, view, "Delete Monitor", "Сайт 😀")
        assert [q["title"] for q in asked(port)] == ["Pause Monitor?", "Delete Monitor?"] and all("Сайт 😀" in q["message"] for q in asked(port)) and not site.sent("PATCH") and not site.sent("DELETE")
        port.say["response"] = 1
        view = press(port, session, view, "Pause Monitor", "Сайт 😀")
        assert "Monitor Paused: Сайт 😀" in notice(view) and [c[2] for c in site.sent("PATCH")] == [{"paused": True}]
        view = press(port, session, view, "Resume Monitor", "Сайт 😀")
        assert "Monitor Resumed" in notice(view) and site.sent("PATCH")[-1][2] == {"paused": False}
        view = press(port, session, view, "Delete Monitor", "Pages")
        assert "Monitor Deleted: Pages" in notice(view) and "Pages" not in titles(view) and len(site.sent("DELETE")) == 1
        view = choose(port, session, view, "down")
        assert titles(view) == ["db.example.com"]
        assert "No Paused Monitors" in says(choose(port, session, view, "paused"))


def test_better_uptime_add_monitor(data):
    rows = {"1": {"url": "https://www.example.com", "status": "up"}}
    site = stacked({**managed("/v4/monitors", rows), f"GET {STACK}/v3/monitor-groups": listed({"7": {"name": "Группа"}})})
    typed = {"pronounceable_name": "", "monitor_group_id": "", "check_frequency": "180", "http_timeout": "30", "host_timeout": "5000", "regions": ["us", "eu", "as", "au"], "email": True, "push": False, "sms": False, "call": False}
    with drive(data, "better-uptime", site, ["stack-secret"], env={"TEZBAR_PORT_FIXTURE_TAB": "https://www.example.com/#top"}) as port:
        session, view = port.open("add-monitor", preferences=UPTIME)
        assert {"url", "monitor_group_id", "http_timeout"} <= set(fields(view)) and "port" not in fields(view)
        view = change(port, session, view, "monitor_type", "tcp")
        assert {"port", "host_timeout"} <= set(fields(view)) and "http_timeout" not in fields(view)
        press(port, session, view, "Add Monitor", **typed, monitor_type="tcp", url="https://db.example.com/x", port="70000", error="not a port")
        view = redrawn(port, session, view)
        assert "70000" in fields(view)["port"]["error"] and fields(view)["url"]["defaultValue"] == "https://db.example.com/x" and not site.sent("POST")
        press(port, session, view, "Add Monitor", **typed, monitor_type="tcp", url="refused.example", port="1", error="Better Stack Refused: URL is invalid.")
        view = press(port, session, redrawn(port, session, view), "Add Monitor", **typed, monitor_type="tcp", url="https://db.example.com/x", port="5432")
        assert site.sent("POST")[-1][2] == {"monitor_type": "tcp", "url": "db.example.com", "check_frequency": 180, "request_timeout": 5000, "email": True, "push": False, "sms": False, "call": False, "port": "5432"}
        assert "Monitor Created: db.example.com" in notice(view) and "db.example.com" in titles(view)

        session, view = port.open("monitor-current-tab", preferences=UPTIME)
        assert fields(view)["url"]["defaultValue"] == "https://www.example.com/" and fields(view)["pronounceable_name"]["defaultValue"] == "example.com"
        assert ("Note", "You already have a monitor for this URL.") in lines(view)
        view = press(port, session, view, "Add Monitor", **{**typed, "pronounceable_name": "Мир", "regions": ["eu"], "monitor_group_id": "7"}, monitor_type="status", url="example.com")
        assert site.sent("POST")[-1][2] | {"url": "https://example.com", "pronounceable_name": "Мир", "regions": ["eu"], "monitor_group_id": "7", "request_timeout": 30} == site.sent("POST")[-1][2]
    with drive(data, "better-uptime", site) as port:
        session, view = port.open("monitor-current-tab", preferences=UPTIME)
        assert "No Web Page Found" in says(view)


def test_better_uptime_heartbeats(data):
    rows = {"5": {"name": "Копия 😀", "url": "https://uptime.betterstack.com/api/v1/heartbeat/abc", "period": 86400, "grace": 300, "status": "up"}}
    site = stacked({**managed("/v4/heartbeats", rows), f"GET {STACK}/v3/heartbeat-groups": listed({})})
    with drive(data, "better-uptime", site, ["stack-secret"]) as port:
        session, view = fails_then_recovers(port, site, "heartbeats", preferences=UPTIME)
        assert facts(view, "Копия 😀")["Expected Every"] == "1 day" and facts(view, "Копия 😀")["Grace Period"] == "5 minutes"
        press(port, session, view, "Copy Heartbeat URL", "Копия 😀")
        assert copied(port).endswith("/abc") and "Open URL in Browser" not in offers(view, "Копия 😀"), "opening it would report a heartbeat"
        view = press(port, session, view, "Pause Heartbeat", "Копия 😀")
        assert "Heartbeat Paused" in notice(view) and asked(port)[-1]["title"] == "Pause Heartbeat?" and len(site.sent("PATCH")) == 1
        form = press(port, session, view, "Add Heartbeat", "Копия 😀")
        view = press(port, session, form, "Add Heartbeat", name="Ночная", period="60", grace="0")
        assert "Heartbeat Created: Ночная" in notice(view) and "Ночная" in titles(view) and site.sent("POST")[-1][2] == {"name": "Ночная", "period": 60, "grace": 0}

        session, view = port.open("add-heartbeat", preferences=UPTIME)
        view = change(port, session, view, "period", "5400")
        assert any("1 hour 30 minutes" in text for _, text in lines(view))
        press(port, session, view, "Add Heartbeat", name="", period="5", grace="x", error="required")
        view = redrawn(port, session, view)
        assert "at least 30" in fields(view)["period"]["error"] and "whole number" in fields(view)["grace"]["error"] and len(site.sent("POST")) == 1


def test_better_uptime_incidents(data):
    def incident(status, name, resolved=None):
        return {"status": status, "name": name, "cause": "Status 500", "url": "https://example.com", "started_at": time(hours=-5), "resolved_at": resolved, "team_id": "t1", "team_name": "Ops"}
    rows = {"i1": incident("Started", "Сбой 😀"), "i2": incident("Acknowledged", "Slow"), **{f"r{n}": incident("Resolved", f"Old {n}", time(hours=-2 if n == 1 else -90)) for n in range(1, 61)}}

    def incidents(query, body, headers):
        assert query["per_page"] == "50"
        return listed({key: row for key, row in rows.items() if (row["status"] == "Resolved") == (query["resolved"] == "true")}, 50)(query, body, headers)

    def becomes(status, resolved=None):
        return lambda query, *_: rows["i1"].update(status=status, resolved_at=resolved) or ({"data": {}} if query == {"team_id": "t1"} else (400, {"errors": "no team"}))
    one = f"{STACK}/v8/incidents/i1"
    site = stacked({f"GET {STACK}/v8/incidents": incidents, f"POST {STACK}/v8/incidents": lambda _q, body, _h: rows.update(new={**incident("Started", body["summary"])}) or (201, {}),
                    f"POST {one}/acknowledge": becomes("Acknowledged"), f"POST {one}/resolve": becomes("Resolved", time(minutes=-1)), f"DELETE {one}": lambda *_: rows.pop("i1") and (204, ""),
                    f"GET {one}/timeline": {"data": [{"attributes": {"at": time(hours=-1), "item_type": "comment", "data": {"content": {"text": "Смотрю", "user": {"name": "Анна"}}}}}]}})
    with drive(data, "better-uptime", site, ["stack-secret"]) as port:
        session, view = fails_then_recovers(port, site, "incidents", preferences=UPTIME)
        assert sections(view) == ["Unresolved", "Resolved"] and titles(view)[:3] == ["Сбой 😀", "Slow", "Old 1"] and len(titles(view)) == 52
        assert len(titles(more(port, session))) == 62
        view = port.search(session, "")
        assert facts(view, "Сбой 😀")["Duration"].startswith("5h") and tags(view, "Сбой 😀")["Status"] == ["Started"]
        assert "Reopen Incident" in offers(view, "Old 1") and "Reopen Incident" not in offers(view, "Old 2"), "only within a day"
        page = press(port, session, view, "Show Timeline", "Сбой 😀")
        assert "Анна commented" in says(page) and "Смотрю" in says(page)
        view = press(port, session, back(port, session, page), "Acknowledge Incident", "Сбой 😀")
        assert "Incident Acknowledged: Сбой 😀" in notice(view) and not asked(port) and "Acknowledge Incident" not in offers(view, "Сбой 😀")
        port.say["response"] = 0
        press(port, session, view, "Resolve Incident", "Сбой 😀")
        press(port, session, view, "Delete Incident", "Сбой 😀")
        assert all("Сбой 😀" in question["message"] for question in asked(port)) and len(site.sent("POST")) == 1 and not site.sent("DELETE")
        port.say["response"] = 1
        view = press(port, session, view, "Resolve Incident", "Сбой 😀")
        assert "Incident Resolved" in notice(view) and len(site.sent(f"{one}/resolve")) == 1
        view = press(port, session, view, "Delete Incident", "Сбой 😀")
        assert "Incident Deleted" in notice(view) and "Сбой 😀" not in titles(view) and len(site.sent("DELETE")) == 1
        assert titles(choose(port, session, view, "acknowledged")) == ["Slow"]

        session, view = port.open("add-incident", preferences=UPTIME)
        press(port, session, view, "Add Incident", summary="A", description=" ", requester_email="", error="required")
        view = redrawn(port, session, view)
        assert fields(view)["summary"]["defaultValue"] == "A" and "error" in fields(view)["requester_email"]
        view = press(port, session, view, "Add Incident", summary="Нет входа", description="б", requester_email="a@example.com")
        assert "Incident Created: Нет входа" in notice(view) and "Нет входа" in titles(view) and site.sent("POST")[-1][2] == {"summary": "Нет входа", "description": "б", "requester_email": "a@example.com"}


def test_better_uptime_on_call_and_teams(data):
    def person(first, **rest):
        return {"first_name": first, "last_name": "К.", "email": f"{len(first)}@example.com", "phone_numbers": ["+7 700 000 00 00"], **rest}
    schedules = {"1": {"name": None, "default_schedule": True, "team_id": "t1", "team_name": "Ops", "shifts": [{"starts_at": time(hours=-1), "ends_at": time(hours=1), "users": [person("Анна")]}, {"starts_at": time(hours=2), "ends_at": time(hours=3), "users": [person("Bo", on_holiday=True)]}]},
                 "2": {"name": "Ночь 😀", "default_schedule": False, "team_id": "t1", "team_name": "Ops", "shifts": []}}
    teams = {"t2": {"name": "Shop"}, "t1": {"name": "Ops"}}
    site = stacked({f"GET {STACK}/v5/on-call-schedules": listed(schedules), "GET betterstack.com/api/v3/teams": listed(teams)})
    with drive(data, "better-uptime", site, ["stack-secret"]) as port:
        session, view = fails_then_recovers(port, site, "on-call-schedule", preferences=UPTIME)
        assert titles(view) == ["Анна К.", "No One on Call", "Bo К. (on holiday)"] and sections(view) == ["On Call Now", "Upcoming, Next 14 Days"]
        assert item(view, "Анна К.")["subtitle"] == "Primary Schedule" and extras(view, "Анна К.")[0].startswith("until ")
        press(port, session, view, "Copy Phone Number", "Анна К.")
        assert copied(port) == "+7 700 000 00 00"
        press(port, session, view, "Copy E-Mail", "Анна К.")
        assert copied(port) == "4@example.com"
        assert titles(choose(port, session, view, "2")) == ["No One on Call"]

        session, view = port.open("switch-team", preferences={**UPTIME, "teamId": "t2"})
        assert titles(view) == ["All Teams", "Ops", "Shop"] and extras(view, "Shop") == ["Current Team", "t2"]
        view = press(port, session, view, "Switch to Ops", "Ops")
        assert "Switched to Ops" in notice(view) and extras(view, "Ops") == ["Current Team", "t1"]
        port.open("on-call-schedule", preferences={**UPTIME, "teamId": "t2"})
        assert site.calls[-1][1]["team_id"] == "t1", "the chosen team comes before the one of the settings"
        site.down = (403, {"errors": "This needs a global token."})
        view = press(port, session, view, "Refresh", "Ops")
        assert "Couldn't Load Teams This needs a global token." in says(view)
        site.down = None
        view = press(port, session, view, "Show All Teams")
        assert "Showing All Teams" in notice(view) and extras(view, "All Teams") == ["Current Team"]
        port.open("on-call-schedule", preferences={**UPTIME, "teamId": "t2"})
        assert "team_id" not in site.calls[-1][1]


# --- Railway ----------------------------------------------------------------------------------

RAIL = {"railwayApiKey": "rail-secret"}


def edges(*rows):
    return {"edges": [{"node": row} for row in rows]}


class Railway(Site):
    """The GraphQL service. Answers by the name of the question: data, a function of the variables,
    or a text for a refusal."""

    def __init__(self, answers, header=("authorization", "Bearer rail-secret")):
        super().__init__({"POST backboard.railway.com/graphql/v2": self.answer, "POST backboard.railway.com/graphql/internal": self.open})
        self.answers, self.header, self.asked = answers, header, []

    def answer(self, query, body, headers):
        if headers.get(self.header[0]) != self.header[1]:
            return 200, {"errors": [{"message": "Not Authorized"}], "data": None}
        return self.open(query, body, headers)

    def open(self, _query, body, _headers):
        name = re.match(r"\s*(?:query|mutation) (\w+)", body["query"])[1]
        self.asked.append((name, body["variables"]))
        answer = self.answers.get(name, f"Unknown {name}")
        answer = answer(body["variables"]) if callable(answer) else answer
        return {"errors": [{"message": answer}], "data": None} if isinstance(answer, str) else {"data": answer}

    def named(self, name):
        return [variables for known, variables in self.asked if known == name]


def project(key, name, days):
    return {"id": key, "name": name, "description": "Магазин 😀" if key == "p1" else None, "updatedAt": time(days=-days), "isPublic": False, "deletedAt": None}


def deployed(key, status, hours, **meta):
    return {"id": key, "status": status, "createdAt": time(hours=-hours), "canRedeploy": status == "SUCCESS", "environmentId": "e1", "snapshotId": "snap" if key == "d1" else None, "meta": meta}


def railway(redis="SUCCESS", **more):
    api = {"id": "i1", "serviceId": "s1", "serviceName": "api", "numReplicas": 2, "cronSchedule": None, "source": {"repo": "me/api", "image": None}, "service": {"icon": None},
           "domains": {"serviceDomains": [{"domain": "api.up.railway.app"}], "customDomains": []}, "latestDeployment": deployed("d1", "SUCCESS", 1, commitMessage="Исправить 😀\n\nещё", commitHash="0123456789", branch="main")}
    cache_ = {"id": "i2", "serviceId": "s2", "serviceName": "redis", "source": {"repo": None, "image": "redis:7"}, "domains": {}, "service": None, "latestDeployment": deployed("d2", redis, 2, image="redis:7")}
    worker = {"id": "i3", "serviceId": "s3", "serviceName": "worker", "source": None, "latestDeployment": None}
    return Railway({
        "userProjects": {"me": {"workspaces": [{"id": "w1", "name": "Команда", "projects": edges(project("p1", "shop", 1))}]}, "externalWorkspaces": [{"id": "w2", "name": "Guests", "projects": [project("p2", "blog", 2)]}]},
        "projectEnvironments": {"project": {"environments": edges({"id": "e2", "name": "staging", "canAccess": True, "deletedAt": None}, {"id": "e1", "name": "production", "canAccess": True, "deletedAt": None}, {"id": "e3", "name": "secret", "canAccess": False, "deletedAt": None})}},
        "environmentInstances": lambda v: {"environment": {"serviceInstances": {**edges(*([worker] if v["environmentId"] == "e2" else [cache_, api])), "pageInfo": {"hasNextPage": False}}}},
        "deploymentRedeploy": {"deploymentRedeploy": {"id": "d9"}}, "deploymentRestart": {"deploymentRestart": True}, "deploymentRemove": {"deploymentRemove": True}, "serviceInstanceDeploy": {"serviceInstanceDeploy": True},
        **more})


def services(port, site, **settings):
    session, view = port.open("railway-projects", preferences={**RAIL, **settings})
    return session, press(port, session, view, "Show Services", "shop")


def test_railway_projects(data):
    site = railway()
    with drive(data, "railway", site, ["rail-secret"]) as port:
        setup(port, "railway-projects", "Add Your Railway API Token", "Create a Token on Railway")
        setup(port, "railway-projects", "Not Authorized", preferences={"railwayApiKey": "old"})
        session, view = fails_then_recovers(port, site, "railway-projects", preferences=RAIL)
        assert titles(view) == ["shop", "blog"] and sections(view) == ["Команда", "Guests"] and item(view, "shop")["subtitle"] == "Магазин 😀"
        press(port, session, view, "Project Settings", "shop")
        assert opened(port)[-1] == "https://railway.com/project/p1/settings"
        press(port, session, view, "Copy CLI Link Command", "blog")
        assert copied(port) == "railway link --project p2"
        view = press(port, session, view, "Star Project", "blog")
        assert titles(view) == ["blog", "shop"] and sections(view)[0] == "Starred"
        view = choose(port, session, view, "w1")
        assert titles(view) == ["shop"]
        view = port.open("railway-projects", preferences=RAIL)[1]
        assert titles(view) == ["shop"], "the workspace is remembered"
        session, view = port.open("railway-projects", preferences=RAIL)
        view = choose(port, session, view, "all")
        assert titles(view)[0] == "blog" and titles(press(port, session, view, "Unstar Project", "blog"))[0] == "shop"
        assert titles(port.search(session, "МАГАЗИН")) == ["shop"]
        # A workspace token has no user behind it.
        site.answers["userProjects"] = "Not Authorized"
        site.answers["tokenProjects"] = {"projects": edges({**project("p3", "alone", 1), "workspace": {"id": "w1", "name": "Команда"}})}
        assert titles(port.open("railway-projects", preferences=RAIL)[1]) == ["alone"]
    # A project token goes into a header of its own and sees one project in one environment.
    token = {"projectToken": {"project": {**project("p1", "shop", 1), "workspace": None}, "environment": {"id": "e1", "name": "production"}}}
    site = railway(projectToken=token)
    site.header = ("project-access-token", "rail-secret")
    with drive(data, "railway", site, ["rail-secret"]) as port:
        _, view = services(port, site, tokenType="project")
        assert titles(view) == ["api", "redis"] and all("authorization" not in c[3] for c in site.calls)


def test_railway_services(data):
    site = railway("BUILDING")
    with drive(data, "railway", site, ["rail-secret"]) as port:
        session, view = services(port, site)
        assert titles(view) == ["api", "redis"] and extras(view, "api")[:2] == ["2 replicas", "Active"] and "Building" in extras(view, "redis")
        # While something is being built, the list follows by itself. One lost update does not matter.
        site.down = (503, "down")
        assert port.refresh(session)["mode"] == "unchanged"
        site.down = None
        assert "Building" in extras(port.refresh(session), "redis")
        site.answers["environmentInstances"] = railway().answers["environmentInstances"]
        view = port.refresh(session)
        assert "Active" in extras(view, "redis") and port.refresh(session)["mode"] == "unchanged"

        changes = [("Redeploy", "Redeploy api?", "deploymentRedeploy", {"id": "d1"}, "Redeployed api"), ("Restart", "Restart api?", "deploymentRestart", {"id": "d1"}, "Restarted api"),
                   ("Deploy Latest Commit", "Deploy api?", "serviceInstanceDeploy", {"environmentId": "e1", "serviceId": "s1"}, "Started a deploy of api"),
                   ("Remove Deployment", "Remove deployment of api?", "deploymentRemove", {"id": "d1"}, "Removed deployment of api")]
        for button, title, mutation, variables, said in changes:
            port.say["response"] = 0
            press(port, session, view, button, "api")
            assert asked(port)[-1]["title"] == title and "api in production" in asked(port)[-1]["message"] and not site.named(mutation)
            port.say["response"] = 1
            view = press(port, session, view, button, "api")
            assert said in notice(view) and site.named(mutation) == [variables]
        assert port.refresh(session)["mode"] == "view", "the new deployment appears a little later"
        site.answers["deploymentRestart"] = "Deployment is gone"
        view = port.search(session, "")
        press(port, session, view, "Restart", "api", error="Railway said: Deployment is gone")
        assert len(site.named("deploymentRestart")) == 2
        view = redrawn(port, session, view)
        press(port, session, view, "Open Service URL", "api")
        assert opened(port)[-1] == "https://api.up.railway.app/"
        press(port, session, view, "Copy “railway ssh” Command", "api")
        assert copied(port) == "railway ssh --project p1 --environment e1 --service s1"
        view = choose(port, session, view, "e2")
        assert titles(view) == ["worker"] and extras(view, "worker") == ["Not Deployed"] and not {"Redeploy", "Restart", "View Logs", "Remove Deployment"} & set(offers(view, "worker"))


def test_railway_deployments_and_logs(data):
    def log(message, severity="info", **attributes):
        return {"timestamp": time(), "message": message, "severity": severity, "attributes": [{"key": k, "value": json.dumps(v)} for k, v in attributes.items()]}
    lines_ = [log("\x1b[32mСтарт 😀\x1b[0m"), log("   "), log("boom ``` " + "я" * 20000, "error", place="x")]
    request = {"timestamp": time(), "requestId": "r1", "method": "GET", "path": "/мир", "host": "api.up.railway.app", "httpStatus": 503, "totalDuration": 12, "upstreamRqDuration": 5, "upstreamErrors": '[{"error": "refused"}]'}
    state = {"deployment": {"status": "SUCCESS"}}
    site = railway(deployments={"deployments": edges(deployed("d0", "FAILED", 9, reason="deploy"), deployed("d1", "SUCCESS", 1, commitMessage="Исправить 😀", commitHash="0123456789", branch="main"))},
                   deploymentLogs={**state, "logs": lines_}, buildLogs={**state, "logs": [log("npm ci")]}, httpLogs={**state, "logs": [request]})
    with drive(data, "railway", site, ["rail-secret"]) as port:
        session, view = services(port, site)
        view = press(port, session, view, "View Deployments", "api")
        assert titles(view) == ["Исправить 😀", "Deploy"] and item(view, "Исправить 😀")["subtitle"] == "main · 0123456" and extras(view, "Deploy")[0] == "Failed"
        press(port, session, view, "Copy Commit Hash", "Исправить 😀")
        assert copied(port) == "0123456789" and "Restart" not in offers(view, "Deploy")
        view = press(port, session, view, "View Logs", "Исправить 😀")
        assert site.named("deploymentLogs")[-1]["deploymentId"] == "d1" and len(titles(view)) == 2 and titles(view)[1] == "Старт 😀"
        press(port, session, view, "Copy Message", "Старт 😀")
        assert copied(port) == "Старт 😀"
        view = press(port, session, view, "Show Details", "Старт 😀")
        error = titles(view)[0]
        assert tags(view, error) == {"Level": ["error"]} and facts(view, error)["place"] == "x" and panel(view, error).startswith("````\nboom")
        view = press(port, session, view, "Copy All Logs", "Старт 😀")
        assert "Старт 😀\n" in copied(port) and "\x1b" not in copied(port)
        view = choose(port, session, view, "build")
        assert titles(view) == ["npm ci"] and "@snapshot:snap" in site.named("buildLogs")[-1]["filter"]
        view = choose(port, session, view, "http")
        assert titles(view) == ["GET /мир"] and tags(view, "GET /мир") == {"Status": ["503"]} and facts(view, "GET /мир")["Upstream Errors"] == "refused"
        press(port, session, view, "Copy Request ID", "GET /мир")
        assert copied(port) == "r1" and port.refresh(session)["mode"] == "unchanged"
        site.answers["httpLogs"] = {"deployment": {"status": "BUILDING"}, "logs": []}
        view = press(port, session, view, "Refresh", "GET /мир")
        assert "Waiting for Logs" in says(view) and port.refresh(session)["mode"] == "view"
        # Going back leads to the deployments and then to the services.
        assert titles(back(port, session, back(port, session, port.search(session, "")))) == ["api", "redis"]


def test_railway_variables(data):
    stored = {"API_KEY": "top value", "LINK": "${{redis.URL}}"}

    def variables(_):
        return {"userVariables": {**stored, "SEAL": None}, "deploymentVariables": {**stored, "LINK": "redis://x", "RAILWAY_NAME": "api"},
                "environment": {"variables": edges({"name": "SEAL", "serviceId": "s1", "isSealed": True})}}
    site = railway(serviceVariables=variables, variableCollectionUpsert=lambda v: stored.update(v["input"]["variables"]) or {"variableCollectionUpsert": True},
                   variableDelete=lambda v: {"variableDelete": bool(stored.pop(v["input"]["name"]))})
    place = {"projectId": "p1", "environmentId": "e1", "serviceId": "s1"}
    with drive(data, "railway", site, ["rail-secret"]) as port:
        session, view = services(port, site)
        view = press(port, session, view, "View Variables", "api")
        assert titles(view) == ["API_KEY", "LINK", "SEAL", "RAILWAY_NAME"] and sections(view) == ["Service Variables", "Railway Provided"]
        assert "top value" not in json.dumps(view) and extras(view, "SEAL") == ["Sealed"] and extras(view, "LINK") == ["Reference"]
        assert not {"Copy Value", "Edit Variable"} & set(offers(view, "SEAL")) and "Delete Variable" not in offers(view, "RAILWAY_NAME")
        view = press(port, session, view, "Copy as KEY=VALUE", "API_KEY")
        assert "Copied API_KEY" in notice(view) and copied(port) == 'API_KEY="top value"' and "top value" not in json.dumps(view)
        view = press(port, session, view, "Copy Reference", "LINK")
        assert copied(port) == "${{redis.URL}}"
        view = press(port, session, view, "Show Values", "LINK")
        assert item(view, "API_KEY")["subtitle"] == "top value"
        view = press(port, session, view, "Copy All as Env File", "LINK")
        assert copied(port).splitlines()[2].startswith("# SEAL is sealed")

        form = press(port, session, view, "Edit Variable", "API_KEY")
        assert fields(form)["value"]["defaultValue"] == "top value"
        port.say["response"] = 0
        press(port, session, form, "Save Variable", value=" новое 😀 ", redeploy=True)
        assert asked(port)[-1]["title"] == "Save API_KEY?" and "overwritten and the service will be redeployed" in asked(port)[-1]["message"] and "api in production" in asked(port)[-1]["message"] and not site.named("variableCollectionUpsert")
        port.say["response"] = 1
        view = press(port, session, form, "Save Variable", value=" новое 😀 ", redeploy=True)
        assert "Saved API_KEY" in notice(view) and site.named("variableCollectionUpsert") == [{"input": {**place, "variables": {"API_KEY": " новое 😀 "}, "skipDeploys": False}}]

        form = press(port, session, view, "Add Variable", "LINK")
        questions = len(asked(port))
        press(port, session, form, "Add Variable", name="LINK", value="1", redeploy=False, error="already exists")
        form = redrawn(port, session, form)
        assert "already exists" in fields(form)["name"]["error"]
        view = press(port, session, form, "Add Variable", name="NEW", value="1", redeploy=False)
        assert "NEW" in titles(view) and len(asked(port)) == questions and site.named("variableCollectionUpsert")[-1]["input"]["skipDeploys"] is True
        port.say["response"] = 0
        press(port, session, view, "Delete Variable", "NEW")
        assert asked(port)[-1]["title"] == "Delete NEW?" and not site.named("variableDelete")
        port.say["response"] = 1
        view = press(port, session, view, "Delete Variable", "NEW")
        assert "Deleted NEW" in notice(view) and "NEW" not in titles(view) and site.named("variableDelete") == [{"input": {**place, "name": "NEW"}}]


def test_railway_domains_and_metrics(data):
    own = {"id": "c1", "domain": "shop.example", "targetPort": 8080, "status": {"verified": False, "certificateStatus": "CERTIFICATE_STATUS_TYPE_ISSUE_FAILED", "certificateErrorMessage": "Нет записи", "certificateRetryable": True,
           "dnsRecords": [{"hostlabel": "", "recordType": "DNS_RECORD_TYPE_CNAME", "requiredValue": "x.up.railway.app", "status": "DNS_RECORD_STATUS_REQUIRES_UPDATE"}]}}
    known = {"serviceDomains": [], "customDomains": [own]}
    made = {"id": "g1", "domain": "new.up.railway.app", "targetPort": None}
    metrics = {"metrics": [{"measurement": "CPU_USAGE", "values": [{"ts": 1, "value": 0.5}, {"ts": 2, "value": 1}]}, {"measurement": "CPU_LIMIT", "values": [{"ts": 2, "value": 2}]}, {"measurement": "DISK_USAGE_GB", "values": [{"ts": 1, "value": 0}]}]}
    site = railway(domains=lambda _: {"domains": known}, serviceDomainCreate=lambda _: known["serviceDomains"].append(made) or {"serviceDomainCreate": made}, customDomainIssueCertificate={"customDomainIssueCertificate": True}, metrics=metrics)
    with drive(data, "railway", site, ["rail-secret"]) as port:
        session, view = services(port, site)
        view = press(port, session, view, "View Domains", "api")
        assert titles(view) == ["shop.example"] and extras(view, "shop.example") == [":8080", "DNS Update Required"]
        page = press(port, session, view, "Show DNS Records", "shop.example")
        assert "| `CNAME` | `@` | `x.up.railway.app` |" in says(page) and "Нет записи" in says(page) and facts(page)["Verified"] == "No"
        press(port, session, page, "Copy CNAME Value for @")
        assert copied(port) == "x.up.railway.app"
        view = press(port, session, back(port, session, page), "Retry Certificate", "shop.example")
        assert "Certificate Retry Requested" in notice(view) and site.named("customDomainIssueCertificate") == [{"id": "c1"}]
        port.say["response"] = 0
        press(port, session, view, "Generate Railway Domain", "shop.example")
        assert asked(port)[-1]["title"] == "Generate a domain for api?" and not site.named("serviceDomainCreate")
        port.say["response"] = 1
        view = press(port, session, view, "Generate Railway Domain", "shop.example")
        assert "Generated Domain: new.up.railway.app" in notice(view) and titles(view)[0] == "new.up.railway.app" and "Generate Railway Domain" not in offers(view, "shop.example")

        view = press(port, session, back(port, session, view), "View Metrics", "api")
        assert titles(view) == ["CPU"] and extras(view, "CPU") == ["1.0 vCPU"] and tags(view, "CPU") == {"Utilization": ["50%"]} and facts(view, "CPU")["Average"] == "0.75 vCPU" and "![Chart](data:image/svg+xml" in panel(view, "CPU")
        choose(port, session, view, "7d")
        assert site.named("metrics")[-1]["sampleRateSeconds"] == 3600
        site.answers["metrics"] = {"metrics": []}
        session, view = services(port, site)
        assert "No Metrics" in says(press(port, session, view, "View Metrics", "redis"))


def test_railway_usage(data):
    customer = {"currentUsage": 5, "billingPeriod": {"start": "2026-06-01T12:00:00Z", "end": "2026-06-30T12:00:00Z"}, "usageLimit": {"softLimit": 8, "hardLimit": 10, "isOverLimit": False}}
    site = railway(workspaces={"me": {"workspaces": [{"id": "w1", "name": "Команда"}]}, "externalWorkspaces": [{"id": "w2", "name": "Guests"}]},
                   workspaceUsageContext=lambda v: {"workspace": {"id": v["workspaceId"], "name": "x", "customer": customer if v["workspaceId"] == "w1" else {"currentUsage": 0}}},
                   workspaceUsage=lambda v: {"usage": [{"measurement": "CPU_USAGE", "value": 4320, "tags": {"projectId": "p1"}}] if v["workspaceId"] == "w1" else [], "projects": edges({"id": "p1", "name": "shop", "deletedAt": None})},
                   workspaceEstimatedUsage={"estimatedUsage": [{"measurement": "CPU_USAGE", "estimatedValue": 8640}]})
    with drive(data, "railway", site, ["rail-secret"]) as port:
        setup(port, "railway-usage", "Usage Needs an Account or Workspace Token", preferences={**RAIL, "tokenType": "project"})
        session, view = fails_then_recovers(port, site, "railway-usage", preferences=RAIL)
        assert titles(view) == ["Current Usage", "Estimated Bill", "Usage Limit", "CPU", "shop"] and sections(view) == ["Current Billing Period: Jun 1 – Jun 30", "Cost Breakdown", "Projects"]
        assert [extras(view, row)[-1] for row in titles(view)] == ["$5.00", "$7.00", "50% used", "$2.00", "$2.00"] and item(view, "Usage Limit")["subtitle"] == "Soft $8.00 · Hard $10.00"
        press(port, session, view, "Copy Amount", "Current Usage")
        assert copied(port) == "$5.00"
        press(port, session, view, "Open Usage in Railway", "CPU")
        assert opened(port)[-1] == "https://railway.com/workspace/usage?workspaceId=w1"
        page = press(port, session, view, "Show Services", "shop")
        assert titles(page) == ["api", "redis"]
        # The bill is there without the estimate.
        site.answers["workspaceEstimatedUsage"] = "Not available"
        view = choose(port, session, back(port, session, page), "w2")
        assert titles(view) == ["Current Usage"] and extras(view, "Current Usage") == ["$0.00"]


def test_railway_templates(data):
    def template(key, name, **rest):
        return {"id": key, "code": f"{key}/я", "name": name, "description": "Готовый *набор*", "image": None, "deploymentCount": 25400, "healthScore": 95, "creatorName": "Анна", "isVerified": key == "t1", **rest}

    def search(variables):
        found = [t for t in [template("t1", "Ghost 😀"), template("t2", "Postgres"), template("t3", "Redis")] if variables["query"].lower() in t["name"].lower()]
        start = int(variables["after"] or 0)
        return {"templateSearch": {**edges(*found[start:start + 2]), "pageInfo": {"hasNextPage": start + 2 < len(found), "endCursor": str(start + 2)}}}
    site = railway(templateSearch=search, templateDetail=lambda v: {"template": {"readme": f"# Readme of {v['code']}"}}, workspaces={"me": {"workspaces": [{"id": "w1", "name": "Команда"}]}, "externalWorkspaces": []},
                   workspaceTemplates={"workspaceTemplates": {**edges({**template("t9", "Свой"), "status": "HIDDEN", "category": "Боты", "readme": ""}), "pageInfo": {"hasNextPage": False}}})
    with drive(data, "railway", site, ["rail-secret"]) as port:
        # The public templates need no token, and none is sent.
        session, view = fails_then_recovers(port, site, "railway-templates")
        assert titles(view) == ["Ghost 😀", "Postgres"] and extras(view, "Ghost 😀") == ["Verified", "95", "25k deploys"] and all("authorization" not in c[3] for c in site.calls)
        assert titles(more(port, session)) == ["Ghost 😀", "Postgres", "Redis"]
        view = port.search(session, "red")
        assert titles(view) == ["Redis"] and sections(view) == ["Results"]
        press(port, session, view, "Deploy on Railway", "Redis")
        assert unquote(opened(port)[-1]) == "https://railway.com/new/template/t3/я"
        view = press(port, session, view, "Show Details", "Redis")
        assert "Готовый *набор*" in panel(view, "Redis") and facts(view, "Redis")["Deployments"] == "25,400"
        page = press(port, session, view, "Show Readme", "Redis")
        assert says(page) == "# Readme of t3/я"
        press(port, session, page, "Copy Deploy URL")
        assert unquote(copied(port)) == "https://railway.com/new/template/t3/я"
        assert titles(back(port, session, page)) == ["Redis"]
        assert "No Templates Found" in says(port.search(session, "нет" * 500))
        session, view = port.open("railway-templates", preferences=RAIL)
        assert titles(choose(port, session, view, "verified")) == ["Ghost 😀"]
        session, view = port.open("railway-templates", preferences=RAIL)
        view = choose(port, session, view, "workspace:w1")
        assert titles(view) == ["Свой"] and extras(view, "Свой") == ["Hidden"] and item(view, "Свой")["subtitle"] == "Боты"
        assert "Свой" in says(press(port, session, view, "Show Readme", "Свой")), "without a readme, its description is shown"


def test_railway_last_deploy(data):
    known = {"p1": ("shop", "api", deployed("d1", "SUCCESS", 1)), "p2": ("blog", "web", deployed("d2", "FAILED", 2))}

    def recent(variables):
        out = {}
        for alias, key in variables.items():
            name, service, deployment = known[key]
            instance = {"id": "e1", "name": "production", "canAccess": True, "serviceInstances": edges({"serviceId": f"s-{service}", "serviceName": service, "latestDeployment": deployment})}
            out[alias] = {"id": key, "name": name, "environments": edges(instance)}
        return out
    site, saved = railway(recentDeployments=recent), data / "token.protected"
    with drive(data, "railway", site, ["rail-secret"], TRAY) as port:
        port.open("railway-last-deploy")
        click(port, "Add Railway API Token")
        assert port.calls[-1][0] == "host.settings.open" and not site.calls
        _, reply = port.open("railway-last-deploy", preferences=RAIL)
        menu = trays(port)[-1]
        assert reply["message"].startswith("Last Deploy is now in the ") and menu["title"] == "✓ api" and menu["tooltip"].startswith("Last deploy: api · Active") and saved.is_file()
        assert any(i.get("commandName") == "railway-projects" for i in menu["items"])
        click(port, "✗ web · Failed · blog · production")
        assert opened(port)[-1] == "https://railway.com/project/p2/service/s-web?environmentId=e1&id=d2"
        # A star changes what the item shows.
        session, view = port.open("railway-projects", preferences=RAIL)
        drawn = len(trays(port))
        press(port, session, view, "Star Project", "blog")
        pump(port, drawn + 1)
        assert trays(port)[-1]["title"] == "✗ web" and site.named("recentDeployments")[-1] == {"p0": "p2"}
        port.open("railway-last-deploy", preferences={**RAIL, "showServiceName": False})
        assert trays(port)[-1]["title"] == "✗"
    site.down = (503, "down")
    with drive(data, "railway", site, ["rail-secret"], TRAY) as port:
        port.request("background.activate", key="railway-last-deploy", data={})
        pump(port, 1)
        assert "HTTP 503" in trays(port)[-1]["tooltip"]
        site.down = None
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "✗", "the settings and the token are kept"
        click(port, "Remove This Item")
        assert ("host.background.release", {"key": "railway-last-deploy"}) in port.calls and ("host.tray.remove", {"resourceId": "railway-last-deploy"}) in port.calls and not saved.exists()


if __name__ == "__main__":
    run(globals())
