"""Protocol tests for the developer-tools-13 lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder. Every service is a local
server with test data, every program is a stand-in, and every key and token is made for the test.
"""
from base64 import b64decode, b64encode
from contextlib import contextmanager
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
from hashlib import sha256
import json
import os
from pathlib import Path
import re
from secrets import randbits, randbelow
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "ЁЖ 🦔" + "x" * 5000
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.openWithApp", "host.shell.reveal", "host.clipboard.write", "host.settings.open")}
WORKING["host.apps.list"] = []


# --- helpers ----------------------------------------------------------------------------------

class Host(Port):
    """Remembers what each session shows. The ids of actions hold for one drawing only, so the
    helpers below look them up there, like a person who clicks on what is on screen now."""

    def request(self, method, **params):
        reply = super().request(method, **params)
        self.replies.append(reply)
        if isinstance(reply, dict) and "root" in reply:
            self.shows[params["sessionId"]] = reply
        return reply


class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these. `down` is an answer for
    everything, or "cut" for a connection that ends without one."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body.decode("utf-8", "replace")
        self.calls.append((key, query, sent, headers))
        if self.down == "cut":
            raise ConnectionError
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, start):
        return [call for call in self.calls if call[0].startswith(start)]


@contextmanager
def start(slug, data, site=None, effects=None, secrets=(), private=(), path=""):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, in a host call or readable in a file; what is private may be shown, but not kept."""
    data = Path(data).resolve()
    home = data / "home"
    home.mkdir(parents=True, exist_ok=True)
    with web(site or Site()) as (origin, _):
        port = Host(BINS, LANE, slug, data / "store", dict(WORKING))
        port.say, port.replies, port.shows = {"response": 1}, [], {}
        port.effects |= {"host.dialog.confirm": lambda _: dict(port.say), **(effects or {})}
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"PATH": str(path), "HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin}
        with port:
            yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in (data / "store").rglob("*"):
        if file.is_file():
            for secret in (*secrets, *private):
                assert secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def opened(port):
    return called(port, "host.shell.open")[-1]["target"]


def asked(port):
    """The questions so far."""
    return called(port, "host.dialog.confirm")


def item(view, title):
    rows = items(view) + items(view, "Grid.Item")
    found = [row for row in rows if row["title"] == title]
    assert found, f"No row {title!r} in {[row['title'] for row in rows]}"
    return found[0]


def side(view, title):
    """The texts at the right edge of a row."""
    return [one["text"] if "text" in one else one["tag"]["value"] for one in item(view, title)["accessories"]]


def do(port, session, title, row=None, /, error=None, **values):
    view = port.shows[session]
    return port.act(session, action(view, title, item(view, row) if row else None), error=error, **values)


def offers(port, session, row=None):
    """The actions of a row, or of the whole view, in the order of the menu."""
    view = port.shows[session]
    names = {one["id"]: one["title"] for one in view["actions"]}
    owners = [item(view, row)] if row else [node.get("props") or {} for node in nodes(view["root"])]
    return [names[key] for props in owners for key in props.get("actionIds") or []]


def said(reply):
    """The title of the notice that came with a reply. The kit writes "title: message"."""
    return reply["effects"][0]["title"].split(": ")[0]


def fields(port, session):
    return {node["props"]["id"]: node for node in nodes(port.shows[session]["root"]) if node["type"].startswith("Form.") and node["props"].get("id")}


def submit(port, session, title, /, error=None, **values):
    """Sends all fields of the form, as the app does."""
    now = {name: node["props"].get("defaultValue") for name, node in fields(port, session).items()}
    unknown = set(values) - set(now)
    assert not unknown, f"no such field: {unknown} in {list(now)}"
    return do(port, session, title, error=error, **{**now, **values})


def wrong(port, session):
    """The errors beside the fields of a form."""
    return {name: node["props"]["error"] for name, node in fields(port, session).items() if node["props"].get("error")}


def back(port, session):
    return port.act(session, port.shows[session]["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def empty(view):
    found = [*items(view, "List.EmptyView"), *items(view, "Grid.EmptyView")][0]
    return found["title"], found["description"]


def page(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def panel(view):
    """The labels and tags at the side of a Detail."""
    return {node["props"]["title"]: node["props"].get("text") or " ".join(child["props"]["text"] for child in node.get("children") or [])
            for node in nodes(view["root"]) if node["type"].endswith((".Label", ".TagList", ".Link"))}


def headings(view):
    return [node["props"]["title"] for node in nodes(view["root"]) if node["type"] == "List.Section"]


def until(port, session, ready):
    """Updates a live screen, as the app does after each call for it, until it shows something."""
    for _ in range(200):
        port.refresh(session)
        if ready(port.shows[session]):
            return port.shows[session]
        time.sleep(0.02)
    raise AssertionError(f"It never came: {json.dumps(port.shows[session], ensure_ascii=False)[:800]}")


def tool(folder, name, source):
    """A program in Python that a test finds on its PATH. Returns the list of its starts."""
    folder.mkdir(parents=True, exist_ok=True)
    log, script = folder / f"{name}.log", folder / (name if MAC else f"{name}.py")
    head = f"#!{sys.executable} -IB\nimport json, os, pathlib, sys, time\nargs = sys.argv[1:]\n"
    note = f"with open({str(log)!r}, 'a', encoding='utf-8') as log:\n    log.write(json.dumps([os.getcwd(), *args]) + '\\n')\n"
    script.write_text(head + note + source, encoding="utf-8")
    script.chmod(0o755)
    if not MAC:
        (folder / f"{name}.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0{name}.py" %*\r\n', encoding="utf-8")

    def starts():
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []
    return starts


def failing(folder, name, words):
    """A program that ends at once with a message."""
    folder.mkdir(parents=True, exist_ok=True)
    if MAC:
        path = folder / name
        path.write_text(f"#!/bin/sh\necho '{words}' >&2\nexit 1\n", encoding="utf-8")
        path.chmod(0o755)
    else:
        path = folder / f"{name}.cmd"
        path.write_text(f"@echo {words} 1>&2\r\n@exit /b 1\r\n", encoding="utf-8")
    return path


# --- typst-symbols, elm-search, holopin ----------------------------------------------------------

def test_typst(data):
    address = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/typst-symbols/src/symbols.ts"
    rows = ['{ command: "alpha", preview: "α", descriptions: ["Greek Small Letter Alpha", "\\\\alpha"], example: "alpha" }', '{ command: "arrow.r", preview: "→", descriptions: ["Rightwards Arrow"], example: "arrow.r" }']
    rows += [f'{{ command: "zz.n{n}", preview: "", descriptions: ["Made up {n}"], example: "x" }}' for n in range(600)]
    good = "const SymbolList: Command[] = [\n" + ",\n".join(rows) + ",\n];\nexport default SymbolList;\n"
    site = Site({address: (200, "<html>")})
    with start("typst-symbols", data, site) as p:
        s, view = p.open("index")
        assert empty(view)[0] == "Unreadable Answer"
        site.down = (503, "")
        assert empty(do(p, s, "Refresh"))[0] == "Service Trouble"
        site.down, site.table[address] = None, (200, good)
        view = do(p, s, "Refresh")
        assert len(titles(view)) == 100 and titles(view)[:3] == ["α", "→", "zz.n0"] and view["root"]["props"]["pagination"]["hasMore"]
        assert side(view, "α") == ["alpha"]
        assert len(titles(more(p, s))) == 200
        do(p, s, "Copy to Clipboard", "→")
        assert copied(p) == "arrow.r"
        assert titles(p.search(s, "\\alpha"))[0] == "α" and titles(p.search(s, "arow.r"))[0] == "→"
        assert empty(p.search(s, LONG))[0] == "No Results"
        before = len(site.calls)
        p.open("index")
        assert len(site.calls) == before, "the table is kept"


def test_elm(data):
    address = "GET package.elm-lang.org/search.json"
    site = Site({address: [{"name": "elm/core", "summary": "Elm's standard libraries", "license": "BSD-3-Clause", "version": "1.0.5"}, {"name": "elm/html", "summary": "Fast HTML", "version": "1.0.0"}, "x", {}]})
    with start("elm-search", data, site) as p:
        s, view = p.open("nameSearch")
        assert titles(view) == ["elm/core", "elm/html"] and side(view, "elm/core") == ["1.0.5"]
        assert offers(p, s, "elm/core") == ["Open in Browser", "Open in Browser in Dark Mode"]
        do(p, s, "Open in Browser", "elm/core")
        assert opened(p) == "https://package.elm-lang.org/packages/elm/core/1.0.5/"
        do(p, s, "Open in Browser in Dark Mode", "elm/core")
        assert opened(p) == "https://dark.elm.dmy.fr/packages/elm/core/1.0.5/"
        assert titles(p.search(s, "HTML fast")) == ["elm/html"]
        assert empty(p.search(s, LONG))[0] == "No Results"
        for down, title in ((500, ""), "Service Trouble"), ((200, {"no": "list"}), "Unreadable Answer"), ("cut", "No Answer"):
            site.down = down
            s, view = p.open("nameSearch", preferences={"theme": "dark"})
            assert empty(view)[0] == title
        site.down = None
        do(p, s, "Refresh")
        do(p, s, "Open in Browser", "elm/html")
        assert opened(p) == "https://dark.elm.dmy.fr/packages/elm/html/1.0.0/"
        assert offers(p, s, "elm/html")[1] == "Open in Browser in Light Mode"

        s, _ = p.open("typeSearch")
        assert [node["props"]["value"] for node in fields(p, s)["searchType"]["children"]] == ["signature", "author", "packageName", "moduleName"]
        submit(p, s, "Search", error="Check the Form", query=" ")
        assert "query" in wrong(p, s)
        submit(p, s, "Search", query="String -> Maybe Int")
        assert opened(p) == "https://klaftertief.github.io/elm-search?q=String%20-%3E%20Maybe%20Int"
        p.act(s, fields(p, s)["searchType"]["props"]["actionId"], value="author")
        assert fields(p, s)["query"]["props"]["title"] == "Author"
        submit(p, s, "Search", query="элм & co", sameSearchStrategy=True)
        assert opened(p) == "https://klaftertief.github.io/elm-search?q=user%3A%D1%8D%D0%BB%D0%BC%20%26%20co"
        s, _ = p.open("typeSearch")
        form = fields(p, s)
        assert (form["searchType"]["props"]["defaultValue"], form["sameSearchStrategy"]["props"]["defaultValue"]) == ("author", True)
        submit(p, s, "Search", query="elm", sameSearchStrategy=False)
        s, _ = p.open("typeSearch")
        assert fields(p, s)["searchType"]["props"]["defaultValue"] == "signature"


def test_holopin(data):
    address = "GET www.holopin.io/api/stickers"
    full = [{"id": "s1", "name": "Hacktoberfest 🎃", "description": "Сделано *PR*", "image": "https://images.example/1.png", "organization": {"name": "DigitalOcean", "username": "do"}, "UserSticker": [{"id": "b1"}]},
            {"id": "s2", "name": "Plain", "image": None, "organization": None, "UserSticker": []}]
    site = Site({address: lambda query, *_: {"data": {"stickers": full if query["username"] == "аня" else []}}})
    user = {"username": "@аня"}
    with start("holopin", data, site) as p:
        s, view = p.open("showStickers")
        assert empty(view)[0] == "Username Missing" and not site.calls
        do(p, s, "Open Settings")
        assert called(p, "host.settings.open") == [{"section": "extensions"}]
        s, view = p.open("showStickers", preferences=user)
        assert titles(view, "Grid.Item") == ["Hacktoberfest 🎃", "Plain"] and view["root"]["props"]["columns"] == 5
        assert offers(p, s, "Plain") == ["Show Detail", "Reload"]
        do(p, s, "Open in Browser", "Hacktoberfest 🎃")
        assert opened(p) == "https://holopin.io/userbadge/b1"
        view = do(p, s, "Show Detail", "Hacktoberfest 🎃")
        assert "Сделано *PR*" in page(view) and "https://images.example/1.png" in page(view) and panel(view) == {"Organization": "DigitalOcean"}
        back(p, s)
        assert titles(p.search(s, "digital"), "Grid.Item") == ["Hacktoberfest 🎃"]
        assert empty(p.search(s, LONG))[0] == "No Results"
        for down, title in ((502, ""), "Service Trouble"), ((200, {"data": 5}), "Unreadable Answer"), ((200, {"data": {"stickers": []}}), "No Stickers Found"):
            site.down = down
            assert empty(p.open("showStickers", preferences=user)[1])[0] == title
        s, view = p.open("showBoard", preferences={"username": "nobody"})
        assert "No Stickers Found" in page(view)
        site.down = None
        s, view = p.open("showBoard", preferences=user)
        assert "https://holopin.me/%D0%B0%D0%BD%D1%8F" in page(view)
        do(p, s, "Copy Board URL")
        assert copied(p) == "https://holopin.me/@%D0%B0%D0%BD%D1%8F"
        do(p, s, "View Profile in browser")
        assert opened(p) == "https://holopin.io/@%D0%B0%D0%BD%D1%8F"


# --- usememos -----------------------------------------------------------------------------------

MEMO_TOKEN, AI_KEY = "made-up-memos-token", "sk-made-up-ai-key"


def test_memos_of_a_new_server(data):
    lists = {"": [{"name": f"memos/n{n}", "state": "NORMAL", "content": f"Заметка {n}", "tags": ["a", "б"], "createTime": "2026-01-02T03:04:05Z", "pinned": n == 6} for n in range(7)],
             "ARCHIVED": [{"name": "memos/old", "state": "ARCHIVED", "content": "Архив"}]}

    def memos(query, _, headers):
        assert headers["authorization"] == f"Bearer {MEMO_TOKEN}" and query["pageSize"] == "30"
        return {"memos": lists[query.get("state", "")]}

    broken = {"at": None}

    def chat(_, body, headers):
        assert headers["authorization"] == f"Bearer {AI_KEY}" and MEMO_TOKEN not in json.dumps([body, headers])
        text = body["messages"][1]["content"]
        return (429, {}) if text == broken["at"] else {"choices": [{"message": {"content": f"Title: {text}\n"}}]}

    site = Site({"GET memos.example/sub/api/v1/memos": memos, "POST api.openai.com/v1/chat/completions": chat, "POST ai.example/v1/chat/completions": chat})
    plain = {"memosServerUrl": "http://memos.example/sub/", "memosServerToken": MEMO_TOKEN}
    with start("usememos", data, site, secrets=[MEMO_TOKEN, AI_KEY]) as p:
        _, view = p.open("list-memos")
        assert empty(view)[0] == "Address Not Valid" and not site.calls
        _, view = p.open("list-memos", preferences={**plain, "memosServerToken": ""})
        assert empty(view)[0] == "Check the Settings"
        s, view = p.open("list-memos", preferences=plain)
        assert headings(view) == ["Pinned", "Common", "Archived"] and titles(view)[0] == "Заметка 6" and titles(view)[-1] == "Архив"
        do(p, s, "Open in Browser", "Заметка 6")
        assert opened(p) == "http://memos.example/sub/memos/n6"
        assert titles(p.search(s, "заметка 3")) == ["Заметка 3"]
        assert not site.sent("POST"), "without a key no memo leaves the server"

        broken["at"] = "Заметка 3"
        keys = {**plain, "openAiApiKey": AI_KEY, "language": "en-US"}
        s, view = p.open("list-memos", preferences=keys)
        assert titles(view)[0] == "Заметка 6" and not site.sent("POST"), "the list comes before the titles"
        view = until(p, s, lambda view: "Some Titles Are Missing" in titles(view))
        assert "Title: Заметка 6" in titles(view) and "Заметка 3" in titles(view)
        first = site.sent("POST")[0][2]
        assert first["model"] == "gpt-6-luna" and "English" in first["messages"][0]["content"] and set(first) == {"model", "messages"}
        broken["at"] = None
        do(p, s, "Refresh", "Some Titles Are Missing")
        view = until(p, s, lambda view: all(title.startswith("Title: ") for title in titles(view)))
        assert len(titles(view)) == 8 and len(site.sent("POST")) == 9, "each title is made once"
        time.sleep(0.2)
        p.refresh(s)
        assert p.events, "it asked to be updated"
        _, view = p.open("list-memos", preferences=keys)
        assert all(title.startswith("Title: ") for title in titles(view)) and len(site.sent("POST")) == 9
        s, _ = p.open("list-memos", preferences={**keys, "language": "zh-CN", "openAiBasePath": "https://ai.example/v1/"})
        until(p, s, lambda view: all(title.startswith("Title: ") for title in titles(view)))
        assert len(site.sent("POST ai.example")) == 8 and "Chinese" in site.sent("POST ai.example")[0][2]["messages"][0]["content"]


def test_memos_of_an_old_server(data):
    rows = [{"name": "memos/1", "uid": "aBc", "rowStatus": "ACTIVE", "content": "Живая"}, {"name": "memos/2", "uid": "xYz", "rowStatus": "ARCHIVED", "content": "Старая"}]
    site = Site({"GET 192.168.1.5/api/v1/memos": {"memos": rows}})
    settings = {"memosServerUrl": "http://192.168.1.5", "memosServerToken": MEMO_TOKEN}
    with start("usememos", data, site, secrets=[MEMO_TOKEN]) as p:
        s, view = p.open("list-memos", preferences=settings)
        assert headings(view) == ["Common", "Archived"] and len(site.calls) == 1
        do(p, s, "Open in Browser", "Живая")
        assert opened(p) == "http://192.168.1.5/m/aBc"
        for down, title in ((401, {}), "Not Signed In"), ((500, ""), "Service Trouble"), ((200, "<html>"), "Unreadable Answer"), ((200, "[]"), "Unreadable Answer"), ("cut", "No Answer"):
            site.down = down
            s, view = p.open("list-memos", preferences=settings)
            assert empty(view)[0] == title
        site.down = (200, {"memos": []})
        assert empty(do(p, s, "Refresh"))[0] == "No Memos"
        site.down = None
        assert len(titles(do(p, s, "Refresh"))) == 2
        _, reply = p.open("open-memos", preferences=settings)
        assert reply["mode"] == "no-view" and opened(p) == "http://192.168.1.5/", opened(p)
        before = len(p.calls)
        p.open("open-memos", preferences={"memosServerUrl": "file:///srv/x"}, error="Memos Server URL")
        assert len(p.calls) == before


# --- sensible -----------------------------------------------------------------------------------

def test_sensible(data):
    key, api = "made-up-sensible-key", "api.sensible.so/v0"
    states = ["WAITING", "PROCESSING", "COMPLETE"]

    def signed(headers):
        assert headers["authorization"] == f"Bearer {key}"

    def types(_, __, headers):
        signed(headers)
        return [{"name": "invoice"}, {"name": "счёт/1"}]

    def address(query, _, headers):
        signed(headers)
        assert query == {"environment": "production"}
        return {"id": "e/1", "upload_url": "https://bucket.example/doc?X-Amz-Signature=secret-signature"}

    def store(query, _, headers):
        assert query == {"X-Amz-Signature": "secret-signature"} and "authorization" not in headers and not headers.get("content-type")
        return 200, ""

    def document(_, __, headers):
        signed(headers)
        status = states.pop(0) if len(states) > 1 else states[0]
        done = {"type": "invoice", "configuration": "acme", "parsed_document": {"сумма": {"value": 5}}, "validation_summary": {"fields": 4, "fields_present": 3}, "errors": [], "validations": [{}]}
        return {"id": "e/1", "status": status, **(done if status == "COMPLETE" else {})}

    site = Site({f"GET {api}/document_types": types, f"POST {api}/generate_upload_url/invoice": address, "PUT bucket.example/doc": store, f"GET {api}/documents/e/1": document})
    base = data.resolve()
    paper, nothing = base / "Счёт №1.pdf", base / "empty.pdf"
    paper.write_text("%PDF-1.7 текст", encoding="utf-8")
    nothing.write_bytes(b"")
    settings = {"sensible_api_key": key}
    with start("sensible", data, site, secrets=[key, "secret-signature"]) as p:
        s, view = p.open("index")
        assert "Check the Settings" in page(view) and not site.calls
        site.down = (401, {})
        s, view = p.open("index", preferences=settings)
        assert "Not Signed In" in page(view)
        site.down = None
        do(p, s, "Refresh")
        assert [node["props"]["value"] for node in fields(p, s)["documentType"]["children"]] == ["invoice", "счёт/1"]
        submit(p, s, "Submit", error="Check the Form")
        assert wrong(p, s) == {"filePaths": "Choose a document"}
        for bad, why in ([str(nothing)], "empty"), ([str(base / "none.pdf")], "does not exist"), ([str(base)], "not a file"), ([str(paper), str(nothing)], "only one"):
            submit(p, s, "Submit", error="Check the Form", filePaths=bad)
            assert why in wrong(p, s)["filePaths"]
        p.say["response"] = 0
        submit(p, s, "Submit", filePaths=[str(paper)])
        assert "Счёт №1.pdf" in asked(p)[-1]["message"] and "api.sensible.so" in asked(p)[-1]["message"] and not site.sent("POST")
        p.say["response"] = 1
        site.table["PUT bucket.example/doc"] = lambda *_: (403, "<Error/>")
        submit(p, s, "Submit", error="Document Not Sent", filePaths=[str(paper)])
        site.table["PUT bucket.example/doc"] = store
        before = len(site.sent("PUT"))
        view = submit(p, s, "Submit", filePaths=[str(paper)])
        assert "Extracting..." in page(view) and [call[2] for call in site.sent("PUT")[before:]] == ["%PDF-1.7 текст"]
        view = until(p, s, lambda view: "Fields Extracted" in page(view))
        assert "Fields Extracted: 3 of 4" in page(view) and '"value": 5' in page(view)
        assert panel(view) == {"Document Type": "invoice", "Configuration Used": "acme", "Extraction": "View on Sensible.so", "Errors": "0", "Validations": "1"}
        assert len(site.sent("PUT")) == before + 1, "the document is sent once"
        done = len(site.calls)
        p.refresh(s)
        assert len(site.calls) == done, "a finished extraction is not asked for again"
        do(p, s, "Copy Extracted Data")
        assert json.loads(copied(p)) == {"сумма": {"value": 5}}
        do(p, s, "Open in Sensible")
        assert opened(p) == "https://app.sensible.so/extraction/?e=e%2F1"
        back(p, s)
        states[:] = ["FAILED"]
        assert "Extraction Failed" in page(submit(p, s, "Submit", filePaths=[str(paper)]))
        back(p, s)

        def cut(*_):
            raise ConnectionError
        site.table["PUT bucket.example/doc"] = cut
        before = len(site.sent("PUT"))
        reply = submit(p, s, "Submit", error="No Clear Answer", filePaths=[str(paper)])
        assert "may still have arrived" in json.dumps(reply) and len(site.sent("PUT")) == before + 1


# --- devin --------------------------------------------------------------------------------------

def session(n, **extra):
    return {"session_id": f"devin-{n}", "title": f"Работа {n}", "status": "running", "status_enum": "working", "created_at": "2026-01-01T00:00:00Z", "updated_at": f"2026-01-01T00:{59 - n}:00Z" if n < 50 else "2025-01-01T00:00:00Z",
            "requesting_user_email": "Me@team.example", "tags": ["api"], **extra}


DEVIN, DEVIN_KEY = "api.devin.ai/v1", "apk_user_made_up"


def test_devin_sessions(data):
    rows = [session(n) for n in range(57)]
    rows[1] |= {"status_enum": "finished", "requesting_user_email": "other@team.example", "pull_request": {"url": "https://git.example/pr/1"}, "structured_output": {"ok": True}}
    rows[2] |= {"status_enum": "blocked"}
    talk = [{"type": "initial_user_message", "message": "начало", "timestamp": "2026-01-01T00:00:00Z"}, *({"type": "devin_message", "message": f"ответ {n}"} for n in range(6))]

    def page_of(query, _, headers):
        assert headers["authorization"] == f"Bearer {DEVIN_KEY}" and query["limit"] == "50"
        first = int(query["offset"])
        return {"sessions": rows[first:first + 50]}

    site = Site({f"GET {DEVIN}/sessions": page_of, f"GET {DEVIN}/sessions/devin-1": {**rows[1], "messages": talk}, f"POST {DEVIN}/sessions/devin-1/message": {"detail": "queued"}})
    settings = {"apiKey": DEVIN_KEY, "currentUserEmail": "me@TEAM.example"}
    with start("devin", data, site, secrets=[DEVIN_KEY]) as p:
        s, view = p.open("sessions")
        assert empty(view)[0] == "Check the Settings" and not site.calls
        do(p, s, "Open Settings")
        s, view = p.open("sessions", preferences={**settings, "currentUserEmail": ""})
        assert headings(view)[0] == "All Sessions · Active"
        s, view = p.open("sessions", preferences=settings)
        assert headings(view) == ["My Sessions · Active", "My Sessions · Other", "Everyone Else · Finished"]
        assert titles(view)[0] == "Работа 0" and len(titles(view)) == 51 and titles(view)[-1] == "Load More Sessions"
        assert offers(p, s, "Работа 1") == ["Open in Devin", "Show Details", "Send Message", "Create Session", "Add Favorite", "Copy Session ID", "Copy Session URL", "Open Pull Request", "Refresh Sessions"]
        assert len(titles(do(p, s, "Load More Sessions", "Load More Sessions"))) == 57
        do(p, s, "Open in Devin", "Работа 40")
        assert opened(p) == "https://app.devin.ai/sessions/40" and titles(p.shows[s])[0] == "Работа 40"
        view = do(p, s, "Add Favorite", "Работа 30")
        assert titles(view)[:2] == ["Работа 30", "Работа 40"] and side(view, "Работа 30")[0] == "★"
        do(p, s, "Copy Session ID", "Работа 1")
        assert copied(p) == "devin-1"
        do(p, s, "Open Pull Request", "Работа 1")
        assert opened(p) == "https://git.example/pr/1"
        assert titles(p.search(s, "finished работа"))[0] == "Работа 1"
        assert empty(p.search(s, LONG))[0] == "No matching sessions"
        p.search(s, "")
        site.down = (503, "")
        assert empty(do(p, s, "Refresh Sessions", "Работа 1"))[0] == "Service Trouble"
        site.down = None
        view = do(p, s, "Refresh")
        assert titles(view)[:2] == ["Работа 30", "Работа 40"]
        assert "★" not in side(do(p, s, "Remove Favorite", "Работа 30"), "Работа 30")

        view = do(p, s, "Show Details", "Работа 1")
        assert "ответ 5" in page(view) and "ответ 1" in page(view) and "ответ 0" not in page(view) and "начало" not in page(view)
        assert '"ok": true' in page(view) and "https://git.example/pr/1" in page(view) and "**Status**  \nFinished" in page(view)
        do(p, s, "Send Message")
        submit(p, s, "Send Message", error="Check the Form", message=" ")
        p.say["response"] = 0
        submit(p, s, "Send Message", message="Продолжай 🦔")
        assert asked(p)[-1]["title"] == "Send This Message?" and not site.sent("POST")
        p.say["response"] = 1
        site.down = "cut"
        reply = submit(p, s, "Send Message", error="No Clear Answer", message="Продолжай 🦔")
        assert "look before trying again" in json.dumps(reply) and len(site.sent("POST")) == 1
        assert fields(p, s)["message"]["props"]["defaultValue"] == "Продолжай 🦔"
        site.down = None
        reply = submit(p, s, "Send Message", message="Продолжай 🦔")
        assert said(reply) == "Message sent" and site.sent("POST")[-1][2] == {"message": "Продолжай 🦔"} and len(site.sent("POST")) == 2
        assert "Recent Messages" in page(reply)
        assert titles(back(p, s))[-2] == "Работа 1" and side(p.shows[s], "Работа 1")


def test_devin_creates_once(data):
    site = Site({f"GET {DEVIN}/sessions": {"sessions": []}, f"POST {DEVIN}/sessions": {"session_id": "devin-new", "url": "https://app.devin.ai/sessions/new", "is_new_session": True}})
    settings = {"apiKey": DEVIN_KEY}
    with start("devin", data, site, secrets=[DEVIN_KEY]) as p:
        s, _ = p.open("create-session", preferences=settings)
        submit(p, s, "Create Session", error="Check the Form", maxAcuLimit="-3")
        assert set(wrong(p, s)) == {"prompt", "maxAcuLimit"}
        p.say["response"] = 0
        task = {"prompt": "Почини 🦔", "title": "Имя", "tags": "a, b,,", "maxAcuLimit": "5", "unlisted": True}
        submit(p, s, "Create Session", **task)
        assert "up to 5 ACUs" in asked(p)[-1]["message"] and not site.calls
        p.say["response"] = 1
        site.down = "cut"
        submit(p, s, "Create Session", error="may still have gone through", **task)
        assert len(site.calls) == 1
        site.down = (403, {"detail": "no"})
        submit(p, s, "Create Session", error="No Access", **task)
        site.down = None
        reply = submit(p, s, "Create Session", **task)
        assert said(reply) == "Session created" and len(site.calls) == 3
        assert site.calls[-1][2] == {"prompt": "Почини 🦔", "unlisted": True, "idempotent": False, "title": "Имя", "tags": ["a", "b"], "max_acu_limit": 5}
        assert opened(p) == "https://app.devin.ai/sessions/new"
        do(p, s, "Copy Session URL")
        assert copied(p) == "https://app.devin.ai/sessions/new"
        do(p, s, "Create Another Session")
        assert fields(p, s)["prompt"]["props"]["defaultValue"] == ""

        site.table[f"POST {DEVIN}/sessions"] = {"session_id": "devin-old", "is_new_session": False}
        s, view = p.open("sessions", preferences=settings)
        assert empty(view)[0] == "No matching sessions"
        do(p, s, "Create Session")
        p.effects["host.shell.open"] = RuntimeError("no browser")
        reply = submit(p, s, "Create Session", prompt="x")
        assert said(reply) == "Reused existing session" and empty(reply)[0] == "No matching sessions"
        assert opened(p) == "https://app.devin.ai/sessions/old"
        assert "no limit is set" in asked(p)[-1]["message"]


# --- httpperf -----------------------------------------------------------------------------------

def test_httpperf(data):
    token = "made-up-api-token"
    site = Site({
        "GET a.example/x": (200, "Привет" * 1000), "GET a.example/go": (302, "", {"Location": "/next"}), "GET a.example/next": (301, "", {"Location": "https://b.example/end?q=1"}),
        "GET b.example/end": (404, "gone"), "DELETE a.example/x": (204, ""), "GET a.example/loop": (302, "", {"Location": "/loop"}), "POST a.example/form": (307, "", {"Location": "/form2"})})
    with start("httpperf", data, site) as p:
        s, _ = p.open("analyze")
        for bad in ({"url": ""}, {"url": "ftp://a.example"}, {"url": "a.example", "headers": "nonsense"}, {"url": "a.example", "headers": "Content-Length: 4"}):
            submit(p, s, "Analyze", error="Check the Form", **bad)
            assert wrong(p, s)
        assert not site.calls

        def analyze(url, error=None, **extra):
            """The form keeps what was typed before, so every field is given."""
            return submit(p, s, "Analyze", error=error, **{"url": url, "method": "GET", "headers": "", "followRedirects": True, **extra})

        site.down = "cut"
        analyze("a.example/x", error="closed the connection without an answer")
        site.down = None
        view = analyze("a.example/x", headers=f"X-Token: {token}\nUser-Agent: me")
        assert titles(view) == ["GET https://a.example/x", "Downloaded", "DNS Lookup", "TCP Connection", "Server Processing", "Content Transfer", "Total Time"]
        assert "200 Success" in item(view, "GET https://a.example/x")["subtitle"] and item(view, "Downloaded")["subtitle"].startswith("11.72 KB")
        assert "first byte of the answer" in item(view, "Server Processing")["subtitle"]
        headers = site.calls[-1][3]
        assert (headers["x-token"], headers["user-agent"], headers["connection"]) == (token, "me", "close")
        do(p, s, "Copy Results", "Total Time")
        assert "DNS Lookup:" in copied(p) and "Total:" in copied(p) and token not in copied(p)
        do(p, s, "Copy URL", "Total Time")
        assert copied(p) == "https://a.example/x"
        view = p.search(s, "b.example/end")
        assert titles(view)[0] == "Go to form with: b.example/end"
        do(p, s, "Go to Form", "Go to form with: b.example/end")
        assert fields(p, s)["url"]["props"]["defaultValue"] == "b.example/end"
        back(p, s)
        do(p, s, "Back to Form", "Total Time")
        assert fields(p, s)["headers"]["props"]["defaultValue"].startswith("X-Token")

        view = analyze("https://a.example/go", headers=f"X-Token: {token}")
        assert titles(view)[:3] == ["GET https://b.example/end?q=1", "Redirect 302", "Redirect 301"]
        assert side(view, "Redirect 301")[0] == "Custom headers not sent on" and len(side(view, "Redirect 302")) == 1
        assert [call[3].get("x-token") for call in site.calls[-3:]] == [token, token, None]
        back(p, s)
        before = len(site.calls)
        view = analyze("https://a.example/go", followRedirects=False)
        assert item(view, "Redirect Not Followed")["subtitle"] == "https://a.example/next" and len(site.calls) == before + 1
        back(p, s)
        before = len(site.calls)
        view = analyze("https://a.example/loop")
        assert titles(view).count("Redirect 302") == 5 and "Redirect Not Followed" in titles(view) and len(site.calls) == before + 6
        back(p, s)

        p.say["response"] = 0
        before = len(site.calls)
        analyze("https://a.example/x", method="DELETE")
        assert asked(p)[-1]["title"] == "Send This DELETE Request?" and len(site.calls) == before
        p.say["response"] = 1
        view = analyze("https://a.example/x", method="DELETE")
        assert "204 Success" in item(view, "DELETE https://a.example/x")["subtitle"] and len(site.calls) == before + 1
        back(p, s)
        view = analyze("https://a.example/form", method="POST")
        assert "Redirect Not Followed" in titles(view) and len(site.calls) == before + 2, "a change is never repeated"
        assert len(asked(p)) == 3


# --- momentum -----------------------------------------------------------------------------------

MANAGER = """
here = pathlib.Path.cwd()
if args[0] == "create":
    if os.environ.get("npm_config_yes") != "true":
        sys.exit("would ask")
    target = here / args[2]
    if any(target.iterdir()):
        sys.exit("not empty")
    if args[2].startswith("broken"):
        sys.exit("npm error network unreachable")
    (target / "package.json").write_text("{}")
