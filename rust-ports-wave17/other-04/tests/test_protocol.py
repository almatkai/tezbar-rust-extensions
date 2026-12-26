"""Protocol tests for the other-04 lane. Run through tools/verify.py.

Every web request goes to a local server, the 3D printer is a small server in this file, git is a
script, and the list of ports and programs is a file. All of them live in temporary folders. No
real program, repository, printer, account or clipboard can be reached from here.
"""
import base64
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import socket
import ssl
import sys
from threading import Thread
import time
from urllib.parse import parse_qsl, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"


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
def drive(data, slug, site=None, secrets=(), effects=None, path=None):
    """A running extension with a home folder of its own. `port.say["response"]` answers its
    questions. Afterwards no secret may be in a view, a host call or a file."""
    say, home = {"response": 1}, data / "home"
    home.mkdir(exist_ok=True)
    env = {"HOME": str(home), "USERPROFILE": str(home), **({"PATH": str(path)} if path else {})}
    host = {"host.shell.open": True, "host.shell.openWithApp": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.clipboard.pasteText": True, "host.navigation.popToRoot": True, "host.selection.read": {},
            "host.apps.list": [{"name": "Visual Studio Code", "path": "/apps/code"}, {"name": "Terminal", "path": "/apps/terminal"},
                               {"name": "Windows Terminal", "path": "/apps/terminal"}, {"name": "Firefox", "path": "/apps/firefox"}],
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data / "store", host, origin, env) as port:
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
        port.seen = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in port.seen, f"{secret} was shown"
    for file in (data / "store").rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def rows(view):
    return [props["title"] for props in items(view)]


def item(view, title):
    found = [props for props in items(view) if props["title"] == title]
    assert found, f"No row {title!r} in {rows(view)}"
    return found[0]


def press(port, session, view, title, row=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def offers(view, row):
    """The titles of the actions of a row."""
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in item(view, row)["actionIds"]]


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(view, row):
    return [extra["text"] for extra in item(view, row).get("accessories") or []]


def sections(view):
    return [props["title"] for props in items(view, "List.Section")]


def within(view, row):
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row) if row else view["root"]


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(within(view, row)) if n["type"].endswith("Metadata.Label")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def options(view, field):
    node = next(n for n in nodes(view["root"]) if n["props"].get("id") == field)
    return [child["props"]["value"] for child in node["children"]]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def params_of(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for params in params_of(port, "host.shell.open")]


def copied(port):
    return params_of(port, "host.clipboard.write")[-1]["text"]


def asked(port):
    """What the questions said, title and text."""
    return [f"{params['title']}\n{params['message']}" for params in params_of(port, "host.dialog.confirm")]


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    known = [props["value"] for props in items(view, "List.Dropdown.Item")]
    assert value in known, (value, known)
    return port.act(session, items(view, "List.Dropdown")[0]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def has_more(view):
    return view["root"]["props"]["pagination"]["hasMore"]


TROUBLES = [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "cannot read"), ((200, "[1]"), "cannot read"),((429, {}, {"Retry-After": "60"}), "limits how often")]


