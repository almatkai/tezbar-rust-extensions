"""Protocol tests for the other-02 lane. Run through tools/verify.py.

Every request goes to a local server, every file is in a temporary folder, and every link, copy,
paste and question goes to this file. Nothing here can reach an account, a browser or the clipboard.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import re
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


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
        self.calls.append((key, query, json.loads(body) if body else None, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(*self.calls[-1][1:])
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.clipboard.pasteText": True,
            "host.navigation.popToRoot": True, "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
        port.say, replies, inner, current = say, [], port.request, {}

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


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, kind="List.Item", **values):
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def offers(view, row):
    """The titles of the actions of a row."""
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in item(view, row)["actionIds"]]


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def within(view, row):
    root = view["root"]
    return next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == row) if row else root


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(within(view, row)) if n["type"].endswith("Metadata.Label")}


def tags(view, row=None):
    return {n["props"]["title"]: [c["props"]["text"] for c in n["children"]] for n in nodes(within(view, row)) if n["type"].endswith("Metadata.TagList")}


def panel(view, row):
    """The text beside the list row called `row`."""
    return next(n["props"]["markdown"] for n in nodes(within(view, row)) if n["type"] == "List.Item.Detail").replace("\\", "")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    kind = "Grid.EmptyView" if root["type"] == "Grid" else "List.EmptyView"
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, kind))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def described(view, title):
    return next(n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description" and n["props"]["title"] == title)


def options(view):
    return {n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "Form.Dropdown.Item"}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def params_of(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return params_of(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] if "target" in params else params["url"] for params in params_of(port, "host.shell.open")]


def copied(port):
    return params_of(port, "host.clipboard.write")[-1]["text"]


def pasted(port):
    return [params["text"] for params in params_of(port, "host.clipboard.pasteText")]


def left(port):
    """How often a command returned to the start of the app."""
    return len(params_of(port, "host.navigation.popToRoot"))


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    menu = next(n["props"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown")
    known = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown.Item"]
    assert value in known, (value, known)
    return port.act(session, menu["actionId"], value=value)


def change(port, session, view, field, value):
    """Changes a form field that answers at once."""
    return port.act(session, fields(view)[field]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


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


# --- Must -------------------------------------------------------------------------------------

def must_site():
    products = {1: {"id": 1, "title": "Сериал 🎬", "items_count": 8, "poster_file_path": "/one.jpg", "trailer_url": "https://video.example/1"},
                2: {"id": 2, "title": "A Film", "items_count": None, "poster_file_path": None, "trailer_url": None}}
    return Site({
        "GET mustapp.com/api/users/uri/anna": {"id": 7, "is_private": False, "lists": {"want": [1, 2]}},
        "GET mustapp.com/api/users/uri/hidden": {"id": 8, "is_private": True, "lists": {}},
        "GET mustapp.com/api/users/uri/empty": {"id": 9, "is_private": False, "lists": {"want": []}},
        "POST mustapp.com/api/users/id/7/products": lambda query, body, _: [{"product": products[n]} for n in body["ids"]],
    })


def test_must_list(data):
    site = must_site()
    with drive(data, "must", site) as port:
        session, view = fails_then_recovers(port, site, "index", preferences={"username": "@anna"})
        assert titles(view) == ["Сериал 🎬", "A Film"] and titles(view, "List.Section") == ["Series", "Movies"]
        assert extras(item(view, "Сериал 🎬")) == ["8 episodes"] and extras(item(view, "A Film")) == []
        assert site.sent("products")[-1][1] == {"embed": "product"}
        press(port, session, view, "Open on Must", "A Film")
        press(port, session, view, "Open Trailer", "Сериал 🎬")
        assert opened(port) == ["https://mustapp.com/p/2", "https://video.example/1"]
        assert "Open Trailer" not in offers(view, "A Film")
        press(port, session, view, "Copy Must URL", "A Film")
        assert copied(port) == "https://mustapp.com/p/2"
        view = press(port, session, view, "Toggle Poster", "A Film")
        assert "/w342/one.jpg" in panel(view, "Сериал 🎬") and "no poster" in panel(view, "A Film")
        view = choose(port, session, view, "movies")
        assert titles(view) == ["A Film"]
        view = choose(port, session, view, "")
        assert titles(port.search(session, "сериал")) == ["Сериал 🎬"]
        assert "No Match" in says(port.search(session, "zzz"))
        # The poster stays switched on.
        assert port.open("index", preferences={"username": "anna"})[1]["root"]["props"]["isShowingDetail"] is True


def test_must_settings(data):
    with drive(data, "must", must_site()) as port:
        for username, words in [("", "Username Missing"), ("nobody", "User Not Found"), ("hidden", "Private Profile")]:
            session, view = port.open("index", preferences={"username": username})
            assert words in says(view), says(view)
            press(port, session, view, "Open Settings")
        assert len(params_of(port, "host.settings.open")) == 3
        assert "Nothing to Watch" in says(port.open("index", preferences={"username": "empty"})[1])


# --- Checksum ---------------------------------------------------------------------------------

def test_checksum_verify(data):
    file = data / "файл 👋.bin"
    file.write_bytes(b"abc" * 1000)
    good = hashlib.sha256(file.read_bytes()).hexdigest()
    with drive(data / "own", "checksum") as port:
        session, view = port.open("checksum")
        assert fields(view)["dropdown"]["defaultValue"] == "sha256" and {"md5", "sha3-512", "blake2b512", "ripemd160"} <= options(view)
        view = press(port, session, view, "Verify Checksum", textfield=f" {good.upper()} ", file=[str(file)], dropdown="sha256")
        assert "Checksums Match" in notice(view) and "verified" in described(view, "Result")
        view = press(port, session, view, "Verify Checksum", textfield="0" * 64, file=[str(file)], dropdown="sha256")
        assert "Do Not Match" in notice(view) and good in described(view, "Result") and view["effects"][0]["style"] == "failure"
        for values, words in [({"textfield": "", "file": [str(file)]}, "No Checksum"), ({"textfield": "x", "file": []}, "No File"),
                              ({"textfield": "x", "file": [str(data / "gone")]}, "does not exist"), ({"textfield": "x", "file": [str(data)]}, "Could Not Read")]:
            view = press(port, session, view, "Verify Checksum", dropdown="md5", **values)
            assert words in notice(view), notice(view)
            assert "Result" not in json.dumps(view["root"])
        assert not params_of(port, "host.clipboard.write")


def test_checksum_hashes(data):
    file = data / "a.txt"
    file.write_bytes(b"abc")
    with drive(data / "own", "checksum") as port:
        session, view = port.open("hashfile")
        reply = press(port, session, view, "Calculate Hash", file=[str(file)], dropdown="md5")
        assert copied(port) == hashlib.md5(b"abc").hexdigest() and left(port) == 1 and "MD5 Hash Copied" in json.dumps(reply)
        session, view = port.open("hashtext", preferences={"popRootAfterSubmit": False})
        text = "Привет\n👋"
        view = press(port, session, view, "Calculate Hash", textfield=text, dropdown="sha3-256")
        assert copied(port) == hashlib.sha3_256(text.encode()).hexdigest() and left(port) == 1
        assert titles(view) == ["Original Text", "SHA3-256", "MD5", "SHA1", "SHA256", "SHA512"]
        press(port, session, view, "Copy Hash", "SHA512")
        assert copied(port) == hashlib.sha512(text.encode()).hexdigest()
        view = back(port, session, view)
        view = press(port, session, view, "Calculate Hash", textfield="  ", dropdown="md5")
        assert "Enter some text" in notice(view)


def test_checksum_menu(data):
    effects = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True}, "host.background.release": {"retained": False}}
    with drive(data, "checksum", effects=effects) as port:
        _, reply = port.open("menubar")
        assert reply["mode"] == "no-view"
        menu = params_of(port, "host.tray.set")[-1]
        assert [i["commandName"] for i in menu["items"] if "commandName" in i] == ["checksum", "hashfile", "hashtext"]
        port.request("background.event", resourceId=menu["resourceId"], actionId="remove")
        assert params_of(port, "host.background.release") and params_of(port, "host.tray.remove") == [{"resourceId": menu["resourceId"]}]
    with drive(data, "checksum", effects=effects) as port:
        port.request("background.activate", key="menubar", data={})
        assert len(params_of(port, "host.tray.set")) == 1
    refused = {**effects, "host.background.retain": {"retained": False}}
    with drive(data, "checksum", effects=refused) as port:
        port.open("menubar", error="could not keep the item")
        assert params_of(port, "host.tray.remove")


# --- Kaalam -----------------------------------------------------------------------------------

def test_kaalam(data):
    with drive(data, "kaalam") as port:
        session, view = port.open("index")
        rows = items(view)
        assert titles(view, "List.Section") == ["12-hour formats", "24-hour formats", "ISO 8601", "Unix timestamp"] and len(rows) == 25
        iso = next(r for r in rows if r["subtitle"] == "YYYY-MM-DDTHH:mm:ssZ")["title"]
        assert abs(datetime.fromisoformat(iso) - datetime.now(timezone.utc)) < timedelta(minutes=2), iso
        assert re.fullmatch(r"\d{8}T\d{6}Z", next(r for r in rows if r["subtitle"] == "YYYYMMDDTHHmmss[Z]")["title"])
        press(port, session, view, "Copy to Clipboard", iso)
        assert copied(port) == iso
        port.open("now")
        port.open("now", preferences={"nowTimeFormat": "[Год] YYYY"})
        assert re.fullmatch(r"\d{4}-\d\d-\d\d", pasted(port)[0]) and re.fullmatch(r"Год \d{4}", pasted(port)[1])


# --- Squeeze ----------------------------------------------------------------------------------

def test_squeeze_commands(data):
    clip = {"text": "  Hey   you over the-\nre.\n\n  Привет 👋  "}
    with drive(data, "squeeze", effects={"host.clipboard.read": lambda _: clip["text"], "host.window.visibility": True}) as port:
        for command, expected in [("natural-speech", "Hey you over there. Привет 👋"), ("brute-squeeze", "Heyyouoverthe-re.Привет👋"),
                                  ("trim-leading-whitespace", "Hey   you over the-\nre.\n\nПривет 👋  "),
                                  ("trim-trailing-whitespace", "  Hey   you over the-\nre.\n\n  Привет 👋"),
                                  ("trim-both-whitespace", "Hey   you over the-\nre.\n\nПривет 👋"),
                                  ("remove-line-breaks", "Hey you over the- re.\n\n Привет 👋")]:
            port.open(command)
            assert copied(port) == expected, (command, copied(port))
        port.open("natural-speech", preferences={"autoPaste": True, "preserveParagraphs": True})
        assert pasted(port) == ["Hey you over there.\n\n Привет 👋"] and len(params_of(port, "host.clipboard.write")) == 6
        for empty in ["", " \n "]:
            clip["text"] = empty
            port.open("brute-squeeze", error="no text" if not empty else "Nothing is left")
        assert len(params_of(port, "host.clipboard.write")) == 6


def test_squeeze_form(data):
    with drive(data, "squeeze", effects={"host.window.visibility": True}) as port:
        session, view = port.open("advanced-squeeze")
        view = change(port, session, view, "input", " a  b \nc")
        view = change(port, session, view, "rmLineBreaks", "natSpeech")
        view = change(port, session, view, "innerWhitespace", "natSpeech")
        view = change(port, session, view, "outerWhitespace", "trimBoth")
        assert described(view, "Preview") == "a b c"
        # What was typed after the last answer counts too.
        view = press(port, session, view, "Copy Output", input="x  y", rmLineBreaks="natSpeech", keepDouble=False, innerWhitespace="natSpeech", outerWhitespace="trimBoth")
        assert copied(port) == "x y" and not pasted(port)
        view = press(port, session, view, "Insert Output")
        assert pasted(port) == ["x y"] and len(params_of(port, "host.clipboard.write")) == 1
        view = press(port, session, view, "Copy, Paste & Close")
        assert len(pasted(port)) == 2 and params_of(port, "host.window.visibility") == [{"visible": False}]
        view = press(port, session, view, "Copy Output", input="")
        assert "Nothing to Use" in notice(view)
        # The options are kept, the text is not.
        _, view = port.open("advanced-squeeze")
        assert fields(view)["outerWhitespace"]["defaultValue"] == "trimBoth" and fields(view)["input"]["defaultValue"] == ""


# --- CPF/CNPJ ---------------------------------------------------------------------------------

def valid(number, highest, count):
    digits = [int(c) for c in number if c.isdigit()]
    for end in range(count - 2, count):
        weights = [2 + n % (highest - 1) for n in range(end)]
        rest = sum(d * w for d, w in zip(reversed(digits[:end]), weights)) % 11
        assert digits[end] == (0 if rest < 2 else 11 - rest), number


def test_tax_numbers(data):
    with drive(data, "cpf-cnpj-generator") as port:
        port.open("cpf")
        first = copied(port)
        assert re.fullmatch(r"\d{3}\.\d{3}\.\d{3}-\d\d", first) and not pasted(port)
        valid(first, 11, 11)
        port.open("cnpj", preferences={"pasteToApplication": True})
        assert re.fullmatch(r"\d\d\.\d{3}\.\d{3}/0001-\d\d", copied(port)) and pasted(port) == [copied(port)]
        valid(copied(port), 9, 14)
        port.open("cpf")
        assert copied(port) != first


# --- OpenStreetMap ----------------------------------------------------------------------------

def test_maps(data):
    home = {"homeAddress": "Улица 1, Алматы"}
    selection = {"text": "Café #1"}
    effects = {"host.window.visibility": True, "host.selection.read": lambda _: selection["text"], "host.clipboard.read": "from the clipboard"}
    with drive(data, "openstreetmap-search", effects=effects) as port:
        _, reply = port.open("search", preferences=home, arguments={"query": "a & b"})
        assert opened(port) == ["https://www.openstreetmap.org/?query=a%20%26%20b"] and reply["mode"] == "no-view"
        port.open("search", preferences=home, arguments={"query": " "}, error="Enter a place")
        session, view = port.open("travel-home", preferences=home)
        form = fields(view)
        assert (form["destination"]["defaultValue"], form["originAddress"]["defaultValue"]) == (home["homeAddress"], "Café #1")
        assert form["travelmode"]["defaultValue"] in options(view)
        assert params_of(port, "host.window.visibility")[-1] == {"visible": True}
        press(port, session, view, "Open in Browser", destination=home["homeAddress"], originAddress="Café #1", travelmode="graphhopper_foot")
        assert opened(port)[-1].startswith("https://www.openstreetmap.org/directions?from=Caf%C3%A9%20%231&to=%D0%A3") and opened(port)[-1].endswith("&engine=graphhopper_foot")
        assert left(port) == 1
        selection["text"] = RuntimeError("nothing selected")
        session, view = port.open("travel-to", preferences={**home, "preferredMode": "fossgis_osrm_bike"})
        assert fields(view)["destination"]["defaultValue"] == "from the clipboard" and fields(view)["travelmode"]["defaultValue"] == "fossgis_osrm_bike"
        view = change(port, session, view, "origin", "custom")
        assert "originAddress" in fields(view)
        view = press(port, session, view, "Copy Link", destination="B", origin="custom", originAddress="", travelmode="fossgis_osrm_bike")
        assert "Address Missing" in notice(view) and left(port) == 1
        press(port, session, view, "Copy Link", destination="B", origin="custom", originAddress="A", travelmode="fossgis_osrm_bike")
        assert copied(port) == "https://www.openstreetmap.org/directions?from=A&to=B&engine=fossgis_osrm_bike"
        session, view = port.open("travel-to")
        assert "Home Address Missing" in says(view)
        press(port, session, view, "Open Settings")


# --- GitLab -----------------------------------------------------------------------------------

def docs_page(key):
    cloud = base64.b64encode(b"eu.cloud.example$abc-1$kibana").decode()
    return f'<script>const ELASTIC_CLOUD_ID="docs:{cloud}",ELASTIC_KEY="{key}",ELASTIC_INDEX="docs-v3"</script>'


PAGE = ('<html><nav>menu</nav><main><h1>Runner</h1><p>Install <b>it</b> &amp; go. <a href="../next/">Next</a></p>'
        '<pre><code>run --now</code></pre><script>evil()</script></main></html>')


def gitlab_site():
    live = {"key": "k1"}

    def handbook(query, body, headers):
        assert headers["x-algolia-application-id"] and headers["x-algolia-api-key"]
        if body["query"] == "nothing":
            return {"hits": []}
        return {"hits": [{"objectID": "1", "url": "https://handbook.gitlab.com/values/#a", "hierarchy": {"lvl0": "Handbook", "lvl1": "Values", "lvl2": f"For {body['query']}"},
                          "_snippetResult": {"content": {"value": "we <em>care</em>"}}}]}

    def docs(query, body, headers):
        if headers["authorization"] != f"ApiKey {live['key']}":
            return 401, {"error": {"reason": "no"}}
        return {"hits": {"hits": [{"_source": {"title": "Runner 👋", "url_path": "/runner/", "gitlab_docs_breadcrumbs": "CI"}, "highlight": {"content": [json.dumps(body["query"])[:20]]}}]}}

    site = Site({
        "POST 3iimma8idy-dsn.algolia.net/1/indexes/handbook-gitlab/query": handbook,
        "GET docs.gitlab.com/search/": lambda *_: (200, docs_page(live["key"])),
        "POST abc-1.eu.cloud.example/docs-v3/_search": docs,
        "GET docs.gitlab.com/runner/": (200, PAGE),
        "GET gitlab.com/gitlab-org/gitlab-services/design.gitlab.com/-/raw/main/nav.json": [
            {"title": "Product", "items": [{"title": "Parts", "path": "parts", "items": [{"title": "Button", "path": "button"}, {"title": "Tabs", "path": "tabs"}]}]}],
        "GET unpkg.com/@gitlab/svgs/dist/icons.svg": (200, "<svg>" + "".join(
            f'<symbol viewBox="0 0 16 16" id="icon-{n:03}"><path d="M{n}"/></symbol>' for n in range(120)) + '<symbol viewBox="0 0 24 24" id="tanuki-lg"><g/></symbol></svg>'),
    })
    site.live = live
    return site


def test_gitlab_handbook(data):
    site = gitlab_site()
    with drive(data, "gitlab-docs", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        view = port.search(session, "кофе")
        row = item(view, "For кофе")
        assert row["subtitle"] == "we care" and extras(row) == ["Handbook"]
        press(port, session, view, "Copy URL", "For кофе")
        assert copied(port) == "https://handbook.gitlab.com/values/#a"
        press(port, session, view, "Open in Browser", "For кофе")
        assert opened(port) == ["https://handbook.gitlab.com/values/#a"]
        view = port.search(session, "nothing")
        assert "No Results" in says(view) and view["root"]["props"]["__hasServerSearch"] is True
        site.down = (503, "")
        view = port.search(session, "x")
        assert "HTTP 503" in says(view) and view["root"]["props"]["searchText"] == "x"
        site.down = None
        port.search(session, "кофе")
        # The last search comes back when the field is empty.
        assert titles(port.open("index")[1]) == ["For кофе"]


def test_gitlab_docs_and_pages(data):
    site = gitlab_site()
    with drive(data, "gitlab-docs", site, secrets=["k1", "k2"]) as port:
        session, view = port.open("docs")
        assert "match_all" in item(view, "Runner 👋")["subtitle"]
        site.live["key"] = "k2"
        view = port.search(session, "runner")
        assert "bool" in item(view, "Runner 👋")["subtitle"] and len(site.sent("docs.gitlab.com/search/")) == 2
        view = port.search(session, "runners")
        assert len(site.sent("docs.gitlab.com/search/")) == 2
        page = press(port, session, view, "Show Details", "Runner 👋")
        assert says(page) == "# Runner 👋\n\n_CI_\n\nInstall **it** & go. [Next](https://docs.gitlab.com/next/)\n\n```\nrun --now\n```", says(page)
        press(port, session, page, "Open in Browser")
        assert opened(port) == ["https://docs.gitlab.com/runner/"]
        view = back(port, session, page)
        site.down = (404, "")
        page = press(port, session, view, "Show Details", "Runner 👋")
        assert "Not Found" in says(page)
        site.down = None
        assert "Install" in says(press(port, session, page, "Refresh"))


def test_gitlab_design_and_icons(data):
    site = gitlab_site()
    with drive(data, "gitlab-docs", site) as port:
        session, view = port.open("pajamas")
        assert titles(view) == ["Button", "Tabs"] and titles(view, "List.Section") == ["Product / Parts"]
        assert titles(port.search(session, "parts tab")) == ["Tabs"]
        view = port.search(session, "")
        press(port, session, view, "Copy URL", "Button")
        assert copied(port) == "https://design.gitlab.com/parts/button"

        site.down = (503, "")
        session, view = port.open("svgs")
        assert "HTTP 503" in says(view)
        # Pages that were fetched before are still there.
        assert titles(port.open("pajamas")[1]) == ["Button", "Tabs"]
        site.down = None
        view = press(port, session, view, "Refresh")
        assert len(titles(view, "Grid.Item")) == 100 and view["root"]["props"]["pagination"]["hasMore"] is True
        view = more(port, session)
        assert len(titles(view, "Grid.Item")) == 121
        for words in ["tanuki lg", "tanukilg", "tanuki-lg"]:
            view = port.search(session, words)
            assert titles(view, "Grid.Item") == ["tanuki-lg"], words
        source = item(view, "tanuki-lg", "Grid.Item")["content"]["value"]["source"]
        assert b'viewBox="0 0 24 24"' in base64.b64decode(source["light"].split(",")[1]) and source["light"] != source["dark"]
        press(port, session, view, "Copy SVG Markup", "tanuki-lg", "Grid.Item")
        assert copied(port) == '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><g/></svg>'
        press(port, session, view, "Copy Icon Name", "tanuki-lg", "Grid.Item")
        assert copied(port) == "tanuki-lg"
        press(port, session, view, "Open Preview", "tanuki-lg", "Grid.Item")
        assert opened(port) == ["https://design.gitlab.com/svgs/?q=tanuki-lg"]
        fetched = len(site.sent("unpkg.com"))
        port.open("svgs")
        assert len(site.sent("unpkg.com")) == fetched


# --- Readwise ---------------------------------------------------------------------------------

READWISE = "rw-secret-token"


def readwise_site():
    def signed(answer):
        def check(query, body, headers):
            return answer(query) if headers.get("authorization") == f"Token {READWISE}" else (401, {"detail": "Invalid token"})
        return check

    def book(key, title, category, count):
        return {"id": key, "title": title, "author": "Автор", "category": category, "num_highlights": count, "source": "kindle", "source_url": None,
                "cover_image_url": "https://covers.example/1.jpg", "highlights_url": f"https://readwise.io/bookreview/{key}"}

    def books(query):
        if query.get("category") == "tweets":
            return {"results": [], "next": None}
        if query["page"] == "2":
            return {"results": [book(3, "Third", "articles", 0)], "next": None}
        return {"results": [book(1, "It&#39;s 👋", "books", 2), book(2, "Second", "articles", 1)], "next": "https://evil.example/?page=2"}

    def highlights(query):
        if query["book_id"] != "1":
            return {"results": [], "next": None}
        return {"results": [{"id": 12, "text": "Later\n\ntext", "note": "My note", "location": 7, "color": "yellow", "updated": "2024-01-02T12:00:00Z", "tags": [{"name": "one"}, {"name": "two"}], "url": None},
                            {"id": 11, "text": "Early *text*", "note": "", "location": 0, "updated": "2024-01-02T12:00:00Z", "tags": []}], "next": None}

    return Site({"GET readwise.io/api/v2/books/": signed(books), "GET readwise.io/api/v2/highlights/": signed(highlights)})


def test_readwise_library(data):
    site = readwise_site()
    with drive(data, "readwise-to-tana", site, secrets=[READWISE]) as port:
        token = {"readwiseToken": READWISE}
        session, view = fails_then_recovers(port, site, "index", preferences=token)
        assert titles(view) == ["It's 👋", "Second"] and extras(item(view, "It's 👋")) == ["2 highlights"]
        view = more(port, session)
        assert titles(view) == ["It's 👋", "Second", "Third"] and view["root"]["props"]["pagination"]["hasMore"] is False
        assert not site.sent("evil.example")
        view = choose(port, session, view, "tweets")
        assert "No tweets found" in says(view)
        for preferences, words in [({}, "Token Missing"), ({"readwiseToken": "wrong"}, "Token Not Accepted")]:
            session, view = port.open("index", preferences=preferences)
            assert words in says(view)
            press(port, session, view, "Get a Token")
            press(port, session, view, "Open Settings")
        assert opened(port) == ["https://readwise.io/access_token"] * 2


def test_readwise_copies(data):
    site = readwise_site()
    with drive(data, "readwise-to-tana", site, secrets=[READWISE]) as port:
        session, view = port.open("index", preferences={"readwiseToken": READWISE})
        view = press(port, session, view, "Show Highlights", "It's 👋")
        assert titles(view) == ["Early *text*", "Later text"]
        assert facts(view, "Later text") == {"Updated": "2024-01-02 12:00", "Location": "7", "Tags": "one, two"} and "Note:** My note" in panel(view, "Later text")
        assert "Location" not in facts(view, "Early *text*")
        view = press(port, session, view, "Copy This Highlight", "Early *text*")
        assert copied(port) == "Early *text*" and extras(item(view, "Early *text*")) == ["Synced"] and extras(item(view, "Later text")) == []
        view = press(port, session, view, "Copy All Unsynced Highlights", "Later text")
        assert copied(port) == "%%tana%%\n- Later text\n  - **Note:** My note\n"
        count = len(params_of(port, "host.clipboard.write"))
        view = press(port, session, view, "Copy All Unsynced Highlights", "Later text")
        assert "Nothing New" in notice(view) and len(params_of(port, "host.clipboard.write")) == count
        view = press(port, session, view, "Copy All Highlights", "Later text")
        assert copied(port) == "%%tana%%\n- It's 👋\n\n  - Early *text*\n  - Later text\n"
        port.say["response"] = 0
        press(port, session, view, "Reset Sync History", "Later text")
        assert len(asked(port)) == 1
        view = press(port, session, view, "Refresh", "Later text")
        assert extras(item(view, "Later text")) == ["Synced"]
        port.say["response"] = 1
        view = press(port, session, view, "Reset Sync History", "Later text")
        assert extras(item(view, "Later text")) == [] and len(asked(port)) == 2

        view = back(port, session, view)
        form = press(port, session, view, "Update Template", "Second")
        assert len(fields(form)) == 23 and described(form, "Saved Template").startswith("%%tana%%\n- Example Book\n\n")
        view = press(port, session, form, "Save Template", bookSupertag="#book", author="By", highlightNote="Note", highlightTags="Tags", readwiseUrl="Link")
        assert "Template Saved" in notice(view) and "It's 👋" in titles(view)
        view = press(port, session, view, "Show Highlights", "It's 👋")
        view = press(port, session, view, "Copy All Highlights", "Later text")
        assert copied(port) == ("%%tana%%\n- It's 👋 #book\n  - By:: Автор\n  - Link:: https://readwise.io/bookreview/1\n\n"
                                "  - Early *text*\n  - Later text\n    - Tags:: one, two\n    - Note:: My note\n"), copied(port)
        view = back(port, session, view)
        form = press(port, session, view, "Update Template", "Second")
        assert fields(form)["author"]["defaultValue"] == "By" and "#book" in described(form, "Saved Template")
        view = press(port, session, back(port, session, form), "Clear Sync History", "Second")
        assert "Cleared" in notice(view)
        view = press(port, session, view, "Show Highlights", "It's 👋")
        assert extras(item(view, "Later text")) == []


# --- SABnzbd ----------------------------------------------------------------------------------

SAB = "sab-secret-key"
NAS = {"apiToken": SAB, "url": "http://nas.example:8080/sabnzbd/"}


def sab_site():
    """A small server that really pauses, moves and deletes."""
    state = {"queue": [["a", "Paused One", "Paused"], ["b", "Скачка 👋", "Downloading"], ["c", "Paused Two", "Paused"]], "history": ["h1", "h2"], "modes": []}

    def api(query, body, headers):
        if query.get("apikey") != SAB:
            return 200, "error: API Key Incorrect"
        mode, name, value = query["mode"], query.get("name"), query.get("value")
        state["modes"].append({k: v for k, v in query.items() if k not in ("apikey", "output")})
        if mode == "queue" and name is None:
            return {"queue": {"slots": [{"nzo_id": k, "filename": f, "status": s, "timeleft": "0:10:00", "index": n, "percentage": "5", "priority": "Normal", "size": "1 GB", "sizeleft": "900 MB",
                                         "cat": "tv", "labels": [], "script": "None"} for n, (k, f, s) in enumerate(state["queue"])]}}
        if mode == "queue" and name == "delete":
            state["queue"] = [row for row in state["queue"] if row[0] != value]
        elif mode == "queue":
            next(row for row in state["queue"] if row[0] == value)[2] = "Paused" if name == "pause" else "Queued"
        elif mode == "switch":
            ids = [row[0] for row in state["queue"]]
            one, two = ids.index(value), ids.index(query["value2"])
            state["queue"].insert(two, state["queue"].pop(one))
            return {"result": {"position": two, "priority": 0}}
        elif mode == "history" and name == "delete":
            state["history"].remove(value)
        elif mode == "history":
            done = int(datetime.now().timestamp()) - 7200
            return {"history": {"slots": [{"nzo_id": k, "name": f"Job {k}", "status": "Failed", "completed": done, "category": "tv", "storage": "/data", "fail_message": "Broken"} for k in state["history"]]}}
        elif mode == "warnings":
            return {"warnings": [{"type": "ERROR", "text": "Disk *full*", "time": 1700000000}, "old text\nWARNING"]}
        elif mode == "change_complete_action" and value == "standby_pc":
            return {"status": False, "error": "not allowed"}
        return {"status": True}

    site = Site({"GET nas.example/sabnzbd/api": api})
    site.state = state
    return site


def test_sabnzbd_queue(data):
    site = sab_site()
    with drive(data, "sabnzbd", site, secrets=[SAB]) as port:
        session, view = fails_then_recovers(port, site, "show-queue", preferences=NAS)
        assert titles(view) == ["Paused One", "Скачка 👋", "Paused Two"]
        assert item(view, "Скачка 👋")["subtitle"] == "0:10:00" and extras(item(view, "Скачка 👋")) == ["Downloading"]
        assert "Move Up" not in offers(view, "Paused One") and "Move Down" not in offers(view, "Paused Two") and "Move Up" not in offers(view, "Скачка 👋")
        view = press(port, session, view, "Move Down", "Paused One")
        assert titles(view) == ["Скачка 👋", "Paused One", "Paused Two"] and "Moved" in notice(view)
        view = press(port, session, view, "Move Up", "Paused Two")
        assert titles(view) == ["Скачка 👋", "Paused Two", "Paused One"]
        view = press(port, session, view, "Pause", "Скачка 👋")
        assert extras(item(view, "Скачка 👋")) == ["Paused"]
        view = press(port, session, view, "Resume", "Paused One")
        assert extras(item(view, "Paused One")) == ["Queued"]
        page = press(port, session, view, "Details", "Paused Two")
        assert facts(page)["Size Left"] == "900 MB" and facts(page)["Labels"] == "None" and facts(page)["Completed"] == "5%"
        view = back(port, session, page)
        port.say["response"] = 0
        press(port, session, view, "Delete", "Paused Two")
        assert len(asked(port)) == 1 and len(site.state["queue"]) == 3
        port.say["response"] = 1
        view = press(port, session, view, "Delete", "Paused Two")
        assert titles(view) == ["Скачка 👋", "Paused One"] and "Paused Two" in asked(port)[-1]["message"]
        assert titles(port.search(session, "скачка")) == ["Скачка 👋"]


def test_sabnzbd_history_and_warnings(data):
    site = sab_site()
    with drive(data, "sabnzbd", site, secrets=[SAB]) as port:
        session, view = port.open("history", preferences=NAS)
        assert titles(view) == ["Job h1", "Job h2"] and item(view, "Job h1")["subtitle"] == "2 hours ago"
        page = press(port, session, view, "Details", "Job h1")
        assert facts(page) == {"Status": "Failed", "Category": "tv", "Storage": "/data", "Completed": "2 hours ago", "Reason": "Broken"}
        view = press(port, session, back(port, session, page), "Delete", "Job h1")
        assert titles(view) == ["Job h2"] and len(asked(port)) == 1
        session, view = port.open("show-warnings", preferences=NAS)
        assert titles(view) == ["ERROR", "WARNING"] and panel(view, "ERROR") == "Disk *full*"
        press(port, session, view, "Copy Text", "ERROR")
        assert copied(port) == "Disk *full*"


def test_sabnzbd_commands(data):
    site = sab_site()
    with drive(data, "sabnzbd", site, secrets=[SAB]) as port:
        port.open("pause-queue", preferences=NAS)
        port.open("resume-queue", preferences=NAS)
        port.open("change-complete-action", preferences=NAS, arguments={"action": "hibernate_pc"})
        port.open("change-complete-action", preferences=NAS, arguments={"action": "standby_pc"}, error="not allowed")
        port.open("change-complete-action", preferences=NAS, arguments={"action": "format"}, error="Choose what should happen")
        assert site.state["modes"] == [{"mode": "pause"}, {"mode": "resume"}, {"mode": "change_complete_action", "value": "hibernate_pc"}, {"mode": "change_complete_action", "value": "standby_pc"}]
        site.state["modes"].clear()
        for answer, modes in [(0, []), (1, [{"mode": "shutdown"}, {"mode": "restart"}])]:
            port.say["response"] = answer
            port.open("shutdown", preferences=NAS)
            port.open("restart", preferences=NAS)
            assert site.state["modes"] == modes
        assert len(asked(port)) == 4
        port.open("pause-queue", preferences={**NAS, "apiToken": "wrong"}, error="Wrong API Key")
        port.open("pause-queue", preferences={"url": NAS["url"]}, error="API Key Missing")
        session, view = port.open("show-queue", preferences={"apiToken": SAB, "url": ""})
        assert "Address Missing" in says(view)
        press(port, session, view, "Open Settings")
        site.down = (502, "")
        port.open("pause-queue", preferences=NAS, error="HTTP 502")


# --- SnapJot ----------------------------------------------------------------------------------

def jot(data, **more):
    notes = data / "notes"
    notes.mkdir(exist_ok=True)
    return notes, {"directory": str(notes), **more}


def today(notes):
    return notes / datetime.now().strftime("%Y-%m-%d.md")


def test_snapjot_memo(data):
    template = data / "template.md"
    template.write_text("# {{date:YYYY}}", encoding="utf-8")
    notes, preferences = jot(data, template=str(template))
    with drive(data / "own", "snap-jot") as port:
        for memo in ["Первая 👋", "Second"]:
            session, view = port.open("memo", preferences=preferences)
            reply = press(port, session, view, "Save Memo", memo=memo)
            assert "Memo Saved" in json.dumps(reply)
        assert left(port) == 2
        lines = today(notes).read_text(encoding="utf-8").split("\n")
        assert lines[0] == f"# {datetime.now().year}" and re.fullmatch(r"- \d\d:\d\d Первая 👋", lines[1]) and re.fullmatch(r"- \d\d:\d\d Second", lines[2]) and len(lines) == 3
        session, view = port.open("memo", preferences={**preferences, "timeFormat": "12", "prefix": "* HH:mm ", "format": "YYYY/MM.txt"})
        press(port, session, view, "Save Memo", memo="Third")
        assert re.search(r"^\* \d\d:\d\d [AP]M Third$", (notes / datetime.now().strftime("%Y/%m.txt")).read_text(encoding="utf-8"), re.M)
        session, view = port.open("memo", preferences=preferences)
        view = press(port, session, view, "Save Memo", memo=" \n")
        assert "Nothing to Save" in notice(view)
        session, view = port.open("memo", preferences={"directory": str(data / "gone")})
        assert "Folder Not Found" in says(view)
        press(port, session, view, "Open Settings")


def test_snapjot_daily(data):
    notes, preferences = jot(data)
    today(notes).write_bytes("Title\r\n- 10:00 same\r\nno memo\r\n- 11:00 Привет\r\n- 10:00 same".encode())
    with drive(data / "own", "snap-jot") as port:
        session, view = port.open("dailyNote", preferences=preferences)
        assert titles(view) == ["10:00 same", "11:00 Привет", "10:00 same"]
        view = port.search(session, "привет")
        assert titles(view) == ["11:00 Привет", "Add to Daily Note"]
        view = port.search(session, "New one")
        view = press(port, session, view, "Add to Daily Note")
        assert titles(view)[0].endswith(" New one") and len(titles(view)) == 4 and view["root"]["props"]["searchText"] == ""
        port.say["response"] = 0
        press(port, session, view, "Delete Memo", "10:00 same")
        assert asked(port)[-1]["message"] == "10:00 same" and today(notes).read_text(encoding="utf-8").count("same") == 2
        port.say["response"] = 1
        view = press(port, session, view, "Delete Memo", "11:00 Привет")
        content = today(notes).read_bytes().decode()
        assert content.startswith("Title\r\n- 10:00 same\r\nno memo\r\n- 10:00 same\n- ") and content.endswith(" New one\n"), content
        # Somebody else changed the file meanwhile.
        today(notes).write_text("- 10:00 other\n", encoding="utf-8")
        view = press(port, session, view, "Delete Memo", "10:00 same")
        assert "Has Changed" in notice(view) and today(notes).read_text(encoding="utf-8") == "- 10:00 other\n"
        press(port, session, view, "Open File", "10:00 same")
        assert Path(opened(port)[-1]) == today(notes)
        page = press(port, session, view, "Show Details", "10:00 same")
        press(port, session, page, "Copy Text")
        assert copied(port) == "10:00 same"
        today(notes).unlink()
        _, view = port.open("dailyNote", preferences=preferences)
        assert "No Memos" in says(view) and today(notes).read_bytes() == b""


def test_snapjot_files(data):
    notes, preferences = jot(data)
    (notes / "2024-01-01.md").write_text("- one\ntext\n- two", encoding="utf-8")
    (notes / "2024-01-02 👋.md").write_text("nothing", encoding="utf-8")
    (notes / "bad.md").write_bytes(b"\xff\xfe\n")
    (notes / "folder").mkdir()
    with drive(data / "own", "snap-jot") as port:
        session, view = port.open("listFiles", preferences=preferences)
        assert titles(view) == ["bad.md", "2024-01-02 👋.md", "2024-01-01.md"]
        press(port, session, view, "Open File", "2024-01-01.md")
        assert Path(opened(port)[0]) == notes / "2024-01-01.md"
        note = press(port, session, view, "View Content", "2024-01-01.md")
        assert titles(note) == ["two", "one"] and "Delete Memo" not in offers(note, "one")
        view = back(port, session, note)
        note = press(port, session, view, "View Content", "bad.md")
        assert "not a text file" in says(note)
        back(port, session, note)
        assert titles(port.search(session, "01 md")) == ["2024-01-02 👋.md", "2024-01-01.md"]


# --- CanvasCast -------------------------------------------------------------------------------

CANVAS = "canvas-secret-token"
SCHOOL = {"token": CANVAS, "domain": "https://school.example/courses"}
DOC = "https://docs.google.com/document/d/abc/copy"


def stamp(**delta):
    return (datetime.now(timezone.utc) + timedelta(**delta)).strftime("%Y-%m-%dT%H:%M:%SZ")


def canvas_site():
    start = "GET school.example/api/v1"

    def signed(answer):
        def check(query, body, headers):
            if headers.get("authorization") != f"Bearer {CANVAS}":
                return 401, {"errors": [{"message": "Invalid access token."}]}
            return answer(query) if callable(answer) else answer
        return check

    def courses(query):
        if query.get("page") == "2":
            return [{"id": 9, "name": "Not a favourite"}]
        return 200, [{"id": 7, "name": "Физика 👋"}, {"id": 8, "name": "History"}], {"Link": '<https://school.example/api/v1/courses?page=2>; rel="next"'}

    def planned(kind, key, course, submissions, **plannable):
        return {"plannable_type": kind, "course_id": course, "plannable_date": stamp(days=1), "submissions": submissions, "plannable": {"id": key, "title": f"{kind} {key}", **plannable}}

    table = {
        "/courses": courses,
        "/users/self/favorites/courses": [{"id": 7}, {"id": 8}],
        "/courses/7/assignments": [
            {"id": 71, "name": "Essay", "due_at": stamp(days=2), "description": f"<p>x <a href='{DOC}?u=1'>copy</a></p>", "submission": {"submitted_at": stamp(days=-1)}},
            {"id": 72, "name": "Old", "due_at": stamp(days=-2)}, {"id": 73, "name": "No date", "due_at": None}],
        "/courses/8/assignments": (403, {"status": "unauthorized"}),
        "/announcements": lambda query: [{"id": 75, "title": "News", "created_at": stamp(days=-1)}] if query["context_codes[]"] == "course_7" else [],
        "/courses/7/assignments/71": {"id": 71, "name": "Essay", "description": f"<p>Write <b>much</b></p><a href='{DOC}'>copy</a>", "points_possible": 10.0,
                                      "submission": {"submitted_at": stamp(days=-1), "graded_at": stamp(days=0), "score": 8.5, "grade": "8.5"}},
        "/courses/7/discussion_topics/75": {"id": 75, "title": "News", "message": "<h2>Hello</h2><script>x</script>"},
        "/courses/8/quizzes/82": {"id": 82, "title": "Test", "description": None, "points_possible": 1},
        "/courses/8/quizzes/82/submissions": {"quiz_submissions": []},
        "/planner/items": [
            planned("assignment", 71, 7, {"submitted": True, "missing": False}, due_at=stamp(hours=1)),
            planned("quiz", 82, 8, False), planned("announcement", 75, 7, False, created_at=stamp(days=-1)),
            planned("assignment", 83, 8, {"submitted": False, "missing": True}, due_at=stamp(days=-2)), planned("wiki_page", 5, 7, False), planned("quiz", 6, 99, False)],
        "/courses/7/modules": [
            {"id": 1, "name": "Week 1", "items": [
                {"id": 11, "title": "Lecture 1 PM (Passcode: abc123!@#)", "type": "ExternalUrl", "html_url": "https://school.example/courses/7/modules/items/11"},
                {"id": 12, "title": "main.py", "type": "File", "content_id": 55, "html_url": "https://school.example/courses/7/modules/items/12"},
                {"id": 13, "title": "Heading", "type": "SubHeader"}]},
            {"id": 2, "name": "Week 2"}],
        "/courses/7/modules/2/items": [{"id": 21, "title": "Reading", "type": "Page", "html_url": "https://school.example/courses/7/modules/items/21"}],
        "/courses/8/modules": [],
    }
    return Site({start + path: signed(answer) for path, answer in table.items()})


def test_canvas_courses(data):
    site = canvas_site()
    with drive(data, "canvascast", site, secrets=[CANVAS]) as port:
        session, view = fails_then_recovers(port, site, "index", preferences=SCHOOL)
        assert titles(view, "List.Section") == ["Courses", "Assignments", "Announcements"], says(view)
        # A course that hides its assignments does not hide the others.
        assert titles(view) == ["Физика 👋", "History", "Essay", "News"] and "Some courses" in items(view, "List.Section")[0]["subtitle"]
        assert extras(item(view, "Essay"))[0] == "Submitted"
        press(port, session, view, "Copy Google Doc", "Essay")
        press(port, session, view, "Open in Browser", "Физика 👋")
        assert opened(port) == [DOC, "https://school.example/courses/7"]
        page = press(port, session, view, "View Assignment", "Essay")
        assert says(page).startswith("# Essay\n\nWrite **much**") and tags(page) == {"Status": ["Submitted", "Graded"], "Course": ["Физика 👋"]} and facts(page)["Score"] == "8.5/10 points"
        press(port, session, page, "Open in Browser")
        assert opened(port)[-1] == "https://school.example/courses/7/assignments/71"
        page = press(port, session, back(port, session, page), "View Announcement", "News")
        assert says(page) == "# News\n\n## Hello" and "Posted" in facts(page)
        view = back(port, session, page)
        part = press(port, session, view, "See Assignments", "Физика 👋")
        assert titles(part) == ["Essay"]
        part = press(port, session, back(port, session, part), "See Assignments", "History")
        assert "No Assignments" in says(part)


def test_canvas_settings(data):
    with drive(data, "canvascast", canvas_site(), secrets=[CANVAS]) as port:
        for preferences, words in [({"token": CANVAS}, "Domain Missing"), ({"domain": "school.example"}, "Token Missing"), ({**SCHOOL, "token": "wrong"}, "Token Not Accepted")]:
            for command in ["index", "feed"]:
                session, view = port.open(command, preferences=preferences)
                assert words in says(view), says(view)
                press(port, session, view, "Open Settings")
        press(port, session, view, "Open Canvas Settings")
        assert opened(port) == ["https://school.example/profile/settings"]


def test_canvas_feed(data):
    site = canvas_site()
    with drive(data, "canvascast", site, secrets=[CANVAS]) as port:
        session, view = fails_then_recovers(port, site, "feed", preferences=SCHOOL)
        assert sorted(titles(view)) == ["announcement 75", "assignment 71", "assignment 83", "quiz 82"]
        assert titles(view)[0] == "assignment 83" and extras(item(view, "assignment 83"))[0] == "Missing"
        assert set(site.sent("planner")[-1][1]) == {"per_page", "start_date", "end_date"}
        for value, expected in [("todo", {"assignment 83", "quiz 82"}), ("done", {"assignment 71"}), ("missing", {"assignment 83"}), ("announcement", {"announcement 75"}), ("quiz", {"quiz 82"})]:
            view = choose(port, session, view, value)
            assert set(titles(view)) == expected, (value, titles(view))
        page = press(port, session, view, "View Quiz", "quiz 82")
        assert facts(page)["No Score Yet"] == "1 possible point" and "no further details" in says(page) and tags(page) == {"Course": ["History"]}
        press(port, session, page, "Open in Browser")
        assert opened(port) == ["https://school.example/courses/8/quizzes/82"]
        # The filter is kept.
        assert titles(port.open("feed", preferences=SCHOOL)[1]) == ["quiz 82"]


def test_canvas_modules(data):
    code = "abc123!@#)"
    with drive(data, "canvascast", canvas_site()) as port:
        session, view = port.open("index", preferences=SCHOOL)
        view = press(port, session, view, "See Modules", "Физика 👋")
        assert titles(view, "List.Section") == ["Week 1", "Week 2"] and titles(view) == ["Lecture 1 pm", "main.py", "Heading", "Reading"]
        assert offers(view, "Heading") == ["Copy Title"]
        view = press(port, session, view, "Copy Passcode", "Lecture 1 pm")
        assert copied(port) == code and titles(view, "List.Section")[0] == "Recent"
        view = press(port, session, view, "Paste Passcode", "Lecture 1 pm")
        assert pasted(port) == [code]
        view = press(port, session, view, "Download File", "main.py")
        view = press(port, session, view, "Open in Browser", "Reading")
        assert opened(port) == ["https://school.example/courses/7/files/55/download?download_frd=1", "https://school.example/courses/7/modules/items/21"]
        assert titles(view)[:3] == ["Reading", "main.py", "Lecture 1 pm"]
        view = press(port, session, view, "Pin Item", "main.py")
        view = press(port, session, view, "Pin Item", "Reading")
        assert titles(view, "List.Section")[:2] == ["Pinned", "Recent"] and titles(view)[:3] == ["Reading", "main.py", "Lecture 1 pm"]
        view = press(port, session, view, "Move Down in Pinned", "Reading")
        assert titles(view)[:2] == ["main.py", "Reading"] and "Move Up in Pinned" not in offers(view, "main.py")
        view = press(port, session, view, "Move Up in Pinned", "Reading")
        assert titles(view)[:2] == ["Reading", "main.py"]
        view = press(port, session, view, "Remove Pinned Item", "Reading")
        view = press(port, session, view, "Remove Recent Item", "Lecture 1 pm")
        assert titles(view, "List.Section") == ["Pinned", "Week 1", "Week 2"]
        assert titles(port.search(session, "lecture")) == ["Lecture 1 pm"]
        view = port.search(session, "")
        port.say["response"] = 0
        press(port, session, view, "Clear Pinned Items", "main.py")
        assert len(asked(port)) == 1
        # Pins survive in a new session.
        other, again = port.open("index", preferences=SCHOOL)
        assert titles(press(port, other, again, "See Modules", "Физика 👋"), "List.Section")[0] == "Pinned"
        port.say["response"] = 1
        view = press(port, session, view, "Clear Pinned Items", "main.py")
        assert titles(view, "List.Section") == ["Week 1", "Week 2"]
        view = press(port, session, back(port, session, view), "See Modules", "History")
        assert "does not have any modules" in says(view)
        press(port, session, view, "Open Home Page")
        assert opened(port)[-1] == "https://school.example/courses/8"
    assert not any(code.encode() in file.read_bytes() for file in data.rglob("*") if file.is_file())


if __name__ == "__main__":
    run(globals())