elif args[0] == "init":
    (here / "package.json").write_text("{}")
elif here.name == "half":
    sys.exit("npm error no space left")
"""


def test_momentum(data):
    base = data.resolve()
    bins, projects = base / "bin", base / "Мои проекты"
    npm, pnpm = tool(bins, "npm", MANAGER), tool(bins, "pnpm", MANAGER)
    apps = [{"name": "Visual Studio Code", "path": "/srv/Code.app"}, {"name": "Zed", "path": "/srv/Zed.app"}]
    settings = {"projectsLocation": str(projects)}
    with start("momentum", data, effects={"host.apps.list": lambda _: apps}, path=bins) as p:
        def make(command, name, error=None, template=None, **extra):
            values = {"projectName": name, **({"template": template} if template else {})}
            return p.open(command, arguments=values, preferences={**settings, **extra}, error=error)[1]

        def launched():
            return [(call["path"], call["appPath"]) for call in called(p, "host.shell.openWithApp")]

        for bad in ("", "2x", "a b", "../x", "a/b", LONG):
            make("project-empty", bad, error="Invalid Project Name")
        assert not projects.exists()
        make("project-empty", "plain", error="No Editor", editor="Нет такого")
        make("project-empty", "plain", error="No Projects Folder", projectsLocation="relative/folder")
        assert not projects.exists() and not launched()
        reply = make("project-empty", "plain", editor="zed")
        assert str(projects / "plain") in json.dumps(reply, ensure_ascii=False).replace("\\\\", "\\")
        assert launched() == [(str(projects / "plain"), "/srv/Zed.app")] and list((projects / "plain").iterdir()) == []
        (projects / "plain" / "kept.txt").write_text("x")
        make("project-vite", "plain", error="already exists", template="vue")
        assert (projects / "plain" / "kept.txt").exists() and not npm() and len(launched()) == 1

        make("project-node", "both")
        both = str(projects / "both")
        assert npm() == [[both, "init", "-y"], [both, "install", "typescript@~6.0.0", "-D"], [both, "install", "eslint", "@eslint/js", "typescript-eslint", "-D"]]
        assert "tseslint" in (projects / "both" / "eslint.config.mjs").read_text()
        make("project-node", "bare", pkgManager="pnpm", typescript=False, eslint=False)
        assert pnpm() == [[str(projects / "bare"), "init", "-y"]] and [file.name for file in (projects / "bare").iterdir()] == ["package.json"]
        make("project-node", "half", error="What was made so far is in")
        assert (projects / "half" / "package.json").exists()

        make("project-vite", "never", error="No Template Yet", template="last-used")
        make("project-vite", "first", template="solid-ts")
        assert npm()[-1] == [str(projects), "create", "vite", "first", "--", "--template", "solid-ts"]
        make("project-react", "react1", pkgManager="pnpm")
        make("project-vue", "vue1", pkgManager="pnpm", typescript=False)
        assert [call[-1] for call in pnpm()[-2:]] == ["react-ts", "vue"] and pnpm()[-1][1:] == ["create", "vite", "vue1", "--template", "vue"]
        make("project-vite", "again", template="last-used")
        assert npm()[-1][-1] == "solid-ts", "only Create Vite Project remembers"
        make("project-vite", "old", error="Unknown Template", template="react-swc")
        before = len(launched())
        make("project-vite", "broken1", error="npm error network unreachable", template="vue")
        assert not (projects / "broken1").exists() and len(launched()) == before
        make("project-vite", "broken2", error="Nothing was left behind", template="vue", showEditorFirst=True)
        assert launched()[before:] == [(str(projects / "broken2"), "/srv/Code.app")]
        make("project-vite", "early", template="vue", showEditorFirst=True)
        assert len(launched()) == before + 2, "the editor opens once"
        make("project-react", "none", error="yarn is not installed", pkgManager="yarn")
        assert not (projects / "none").exists()
        p.effects["host.shell.openWithApp"] = RuntimeError("refused")
        make("project-vite", "ready", error="The Project Is Ready, but Did Not Open", template="vue")
        assert (projects / "ready" / "package.json").exists()
        make("project-empty", "gone", error="Did Not Open")


# --- scss-compile ------------------------------------------------------------------------------

SASS = """
source, target = map(pathlib.Path, args[-2:])
text = source.read_text("utf-8")
if "bad" in text:
    sys.exit('Error: expected "}".')
