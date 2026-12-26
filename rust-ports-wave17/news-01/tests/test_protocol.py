"""Protocol tests for the news-01 lane. Run through tools/verify.py.

Every request goes to a local server with invented data; links, copies, pastes and questions are
answered here. The home folder is temporary, and the PATH holds only the stand-in for the Salesforce
CLI made here. Nothing can reach an account, a browser, the clipboard or an installed program.
"""
from contextlib import contextmanager
from datetime import date, timedelta
import io
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
LONG = "Ж" * 5000


# --- helpers, for the most part those of productivity-11 and developer-tools-08 -----------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data or text, a finished tuple, or a
    function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, start):
        """The bodies of the requests that begin with `start`."""
        return [call[2] for call in self.calls if call[0].startswith(start)]

    def asked(self, start):
        return [call[1] for call in self.calls if call[0].startswith(start)]


@contextmanager
def drive(data, slug, site=None, secrets=(), path=""):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, a host call or a file of the extension."""
    say, home = {"response": 1}, data / "home"
    home.mkdir(exist_ok=True)
    host = {f"host.{name}": True for name in ("shell.open", "settings.open", "clipboard.write", "clipboard.pasteText")}
    host["host.dialog.confirm"] = lambda _: dict(say)
    with web(site or Site({})) as (origin, _):
        port = Port(BINS, LANE, slug, data / "store", host)
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"PATH": str(path), "HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin}
        port.say, port.replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            port.replies.append(reply)
            return reply
        port.request = request
        with port:
            yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in (data / "store").rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def chosen(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]["value"]


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def fields(view):
    """The fields of a form by the name the extension gave them."""
    assert view["root"]["type"] == "Form", says(view)
    return {n["props"]["id"].rsplit("~", 1)[0]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")}


def submit(port, session, view, title, changes=None, error=None):
    """Presses a form action as the app does: with the values of all fields."""
    known = fields(view)
    values = {name: props.get("value", props.get("defaultValue")) for name, props in known.items()}
    for name in changes or {}:
        assert name in known, f"No field {name!r} in {list(known)}"
    values.update(changes or {})
    return port.act(session, action(view, title), error=error, **{known[name]["id"]: value for name, value in values.items()})


def turn(port, session, view, field, value):
    """Changes a field that decides about others."""
    return port.act(session, fields(view)[field]["actionId"], value=value)


def options(view, name):
    ident = fields(view)[name]["id"]
    field = next(n for n in nodes(view["root"]) if n["props"].get("id") == ident)
    return [child["props"]["value"] for child in field["children"]]


def notice(reply):
    """What the app shows for a moment."""
    return " / ".join(": ".join(filter(None, (e.get("title"), e.get("message")))) for e in reply.get("effects") or [])


def facts(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("Metadata.Label")}


def beside(view, row):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return next(n["props"]["markdown"] for n in nodes(root) if n["type"] == "List.Item.Detail")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == "List.Section"}


def notes(view, row):
    return [a.get("text") or a["tag"]["value"] for a in item(view, row)["accessories"]]


def used(port, method):
    return [params for name, params in port.calls if name == "host." + method]


def opened(port):
    return [params["target"] for params in used(port, "shell.open")]


def offers(view, title, row=None):
    ids = item(view, row)["actionIds"] if row else None
    return any(a["title"] == title and (ids is None or a["id"] in ids) for a in view["actions"])


# --- webkit-developer-docs ---------------------------------------------------------------------

def test_webkit(data):
    docs = [{"location": "Layout/Units.html#fixed", "title": "Fixed &lt;units&gt;", "text": "<p>The <code>LayoutUnit</code> class. <a href='Other.html'>More</a></p>"},
            {"location": "Tests.html", "title": "LayoutUnit tests", "text": "<p>Ёлка 🎄</p>"}, {"location": "x", "title": "Heading only", "text": ""}]
    site = Site({"GET docs.webkit.org/search/search_index.json": {"docs": docs}})
    site.down = (503, "busy")
    with drive(data, "webkit-developer-docs", site) as port:
        session, view = port.open("index")
        assert "Service Trouble" in says(view) and len(site.calls) == 2, "a read is tried twice"
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Fixed <units>", "LayoutUnit tests"]
        text = beside(view, "Fixed <units>")
        assert "`LayoutUnit` class" in text and "(https://docs.webkit.org/Layout/Other.html)" in text
        view = port.search(session, "layoutunit")
        assert titles(view) == ["LayoutUnit tests", "Fixed <units>"], "titles come first"
        press(port, session, view, "Open in Browser", "Fixed <units>")
        assert opened(port) == ["https://docs.webkit.org/Layout/Units.html#fixed"]
        assert titles(port.search(session, "ёлка 🎄")) == ["LayoutUnit tests"]
        assert "No Documents Found" in says(port.search(session, LONG))
        site.table["GET docs.webkit.org/search/search_index.json"] = "[" * 100_000
        assert "Unexpected Answer" in says(press(port, session, port.search(session, ""), "Refresh"))


# --- pitchfork ---------------------------------------------------------------------------------

def test_pitchfork(data):
    def card(name, title, artist, genre, best=False):
        return {"url": f"/reviews/albums/{name}/", "dangerousHed": title, "subHed": {"name": artist}, "rubric": [{"name": genre}], "pubDate": "2024-01-02T05:00:00Z", "ratingValue": {"isBestNewMusic": best}}
    state = {"x": {"items": [card("tea", "<em>Tea &amp; Rain</em>", "Анна 🎹", "Jazz", True), card("dust", "Dust", "The Invented", "Rock")]}}
    key = "GET pitchfork.com/reviews/albums/"
    site = Site({key: "<html><body>A new design</body></html>"})
    with drive(data, "pitchfork", site) as port:
        session, view = port.open("reviews")
        assert "Unexpected Page" in says(view)
        press(port, session, view, "Open Pitchfork")
        site.table[key] = f"<script>window.__PRELOADED_STATE__ = {json.dumps(state)};</script>"
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Анна 🎹 --- Tea & Rain", "The Invented --- Dust"]
        row = item(view, "Анна 🎹 --- Tea & Rain")
        assert row["subtitle"] == "Jazz" and row["icon"] == {"source": "★", "tintColor": "#EF4444"} and "ago" in notes(view, row["title"])[0]
        press(port, session, view, "Copy Link", "The Invented --- Dust")
        press(port, session, view, "Open Review", "The Invented --- Dust")
        assert used(port, "clipboard.write") == [{"text": "https://pitchfork.com/reviews/albums/dust/"}]
        assert opened(port) == ["https://pitchfork.com/reviews/albums/", "https://pitchfork.com/reviews/albums/dust/"]
        assert titles(port.search(session, "rock invented")) == ["The Invented --- Dust"]
        assert "No Reviews Found" in says(port.search(session, "zzz"))


# --- forgejo -----------------------------------------------------------------------------------

FORGEJO = {"serverUrl": "https://git.example.com/", "accessToken": "forge-5ecret"}


def repo(number, **extra):
    name = extra.pop("name", f"anna/repo-{number}")
    return {"id": number, "full_name": name, "description": "Проба 🧪", "html_url": f"https://git.example.com/{name}", "language": "Rust", "stars_count": number, "avatar_url": "", **extra}


def test_forgejo_search(data):
    def answer(query, sent, headers):
        assert headers["authorization"] == "token forge-5ecret"
        page = int(query["page"])
        rows = [repo(n) for n in range(1, 21)] if page == 1 else [repo(20), repo(21)]
        return 200, {"ok": True, "data": rows}, {"Link": '<https://git.example.com/x>; rel="next"' if page == 1 else '<https://git.example.com/x>; rel="first"'}
    key = "GET git.example.com/api/v1/repos/search"
    site = Site({key: answer})
    site.down = (302, "", {"Location": "https://evil.example/steal"})
    with drive(data, "forgejo", site, ["forge-5ecret"]) as port:
        session, view = port.open("repo-search", preferences=FORGEJO)
        assert "The Address Has Moved" in says(view) and {call[0] for call in site.calls} == {key}, "the token stays on its server"
        site.down = (401, {"message": "bad token forge-5ecret"})
        view = press(port, session, view, "Refresh")
        assert "Not Accepted" in says(view)
        press(port, session, view, "Open Settings")
        assert used(port, "settings.open")
        site.down = None
        view = port.search(session, "котик & co")
        assert len(titles(view)) == 20 and site.calls[-1][1] == {"q": "котик & co", "sort": "stars", "order": "desc", "limit": "20", "page": "1"}
        view = more(port, session)
        assert len(titles(view)) == 21 and not view["root"]["props"]["pagination"]["hasMore"], "a row on two pages is shown once"
        assert item(view, "anna/repo-3")["subtitle"] == "Проба 🧪" and notes(view, "anna/repo-3") == ["Rust", "★ 3"]
        press(port, session, view, "Open in Browser", "anna/repo-3")
        press(port, session, view, "Copy to Clipboard", "anna/repo-3")
        assert opened(port) == ["https://git.example.com/anna/repo-3"] and used(port, "clipboard.write") == [{"text": "https://git.example.com/anna/repo-3"}]
        view = choose(port, session, view, "least recently updated")
        assert (site.calls[-1][1]["sort"], site.calls[-1][1]["order"]) == ("updated", "asc")
        _, view = port.open("repo-search", preferences=FORGEJO)
        assert chosen(view) == "least recently updated", "the order is remembered"


def test_forgejo_lists(data):
    issue = {"id": 5, "repository": {"full_name": "anna/repo", "html_url": "https://git.example.com/anna/repo"}, "subject": {"title": "Не работает 🙈", "type": "Issue", "html_url": "https://git.example.com/anna/repo/issues/12"}}
    site = Site({"GET git.example.com/api/v1/notifications": [issue, {"id": 6, "subject": None}],
                 "GET git.example.com/api/v1/user/repos": [repo(1), repo(2, name="anna/ёж")], "GET git.example.com/api/v1/user/starred": [repo(9)]})
    with drive(data, "forgejo", site, ["forge-5ecret"]) as port:
        session, view = port.open("notifications", preferences=FORGEJO)
        assert titles(view) == ["Не работает 🙈"] and notes(view, "Не работает 🙈") == ["Issue", "#12"] and site.calls[-1][1]["all"] == "false"
        press(port, session, view, "Open in Browser", "Не работает 🙈")
        press(port, session, view, "Open Source Repository", "Не работает 🙈")
        assert opened(port) == ["https://git.example.com/anna/repo/issues/12", "https://git.example.com/anna/repo"]
        site.table["GET git.example.com/api/v1/notifications"] = []
        assert "No Unread Notifications" in says(press(port, session, view, "Refresh"))
        session, view = port.open("user-repo-search", preferences=FORGEJO)
        assert titles(port.search(session, "ёж")) == ["anna/ёж"]
        view = choose(port, session, port.search(session, ""), "star")
        assert titles(view) == ["anna/repo-9"]
        _, view = port.open("user-repo-search", preferences=FORGEJO)
        assert chosen(view) == "star"


def test_forgejo_address(data):
    site = Site({"GET 192.168.1.10/api/v1/user/repos": [repo(1)]})
    with drive(data, "forgejo", site, ["forge-5ecret"]) as port:
        for bad in ("", "git.example.com", "https://git.example.com@evil.example/", "ftp://a.example", "https://a.example/?x="):
            _, view = port.open("user-repo-search", preferences={**FORGEJO, "serverUrl": bad})
            assert "Server Address" in says(view) and offers(view, "Open Settings"), bad
        _, view = port.open("user-repo-search", preferences={**FORGEJO, "accessToken": ""})
        assert "Access Token Needed" in says(view) and not site.calls
        _, view = port.open("user-repo-search", preferences={**FORGEJO, "serverUrl": "http://192.168.1.10:8080"})
        assert titles(view) == ["anna/repo-1"], "a home server without encryption"


# --- elixir ------------------------------------------------------------------------------------

def elixir_site():
    def entry(kind, title, ref, doc="Does `it`.\n\nMore."):
        return {"type": kind, "title": title, "ref": ref, "doc": doc}
    index = {"items": [entry("function", "Enum.map/2", "Enum.html#map/2"), entry("type", "Enum.t/0", "Enum.html#t:t/0", ""), entry("macro", "Kernel.if/2", "Kernel.html#if/2"),
                       entry("function", "Kernel.</2", "Kernel.html#%3C/2"), entry("module", "Enum", "Enum.html"), entry("function", "Mix.env/0", "Mix.html#env/0")]}
    page = """<section class="detail" id="map/2"><h1>map(enumerable, fun)</h1><section class="docstring"><div class="specs"><pre>map(t(), fun) :: list()</pre></div>
        <p>Makes a list, see <a href="Stream.html#map/2">lazy</a> or <a href="#each/2">each</a>. Ёж 🦔</p></section></section>"""
    return Site({"GET hexdocs.pm/elixir/search.html": '<script src="dist/search_data-AB12.js"></script>', "GET hexdocs.pm/elixir/dist/search_data-AB12.js": "searchData=" + json.dumps(index),
                 "GET hexdocs.pm/elixir/Enum.html": page})


def test_elixir_functions(data):
    site = elixir_site()
    site.down = (500, "down")
    with drive(data, "elixir", site) as port:
        session, view = port.open("search-functions")
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert sections(view) == {"Kernel": ["Kernel.</2", "Kernel.if/2"], "Enum": ["Enum.map/2", "Enum.t/0"]}
        assert item(view, "Enum.map/2")["subtitle"] == "Does it." and notes(view, "Kernel.if/2") == ["Macro"]
        view = choose(port, session, view, "Function")
        assert titles(view) == ["Kernel.</2", "Enum.map/2"]
        view = press(port, session, port.search(session, "enum MAP"), "Show", "Enum.map/2")
        assert "map(t(), fun) :: list()" in says(view) and "see [lazy](https://hexdocs.pm/elixir/Stream.html#map/2) or each. Ёж 🦔" in says(view)
        press(port, session, view, "Copy Function Call")
        press(port, session, view, "Paste Function Call")
        press(port, session, view, "Open in Browser")
        assert used(port, "clipboard.write") == used(port, "clipboard.pasteText") == [{"text": "Enum.map()"}]
        assert opened(port) == ["https://hexdocs.pm/elixir/Enum.html#map/2"]
        view = back(port, session, view)
        assert titles(view) == ["Enum.map/2"]
        assert "Nothing Found" in says(port.search(session, LONG))
        before = len(site.calls)
        _, view = port.open("search-functions")
        assert chosen(view) == "Function" and titles(view) == ["Kernel.</2", "Enum.map/2"] and len(site.calls) == before, "the index is kept for a day"


def test_elixir_modules(data):
    site = elixir_site()
    with drive(data, "elixir", site) as port:
        session, view = port.open("search-modules")
        assert len(titles(view)) == 72 and not site.calls, "the modules need no connection"
        view = port.search(session, "enum")
        press(port, session, view, "Open in Browser", "Enum")
        view = press(port, session, view, "Show", "Enum")
        assert sections(view) == {"Function": ["Enum.map/2"], "Type": ["Enum.t/0"]}
        site.table["GET hexdocs.pm/elixir/Enum.html"] = "<html></html>"
        view = press(port, session, view, "Show", "Enum.map/2")
        assert "Not Found" in says(view)
        back(port, session, view)
        # An index of an earlier day still helps without a connection.
        for file in (data / "store").rglob("*"):
            if file.is_file() and b'"checked"' in file.read_bytes():
                kept = json.loads(file.read_text(encoding="utf-8"))
                kept["checked"] = 5
                file.write_text(json.dumps(kept), encoding="utf-8")
                break
        else:
            raise AssertionError("the index was not kept")
        site.down, before = (500, "down"), len(site.calls)
        _, view = port.open("search-functions")
        assert len(titles(view)) == 4 and len(site.calls) > before
        site.down = None
        port.open("search-functions")
        assert len(site.sent("GET hexdocs.pm/elixir/dist/")) == 1, "the same index is not fetched twice"


# --- send-to-e-reader --------------------------------------------------------------------------

UPLOAD = "POST bookdrop.cc/upload"


def test_sending_a_book(data):
    book = data / "Книга №1 📖.epub"
    book.write_bytes(b"PK\x03\x04 invented book")
    site = Site({UPLOAD: {"success": True, "filename": "Книга №1 📖.kepub.epub", "device": "Kobo", "conversionTool": "Kepubify"}})
    with drive(data, "send-to-e-reader", site) as port:
        session, view = port.open("send-book")
        view = submit(port, session, view, "Send", {"key": "ab", "timeout": "0"}, error="Check the Form")
        assert all("error" in fields(view)[name] for name in ("bookFile", "key", "timeout")) and not site.calls
        view = submit(port, session, view, "Send", {"bookFile": [str(book)], "key": " ab3x ", "timeout": "30", "kindlegen": False, "cropMargins": True})
        assert notice(view) == "Book Sent: Книга №1 📖.kepub.epub is ready on your Kobo, converted with Kepubify"
        assert not port.calls and fields(view)["key"]["defaultValue"] == "", "nothing is asked, and the form is empty again"
        (_, _, body, headers), = site.calls
        assert headers["x-requested-with"] == "XMLHttpRequest" and headers["content-type"].startswith("multipart/form-data")
        parts = [body.index(f'name="{name}"'.encode()) for name in ("key", "kepubify", "pdfcropmargins", "file")]
        assert parts == sorted(parts) and b"AB3X" in body and b"kindlegen" not in body and b"transliteration" not in body and b"PK\x03\x04 invented book" in body
        assert "Книга №1 📖.epub".encode() in body


def test_a_book_is_sent_only_once(data):
    book = data / "book.epub"
    book.write_bytes(b"PK")
    site, seen = Site({}), 0
    values = {"bookFile": [str(book)], "key": "AB3X"}
    with drive(data, "send-to-e-reader", site) as port:
        session, view = port.open("send-book")
        for down, title in (((500, "oops"), "No Confirmation"), ((503, "busy"), "No Confirmation"), ((429, ""), "Too Many Requests"), ((302, "", {"Location": "https://evil.example/"}), "Not Sent"),
                            ((413, "too large"), "Not Sent"), ((400, {"error": "Unknown key AB3X\u202e"}), "Not Sent")):
            site.down, seen = down, seen + 1
            view = submit(port, session, view, "Send", values, error=title)
            assert len(site.calls) == seen and {call[0] for call in site.calls} == {UPLOAD}, (down, "sent again or elsewhere")
        assert notice(view) == "Not Sent: Unknown key AB3X" and fields(view)["key"]["defaultValue"] == "AB3X"
        with open(book, "wb") as file:
            file.truncate(50 * 1024 * 1024 + 1)
        view = submit(port, session, view, "Send", values, error="Check the Form")
        assert "50 MB" in fields(view)["bookFile"]["error"]
        view = submit(port, session, view, "Send", {**values, "bookFile": [str(data / "gone.epub")]}, error="Check the Form")
        assert "error" in fields(view)["bookFile"] and len(site.calls) == seen


# --- miniflux ----------------------------------------------------------------------------------

MINIFLUX = {"baseUrl": "https://rss.example.com/", "apiKey": "mini-5ecret", "readwiseToken": "wise-5ecret"}
RSS = "rss.example.com/v1"


def feed_entry(number, title, category="Новости", status="unread", starred=False):
    return {"id": number, "title": title, "url": f"https://blog.example/{number}", "status": status, "starred": starred,
            "content": f"<p>Text <b>{number}</b></p><script>alert(1)</script>", "feed": {"title": "Блог", "category": {"title": category}}}


def miniflux_site():
    entries = {n: feed_entry(n, title, category) for n, title, category in ((1, "Кот 🐈", "Новости"), (2, "Second", "Tech"), (3, "Third", "Tech"))}

    def listing(query, sent, headers):
        assert headers["x-auth-token"] == "mini-5ecret"
        found = [e for e in entries.values() if query.get("search", "").lower() in e["title"].lower() and query.get("status") in (None, e["status"])]
        return {"total": len(found), "entries": found}

    def mark(query, sent, headers):
        for number in sent["entry_ids"]:
            entries[number]["status"] = sent["status"]
        return 204, ""

    def star(query, sent, headers):
        entries[1]["starred"] = not entries[1]["starred"]
        return 204, ""
    site = Site({f"GET {RSS}/entries": listing, f"PUT {RSS}/entries": mark, f"PUT {RSS}/entries/1/bookmark": star, f"PUT {RSS}/feeds/refresh": (204, ""),
                 f"GET {RSS}/categories": [{"id": 4, "title": "Новости"}, {"id": 5, "title": "Tech"}],
                 f"GET {RSS}/entries/1/fetch-content": {"content": "<h2>Whole</h2><p>Article</p>"}})
    site.entries = entries
    return site


def test_miniflux_recent(data):
    site = miniflux_site()
    site.down = (502, "bad gateway")
    with drive(data, "miniflux", site, ["mini-5ecret", "wise-5ecret"]) as port:
        session, view = port.open("read-recent-entries", preferences={**MINIFLUX, "feedLimit": "3"})
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Кот 🐈", "Second", "Third"] and site.asked(f"GET {RSS}/entries")[-1] == {"status": "unread", "direction": "desc", "limit": "3"}
        assert "Text **1**" in beside(view, "Кот 🐈") and "alert" not in beside(view, "Кот 🐈")
        press(port, session, view, "Open in Miniflux", "Second")
        press(port, session, view, "Open in Browser with Original URL", "Second")
        assert opened(port) == ["https://rss.example.com/unread/entry/2", "https://blog.example/2"]
        view = press(port, session, view, "Star", "Кот 🐈")
        assert notice(view) == "Starred: Кот 🐈" and offers(view, "Unstar", "Кот 🐈")
        view = press(port, session, view, "Read the Original Content", "Кот 🐈")
        assert "## Whole" in says(view) and "Article" in says(view) and site.entries[1]["status"] == "read"
        view = press(port, session, back(port, session, view), "Refresh")
        assert titles(view) == ["Second", "Third"]
        view = choose(port, session, view, "Tech")
        assert titles(view) == ["Second", "Third"]
        view = press(port, session, view, "Mark as Read", "Second")
        assert titles(view) == ["Third"] and notice(view) == "Marked as Read: Second"
        view = press(port, session, view, "Mark Page as Read", "Third")
        assert "No Unread Entries" in says(view) and site.sent(f"PUT {RSS}/entries") == [None, *({"entry_ids": [n], "status": "read"} for n in (1, 2, 3))]
        view = press(port, session, view, "Refresh All Feeds")
        assert notice(view).startswith("Feeds Are Being Refreshed")


def test_miniflux_changes_are_sent_once(data):
    site = miniflux_site()
    with drive(data, "miniflux", site, ["mini-5ecret", "wise-5ecret"]) as port:
        session, view = port.open("read-recent-entries", preferences=MINIFLUX)
        for title, key in (("Star", f"PUT {RSS}/entries/1/bookmark"), ("Mark as Read", f"PUT {RSS}/entries"), ("Save to Readwise Reader", "POST readwise.io/api/v3/save/"), ("Refresh All Feeds", f"PUT {RSS}/feeds/refresh")):
            for down, words in (((503, "busy"), "No Confirmation"), ((302, "", {"Location": "https://evil.example/"}), "The Address Has Moved")):
                site.down, before = down, len(site.calls)
                view = port.act(session, action(view, title, item(view, "Кот 🐈")), error=words)
                assert [call[0] for call in site.calls[before:]] == [key], (title, down)
        assert titles(view) == ["Кот 🐈", "Second", "Third"] and offers(view, "Star", "Кот 🐈"), "a failure changes nothing on screen"
        site.down = None
        for status, words in ((201, "Saved"), (200, "Already Saved")):
            site.table["POST readwise.io/api/v3/save/"] = (status, {"id": "x"})
            view = press(port, session, view, "Save to Readwise Reader", "Кот 🐈")
            assert notice(view).startswith(words + ":")
        _, _, sent, headers = site.calls[-1]
        assert sent == {"url": "https://blog.example/1"} and headers["authorization"] == "Token wise-5ecret" and "x-auth-token" not in headers
        session, view = port.open("read-recent-entries", preferences={**MINIFLUX, "readwiseToken": ""})
        port.act(session, action(view, "Save to Readwise Reader"), error="Readwise Access Token Needed")


def test_miniflux_search(data):
    site = miniflux_site()
    site.entries[2]["status"] = "read"
    with drive(data, "miniflux", site, ["mini-5ecret", "wise-5ecret"]) as port:
        _, view = port.open("search", preferences=MINIFLUX)
        assert "Search Your Feeds" in says(view) and not site.calls
        port.open("read-recent-entries", preferences=MINIFLUX)
        session, view = port.open("search", preferences={**MINIFLUX, "searchLimit": "50"})
        assert sections(view) == {"Latest Entries": ["Кот 🐈", "Third"]}, "the entries of the last visit"
        view = port.search(session, "s & кот?")
        assert "No Results Found" in says(view) and site.calls[-1][1] == {"search": "s & кот?", "limit": "50"}
        view = port.search(session, "кот")
        assert sections(view) == {"1 result found": ["Кот 🐈"]}
        view = choose(port, session, view, "starred")
        assert "No Results Found" in says(view)
        view = choose(port, session, view, "unread")
        view = press(port, session, view, "Mark as Read", "Кот 🐈")
        assert "No Results Found" in says(view) and site.entries[1]["status"] == "read"
        site.down = (200, "<html>log in</html>")
        assert "Unexpected Answer" in says(port.search(session, "x"))
        site.down = None
        assert titles(choose(port, session, port.search(session, "second"), "all")) == ["Second"]
        _, view = port.open("search", preferences={**MINIFLUX, "baseUrl": "https://other.example.com"})
        assert "Search Your Feeds" in says(view), "entries of another server are not shown"
        _, view = port.open("read-recent-entries", preferences={**MINIFLUX, "feedLimit": "many"})
        assert "Check the Number of Entries" in says(view) and offers(view, "Open Settings")


def test_miniflux_subscribes(data):
    site = miniflux_site()
    found = [{"url": "https://blog.example/feed.xml", "title": "Блог 📰", "type": "rss"}, {"url": "javascript:1", "title": "x", "type": "rss"}, {"url": "https://blog.example/atom.xml", "title": "", "type": "atom"}]
    site.table[f"POST {RSS}/discover"] = found
    with drive(data, "miniflux", site, ["mini-5ecret", "wise-5ecret", "feed p4ss"]) as port:
        session, view = port.open("add-subscription", preferences=MINIFLUX)
        assert options(view, "category_id") == ["4", "5"]
        view = submit(port, session, view, "Find a Feed", {"url": "blog.example"}, error="Check the Form")
        assert "error" in fields(view)["url"] and not site.sent("POST")
        form = submit(port, session, view, "Find a Feed", {"url": "https://blog.example/", "category_id": "5"})
        assert options(form, "feed_url") == ["https://blog.example/feed.xml", "https://blog.example/atom.xml"] and "password" not in fields(form)
        form = turn(port, session, form, "enableAdvance", True)
        values = {"feed_url": "https://blog.example/atom.xml", "crawler": True, "username": "анна", "password": "feed p4ss"}
        site.table[f"POST {RSS}/feeds"] = (400, {"error_message": "Cannot log in with feed p4ss"})
        form = submit(port, session, form, "Subscribe", values, error="Request Refused")
        assert "Cannot log in with" in notice(form) and len(site.sent(f"POST {RSS}/feeds")) == 1
        site.table[f"POST {RSS}/feeds"] = (500, {"error_message": "database"})
        form = submit(port, session, form, "Subscribe", values, error="No Confirmation")
        assert len(site.sent(f"POST {RSS}/feeds")) == 2, "never sent twice by itself"
        site.table[f"POST {RSS}/feeds"] = (201, {"feed_id": 9})
        view = submit(port, session, form, "Subscribe", values)
        assert notice(view) == "Subscribed: https://blog.example/atom.xml" and "url" in fields(view)
        body = site.sent(f"POST {RSS}/feeds")[-1]
        assert body == {"feed_url": "https://blog.example/atom.xml", "category_id": 5, "crawler": True, "fetch_via_proxy": False, "ignore_http_cache": False, "disabled": False, "username": "анна", "password": "feed p4ss"}
        site.table[f"POST {RSS}/discover"] = []
        submit(port, session, view, "Find a Feed", {"url": "https://none.example/"}, error="No Feeds Found")


def test_miniflux_without_a_view(data):
    site = miniflux_site()
    with drive(data, "miniflux", site, ["mini-5ecret", "wise-5ecret"]) as port:
        _, reply = port.open("open-miniflux", preferences=MINIFLUX)
        assert reply["mode"] == "no-view" and opened(port) == ["https://rss.example.com/"] and not site.calls, (reply, port.calls)
        port.open("refresh-all-feeds", preferences=MINIFLUX)
        assert [call[0] for call in site.calls] == [f"PUT {RSS}/feeds/refresh"]
        site.down = (500, "x")
        port.open("refresh-all-feeds", preferences=MINIFLUX, error="may have arrived all the same")
        assert len(site.calls) == 2
        site.down = None
        port.open("refresh-all-feeds", preferences=MINIFLUX)
        port.open("open-miniflux", preferences={**MINIFLUX, "baseUrl": "file:///srv/x"}, error="has to look like")


# --- hardcover ---------------------------------------------------------------------------------

HARD = {"api_key": "Bearer hard-5ecret"}
API = "POST api.hardcover.app/v1/graphql"


def novel(number, title, **extra):
    return {"id": number, "title": title, "slug": f"book-{number}", "description": "О чае 🍵\n<b>x</b>", "release_date": "2020-02-02", "rating": 4.126, "ratings_count": 9, "image": {"url": "https://img.example/a.jpg"},
            "contributions": [{"author": {"name": "Анна Чай"}}], "taggings": [{"tag": {"tag": "Fiction"}}], "featured_book_series": {"position": 1.5, "series": {"name": "Cups", "slug": "cups"}}, **extra}


class Library(Site):
    """A small Hardcover with one account."""

    def __init__(self):
        super().__init__({API: self.answer})
        # A search names the genres in another way than a shelf does.
        self.books = {n: novel(n, t) for n, t in ((1, "Чай и дождь ☔"), (2, "Dust"))}
        self.shelf = {1: {"id": 100, "status": 1, "rating": None}}
        self.lists = {30: {"name": "Любимое ❤", "books": {500: 1}}, 31: {"name": "Later", "books": {}}}
        self.changes = []

    def answer(self, query, sent, headers):
        assert headers["authorization"] == "Bearer hard-5ecret"
        text, given = sent["query"], sent["variables"]
        if text.startswith("mutation"):
            self.changes.append((text.split("(")[0].split()[1], given))
            return {"data": self.change(text, given)}
        named = [{"id": key, "slug": f"list-{key}", "name": one["name"], "books_count": len(one["books"])} for key, one in self.lists.items()]
        if "search(" in text:
            page = given["page"]
            hits = [{"document": {**self.books[page], "id": str(page), "genres": ["Fiction"], "taggings": None}}] if page <= 2 else []
            return {"data": {"search": {"results": {"found": 26, "hits": hits}}}}
        if "query Own" in text:
            mine = self.shelf.get(given["book"])
            names = {1: "Want to Read", 2: "Currently Reading", 3: "Read", 5: "Did Not Finish"}
            user = [{"id": mine["id"], "rating": mine["rating"], "user_book_status": {"status": names.get(mine["status"])}}] if mine else []
            on = [{"id": entry, "list": {"id": key, "name": one["name"]}} for key, one in self.lists.items() for entry, book in one["books"].items() if book == given["book"]]
            return {"data": {"books": [{"user_books": user, "list_books": on}]}}
        if "query Shelf" in text:
            return {"data": {"me": [{"user_books": [{"id": one["id"], "book": self.books[book]} for book, one in self.shelf.items() if one["status"] == given["status"]]}]}}
        if "query Books" in text:
            one = self.lists.get(given["list"])
            return {"data": {"me": [{"lists": [{"list_books": [{"id": entry, "book": self.books[book]} for entry, book in one["books"].items()]}] if one else []}]}}
        return {"data": {"me": [{"id": 7, "username": "anna", "lists": named}]}}

    def change(self, text, given):
        if "insert_user_book" in text:
            mine = self.shelf.setdefault(given["book"], {"id": 100 + given["book"], "status": None, "rating": None})
            if "status" in given:
                mine["status"] = given["status"]
            else:
                mine["rating"] = float(given["rating"]) if given["rating"] else None
            return {"insert_user_book": {"id": mine["id"], "error": None}}
        if "delete_user_book" in text:
            self.shelf = {book: one for book, one in self.shelf.items() if one["id"] != given["id"]}
            return {"delete_user_book": {"id": given["id"]}}
        if "insert_list_book" in text:
            self.lists[given["list"]]["books"][501] = given["book"]
            return {"insert_list_book": {"id": 501}}
        if "delete_list_book" in text:
            for one in self.lists.values():
                one["books"].pop(given["id"], None)
            return {"delete_list_book": {"id": given["id"]}}
        if "insert_list" in text:
            self.lists[32] = {"name": given["name"], "books": {}}
            return {"insert_list": {"errors": [], "id": 32}}
        del self.lists[given["id"]]
        return {"delete_list": {"success": True}}


def test_hardcover_search(data):
    site = Library()
    with drive(data, "hardcover", site, ["hard-5ecret"]) as port:
        _, view = port.open("search-books", preferences={"api_key": "Bearer "})
        assert "API Key Needed" in says(view) and offers(view, "Open Settings") and not site.calls
        session, view = port.open("search-books", preferences=HARD)
        assert "Search Books" in says(view) and not site.calls
        site.down = (401, {"error": "bad key hard-5ecret"})
        view = port.search(session, "чай")
        assert "Not Accepted" in says(view) and offers(view, "Open Settings")
        site.down = (200, {"errors": [{"message": "field x not found"}]})
        view = press(port, session, view, "Refresh")
        assert "field x not found" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Чай и дождь ☔"] and item(view, "Чай и дождь ☔")["subtitle"] == "Анна Чай • #1.5 in Cups"
        assert site.calls[-1][2]["variables"] == {"query": "чай", "page": 1, "size": 25}
        view = more(port, session)
        assert titles(view) == ["Чай и дождь ☔", "Dust"] and not view["root"]["props"]["pagination"]["hasMore"]
        press(port, session, view, "View on Hardcover", "Dust")
        assert opened(port) == ["https://hardcover.app/books/book-2"]


def test_hardcover_details(data):
    site = Library()
    with drive(data, "hardcover", site, ["hard-5ecret"]) as port:
        session, _ = port.open("search-books", preferences=HARD)
        view = press(port, session, port.search(session, "чай"), "Show Details", "Чай и дождь ☔")
        assert facts(view) == {"Added to List(s)": "Любимое ❤", "Reading Status": "Want to Read", "Series": "#1.5 in Cups", "Release date": "2020-02-02", "Average Rating": "★4.13 • 9 Ratings", "Genres": "Fiction"}
        assert "О чае 🍵" in says(view) and "https://img.example/a.jpg" in says(view)
        press(port, session, view, "View Series on Hardcover")
        assert opened(port) == ["https://hardcover.app/series/cups"]
        view = press(port, session, view, "Update Reading Status")
        assert titles(view) == ["Want to Read", "Currently Reading", "Read", "Did Not Finish"]
        view = press(port, session, view, "Update Reading Status", "Read")
        assert notice(view) == "Reading Status Updated: Read" and facts(view)["Reading Status"] == "Read"
        view = press(port, session, view, "Update Rating")
        assert titles(view) == ["Remove rating", "0.5", "1", "1.5", "2", "2.5", "3", "3.5", "4", "4.5", "5"]
        view = press(port, session, view, "Update Rating", "4.5")
        assert facts(view)["Your Rating"] == "★4.50"
        view = press(port, session, press(port, session, view, "Update Rating"), "Update Rating", "Remove rating")
        assert "Your Rating" not in facts(view)
        view = press(port, session, view, "Add Book to List")
        assert titles(view) == ["Later"], "only lists without the book"
        view = press(port, session, view, "Add Book to List", "Later")
        assert facts(view)["Added to List(s)"] == "Любимое ❤, Later" and not offers(view, "Add Book to List")
        view = press(port, session, view, "Remove Book from List")
        view = press(port, session, view, "Remove Book from List", "Любимое ❤")
        assert facts(view)["Added to List(s)"] == "Later"
        assert site.changes == [("Status", {"book": 1, "status": 3}), ("Rating", {"book": 1, "rating": "4.5"}), ("Rating", {"book": 1, "rating": ""}), ("Add", {"list": 31, "book": 1}), ("Drop", {"id": 500})]
        port.say["response"] = 0
        press(port, session, view, "Remove")
        assert len(site.changes) == 5 and site.shelf
        port.say["response"] = 1
        view = press(port, session, view, "Remove")
        assert not site.shelf and "Reading Status" not in facts(view)
        site.down = (500, "x")
        view = press(port, session, view, "Refresh")
        assert "could not be loaded" in says(view) and "О чае 🍵" in says(view), "the book itself stays readable"


def test_hardcover_shelves(data):
    site = Library()
    with drive(data, "hardcover", site, ["hard-5ecret"]) as port:
        for command, status in (("want-to-read-books", 1), ("currently-reading-books", 2), ("read-books", 3), ("did-not-finish-books", 5)):
            site.shelf = {2: {"id": 102, "status": status, "rating": None}}
            session, view = port.open(command, preferences=HARD)
            assert titles(view) == ["Dust"], command
        assert "No Books Found" in says(port.search(session, LONG))
        view = port.search(session, "анна dust")
        port.say["response"] = 0
        press(port, session, view, "Remove", "Dust")
        assert not site.changes
        port.say["response"] = 1
        # A failure in the middle of a change: nobody knows whether it arrived, so it is not repeated.
        site.down, before = (502, "x"), len(site.calls)
        view = port.act(session, action(view, "Remove", item(view, "Dust")), error="No Confirmation")
        assert len(site.calls) == before + 1
        site.down = (200, {"data": {"delete_user_book": None}})
        view = port.act(session, action(view, "Remove", item(view, "Dust")), error="Not Changed")
        site.down = None
        view = press(port, session, port.search(session, ""), "Update Reading Status", "Dust")
        view = press(port, session, view, "Update Reading Status", "Currently Reading")
        assert "No Books Yet" in says(view), "it moved to another shelf"
        site.down = (429, "")
        view = press(port, session, view, "Refresh")
        assert "Too Many Requests" in says(view)
        site.down = None
        press(port, session, view, "Refresh")


def test_hardcover_lists(data):
    site = Library()
    with drive(data, "hardcover", site, ["hard-5ecret"]) as port:
        session, view = port.open("manage-lists", preferences=HARD)
        assert titles(view) == ["Любимое ❤", "Later"] and item(view, "Любимое ❤")["subtitle"] == "1 book"
        press(port, session, view, "View on Hardcover", "Later")
        assert opened(port) == ["https://hardcover.app/@anna/lists/list-31"]
        view = press(port, session, view, "Show Books", "Любимое ❤")
        assert titles(view) == ["Чай и дождь ☔"]
        port.say["response"] = 0
        press(port, session, view, "Remove Book", "Чай и дождь ☔")
        assert not site.changes
        port.say["response"] = 1
        view = press(port, session, view, "Remove Book", "Чай и дождь ☔")
        assert "No Books Yet" in says(view) and site.changes == [("Drop", {"id": 500})]
        view = back(port, session, view)
        assert item(view, "Любимое ❤")["subtitle"] == "0 books", "the list below was loaded again"
        view = submit(port, session, press(port, session, view, "Create List", "Later"), "Create List", error="Check the Form")
        assert "error" in fields(view)["name"]
        view = submit(port, session, view, "Create List", {"name": "Новый 📚", "privacy_setting_id": "3", "default_view": "Shelf", "ranked": True, "description": "a\nb"})
        assert "Новый 📚" in titles(view)
        assert site.changes[-1] == ("Create", {"name": "Новый 📚", "view": "Shelf", "about": "a\nb", "privacy": 3, "ranked": True})
        port.say["response"] = 0
        press(port, session, view, "Delete List", "Later")
        assert 31 in site.lists
        port.say["response"] = 1
        view = press(port, session, view, "Delete List", "Later")
        assert "Later" not in titles(view) and 31 not in site.lists
        assert "Later" in used(port, "dialog.confirm")[-1]["message"]
        session, view = port.open("create-list", preferences=HARD)
        site.down, before = (500, "x"), len(site.calls)
        view = submit(port, session, view, "Create List", {"name": "Once"}, error="No Confirmation")
        assert len(site.calls) == before + 1 and fields(view)["name"]["defaultValue"] == "Once"
        site.down = None
        view = submit(port, session, view, "Create List")
        assert notice(view) == "List Created: Once" and fields(view)["name"]["defaultValue"] == ""


# --- multi-force -------------------------------------------------------------------------------

def scripted(path):
    """A program that records its arguments and answers from a table: the first words of the
    arguments, then the output or a list of output, error output and exit code."""
    path.parent.mkdir(parents=True, exist_ok=True)
    log, store = path.with_suffix(".log"), path.with_suffix(".json")
    log.mkdir(exist_ok=True)
    store.write_text("{}", encoding="utf-8")
    code = f"""import json, os, sys, time