def recovers(port, site, session, first):
    """Makes a request while the service is broken in several ways, then again when it works."""
    view = None
    for down, words in TROUBLES:
        site.down = down
        view = press(port, session, view, "Refresh") if view else first()
        assert words in says(view) and not rows(view), (words, says(view), rows(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return press(port, session, view, "Refresh")


def fails_then_recovers(port, site, command, **more_options):
    seen = {}

    def first():
        seen["session"], view = port.open(command, **more_options)
        return view
    # The session is known only after the first answer.
    site.down = TROUBLES[0][0]
    view = first()
    session = seen["session"]
    return session, recovers(port, site, session, lambda: press(port, session, view, "Refresh"))


# --- aleph ------------------------------------------------------------------------------------

def test_aleph_changes_the_selected_text(data):
    cases = [
        ("remove", "\u05e9\u05c1\u05b8\u05dc\u05d5\u05b9\u05dd abc \U0001f44b\u200d\U0001f3fd", "\u05e9\u05dc\u05d5\u05dd abc \U0001f44b\u200d\U0001f3fd"),
        ("reverse", "\u05d0\u05d1\u05d2 1\r\n\u05d0b\U0001f44b", "1 \u05d2\u05d1\u05d0\r\n\U0001f44bb\u05d0"),
        ("to-hebrew", "AKUO \U0001f44b 5", "\u05e9\u05dc\u05d5\u05dd \U0001f44b 5"),
        ("to-latin", "\u05e9\u05dc\u05d5\u05dd \U0001f44b 5", "akuo \U0001f44b 5"),
    ]
    selected = {}
    with drive(data, "aleph", effects={"host.selection.read": lambda _: dict(selected)}) as port:
        for command, before, after in cases:
            selected["text"] = before
            port.open(command)
            assert port.calls[-3:] == [("host.selection.read", {"kind": "text"}), ("host.clipboard.write", port.calls[-2][1]), ("host.clipboard.pasteText", {"text": after})], port.calls[-3:]
            assert copied(port) == after, (command, ascii(copied(port)))
        count = len(port.calls)
        selected["text"] = ""
        port.open("remove", error="Select some text first")
        assert len(port.calls) == count + 1
        port.effects["host.clipboard.pasteText"] = RuntimeError("no window")
        selected["text"] = "abc"
        port.open("reverse", error="no window")
        assert copied(port) == "cba"


# --- bazinga-tools ----------------------------------------------------------------------------

def test_bazinga_reads_the_tools_from_the_home_page(data):
    page = """<html><body><h1>Tools</h1><h2>Encoders</h2><div><h3>Base64 &amp; more</h3><p>Turns text around</p><a href="/tools/base64">Open</a></div>
        <h2>Time</h2><div><h3>Clock \U0001f552</h3><p>Zones</p><a href="/tools/clock">Open</a></div><a href="https://evil.example/tools/x">Ad</a></body></html>"""
    site = Site({"GET bazinga.tools/": (200, page)})
    with drive(data, "bazinga-tools", site) as port:
        session, view = fails_then_recovers(port, site, "bazinga")
        assert (rows(view), sections(view)) == (["Base64 & more", "Clock \U0001f552"], ["Encoders", "Time"])
        press(port, session, view, "Open in Browser", "Base64 & more")
        press(port, session, view, "Copy URL", "Clock \U0001f552")
        assert (opened(port), copied(port)) == (["https://bazinga.tools/tools/base64"], "https://bazinga.tools/tools/clock")


# --- moji -------------------------------------------------------------------------------------

def test_moji_finds_meanings(data):
    hit = {"targetId": "198", "title": "\u732b"}

    def find(query, body, headers):
        assert body["functions"][0]["params"]["text"], body
        found = [hit] if body["functions"][0]["params"]["text"] != "zz" else []
        return {"result": {"code": 200, "results": {"search-all": {"result": {"word": {"searchResult": found}}}}}}
    word = {"result": {"code": 200, "result": [{"word": {"spell": "\u732b", "pron": "\u306d\u3053", "accent": "\u2460"}, "subdetails": [{"title": "cat \U0001f408"}, {"title": ""}, {"title": "geisha"}]}]}}
    site = Site({"POST api.mojidict.com/parse/functions/union-api": find, "POST api.mojidict.com/parse/functions/nlt-fetchManyLatestWords": word})
    with drive(data, "moji", site) as port:
        session, view = port.open("index")
        assert "Search a Japanese Word" in says(view) and not site.calls
        view = recovers(port, site, session, lambda: port.search(session, "\u732b"))
        assert rows(view) == ["cat \U0001f408", "geisha"] and extras(view, "geisha") == ["\u732b | \u306d\u3053 \u2460"]
        assert site.calls[-1][2]["itemsJson"] == [{"objectId": "198"}]
        press(port, session, view, "Open in Browser", "geisha")
        press(port, session, view, "Copy Meaning", "geisha")
        assert (opened(port), copied(port)) == (["https://www.mojidict.com/details/198"], "geisha")
        assert "knows no word for “zz”" in says(port.search(session, "zz"))
        hit["targetId"] = "https://example.org/word"
        view = port.search(session, "\u732b\u732b")
        press(port, session, view, "Open in Browser", "\u732b")
        assert opened(port)[-1] == "https://example.org/word"
        hit["targetId"] = "../x"
        assert not rows(port.search(session, "x"))


# --- simpread ---------------------------------------------------------------------------------

def test_simpread_reads_the_users_file(data):
    file = data / "simpread_config.json"
    article = {"idx": 3, "title": "Кот \U0001f408", "desc": "про кота", "url": "https://example.org/a?x=1", "create": "2026-01-01", "favicon": "//res.wx.qq.com/i.ico", "note": "my note", "tags": ["animals"],
               "annotations": [{"id": 1700000000000, "type": "paragraph", "html": "<p>Hi <b>there</b></p>", "note": "inner", "tags": ["t"]}, {"type": "code", "text": "let `a`"}]}
    others = [{"idx": n + 10, "title": f"Other {n}", "url": f"https://example.org/{n}"} for n in range(150)]
    with drive(data, "simpread") as port:
        session, view = port.open("sr", preferences={"path": str(file)})
        assert "could not be read" in says(view)
        press(port, session, view, "Open Settings")
        assert params_of(port, "host.settings.open")
        for raw, words in [("junk", "no valid JSON"), ("{}", "no list of articles"), ("[]", "no list of articles")]:
            file.write_text(raw, encoding="utf-8")
            view = press(port, session, view, "Refresh")
            assert words in says(view), says(view)
        raw = json.dumps({"unrdist": [article, *others]}, ensure_ascii=False).encode()
        file.write_bytes(raw)
        view = press(port, session, view, "Refresh")
        assert len(rows(view)) == 100 and has_more(view)
        view = more(port, session)
        assert len(rows(view)) == 151 and not has_more(view)
        view = port.search(session, "КОТА")
        assert rows(view) == ["Кот \U0001f408"] and item(view, "Кот \U0001f408")["icon"] == "https://res.wx.qq.com/i.ico"
        press(port, session, view, "Open Origin URL", "Кот \U0001f408")
        press(port, session, view, "Open Local File", "Кот \U0001f408")
        assert opened(port) == ["https://example.org/a?x=1", "http://localhost:7026/reading/3"]
        page = press(port, session, view, "Show Details", "Кот \U0001f408")
        for part in ["# Кот", "[example.org](https://example.org/a?x=1)", "> my note", "#animals", "**there**", "> inner", "let `a`", "***"]:
            assert part in says(page), (part, says(page))
        assert rows(back(port, session, page)) == ["Кот \U0001f408"]
        assert "No title or description" in says(port.search(session, "zzz"))
        assert file.read_bytes() == raw, "the file was changed"


# --- debank -----------------------------------------------------------------------------------

def test_debank_shows_a_public_address(data):
    key, wallet = "access-key-0123456789", "0x" + "aB" * 20
    base = "GET pro-openapi.debank.com/v1/user/"

    def with_key(answer):
        def give(query, body, headers):
            assert headers["accesskey"] == key and query["id"] == wallet and key not in json.dumps(query)
            return answer
        return give
    chains = [{"id": "eth", "name": "Ethereum", "usd_value": 1010.5, "logo_url": "https://example.org/eth.png"}, {"id": "bsc", "name": "Empty", "usd_value": 0}]
    lending = {"name": "Lending", "stats": {"net_usd_value": 10}, "detail": {"supply_token_list": [{"symbol": "DAI", "amount": 12}], "reward_token_list": [{"symbol": "AAVE", "amount": 0.5}]}}
    site = Site({
        base + "total_balance": with_key({"total_usd_value": 1234.5, "chain_list": chains}),
        base + "token_list": with_key([{"symbol": "USDC", "price": 1, "amount": 5}, {"symbol": "ETH", "price": 2000, "amount": 0.5}]),
        base + "complex_protocol_list": with_key([{"name": "Aave", "portfolio_item_list": [lending]}]),
    })
    with drive(data, "debank", site, [key]) as port:
        session, view = port.open("index", preferences={"accessKey": key})
        assert "starts with 0x" in says(view) and "Not a Whole Address" in says(port.search(session, "0x12"))
        view = port.search(session, wallet)
        assert not site.calls
        press(port, session, view, "Open on DeBank", wallet)
        assert opened(port) == [f"https://debank.com/profile/{wallet}"]
        view = recovers(port, site, session, lambda: press(port, session, view, "Show Balance", wallet))
        assert rows(view) == ["Total Balance", "Ethereum"] and extras(view, "Total Balance") == ["$1,234.5"]
        page = press(port, session, view, "Show Protocols on Ethereum", "Ethereum")
        assert (rows(page), sections(page)) == (["ETH", "USDC", "Lending"], ["Tokens", "Aave ($10)"])
        assert item(page, "ETH")["subtitle"] == "$2000 * 0.5" and item(page, "Lending")["subtitle"] == "12 DAI | (0.5 AAVE)"
        assert rows(port.search(session, "aave")) == ["Lending"]
        site.down = (401, {"message": key})
        page = press(port, session, port.search(session, ""), "Refresh", "ETH")
        assert "did not accept the access key" in says(page) and "Open Settings" in [a["title"] for a in page["actions"]]


def test_debank_keeps_favorites(data):
    wallet = "0x" + "12" * 20
    with drive(data, "debank") as port:
        session, _ = port.open("index")
        view = port.search(session, wallet)
        page = press(port, session, view, "Show Balance", wallet)
        assert "Access Key Missing" in says(page)
        press(port, session, page, "Open DeBank Cloud")
        view = back(port, session, page)
        form = press(port, session, view, "Add to Favorites", wallet)
        assert fields(form)["address"]["defaultValue"] == wallet
        form = press(port, session, form, "Add to Favorites", address="0x1", identifier="Моё")
        assert "40 characters" in fields(form)["address"]["error"]
        view = press(port, session, form, "Add to Favorites", address=f" {wallet} ", identifier="Моё \U0001f680")
        assert rows(view) == ["Моё \U0001f680"] and notice(view) == "Added to favorites"
        port.say["response"] = 0
        press(port, session, view, "Remove from Favorites", "Моё \U0001f680")
        assert "Моё" in asked(port)[0] and rows(port.open("index")[1]) == ["Моё \U0001f680"]
        port.say["response"] = 1
        press(port, session, view, "Remove from Favorites", "Моё \U0001f680")
        assert not rows(port.open("index")[1]) and len(asked(port)) == 2


# --- hashnode ---------------------------------------------------------------------------------

def test_hashnode_reads_recent_and_own_stories(data):
    token = "hashnode-token-0123"

    def post(n, name):
        return {"node": {"cuid": f"c{n}", "title": f"Post {n} \U0001f680", "brief": "Кратко *so*", "url": f"https://{name}.hashnode.dev/{n}", "reactionCount": n, "publishedAt": "2026-12-20T12:00:00Z",
                         "author": {"username": name}, "publication": {"title": "The Blog", "url": f"https://{name}.hashnode.dev"}}}

    def answer(query, body, headers):
        assert headers["authorization"] == token and token not in json.dumps(body)
        after, name = body["variables"]["after"], body["variables"].get("username")
        if name == "nobody":
            return {"data": {"user": None}}
        page = {"edges": [post(1, name or "ann"), post(2, name or "ann")] if after is None else [post(2, name or "ann"), post(3, name or "ann")], "pageInfo": {"hasNextPage": after is None, "endCursor": "next"}}
        return {"data": {"user": {"posts": page}} if name else {"feed": page}}
    site = Site({"POST gql-beta.hashnode.com/": answer})
    settings = {"token": token, "username": "bo"}
    with drive(data, "hashnode", site, [token]) as port:
        session, view = fails_then_recovers(port, site, "new", preferences=settings)
        assert rows(view) == ["Post 1 \U0001f680", "Post 2 \U0001f680"] and has_more(view)
        view = more(port, session)
        # The second page repeats a post of the first one.
        assert rows(view) == [f"Post {n} \U0001f680" for n in (1, 2, 3)] and not has_more(view)
        assert extras(view, "Post 3 \U0001f680")[1] == "\U0001f44d 3"
        press(port, session, view, "Open in Browser", "Post 3 \U0001f680")
        press(port, session, view, "Open ann's Blog", "Post 3 \U0001f680")
        press(port, session, view, "Copy URL", "Post 3 \U0001f680")
        assert opened(port) == ["https://ann.hashnode.dev/3", "https://ann.hashnode.dev/"] and copied(port) == "https://ann.hashnode.dev/3"
        press(port, session, view, "Toggle Details", "Post 1 \U0001f680")
        session, view = port.open("my_stories", preferences=settings)
        assert view["root"]["props"]["isShowingDetail"] and "https://bo.hashnode.dev/" in json.dumps(view)
        press(port, session, view, "Open in Browser", "Post 1 \U0001f680")
        assert opened(port)[-1] == "https://bo.hashnode.dev/1"
        _, view = port.open("my_stories", preferences={**settings, "username": "nobody"})
        assert "knows no user “nobody”" in says(view)
        for down in [(402, {}), (200, {"errors": [{"message": "x", "extensions": {"code": "FORBIDDEN"}}]})]:
            site.down = down
            _, view = port.open("my_stories", preferences=settings)
            assert "refused the token" in says(view), says(view)
            action(view, "Open Settings"), action(view, "Read Hashnode's Announcement")


def test_hashnode_says_what_is_gone_and_opens_a_new_story(data):
    page = {"edges": [], "pageInfo": {"hasNextPage": False}}
    site = Site({"POST gql-beta.hashnode.com/": {"data": {"feed": page}}})
    with drive(data, "hashnode", site) as port:
        for command, word in [("featured", "featured"), ("best", "relevant")]:
            session, view = port.open(command)
            assert f"no longer offers the {word} posts" in says(view) and not site.calls
        press(port, session, view, "Open Feed on Hashnode")
        assert opened(port) == ["https://hashnode.com/feed"]
        assert "empty feed" in says(press(port, session, view, "Show Recent Stories"))
        port.open("new_story")
        assert opened(port)[1:] == ["https://hashnode.com/create/story?title=Created%20from%20Tezbar%20%E2%9A%A1%EF%B8%8F"]


# --- pubme ------------------------------------------------------------------------------------

EUTILS = "GET eutils.ncbi.nlm.nih.gov/entrez/eutils/"


def pubmed(many=2):
    def summaries(query, body, headers):
        found = {i: {"title": f"Study {i} of &lt;i&gt;cats&lt;/i&gt;", "authors": [{"name": "Ann A"}, {"name": "Bo B"}], "pubdate": "2026 Dec", "fulljournalname": "Cats", "volume": "1",
                     "articleids": [{"idtype": "doi", "value": f"10.1/a.{i}"}]} for i in query["id"].split(",")}
        return {"result": {"uids": list(found), **found}}
    return Site({
        "GET pubmed.ncbi.nlm.nih.gov/trending/": (200, '<span class="docsum-pmid">11</span><span class="docsum-pmid">12</span>'),
        EUTILS + "esummary.fcgi": summaries,
        EUTILS + "esearch.fcgi": lambda query, body, headers: {"esearchresult": {"count": "5000", "idlist": [str(n) for n in range(100, 100 + min(many, int(query["retmax"])))] if query["term"] != "none" else []}},
        EUTILS + "efetch.fcgi": (200, '<PubmedArticle><MedlineCitation><Abstract><AbstractText Label="AIM">Cats &amp; кошки.</AbstractText></Abstract><CoiStatement>None</CoiStatement></MedlineCitation></PubmedArticle>'),
    })


def test_pubme_searches_and_reads(data):
    key, site = "ncbi-key-0123456789", pubmed(150)
    settings = {"apikey": key, "retmax": "120"}
    with drive(data, "pubme", site, [key]) as port:
        session, view = port.open("index", preferences=settings)
        assert sections(view) == ["Trending Articles"] and rows(view) == ["Study 11 of cats", "Study 12 of cats"]
        view = recovers(port, site, session, lambda: port.search(session, "cats & dogs"))
        sent = site.sent("esearch")[-1][1]
        assert (sent["term"], sent["retmax"], sent["sort"], sent["api_key"]) == ("cats & dogs", "120", "relevance", key)
        assert len(rows(view)) == 100 and has_more(view)
        view = more(port, session)
        assert len(rows(view)) == 120 and not has_more(view)
        view = choose(port, session, view, "pub date")
        assert site.sent("esearch")[-1][1]["sort"] == "pub date"
        press(port, session, view, "Open Search in Browser", "Study 100 of cats")
        assert opened(port) == ["https://pubmed.ncbi.nlm.nih.gov/?term=cats%20%26%20dogs&sort=pubdate"]
        page = press(port, session, view, "Read Abstract", "Study 100 of cats")
        assert "**AIM:** Cats & кошки." in says(page) and "Conflict of Interest" in says(page) and facts(page)["Journal"] == "Cats"
        press(port, session, page, "Open Publisher's Page")
        press(port, session, page, "Open Article in Browser")
        press(port, session, page, "Copy DOI")
        assert opened(port)[1:] == ["https://doi.org/10.1/a.100", "https://pubmed.ncbi.nlm.nih.gov/100/"] and copied(port) == "10.1/a.100"
        back(port, session, page)
        assert "No Articles Found" in says(port.search(session, "none"))
    assert "sci-hub" not in port.seen.lower() and "scihub" not in port.seen.lower()


def test_pubme_keeps_history_and_favourites(data):
    site = pubmed()
    with drive(data, "pubme", site) as port:
        session, view = port.open("index", preferences={"apikey": "0"})
        assert "api_key" not in site.calls[-1][1]
        page = press(port, session, view, "Read Abstract", "Study 11 of cats")
        page = press(port, session, page, "Add to Favourites")
        assert notice(page) == "Added to favourites"
        before = len(site.sent("trending"))
        session, view = port.open("index", preferences={"apikey": "0"})
        assert sections(view) == ["History", "Favourites", "Trending Articles"] and len(site.sent("trending")) == before
        for group, name in [("History", "history"), ("Favourites", "favourites")]:
            port.say["response"] = 0
            press(port, session, view, f"Clear All {group}")
            assert f"All 1 articles are removed from your {name}" in asked(port)[-1]
            port.say["response"] = 1
            view = press(port, session, view, f"Clear All {group}")
            assert group not in sections(view)
        # Without the network the start still opens.
        site.down = (503, "x")
        view = press(port, session, view, "Reload Trending Articles", "Study 11 of cats")
        assert "HTTP 503" in item(view, "Trending articles could not be loaded")["subtitle"] and "Study 11 of cats" in rows(view)
        site.down = None
        view = press(port, session, view, "Reload Trending Articles", "Study 11 of cats")
        assert rows(view) == ["Study 11 of cats", "Study 12 of cats"]


# --- solana-explorer --------------------------------------------------------------------------

ACCOUNT, SIGNATURE = "DezXAZ8z7PnrnRJjz3wXBoRgixCa6xjnB7YaB1pPB263", "5" * 88


def solana():
    keys = [{"pubkey": ACCOUNT, "signer": True, "writable": True}, {"pubkey": "B" * 44, "signer": False, "writable": False}]
    transaction = {"slot": 7, "blockTime": 1700000000, "version": 0, "transaction": {"message": {"recentBlockhash": "hash", "accountKeys": keys}},
                   "meta": {"err": None, "fee": 5000, "preBalances": [2_000_000_000, 0], "postBalances": [1_500_000_000, 499_995_000], "preTokenBalances": [], "postTokenBalances": []}}

    def rpc(query, body, headers):
        return {"result": {
            "getAccountInfo": {"value": {"lamports": 1_500_000_000, "owner": "1" * 32, "executable": False}},
            "getSignaturesForAddress": [{"signature": SIGNATURE[:-3] + f"{n:03}".replace("0", "z"), "slot": n, "memo": "привет" if n == 5 else None, "blockTime": 1700000000} for n in range(1, 131)],
            "getTransaction": transaction,
        }[body["method"]]}
    token = {"id": ACCOUNT, "symbol": "Bonk", "name": "Bonk \U0001f415", "decimals": 5, "isVerified": True, "usdPrice": 0.00002, "mcap": 1.8e9, "stats24h": {"priceChange": -10.0, "buyVolume": 1000, "sellVolume": 500}}
    other = {**token, "id": "C" * 44, "symbol": "DOG", "name": "Bonk friend"}
    return Site({**{f"POST api.{name}.solana.com/": rpc for name in ("mainnet-beta", "testnet", "devnet")}, "GET lite-api.jup.ag/tokens/v2/search": [token, other]})


def test_solana_opens_accounts_and_transactions(data):
    site = solana()
    with drive(data, "solana-explorer", site) as port:
        session, _ = port.open("mainnet")
        view = recovers(port, site, session, lambda: port.search(session, ACCOUNT))
        assert facts(view, "Details")["Balance"] == "1.5 SOL" and len(rows(view)) == 101 and has_more(view)
        view = more(port, session)
        assert len(rows(view)) == 131 and not has_more(view)
        press(port, session, view, "Open in Explorer", "Details")
        assert opened(port) == [f"https://solscan.io/address/{ACCOUNT}?cluster=mainnet-beta"]
        view = press(port, session, view, "View Transaction Details", rows(view)[5])
        assert rows(view) == ["Transaction", ACCOUNT, "B" * 44] and facts(view, "Transaction")["Fee"] == "0.000005 SOL"
        assert facts(view, ACCOUNT)["Balance Change"] == "\u25bc -0.5 SOL"
        view = press(port, session, view, "View Account Details", ACCOUNT)
        assert len(rows(port.search(session, "ПРИВЕТ"))) == 2
        site.table["POST api.testnet.solana.com/"] = {"error": {"code": -32602, "message": "Invalid param"}}
        session, _ = port.open("testnet")
        assert "Solana Could Not Answer" in says(port.search(session, SIGNATURE))
        site.table["POST api.testnet.solana.com/"] = {"result": None}
        assert "Transaction Not Found" in says(press(port, session, port.search(session, SIGNATURE), "Refresh"))


def test_solana_finds_tokens_and_remembers_searches(data):
    site = solana()
    with drive(data, "solana-explorer", site) as port:
        session, view = port.open("mainnet", preferences={"explorer": "SOLANA_BEACH", "maxStorage": "10"})
        assert "Look Something Up" in says(view)
        view = port.search(session, "bonk")
        assert rows(view) == ["Bonk"] and extras(view, "Bonk") == ["Verified"]
        page = press(port, session, view, "View Token Details", "Bonk")
        assert (facts(page)["Price"], facts(page)["Market Cap"], facts(page)["Total Volume (24 hours)"]) == ("$0.00002", "$1.8B", "$1.5k"), facts(page)
        assert facts(page)["Price Change (24 hours)"].startswith("\u25bc -10%")
        press(port, session, page, "Open in Explorer")
        back(port, session, page)
        view = port.search(session, "123")
        press(port, session, view, "Open in Explorer", "Slot #123")
        assert opened(port) == [f"https://solanabeach.io/token/{ACCOUNT}?cluster=mainnet-beta", "https://solanabeach.io/block/123?cluster=mainnet-beta"]
        view = port.search(session, "")
        assert rows(view) == ["123", "Bonk"]
        page = press(port, session, view, "View Token Details", "Bonk")
        view = press(port, session, back(port, session, page), "Forget This Search", "123")
        assert rows(view) == ["Bonk"]
        count = len(site.calls)
        session, view = port.open("devnet")
        assert not rows(view) and "only on the mainnet" in says(port.search(session, "bonk")) and len(site.calls) == count


# --- plexus -----------------------------------------------------------------------------------

@contextmanager
def localhost(data, effects=None):
    """Two web servers of our own, one of them with a page, and a file that says whose they are."""
    file = data / "home" / "system.json"
    file.parent.mkdir()
    page = {"Content-Type": "text/html; charset=utf-8"}
    with web(lambda *_: (200, "<html><title>Лавка &amp; Co</title></html>", page)) as (shop, _), web(lambda *_: (200, {}, {"Content-Type": "application/json"})) as (api, _):
        shop, api = (int(origin.rsplit(":", 1)[1]) for origin in (shop, api))
        program = {"name": "node", "started": "Fri 10:00", "command": "node /w/shop/node_modules/vite/bin/vite.js", "folder": "/w/shop"}

        def write(listeners=None, **programs):
            system = {"listeners": listeners or [{"port": shop, "pid": 501}, {"port": api, "pid": 502}], "programs": {"501": program, "502": program, **programs}, "ended": []}
            file.write_text(json.dumps(system), encoding="utf-8")
        write()
        with drive(data, "plexus", effects=effects) as port:
            port.shop, port.write, port.program = shop, write, program
            port.ended = lambda: json.loads(file.read_text(encoding="utf-8"))["ended"]
            yield port


def test_plexus_lists_web_servers(data):
    with localhost(data) as port:
        session, view = port.open("plexus")
        name, url = "Лавка & Co", f"http://localhost:{port.shop}"
        assert rows(view) == [name] and extras(view, name) == ["Vite", str(port.shop)]
        press(port, session, view, "Open in Browser", name)
        press(port, session, view, "Copy URL", name)
        assert opened(port)[0].rstrip("/") == url and copied(port) == url
        view = press(port, session, view, "Toggle Details", name)
        assert facts(view, name)["Program"] == "node" and facts(view, name)["Project Path"] == "/w/shop"
        session, view = port.open("plexus", preferences={"browserApp": "Firefox"})
        press(port, session, view, "Open in Browser", name)
        assert params_of(port, "host.shell.openWithApp") == [{"path": url, "appPath": "/apps/firefox"}]


def test_plexus_asks_before_it_ends_a_server(data):
    with localhost(data) as port:
        session, view = port.open("plexus")
        port.say["response"] = 0
        press(port, session, view, "Kill Process", "Лавка & Co")
        assert not port.ended() and f"End node on port {port.shop}?" in asked(port)[0] and "process 501" in asked(port)[0]
        port.say["response"] = 1
        view = press(port, session, view, "Kill Process", "Лавка & Co")
        assert port.ended() == [[501, "Fri 10:00", None]] and "No Local Web Servers" in says(view)
        port.write([{"port": port.shop, "pid": 9, "distro": "Ubuntu", **port.program}])
        view = press(port, session, view, "Refresh")
        assert extras(view, "Лавка & Co")[0] == "WSL: Ubuntu"
        press(port, session, view, "Kill Process", "Лавка & Co")
        assert port.ended() == [[9, "Fri 10:00", "Ubuntu"]] and "in Ubuntu" in asked(port)[-1]


def test_plexus_never_ends_another_program(data):
    while_asking = {}

    def confirm(_):
        while_asking["then"]()
        return {"response": 1}
    with localhost(data, {"host.dialog.confirm": confirm}) as port:
        session, view = port.open("plexus")
        changes = [
            (lambda: port.write(**{"501": {**port.program, "started": "Fri 11:00"}}), "Nothing Was Ended"),
            (lambda: port.write(**{"501": {**port.program, "name": "python"}}), "Nothing Was Ended"),
            (lambda: port.write(**{"501": {**port.program, "guard": "Part of the system"}}), "Nothing Was Ended"),
            (lambda: port.write([{"port": port.shop, "pid": 777}], **{"777": port.program}), "Nothing Was Ended"),
        ]
        for change, words in changes:
            port.write()
            while_asking["then"] = change
            view = press(port, session, view, "Kill Process", "Лавка & Co", error=words)
            assert not port.ended()
        port.write(**{"501": {**port.program, "guard": "Part of the system"}})
        view = press(port, session, view, "Refresh", "Лавка & Co")
        assert "Kill Process" not in offers(view, "Лавка & Co")


# --- worktrees --------------------------------------------------------------------------------

SETTINGS = 5  # `--no-pager -c … -c …` come before every command of git.


def scripted(path):
    """A git that records its arguments and answers from a table: the first words of the command,
    then the output or a list of output, error output and exit code. The longest entry that fits
    is taken."""
    path.parent.mkdir(parents=True, exist_ok=True)
    log, table = path.with_suffix(".log"), path.with_suffix(".json")
    log.mkdir(exist_ok=True)
    code = f"""import json, os, sys, time
args = sys.argv[1:]
with open(os.path.join({str(log)!r}, f"{{time.time_ns():020d}}-{{os.getpid()}}"), "w", encoding="utf-8") as file:
    json.dump(args, file)
with open({str(table)!r}, encoding="utf-8") as file:
    answer = json.load(file)
args = args[{SETTINGS}:]
for size in range(len(args), -1, -1):
    found = answer.get(" ".join(args[:size]))
    if found is not None:
        out, err, code = [found, "", 0] if isinstance(found, str) else found
        sys.stdout.buffer.write(out.encode())
        sys.stderr.buffer.write(err.encode())
        sys.exit(code)
sys.exit(9)"""
    if not WINDOWS:
        path.write_text(f"#!{sys.executable}\n{code}", encoding="utf-8")
        path.chmod(0o755)
        return
    from pip._vendor import distlib
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr("__main__.py", code)
    # The windowless kind: no console flashes up, and pipes still work.
    stub = Path(distlib.__file__).with_name("w64.exe").read_bytes()
    python = Path(sys.executable).with_name("pythonw.exe")
    path.with_name(path.name + ".exe").write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())


@contextmanager
def git(data, effects=None):
    data = data.resolve()
    root, program = data / "home" / "repos", data / "bin" / "git"
    app, fix = root / "app", root / "app-fix"
    (app / ".git" / "worktrees").mkdir(parents=True)
    (root / "other" / ".git").mkdir(parents=True)
    fix.mkdir()
    scripted(program)

    def answers(**changes):
        table = {
            "worktree list": f"worktree {app}\nHEAD {'1' * 40}\nbranch refs/heads/main\n\nworktree {fix}\nHEAD {'2' * 40}\nbranch refs/heads/fix/ж\n\n",
            "--no-optional-locks status": "", "worktree remove": "", "worktree add": "", "for-each-ref": "refs/heads/dev\nrefs/heads/main\nrefs/heads/ж\n",
        }
        table.update({name.replace("_", " ").replace("no optional", "--no-optional-locks"): value for name, value in changes.items()})
        program.with_suffix(".json").write_text(json.dumps(table), encoding="utf-8")
    answers()
    with drive(data, "worktrees", effects=effects, path=program.parent) as port:
        port.answers, port.app, port.fix, port.git = answers, str(app), str(fix), program
        port.settings = {"rootDir": str(root)}
        calls = lambda: [json.loads(file.read_text(encoding="utf-8")) for file in sorted(program.with_suffix(".log").iterdir())]
        port.runs = lambda *words: [args[SETTINGS:] for args in calls() if args[SETTINGS:][:len(words)] == list(words)]
        yield port


DIRTY = " M a.txt\0?? новый файл.txt\0"


def test_worktrees_are_listed_and_opened(data):
    with git(data) as port:
        port.answers(worktree_list=["", "fatal: broken", 128])
        session, view = port.open("view", preferences=port.settings)
        assert "fatal: broken" in item(view, "Could not list the worktrees")["subtitle"]
        port.answers(no_optional_status=DIRTY)
        view = press(port, session, view, "Refresh")
        assert rows(view) == ["app-fix"] and extras(view, "app-fix") == ["Dirty"] and item(view, "app-fix")["subtitle"] == "fix/ж @ 2222222"
        press(port, session, view, "Open in Code", "app-fix")
        press(port, session, view, "Open in Terminal", "app-fix")
        assert params_of(port, "host.shell.openWithApp") == [{"path": port.fix, "appPath": "/apps/code"}, {"path": port.fix, "appPath": "/apps/terminal"}]
        press(port, session, view, "Copy Path", "app-fix")
        assert copied(port) == port.fix
        _, view = port.open("view", preferences={"rootDir": port.fix + "-none"})
        assert "Directory Not Found" in says(view)
        port.git.with_suffix(".exe" if WINDOWS else "").unlink()
        _, view = port.open("view", preferences=port.settings)
        assert "Git Is Not Installed" in says(view)
        press(port, _, view, "Get Git")
        assert opened(port) == ["https://git-scm.com/downloads"]


def test_worktrees_ask_before_removing(data):
    answers, meanwhile = [], {"do": lambda: None}

    def confirm(_):
        if len(answers) == 1:
            meanwhile["do"]()
        return {"response": answers.pop(0)}
    with git(data, {"host.dialog.confirm": confirm}) as port:
        session, view = port.open("view", preferences=port.settings)
        answers[:] = [0]
        press(port, session, view, "Remove Worktree", "app-fix")
        assert not port.runs("worktree", "remove") and "app-fix" in asked(port)[0] and "The branch fix/ж and its commits stay." in asked(port)[0]
        answers[:] = [1]
        view = press(port, session, view, "Remove Worktree", "app-fix")
        assert port.runs("worktree", "remove") == [["worktree", "remove", "--", port.fix]] and notice(view).startswith("Removed")
        # Work that was never committed needs a second answer.
        port.answers(no_optional_status=DIRTY)
        answers[:] = [1, 0]
        press(port, session, view, "Remove Worktree", "app-fix")
        assert "новый файл.txt" in asked(port)[-2] and "Delete 2 changed files for good?" in asked(port)[-1]
        answers[:], meanwhile["do"] = [1, 1], lambda: port.answers(no_optional_status=DIRTY + "?? c\0")
        view = press(port, session, view, "Remove Worktree", "app-fix", error="The Files Have Changed")
        assert len(port.runs("worktree", "remove")) == 1
        answers[:], meanwhile["do"] = [1, 1], lambda: None
        view = press(port, session, view, "Remove Worktree", "app-fix")
        assert port.runs("worktree", "remove")[1:] == [["worktree", "remove", "--force", "--", port.fix]] and not answers
        count = len(asked(port))
        port.answers(worktree_list=f"worktree {port.app}\n\nworktree {port.fix}\nHEAD {'2' * 40}\nlocked on a stick\n\n")
        press(port, session, view, "Remove Worktree", "app-fix", error="The Worktree Is Locked")
        assert len(asked(port)) == count and len(port.runs("worktree", "remove")) == 2


def test_worktrees_are_added(data):
    with git(data) as port:
        session, view = port.open("add", preferences=port.settings)
        assert options(view, "repo") == [port.app, str(Path(port.app).with_name("other"))] and fields(view)["start1"]["defaultValue"] == "main"
        typed = {"repo": port.app, "prefix1": "app", "branch": "neu/ж", "start1": "ж"}
        for name, words in [("-D", "Check the Branch Name"), ("a b", "Check the Branch Name"), ("", "Check the Branch Name")]:
            view = press(port, session, view, "Add Worktree", **{**typed, "branch": name}, error=words)
        view = press(port, session, view, "Add Worktree", **{**typed, "prefix1": "../x"}, error="Check the Prefix")
        view = press(port, session, view, "Add Worktree", **{**typed, "start1": "nope"}, error="Choose a Starting Branch")
        view = press(port, session, view, "Add Worktree", **{**typed, "branch": "fix"}, error="The Folder Exists")
        assert not port.runs("worktree", "add")
        port.act(session, "prefix", value="app")
        view = port.act(session, "branch", value="neu/ж")
        target = str(Path(port.app).with_name("app-neu") / "ж")
        summary = [props["text"] for props in items(view, "Form.Description")][-1]
        assert "neu/ж" in summary and "app-neu" in summary, summary
        press(port, session, view, "Add Worktree", **typed)
        assert port.runs("worktree", "add") == [["worktree", "add", "--no-track", "-b", "neu/ж", "--", target, "refs/heads/ж"]]
        assert params_of(port, "host.shell.openWithApp") == [{"path": target, "appPath": "/apps/code"}] and params_of(port, "host.navigation.popToRoot")
        # The next form starts with the last choices.
        session, view = port.open("add", preferences=port.settings)
        assert (fields(view)["prefix1"]["defaultValue"], fields(view)["start1"]["defaultValue"]) == ("app", "ж")
        view = port.act(session, "repo", value=str(Path(port.app).with_name("other")))
        assert (fields(view)["prefix2"]["defaultValue"], fields(view)["start2"]["defaultValue"]) == ("", "main")
        port.answers(worktree_add=["", "fatal: no space", 128])
        press(port, session, view, "Add Worktree", repo=str(Path(port.app).with_name("other")), prefix2="", branch="x", start2="dev", error="Could Not Add the Worktree")


# --- bambu-lab --------------------------------------------------------------------------------

# A certificate made for tests, as every printer makes one for itself.
CERTIFICATE = "MIIBizCCATGgAwIBAgICVngwCgYIKoZIzj0EAwIwOzELMAkGA1UEBhMCTkwxETAPBgNVBAoMCFRlc3QgSHVlMRkwFwYDVQQDDBAwMDE3ODhmZmZlMTIzNDU2MB4XDTE3MDEwMTAwMDAwMFoXDTQ5MDEwMTAwMDAwMFowOzELMAkGA1UEBhMCTkwxETAPBgNVBAoMCFRlc3QgSHVlMRkwFwYDVQQDDBAwMDE3ODhmZmZlMTIzNDU2MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEcAnmV4Gxc1ixA0QNmk7/UEYKP0Zm1vcsS3VAjE4uLttgRB5yuUJ++SrerZjt3X94EPQQszxXnLH7u2PKSiDD6qMlMCMwDAYDVR0TAQH/BAIwADATBgNVHSUEDDAKBggrBgEFBQcDATAKBggqhkjOPQQDAgNIADBFAiAf9q+Hlbk4ygDapVKH+c2WXOXbwRslmfISmtNGSl7+MQIhALmx7V1sfkbnT45cM3VKNEwFYuY4U/rN9Je3kn4U6sum"
CERTIFICATE_KEY = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgEmnCV1ChpvOYO6xtgDYkKuylOnbuf4gYgajtzHTmK26hRANCAARwCeZXgbFzWLEDRA2aTv9QRgo/RmbW9yxLdUCMTi4u22BEHnK5Qn75Kt6tmO3df3gQ9BCzPFecsfu7Y8pKIMPq"
SERIAL, CODE = "00M00A1B2C3D", "12340987"
REPORT = {
    "gcode_state": "RUNNING", "mc_percent": 42, "mc_remaining_time": 65, "layer_num": 3, "total_layer_num": 90, "subtask_name": "Кубик.3mf", "nozzle_temper": 219.9, "bed_temper": 60.0,
    "lights_report": [{"node": "chamber_light", "mode": "on"}],
    "ams": {"ams": [{"id": "0", "tray": [{"id": "0", "tray_type": "PLA", "tray_color": "FF8800FF", "remain": 75}, {"id": "1"}]}]},
}


class Printer:
    """A 3D printer: MQTT and FTP, both over TLS, on two free ports of this computer."""

    def __init__(self, home):
        home.mkdir(exist_ok=True)
        pem = home.parent / "printer.pem"
        pem.write_text("".join(f"-----BEGIN {kind}-----\n{text}\n-----END {kind}-----\n" for kind, text in [("PRIVATE KEY", CERTIFICATE_KEY), ("CERTIFICATE", CERTIFICATE)]))
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(str(pem))
        self.report, self.logins, self.messages, self.accounts, self.partial = REPORT, [], [], {"bblp": CODE}, False
        self.files = {"/cube.gcode.3mf": (b"x" * 2048, "Feb 03 2026"), "/a.gcode": (b"x", "Mar 03 2026"), "/notes.txt": (b"x", "Mar 03 2026"), "/._cube.3mf": (b"x", "Mar 03 2026"), "/cache/old one.3mf": (b"x", "Jan 03 2026")}
        self.lossy, self.active, self.doors = False, 0, []
        ports = {"8883": self.serve(self.mqtt), "990": self.serve(self.ftp)}
        (home / "printer.json").write_text(json.dumps(ports))

    def serve(self, talk):
        door = socket.create_server(("127.0.0.1", 0))
        self.doors.append(door)

        def answer(raw):
            try:
                with self.tls.wrap_socket(raw, server_side=True) as stream:
                    talk(stream)
            except (OSError, EOFError):
                pass
            finally:
                self.active -= 1

        def wait():
            while True:
                try:
                    raw, _ = door.accept()
                except OSError:
                    return
                raw.settimeout(20)
                self.active += 1
                Thread(target=answer, args=(raw,), daemon=True).start()
        Thread(target=wait, daemon=True).start()
        return door.getsockname()[1]

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for door in self.doors:
            door.close()

    def orders(self):
        """Every order that arrived, except the question for the state."""
        until = time.time() + 10
        while self.active and time.time() < until:
            time.sleep(0.02)
        assert not self.active, "a connection stayed open"
        found = [message for topic, message in self.messages if "pushing" not in message]
        assert all(topic.startswith("device/") and topic.endswith("/request") for topic, _ in self.messages)
        self.messages = []
        return found

    def mqtt(self, stream):
        def take(count):
            data = b""
            while len(data) < count:
                part = stream.recv(count - len(data))
                if not part:
                    raise EOFError
                data += part
            return data

        def text(body):
            size = int.from_bytes(body[:2], "big")
            return body[2:2 + size], body[2 + size:]

        def send(kind, body):
            size, length = b"", len(body)
            while True:
                length, low = divmod(length, 128)
                size += bytes([low | (128 if length else 0)])
                if not length:
                    break
            stream.sendall(bytes([kind]) + size + body)
        while True:
            kind, length, shift = take(1)[0], 0, 0
            while True:
                byte = take(1)[0]
                length |= (byte & 127) << shift
                shift += 7
                if byte < 128:
                    break
            body = take(length)
            if kind == 0x10:
                name, rest = text(body)
                assert (name, rest[0], rest[1]) == (b"MQTT", 4, 0b11000010)
                _, rest = text(rest[4:])
                user, rest = text(rest)
                password = text(rest)[0].decode()
                self.logins.append(user.decode())
                good = self.accounts.get(user.decode()) == password
                send(0x20, bytes([0, 0 if good else 5]))
                if not good:
                    return
            elif kind == 0x82:
                topic = text(body[2:])[0].decode()
                send(0x90, body[:2] + b"\0")
            elif kind == 0x30:
                where, raw = text(body)
                message = json.loads(raw)
                self.messages.append((where.decode(), message))
                if "pushing" in message:
                    parts = [{"msg": 1, "command": "push_status", **self.report}] if self.partial else [{"msg": 1, "gcode_state": "IDLE"}, {"msg": 0, **self.report}]
                    for part in parts:
                        content = json.dumps({"print": part}, ensure_ascii=False).encode()
                        send(0x30, len(topic.encode()).to_bytes(2, "big") + topic.encode() + content)
            elif kind == 0xE0:
                return

    def ftp(self, stream):
        lines, door = stream.makefile("rb"), None

        def say(text):
            stream.sendall(text.encode() + b"\r\n")
        say("220-hello\r\n220 ready")
        for line in lines:
            command, _, rest = line.decode().rstrip("\r\n").partition(" ")
            if command == "USER":
                say("331 password please")
            elif command == "PASS":
                say("230 welcome" if rest == self.accounts["bblp"] else "530 no")
            elif command in ("PBSZ", "PROT", "TYPE"):
                say("200 fine")
            elif command == "PASV":
                door = socket.create_server(("127.0.0.1", 0))
                door.settimeout(10)
                # The address of somebody else must not be used.
                say("227 Entering Passive Mode (203,0,113,9,%d,%d)" % divmod(door.getsockname()[1], 256))
            elif command == "LIST" and rest not in ("/", "/cache"):
                door.close()
                say("550 no such folder")
            elif command in ("LIST", "STOR"):
                say("150 here it comes")
                raw, _ = door.accept()
                raw.settimeout(20)
                with self.tls.wrap_socket(raw, server_side=True) as data:
                    if command == "LIST":
                        folder = rest.rstrip("/") + "/"
                        inside = {name[len(folder):]: about for name, about in self.files.items() if name.startswith(folder) and "/" not in name[len(folder):]}
                        listing = ["drwxr-xr-x 1 root root 0 Jan 01 2026 cache", *(f"-rw-rw-rw- 1 root root {len(content)} {date} {name}" for name, (content, date) in inside.items())]
                        data.sendall("".join(f"{one}\r\n" for one in listing).encode())
                    else:
                        content = b""
                        while part := data.recv(65536):
                            content += part
                        self.files[rest] = (content[:len(content) // 2] if self.lossy else content, "Apr 03 2026")
                door.close()
                say("226 done")
            elif command == "QUIT":
                say("221 bye")
                return


LEGACY = {"ipAddress": "192.0.2.7", "accessCode": CODE, "serialNumber": SERIAL}


def test_bambu_adds_edits_and_removes_a_printer(data):
    with Printer(data / "home") as lab, drive(data, "bambu-lab", secrets=[CODE, "wrong-code"]) as port:
        session, view = port.open("bambulab-control")
        assert "No Printers" in says(view)
        form = press(port, session, view, "Add Printer")
        assert "certificate" in json.dumps(form) and fields(form)["code"]["defaultValue"] == ""
        typed = {"name": "Цех \U0001f680", "ip": "192.0.2.7", "serial": SERIAL, "code": "wrong-code", "ams": True}
        for change, words in [({"ip": "https://x/"}, "Check the IP Address"), ({"serial": "a/#"}, "Check the Serial Number"), ({"code": ""}, "Check the Access Code"), ({"name": " "}, "Name Missing")]:
            form = press(port, session, form, "Add Printer", **{**typed, **change}, error=words)
        view = press(port, session, form, "Add Printer", **typed)
        assert "Access Refused" in item(view, "Цех \U0001f680")["subtitle"] and extras(view, "Цех \U0001f680")[0] == "Unavailable"
        # The right code repairs it; the other fields stay.
        form = press(port, session, view, "Edit Printer", "Цех \U0001f680")
        assert fields(form)["ip"]["defaultValue"] == "192.0.2.7"
        view = press(port, session, form, "Save Printer", **{**typed, "code": CODE})
        assert extras(view, "Цех \U0001f680") == ["Printing", "42%", "Nozzle 219.9°C", "Bed 60°C", "Light on"], extras(view, "Цех \U0001f680")
        assert item(view, "Цех \U0001f680")["subtitle"] == "192.0.2.7 · Кубик · 1h05 left · layer 3 of 90"
        # An empty code keeps the saved one.
        form = press(port, session, view, "Edit Printer", "Цех \U0001f680")
        view = press(port, session, form, "Save Printer", **{**typed, "name": "Lab", "code": ""})
        assert extras(view, "Lab")[0] == "Printing" and lab.logins[-1] == "bblp"
        form = press(port, session, view, "Add Printer", "Lab")
        form = press(port, session, form, "Add Printer", **{**typed, "serial": SERIAL.lower(), "code": CODE}, error="Printer Already Added")
        view = back(port, session, form)
        port.say["response"] = 0
        press(port, session, view, "Remove Printer", "Lab")
        port.say["response"] = 1
        view = press(port, session, view, "Remove Printer", "Lab")
        assert not rows(view) and [question.splitlines()[0] for question in asked(port)] == ["Remove Lab?"] * 2
        assert not lab.orders()


def test_bambu_sends_every_order_once(data):
    with Printer(data / "home") as lab, drive(data, "bambu-lab", secrets=[CODE]) as port:
        session, view = port.open("bambulab-control", preferences=LEGACY)
        name = "Bambu Lab Printer"
        assert "Resume Printing" not in offers(view, name) and "Enable Light" not in offers(view, name)
        dangerous = [("Pause Printing", ["pause"]), ("Stop Printing", ["stop"]), ("Preheat for PETG (80 °C / 250 °C)", ["M140 S80\n", "M104 S250\n"])]
        for title, orders in dangerous:
            port.say["response"] = 0
            press(port, session, view, title, name)
            assert not lab.orders(), title
            port.say["response"] = 1
            view = press(port, session, view, title, name)
            assert [message["print"].get("param", message["print"]["command"]) for message in lab.orders()] == orders, title
        assert "Print: Кубик.3mf" in asked(port)[0] and len(asked(port)) == 6
        view = press(port, session, view, "Disable Light", name)
        light = lab.orders()
        assert len(light) == 1 and (light[0]["system"]["led_node"], light[0]["system"]["led_mode"]) == ("chamber_light", "off")
        view = press(port, session, view, "Cool Down", name)
        assert len(lab.orders()) == 2 and len(asked(port)) == 6
        # The clock of the app brings the new state.
        lab.report = {**REPORT, "gcode_state": "PAUSE"}
        view = port.refresh(session)
        assert extras(view, name)[0] == "Paused"
        view = press(port, session, view, "Resume Printing", name)
        assert [message["print"]["command"] for message in lab.orders()] == ["resume"]
        lab.report = {"gcode_state": "FINISH"}
        view = press(port, session, view, "Refresh Printer Status", name)
        assert extras(view, name) == ["Finished"] and "Stop Printing" not in offers(view, name)
        # A removed printer from the settings does not come back.
        view = press(port, session, view, "Remove Printer", name)
        assert not rows(port.open("bambulab-control", preferences=LEGACY)[1])


def test_bambu_shows_the_filaments(data):
    with Printer(data / "home") as lab, drive(data, "bambu-lab", secrets=[CODE]) as port:
        session, view = port.open("bambulab-control", preferences=LEGACY)
        lab.partial = True  # Some printers never send more than the changes.
        view = press(port, session, view, "View AMS Content", "Bambu Lab Printer")
        assert (rows(view), sections(view)) == (["A1", "A2"], ["AMS A"])
        assert (item(view, "A1")["subtitle"], extras(view, "A1"), item(view, "A2")["subtitle"]) == ("PLA", ["#FF8800", "75% left"], "Empty")
        press(port, session, view, "Copy Filament Color", "A1")
        assert copied(port) == "#FF8800"
        lab.partial = False
        for units, words in [({"ams": []}, "No AMS Units"), ({}, "No AMS Data"), ({"ams": [{}]}, "No AMS Slot Data")]:
            lab.report = {**REPORT, "ams": units}
            view = press(port, session, view, "Refresh AMS Status")
            assert words in says(view), says(view)
        lab.accounts["bblp"] = "changed"
        view = press(port, session, view, "Refresh AMS Status")
        assert "Access Refused" in says(view)
        lab.accounts["bblp"], lab.report = CODE, REPORT
        assert rows(press(port, session, view, "Refresh")) == ["A1", "A2"]


def test_bambu_prints_and_uploads_files(data):
    file, junk = data / "Куб 1.3mf", data / "x.stl"
    file.write_bytes(b"cube" * 50_000)
    junk.write_bytes(b"x")
    selected = {"files": [str(junk)]}
    with Printer(data / "home") as lab, drive(data, "bambu-lab", secrets=[CODE], effects={"host.selection.read": lambda _: selected}) as port:
        session, view = port.open("bambulab-print", preferences={**LEGACY, "useAmsDefault": True})
        assert offers(view, "Bambu Lab Printer") == ["Open Printer", "Add Printer", "Edit Printer", "Remove Printer"] and not lab.logins
        lab.accounts["bblp"] = "changed"
        view = press(port, session, view, "Open Printer", "Bambu Lab Printer")
        assert "Access Refused" in says(view)
        lab.accounts["bblp"] = CODE
        view = press(port, session, view, "Refresh")
        assert rows(view) == ["Upload a File", "cube.gcode.3mf", "cache/old one.3mf", "a.gcode"] and extras(view, "cube.gcode.3mf") == ["2 KB", "Feb 03 2026"]
        port.say["response"] = 0
        press(port, session, view, "Print with AMS", "cache/old one.3mf")
        assert not lab.orders() and "cache/old one.3mf" in asked(port)[-1] and "AMS: on" in asked(port)[-1]
        port.say["response"] = 1
        view = press(port, session, view, "Print without AMS", "cache/old one.3mf")
        sent = lab.orders()
        assert len(sent) == 1 and (sent[0]["print"]["url"], sent[0]["print"]["use_ams"]) == ("file:///sdcard/cache/old one.3mf", False)
        assert rows(port.search(session, "CUBE")) == ["Upload a File", "cube.gcode.3mf"]
        # The file selected in the file manager comes first.
        selected["files"] = [str(junk), str(file)]
        view = press(port, session, port.search(session, ""), "Refresh", "a.gcode")
        view = press(port, session, view, "Send to Printer", "Upload Куб 1.3mf")
        assert lab.files["/Куб 1.3mf"][0] == file.read_bytes() and rows(view)[1] == "Куб 1.3mf"
        file.write_bytes(b"new")
        port.say["response"] = 0
        press(port, session, view, "Send to Printer", "Upload Куб 1.3mf")
        assert "Replace the file on the printer?" in asked(port)[-1] and len(lab.files["/Куб 1.3mf"][0]) == 200_000
        port.say["response"] = 1
        form = press(port, session, view, "Choose Another File…", "Upload Куб 1.3mf")
        form = press(port, session, form, "Send to Printer", files=[str(junk)], error="Cannot Send the File")
        form = press(port, session, form, "Send to Printer", files=[], error="No File Chosen")
        form = press(port, session, form, "Send to Printer", files=[str(data / "none.3mf")], error="File Not Found")
        lab.lossy = True
        form = press(port, session, form, "Send to Printer", files=[str(file)], error="The Upload Is Not Complete")
        lab.lossy = False
        view = press(port, session, form, "Send to Printer", files=[str(file)])
        assert lab.files["/Куб 1.3mf"][0] == b"new" and "SD Card" in sections(view)
        assert not lab.orders()


def test_bambu_cloud(data):
    password, code = "cloud-password-1", "246810"
    token = "e30." + base64.urlsafe_b64encode(json.dumps({"username": "u_77"}).encode()).decode().rstrip("=") + ".c2lnbmF0dXJl"

    def login(query, body, headers):
        if "password" in body:
            return {"loginType": "verifyCode"} if body["password"] == password else (400, {"error": "wrong password"})
        return {"accessToken": token} if body["code"] == code else (400, {"code": 2})

    def bind(query, body, headers):
        assert headers["authorization"] == f"Bearer {token}"
        return {"devices": [{"dev_id": SERIAL, "name": "Cloud A1", "dev_product_name": "A1", "online": True}, {"dev_id": "a/#", "name": "odd"}]}
    base = "api.bambulab.com/v1/"
    site = Site({f"POST {base}user-service/user/login": login, f"POST {base}user-service/user/sendemail/code": {}, f"GET {base}iot-service/api/user/bind": bind})
    with Printer(data / "home") as lab, drive(data, "bambu-lab", site, [password, code, token]) as port:
        lab.accounts["u_77"] = token
        session, view = port.open("bambulab-control")
        form = press(port, session, view, "Add Cloud Printer")
        typed = {"region": "global", "email": "somebody@example.org"}
        form = press(port, session, form, "Sign In", **{**typed, "email": "x"}, password=password, error="Check the Email Address")
        form = press(port, session, form, "Sign In", **typed, password="no", error="Could Not Sign In")
        form = press(port, session, form, "Sign In", **typed, password=password)
        assert notice(form).startswith("Code sent") and len(site.sent("sendemail")) == 1
        form = press(port, session, form, "Verify Code", **typed, code="1", error="Wrong Code")
        form = press(port, session, form, "Verify Code", **typed, code=code)
        assert options(form, "serial-u_77") == [SERIAL]
        for down, words in TROUBLES:
            site.down = down
            form = press(port, session, form, "Reload Printers" if form["root"]["type"] == "Form" else "Refresh")
            assert words in says(form), says(form)
        site.down = None
        form = press(port, session, form, "Refresh")
        view = press(port, session, form, "Add Printer", account="u_77", name="", ams=False, **{"serial-u_77": SERIAL})
        assert rows(view) == ["Cloud A1"] and item(view, "Cloud A1")["subtitle"].startswith("Bambu Cloud · Кубик") and lab.logins == ["u_77"]
        assert not {"Stop Printing", "Pause Printing", "Cool Down"} & set(offers(view, "Cloud A1"))
        view = press(port, session, view, "Disable Light", "Cloud A1")
        assert len(lab.orders()) == 1
        assert not rows(port.open("bambulab-print")[1])
        form = press(port, session, view, "Edit Printer", "Cloud A1")
        form = press(port, session, form, "Sign Out of This Account")
        assert "email" in fields(form)
        view = back(port, session, form)
        view = press(port, session, view, "Refresh Printer Status", "Cloud A1")
        assert "sign-in needed" in item(view, "Cloud A1")["subtitle"]


if __name__ == "__main__":
    run(globals())