target.write_text("compiled " + text, "utf-8")
if not {"--no-source-map", "--embed-source-map"} & set(args):
    pathlib.Path(str(target) + ".map").write_text("{}")
while "--watch" in args:
    with open(target.parent / "beat", "a") as beat:
        beat.write(".")
    time.sleep(0.03)
"""


def test_scss_quick(data):
    base = data.resolve()
    bins, web_folder = base / "bin", base / "мой сайт"
    web_folder.mkdir()
    sass = tool(bins, "sass", SASS)
    source, target = web_folder / "style.scss", web_folder / "style.css"
    source.write_text("a{}", "utf-8")
    (web_folder / "other.css").write_text("keep")
    settings = {"pref_compilerPath": "sass"}
    with start("scss-compile", data, path=bins) as p:
        s, _ = p.open("cmd_quickCompile", preferences={"pref_compilerPath": str(base / "no" / "sass")})
        submit(p, s, "Compile and Save", error="Sass Not Found", scssPath=[str(source)], cssPath=[str(target)])
        s, _ = p.open("cmd_quickCompile", preferences=settings)
        submit(p, s, "Compile and Save", error="Check the Form")
        assert wrong(p, s) == {"scssPath": "SCSS Path is Required", "cssPath": "CSS Path is Required"}
        submit(p, s, "Compile and Save", error="Check the Form", scssPath=[str(web_folder / "none.scss")], cssPath=[str(source)])
        assert set(wrong(p, s)) == {"scssPath", "cssPath"} and not sass()
        reply = submit(p, s, "Compile and Save", scssPath=[str(web_folder)], cssPath=[str(web_folder)], outputStyle="compressed")
        assert said(reply) == "File has been Compiled" and target.read_text("utf-8") == "compiled a{}"
        assert sass() == [[str(web_folder), "--style=compressed", str(source), str(target)]] and not asked(p)
        s, _ = p.open("cmd_quickCompile", preferences=settings)
        now = {name: node["props"]["defaultValue"] for name, node in fields(p, s).items()}
        assert now == {"scssPath": [str(source)], "cssPath": [str(target)], "outputStyle": "compressed", "sourceMap": "auto"}
        source.write_text("bad", "utf-8")
        submit(p, s, "Compile and Save", error='expected "}"')
        source.write_text("b{}", "utf-8")
        submit(p, s, "Compile and Save", sourceMap="none")
        assert target.read_text("utf-8") == "compiled b{}" and not Path(f"{target}.map").exists() and not asked(p)

        # A file from elsewhere: the question names what goes away, and "no" changes nothing.
        theirs = web_folder / "theirs.css"
        theirs.write_text("theirs")
        Path(f"{theirs}.map").write_text("map")
        p.say["response"] = 0
        before = len(sass())
        submit(p, s, "Compile and Save", cssPath=[str(theirs)])
        assert str(theirs) in asked(p)[-1]["message"] and f"{theirs}.map" in asked(p)[-1]["message"]
        assert theirs.read_text() == "theirs" and Path(f"{theirs}.map").exists() and len(sass()) == before
        p.say["response"] = 1
        for _ in range(2):
            submit(p, s, "Compile and Save", cssPath=[str(theirs)], sourceMap="inline")
        assert len(asked(p)) == 2 and theirs.read_text("utf-8") == "compiled b{}" and not Path(f"{theirs}.map").exists()
        assert (web_folder / "other.css").read_text() == "keep"
        s, _ = p.open("cmd_quickCompile", preferences={**settings, "pref_delBefCompile": "no-delete"})
        kept = web_folder / "kept.css"
        kept.write_text("old")
        submit(p, s, "Compile and Save", cssPath=[str(kept)], sourceMap="none")
        assert "is overwritten" in asked(p)[-1]["message"]
        assert said(submit(p, s, "Save Current Config", outputStyle="expanded")) == "Configuration Saved"
        assert "Configuration Reset" in page(do(p, s, "Reset to Default Config"))
        do(p, s, "Back to the Form")
        assert fields(p, s)["scssPath"]["props"]["defaultValue"] == []


def test_scss_watch(data):
    base = data.resolve()
    bins, web_folder = base / "bin", base / "web"
    web_folder.mkdir()
    tool(bins, "sass", SASS)
    broken = failing(bins, "broken", "boom")
    one, two = web_folder / "один.scss", web_folder / "two.scss"
    one.write_text("a{}", "utf-8")
    two.write_text("bad", "utf-8")
    first, second = "[SCSS] .../web/один.scss", "[SCSS] .../web/two.scss"
    beat = web_folder / "beat"

    def beats():
        """Whether the program is running now."""
        size = beat.stat().st_size if beat.exists() else 0
        time.sleep(0.6)
        return (beat.stat().st_size if beat.exists() else 0) > size

    settings = {"pref_compilerPath": "sass"}
    with start("scss-compile", data, path=bins) as p:
        s, view = p.open("cmd_watchCompile", preferences=settings)
        assert empty(view)[0] == "No Configurations Yet"
        do(p, s, "New Compile Configuration")
        submit(p, s, "Save Configuration", scssPath=[str(one)], cssPath=[str(one.with_suffix(".css"))])
        do(p, s, "Add Configuration", first)
        view = submit(p, s, "Save Configuration", scssPath=[str(two)], cssPath=[str(two.with_suffix(".css"))], outputStyle="compressed")
        assert titles(view) == [first, second] and side(view, second) == ["Minified"]
        assert item(view, first)["subtitle"] == "[CSS] .../web/один.css" and titles(p.search(s, "ОДИН")) == [first]
        p.search(s, "")
        assert offers(p, s, first) == ["Compile", "Watch", "Compile All", "Add Configuration", "Edit Configuration", "Duplicate Configuration", "Remove Configuration", "Remove All Configuration", "Open SCSS File", "Open CSS File",
                                       "Reveal SCSS in Finder" if MAC else "Reveal SCSS in Explorer", "Reveal CSS in Finder" if MAC else "Reveal CSS in Explorer"]
        assert said(do(p, s, "Compile", first)) == "Success" and one.with_suffix(".css").exists()
        do(p, s, "Compile", second, error='expected "}"')
        do(p, s, "Compile All", first, error="1 of 2 files are not compiled")
        two.write_text("b{}", "utf-8")
        assert said(do(p, s, "Compile All", first)) == "All Compiled"

        assert said(do(p, s, "Watch", first)) == "Watched" and "Stop Watch" in offers(p, s, first) and beats()
        do(p, s, "Stop Watch", first)
        assert "Watch" in offers(p, s, first) and not beats()
        do(p, s, "Watch", first)
        p.say["response"] = 0
        do(p, s, "Edit Configuration", first)
        assert asked(p)[-1]["title"] == "Watching SCSS File" and beats()
        p.say["response"] = 1
        do(p, s, "Edit Configuration", first)
        assert fields(p, s)["scssPath"]["props"]["defaultValue"] == [str(one)] and not beats()
        view = submit(p, s, "Save Configuration", watchCompile="true", sourceMap="none")
        assert len(titles(view)) == 2 and "Stop Watch" in offers(p, s, first) and beats()
        p.dispose(s)
        assert not beats(), "the program ends with its command"

        s, view = p.open("cmd_watchCompile", preferences={"pref_compilerPath": str(broken)})
        assert "Watch" in offers(p, s, first)
        do(p, s, "Watch", first, error="boom")
        assert "Watch" in offers(p, s, first)
        do(p, s, "Open SCSS File", first)
        assert opened(p) == str(one)
        s, view = p.open("cmd_watchCompile", preferences=settings)
        two.with_suffix(".css").unlink()
        reveal = "Reveal CSS in Finder" if MAC else "Reveal CSS in Explorer"
        do(p, s, reveal, second)
        assert asked(p)[-1]["title"] == "CSS File not Found" and called(p, "host.shell.reveal") == [{"path": str(two.with_suffix(".css"))}] and two.with_suffix(".css").exists()
        one.unlink()
        view = do(p, s, "Compile", first)
        assert asked(p)[-1]["title"] == "SCSS File not Found" and titles(view) == [second]
        do(p, s, "Duplicate Configuration", second)
        submit(p, s, "Save Configuration", cssPath=[str(web_folder / "copy.css")])
        assert len(titles(p.shows[s])) == 2
        p.say["response"] = 0
        do(p, s, "Remove All Configuration", second)
        assert len(titles(p.shows[s])) == 2
        p.say["response"] = 1
        assert len(titles(do(p, s, "Remove Configuration", second))) == 1
        assert empty(do(p, s, "Remove All Configuration", second))[0] == "No Configurations Yet"
        assert two.exists() and two.with_suffix(".css").exists()
        do(p, s, "New Compile Configuration")
        submit(p, s, "Save Configuration", scssPath=[str(two)], cssPath=[str(two.with_suffix(".css"))], watchCompile="true")
        assert beats()
    assert not beats(), "the program ends with the extension"


# --- oci ----------------------------------------------------------------------------------------

def prime(bits):
    while True:
        n = randbits(bits) | 3 << (bits - 2) | 1
        if any(n % small == 0 for small in (3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37)) or n % 65537 == 1:
            continue
        odd, twos = n - 1, 0
        while odd % 2 == 0:
            odd, twos = odd // 2, twos + 1

        def passes(base):
            x = pow(base, odd, n)
            return x in (1, n - 1) or any((x := x * x % n) == n - 1 for _ in range(twos - 1))
        if all(passes(randbelow(n - 3) + 2) for _ in range(20)):
            return n


def fresh_key():
    """A new RSA key: its modulus and the PEM file."""
    def sized(raw):
        size = len(raw)
        head = bytes([size]) if size < 128 else bytes([0x81, size]) if size < 256 else bytes([0x82]) + size.to_bytes(2, "big")
        return head + raw
    p, q = prime(512), prime(512)
    d = pow(65537, -1, (p - 1) * (q - 1))
    body = b"".join(b"\x02" + sized(n.to_bytes(n.bit_length() // 8 + 1, "big")) for n in (0, p * q, 65537, d, p, q, d % (p - 1), d % (q - 1), pow(q, -1, p)))
    text = b64encode(b"\x30" + sized(body)).decode()
    lines = "\n".join(text[at:at + 64] for at in range(0, len(text), 64))
    return p * q, f"-----BEGIN RSA PRIVATE KEY-----\n{lines}\n-----END RSA PRIVATE KEY-----\n", lines.split("\n")[2]


class Oracle(Site):
    """A site that checks every signature the way Oracle describes it."""

    def __init__(self, table, home):
        super().__init__(table)
        self.modulus, self.pem, self.line = fresh_key()
        self.wrong, self.key_id = [], "ocid1.tenancy.t/ocid1.user.u/aa:bb"
        folder = home / ".oci"
        folder.mkdir(parents=True)
        (folder / "key.pem").write_text(self.pem)
        self.config = folder / "config"
        self.write()

    def write(self, **changes):
        values = {"user": "ocid1.user.u", "fingerprint": "aa:bb", "tenancy": "ocid1.tenancy.t", "region": "eu-frankfurt-1", "key_file": "~/.oci/key.pem", **changes}
        self.config.write_text("[OTHER]\nregion=nowhere\n[DEFAULT]\n" + "\n".join(f"{name}={value}" for name, value in values.items() if value))

    def __call__(self, method, host, path, query, headers, body):
        given = {name.lower(): value for name, value in headers.items()}
        try:
            self.check(method, host, path, query, given, body)
        except Exception as error:  # reported at the end; an error here would only cut the connection
            self.wrong.append(f"{method} {host}{path}: {type(error).__name__} {error}")
        return super().__call__(method, host, path, query, headers, body)

    def check(self, method, host, path, query, given, body):
        parts = dict(re.findall(r'(\w+)="([^"]*)"', given["authorization"]))
        assert (parts["keyId"], parts["algorithm"], parts["version"]) == (self.key_id, "rsa-sha256", "1"), parts
        names = parts["headers"].split()
        assert {"x-date", "(request-target)", "host"} <= set(names)
        if method == "POST":
            assert {"content-length", "content-type", "x-content-sha256"} <= set(names)
            assert given["x-content-sha256"] == b64encode(sha256(body).digest()).decode()
        assert abs((datetime.now(timezone.utc) - parsedate_to_datetime(given["x-date"])).total_seconds()) < 300
        real = {**given, "host": host, "(request-target)": f"{method.lower()} {path}" + (f"?{query}" if query else "")}
        digest = sha256("\n".join(f"{name}: {real[name]}" for name in names).encode()).digest()
        expected = b"\x00\x01" + b"\xff" * 74 + b"\x00" + bytes.fromhex("3031300d060960864801650304020105000420") + digest
        assert pow(int.from_bytes(b64decode(parts["signature"]), "big"), 65537, self.modulus).to_bytes(128, "big") == expected, "bad signature"


CORE = "iaas.eu-frankfurt-1.oraclecloud.com/20160918"
MAIL = "ctrl.email.eu-frankfurt-1.oci.oraclecloud.com/20170907"
STORAGE = "objectstorage.eu-frankfurt-1.oraclecloud.com/n"
VAULTS = "vaults.eu-frankfurt-1.oci.oraclecloud.com/20180608"


def test_oci_instances(data):
    def instance(n, state, **extra):
        return {"id": f"ocid1.instance.{n}", "displayName": f"Сервер {n}", "lifecycleState": state, "shape": "VM.Standard", "timeCreated": "2026-01-02T03:04:05.000Z", "shapeConfig": {"ocpus": 1.0, "macAddress": "a|b"}, **extra}

    def instances(query, *_):
        assert query["compartmentId"] == "ocid1.tenancy.t"
        if query.get("page") == "p 2":
            return [instance(3, "TERMINATED")]
        return 200, [instance(1, "RUNNING", systemTags={"orcl-cloud": {"free-tier-retained": "true"}}), instance(2, "STOPPED")], {"opc-next-page": "p 2"}

    site = Oracle({
        f"GET {CORE}/instances": instances, f"POST {CORE}/instances/ocid1.instance.1": {}, f"DELETE {CORE}/instances/ocid1.instance.1": (204, ""),
        f"GET {CORE}/vnicAttachments": lambda query, *_: [{"id": "att", "displayName": None, "vnicId": "vnic/1", "availabilityDomain": "AD-1"}] if query["instanceId"] == "ocid1.instance.1" else [],
        f"GET {CORE}/vnics/vnic/1": {"privateIp": "10.0.0.2", "publicIp": None, "id": "vnic/1"}}, data.resolve() / "home")
    config = site.config.read_text()
    with start("oci", data, site, secrets=[site.line, "aa:bb"]) as p:
        site.config.unlink()
        s, view = p.open("core")
        assert empty(view)[0] == "Oracle Cloud Configuration" and not site.calls
        do(p, s, "How to Write the Configuration")
        assert opened(p).startswith("https://docs.oracle.com/")
        for changes, why in ({"user": None}, "has no user"), ({"region": "x/../y"}, "not a region name"), ({"key_file": "~/none.pem"}, "does not exist"), ({"key_file": "~/.oci/config"}, "no private key"), ({"authentication_type": "instance_principal"}, "not supported"):
            site.write(**changes)
            assert why in empty(do(p, s, "Refresh"))[1]
        assert not site.calls
        site.config.write_text(config)
        site.down = (401, {"code": "NotAuthenticated", "message": "The required information was not provided"})
        assert empty(do(p, s, "Refresh"))[0] == "Not Signed In"
        site.down = (404, {"code": "NotAuthorizedOrNotFound", "message": "Authorization failed"})
        assert "Authorization failed" in empty(do(p, s, "Refresh"))[1]
        site.down = None
        view = do(p, s, "Refresh")
        assert titles(view) == ["Сервер 1", "Сервер 2", "Сервер 3"] and side(view, "Сервер 1") == ["Jan 2, 2026", "Always Free"]
        assert offers(p, s, "Сервер 1") == ["Toggle Details", "View VNIC Attachments", "Open in OCI", "Reboot", "Stop", "Terminate", "Refresh"]
        assert "Start" in offers(p, s, "Сервер 2") and "Terminate" not in offers(p, s, "Сервер 3")
        do(p, s, "Open in OCI", "Сервер 1")
        assert opened(p) == "https://cloud.oracle.com/compute/instances/ocid1.instance.1"
        view = do(p, s, "Toggle Details", "Сервер 1")
        assert view["root"]["props"]["isShowingDetail"] and panel(view)["Lifecycle State"] == "TERMINATED"
        assert p.open("core")[1]["root"]["props"]["isShowingDetail"], "it is remembered"
        do(p, s, "Toggle Details", "Сервер 1")
        p.say["response"] = 0
        do(p, s, "Terminate", "Сервер 1")
        assert "permanently delete" in asked(p)[-1]["message"] and "Сервер 1" in asked(p)[-1]["message"] and not site.sent("DELETE")
        p.say["response"] = 1
        assert said(do(p, s, "Reboot", "Сервер 1")) == "RESET"
        assert site.sent("POST")[-1][1] == {"action": "RESET"} and len(site.sent("POST")) == 1
        site.down = "cut"
        do(p, s, "Stop", "Сервер 1", error="may still have gone through")
        assert len(site.sent("POST")) == 2, "a change is sent once"
        site.down = None
        do(p, s, "Terminate", "Сервер 1")
        assert len(site.sent("DELETE")) == 1
        view = do(p, s, "View VNIC Attachments", "Сервер 1")
        assert titles(view) == ["att"]
        view = do(p, s, "View VNIC", "att")
        assert "| Private IP | 10.0.0.2 |" in page(view)
        do(p, s, "Copy Private IP to Clipboard")
        assert copied(p) == "10.0.0.2" and offers(p, s).count("Copy Public IP to Clipboard") == 0
    assert not site.wrong, site.wrong


def test_oci_mail_and_tables(data):
    domains, senders = [{"id": "d1", "name": "почта.example", "lifecycleState": "ACTIVE", "activeDkimId": None}], [{"id": "s1", "emailAddress": "help@a.example", "lifecycleState": "ACTIVE", "timeCreated": "2026-01-02T03:04:05Z"}]

    def create(_, body, __):
        assert body == {"name": "новый.example", "compartmentId": "ocid1.tenancy.t"}
        domains.append({"id": "d2", "name": body["name"], "lifecycleState": "CREATING"})
        return domains[-1]

    def delete(*_):
        senders.clear()
        return 204, ""

    site = Oracle({
        f"GET {MAIL}/emailDomains": lambda *_: {"items": domains}, f"POST {MAIL}/emailDomains": create, f"GET {MAIL}/senders": lambda *_: senders, f"DELETE {MAIL}/senders/s1": delete,
        f"POST {MAIL}/senders": lambda *_: (409, {"code": "Conflict", "message": "Already there"}),
        "GET nosql.eu-frankfurt-1.oci.oraclecloud.com/20190828/tables": {"items": [{"id": "ocid1.table.1"}]}}, data.resolve() / "home")
    with start("oci", data, site, secrets=[site.line]) as p:
        s, view = p.open("email-delivery", arguments={"view": "email-domains"})
        assert titles(view) == ["почта.example"] and side(view, "почта.example") == ["DKIM Signing"]
        do(p, s, "Create Email Domain", "почта.example")
        submit(p, s, "Create Email Domain", error="Check the Form")
        p.say["response"] = 0
        submit(p, s, "Create Email Domain", name="новый.example")
        assert asked(p) and not site.sent("POST")
        p.say["response"] = 1
        reply = submit(p, s, "Create Email Domain", name="новый.example")
        assert said(reply) == "Created" and titles(reply) == ["почта.example", "новый.example"]
        do(p, s, "Delete", "новый.example", error="no DELETE")
        s, view = p.open("email-delivery", arguments={"view": "approved-senders"})
        do(p, s, "Create Approved Sender", "help@a.example")
        submit(p, s, "Create Approved Sender", error="Already there", emailAddress="help@a.example")
        assert fields(p, s)["emailAddress"]["props"]["defaultValue"] == "help@a.example"
        back(p, s)
        assert empty(do(p, s, "Delete", "help@a.example"))[0] == "No approved senders found."
        assert asked(p)[-1]["title"] == "Delete Approved Sender"
        s, view = p.open("nosql-database")
        assert titles(view) == ["ocid1.table.1"]
        do(p, s, "Open in OCI", "ocid1.table.1")
        assert opened(p) == "https://cloud.oracle.com/nosql/tables"
    assert not site.wrong, site.wrong


def test_oci_objects(data):
    base = data.resolve()
    files = [{"name": "папка/", "size": 0}, {"name": "a b/ж?.txt", "size": 1536, "timeModified": "2026-01-02T03:04:05Z"}]

    def objects(query, *_):
        assert query["fields"] == "name,size,timeModified"
        return {"objects": [{"name": "last"}]} if query.get("start") == "l&st" else {"objects": files, "nextStartWith": "l&st"}

    def delete(*_):
        files.pop()
        return 204, ""

    site = Oracle({
        f"GET {STORAGE}": "space", f"GET {STORAGE}/space/b": [{"name": "Ведро", "namespace": "space", "timeCreated": "2026-01-02T03:04:05Z"}], f"GET {STORAGE}/space/b/Ведро/o": objects,
        f"DELETE {STORAGE}/space/b/Ведро/o/a b/ж?.txt": delete, f"PUT {STORAGE}/space/b/Ведро/o/new/файл.txt": (200, "")}, base / "home")
    # The answer is a JSON string, not an object.
    site.table[f"GET {STORAGE}"] = (200, '"space"')
    paper = base / "файл.txt"
    paper.write_text("содержимое", encoding="utf-8")
    with start("oci", data, site, secrets=[site.line]) as p:
        s, view = p.open("object-storage")
        view = do(p, s, "View Objects", "Ведро")
        assert titles(view) == ["папка/", "a b/ж?.txt"] and side(view, "a b/ж?.txt") == ["1.50 KiB", "Jan 2, 2026"]
        assert "Delete" not in offers(p, s, "папка/")
        assert titles(more(p, s)) == ["папка/", "a b/ж?.txt", "last"]
        do(p, s, "Upload", "last")
        submit(p, s, "Upload", error="Choose one file")
        submit(p, s, "Upload", error="does not exist", files=[str(base / "none")])
        p.say["response"] = 0
        submit(p, s, "Upload", files=[str(paper)], objectNamePrefix="new/")
        assert "“new/файл.txt”" in asked(p)[-1]["message"] and "Ведро" in asked(p)[-1]["message"] and not site.sent("PUT")
        p.say["response"] = 1
        site.down = (412, {"code": "IfNoneMatchFailed", "message": "exists"})
        submit(p, s, "Upload", error="Name Taken", files=[str(paper)], objectNamePrefix="new/")
        site.down = None
        assert said(submit(p, s, "Upload", files=[str(paper)], objectNamePrefix="new/")) == "Uploaded"
        put = site.sent("PUT")[-1]
        assert put[2] == "содержимое" and put[3]["if-none-match"] == "*" and len(site.sent("PUT")) == 2
        p.say["response"] = 0
        do(p, s, "Delete", "a b/ж?.txt")
        assert not site.sent("DELETE")
        p.say["response"] = 1
        assert titles(do(p, s, "Delete", "a b/ж?.txt")) == ["папка/"] and len(site.sent("DELETE")) == 1
        site.table[f"GET {STORAGE}"] = (200, "{}")
        assert empty(p.open("object-storage")[1])[0] == "Unreadable Answer"
    assert not site.wrong, site.wrong


def test_oci_vaults(data):
    management = "abc-management.kms.eu-frankfurt-1.oraclecloud.com"
    value = "секрет-из-хранилища"
    bundles = {"1": b64encode(value.encode()).decode(), "2": b64encode(b"\xff\x00\xfe").decode()}

    def create(_, body, __):
        assert body == {"vaultId": "v1", "secretName": "новый", "description": "", "keyId": "k1", "compartmentId": "ocid1.tenancy.t"}
        return {"id": "s2"}

    site = Oracle({
        "GET kms.eu-frankfurt-1.oraclecloud.com/20180608/vaults": [{"id": "v1", "displayName": "Сейф", "lifecycleState": "ACTIVE", "vaultType": "VIRTUAL_PRIVATE", "managementEndpoint": f"https://{management}"},
                                                                  {"id": "v2", "displayName": "Чужой", "managementEndpoint": "https://evil.example"}],
        "POST kms.eu-frankfurt-1.oraclecloud.com/20180608/vaults": lambda _, body, __: body, f"GET {management}/20180608/keys": [{"id": "k1", "displayName": "Ключ"}],
        f"GET {VAULTS}/secrets": lambda query, *_: [{"id": "s1", "secretName": "db"}] if query["vaultId"] in ("v1", "v2") else [], f"POST {VAULTS}/secrets": create,
        f"GET {VAULTS}/secrets/s1/versions": [{"versionNumber": 2, "stages": ["CURRENT", "LATEST"]}, {"versionNumber": 1, "stages": ["PREVIOUS"]}],
        "GET secrets.vaults.eu-frankfurt-1.oci.oraclecloud.com/20190301/secretbundles/s1": lambda query, *_: {"secretBundleContent": {"content": bundles[query["versionNumber"]]}}}, data.resolve() / "home")
    with start("oci", data, site, secrets=[site.line], private=[value, bundles["1"]]) as p:
        s, view = p.open("vault")
        assert titles(view) == ["Сейф", "Чужой"] and side(view, "Сейф") == ["Virtual Private"]
        do(p, s, "Create Vault", "Сейф")
        assert said(submit(p, s, "Create Vault", displayName="Второй")) == "Created"
        assert site.sent("POST")[-1][2] == {"displayName": "Второй", "vaultType": "DEFAULT", "compartmentId": "ocid1.tenancy.t"}
        do(p, s, "View Secrets", "Чужой")
        assert "Unreadable Answer" in page(do(p, s, "Create Secret", "db"))
        assert not site.sent("GET evil.example"), "signed requests stay in Oracle's cloud"
        back(p, s)
        back(p, s)
        view = do(p, s, "View Secrets", "Сейф")
        do(p, s, "Create Secret", "db")
        assert said(submit(p, s, "Create Secret", secretName="новый")) == "Created"
        assert "secret" not in json.dumps(p.shows[s]["root"]["props"].get("markdown") or "")
        view = do(p, s, "View Secret Versions", "db")
        assert titles(view) == ["2 (Current)", "1"] and value not in json.dumps(p.replies, ensure_ascii=False), "nothing is fetched unasked"
        assert not site.sent("GET secrets.")
        view = do(p, s, "View Secret Contents", "1")
        assert value in page(view) and offers(p, s) == ["Copy Secret", "Copy Secret as Base64"]
        do(p, s, "Copy Secret")
        assert copied(p) == value
        back(p, s)
        do(p, s, "View Secret Contents", "2 (Current)")
        assert offers(p, s) == ["Copy Secret as Base64"]
        do(p, s, "Copy Secret as Base64")
        assert copied(p) == bundles["2"]
    assert not site.wrong, site.wrong


if __name__ == "__main__":
    run(globals())