args = sys.argv[1:]
with open(os.path.join({str(log)!r}, f"{{time.time_ns():020d}}-{{os.getpid()}}"), "w", encoding="utf-8") as file:
    json.dump(dict(args=args, quiet=os.environ.get("SF_DISABLE_LOG_FILE")), file)
with open({str(store)!r}, encoding="utf-8") as file:
    answer = json.load(file)
for size in range(len(args), -1, -1):
    found = answer.get(" ".join(args[:size]))
    if found is not None:
        out, err, code = [found, "", 0] if isinstance(found, str) else found
        sys.stdout.buffer.write(out.encode())
        sys.stderr.buffer.write(err.encode())
        sys.exit(code)
sys.stderr.write("no answer for " + ascii(args))
sys.exit(9)"""
    if not WINDOWS:
        path.write_text(f"#!{sys.executable}\n{code}", encoding="utf-8")
        path.chmod(0o755)
        return path
    from pip._vendor import distlib
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr("__main__.py", code)
    # The windowless kind: no console flashes up, and pipes still work.
    stub = Path(distlib.__file__).with_name("w64.exe").read_bytes()
    python = Path(sys.executable).with_name("pythonw.exe")
    path.with_name(path.name + ".exe").write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())
    return path


class Cli:
    """The stand-in for the Salesforce CLI."""

    def __init__(self, folder):
        self.path, self.table = scripted(folder / "sf"), {}

    def say(self, words, result=None, wrong=None, raw=None):
        answer = {"status": 1, "name": "Error", "message": wrong} if wrong else {"status": 0, "result": result, "warnings": []}
        self.table[words] = raw or [json.dumps(answer), "", 1 if wrong else 0]
        self.path.with_suffix(".json").write_text(json.dumps(self.table), encoding="utf-8")

    def orgs(self, *orgs, ends=None):
        self.say("org list auth", [{"username": f"{alias}@x.test", "alias": alias, "instanceUrl": f"https://{alias}.my.example", "accessToken": "00D-5ecret"} for alias in orgs])
        self.say("org list --all", {"scratchOrgs": [{"username": f"{alias}@x.test", "expirationDate": end} for alias, end in (ends or {}).items()]})

    def runs(self, *words):
        found = [json.loads(file.read_text(encoding="utf-8")) for file in sorted(self.path.with_suffix(".log").iterdir())]
        assert all(one["quiet"] == "true" for one in found)
        return [one["args"] for one in found if one["args"][:len(words)] == list(words)]


def awaited(port, session, title, limit=20):
    """Refreshes as the app does, until the background check has put this row on screen."""
    end = time.monotonic() + limit
    while time.monotonic() < end:
        view = port.refresh(session)
        if "root" in view and title in titles(view):
            return view
        time.sleep(0.1)
    raise AssertionError(f"{title} did not appear")


def test_multi_force_without_the_cli(data):
    with drive(data, "multi-force", path=data / "empty") as port:
        session, view = port.open("index")
        assert "Salesforce CLI Needed" in says(view)
        press(port, session, view, "Get the Salesforce CLI")
        assert opened(port) == ["https://developer.salesforce.com/tools/salesforcecli"]
        cli = Cli(data / "empty")
        cli.say("org list auth", wrong="The auth file is damaged")
        view = press(port, session, view, "Refresh")
        assert "The auth file is damaged" in says(view)
        cli.say("org list auth", raw=["", "node: not found", 127])
        view = press(port, session, view, "Refresh")
        assert "node: not found" in says(view)
        cli.orgs()
        view = press(port, session, view, "Refresh")
        assert "Welcome to MultiForce" in says(view) and offers(view, "Add")


def test_multi_force_opens_orgs(data):
    cli, soon, gone = Cli(data / "bin"), date.today() + timedelta(days=3), date.today() - timedelta(days=1)
    cli.orgs("dev", "альфа", "scratch", ends={"scratch": str(soon), "dev": str(gone)})
    with drive(data, "multi-force", path=data / "bin", secrets=["00D-5ecret"]) as port:
        session, view = port.open("index")
        assert sections(view) == {"Miscellaneous Orgs": ["dev", "scratch", "альфа"]}
        assert notes(view, "scratch") == ["Scratch org expires in 3 days"] and notes(view, "dev") == ["Scratch org has expired"] and notes(view, "альфа") == []
        cli.say("org open", wrong="Session expired, log in again")
        view = port.act(session, action(view, "Open", item(view, "scratch")), error="Salesforce CLI")
        assert "Session expired" in notice(view) and not port.calls
        cli.say("org open", {"url": "http://scratch.my.example/secur/frontdoor.jsp?sid=0ne-time"})
        view = port.act(session, action(view, "Open", item(view, "scratch")), error="Unexpected Answer")
        cli.say("org open", {"url": "https://scratch.my.example/secur/frontdoor.jsp?sid=0ne-time", "username": "x"})
        view = press(port, session, view, "Open", "scratch")
        assert opened(port) == ["https://scratch.my.example/secur/frontdoor.jsp?sid=0ne-time"]
        assert cli.runs("org", "open")[-1] == ["org", "open", "--target-org=scratch@x.test", "--path=/lightning/page/home", "--url-only", "--json"]
        assert sections(view) == {"Recently Used": ["scratch"], "Miscellaneous Orgs": ["dev", "scratch", "альфа"]}
        view = press(port, session, view, "Open Setup", "альфа")
        assert notice(view) == "Opened in Browser: альфа Setup" and "--path=/lightning/setup/SetupOneHome/home" in cli.runs("org", "open")[-1]
        assert sections(view)["Recently Used"] == ["альфа", "scratch"]
        assert "0ne-time" not in json.dumps(port.replies), "the address that logs in is never shown"
        assert titles(port.search(session, "альф")) == ["альфа", "альфа"]
        assert "No Orgs Found" in says(port.search(session, "zzz"))


def test_multi_force_adds_and_edits(data):
    cli = Cli(data / "bin")
    cli.orgs()
    with drive(data, "multi-force", path=data / "bin", secrets=["00D-5ecret", "refresh-5ecret"]) as port:
        session, view = port.open("index")
        form = press(port, session, view, "Add")
        assert "url" not in fields(form) and "customPath" not in fields(form) and "newSectionName" not in fields(form)
        form = turn(port, session, form, "type", "custom")
        form = turn(port, session, form, "openToPath", "Custom")
        form = turn(port, session, form, "section", "New Section")
        form = submit(port, session, form, "Add", {"url": "http://a.example", "color": "red", "customPath": "x", "alias": "a,b"}, error="Check the Form")
        assert all("error" in fields(form)[name] for name in ("url", "color", "customPath", "newSectionName", "alias")) and not cli.runs("org", "login")
        values = {"url": "https://my.example/", "alias": "моя org", "label": "Моя 🏝", "color": "#0f0", "customPath": "/lightning/o/Account/list?filterName=__Recent&x=%20", "newSectionName": "Работа"}
        cli.say("org login web", wrong="Port 1717 is in use")
        form = submit(port, session, form, "Add", values, error="Salesforce CLI")
        assert "Port 1717" in notice(form)
        cli.say("org login web", {"username": "me@x.test", "instanceUrl": "https://my.example", "accessToken": "00D-5ecret", "refreshToken": "refresh-5ecret"})
        view = submit(port, session, form, "Add", values)
        assert notice(view) == "Org Added: Моя 🏝" and sections(view) == {"Работа": ["Моя 🏝 (моя org)"]}
        assert cli.runs("org", "login")[-1] == ["org", "login", "web", "--alias=моя org", "--instance-url=https://my.example", "--json"] and len(cli.runs("org", "login")) == 2
        assert item(view, "Моя 🏝 (моя org)")["icon"]["tintColor"] == "#00ff00"
        cli.say("org open", {"url": "https://my.example/x"})
        view = press(port, session, view, "Open", "Моя 🏝 (моя org)")
        assert f"--path={values['customPath']}" in cli.runs("org", "open")[-1]
        form = press(port, session, view, "Add")
        assert "Работа" in options(form, "section")
        form = submit(port, session, form, "Add", {"alias": "моя org"}, error="Check the Form")
        assert "already used" in fields(form)["alias"]["error"]
        form = press(port, session, back(port, session, form), "Edit", "Моя 🏝 (моя org)")
        known = fields(form)
        assert (known["label"]["defaultValue"], known["openToPath"]["value"], known["customPath"]["defaultValue"], known["section"]["value"]) == ("Моя 🏝", "Custom", values["customPath"], "Работа")
        form = turn(port, session, form, "openToPath", "/lightning/setup/SetupOneHome/home")
        view = submit(port, session, form, "Save", {"label": "", "section": "Miscellaneous Orgs"})
        assert sections(view) == {"Recently Used": ["моя org"], "Miscellaneous Orgs": ["моя org"]} and offers(view, "Open Setup", "моя org") and not offers(view, "Open", "моя org")


def test_multi_force_compares_and_deletes(data):
    cli = Cli(data / "bin")
    cli.orgs("one", "two")
    with drive(data, "multi-force", path=data / "bin", secrets=["00D-5ecret"]) as port:
        session, view = port.open("index")
        form = press(port, session, view, "Edit", "one")
        view = submit(port, session, form, "Save", {"label": "Первая"})
        cli.orgs("one", "three")
        session, view = port.open("index")
        assert "Первая (one)" in titles(view) and "two" in titles(view), "the stored orgs come first"
        view = awaited(port, session, "Org Changes Available")
        view = press(port, session, view, "Resolve", "Org Changes Available")
        assert sections(view) == {"Miscellaneous Orgs": ["Первая (one)", "three"]}
        port.say["response"] = 0
        press(port, session, view, "Delete", "three")
        assert not cli.runs("org", "logout")
        port.say["response"] = 1
        cli.say("org logout", wrong="Timeout")
        view = port.act(session, action(view, "Delete", item(view, "three")), error="Failed to Delete")
        assert len(cli.runs("org", "logout")) == 1 and "three" in titles(view)
        cli.say("org logout", ["three@x.test"])
        cli.orgs("one")
        view = press(port, session, view, "Delete", "three")
        assert titles(view) == ["Первая (one)"] and cli.runs("org", "logout")[-1] == ["org", "logout", "--target-org=three@x.test", "--no-prompt", "--json"]
        assert "log you out" in used(port, "dialog.confirm")[-1]["message"]
        port.dispose(session)


if __name__ == "__main__":
    run(globals())
