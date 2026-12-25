"""Protocol tests for the other-01 lane. Run through tools/remote.py.

Every Port gets the origin of a local server or, for Clash, talks to a controller that a test
starts on this computer, so nothing here reaches a real service. Programs are stand-ins, except
Node.js, which runs code from these tests.
"""
import base64
from contextlib import contextmanager
import gzip
import hashlib
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import sys
from threading import Event, Thread
import time
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import MAC, FakeTools, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
DEAD = "http://127.0.0.1:9"  # Nothing listens there.
OPEN, COPY, ASK, SETTINGS = "host.shell.open", "host.clipboard.write", "host.dialog.confirm", "host.settings.open"
SELECTION, WINDOW, PASTE, REVEAL = "host.selection.read", "host.window.visibility", "host.clipboard.pasteText", "host.shell.reveal"
TEXT = "Привет 🙂 & <b>"


class Port(harness.Port):
    """Refuses actions of a view that is gone. The extension only draws again for those, so a test
    could take that for its answer."""

    def __init__(self, *args, **options):
        super().__init__(*args, **options)
        self.views = {}

    def request(self, method, *, error=None, **params):
        reply = super().request(method, error=error, **params)
        if isinstance(reply, dict) and reply.get("mode") == "view":
            self.views[params["sessionId"]] = shown(reply)
        return reply

    def act(self, session, action_id, *, error=None, **values):
        assert json.dumps(action_id) in self.views[session], f"{action_id} belongs to an older view"
        return super().act(session, action_id, error=error, **values)


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return [c["text"] for c in calls(port, COPY)]


def opened(port):
    return [c["target"] for c in calls(port, OPEN)]


def said(reply):
    """Every notice of a reply, and the message of a command without a view."""
    lines = [e.get("title") or "" for e in reply.get("effects") or []]
    return " ".join([*lines, reply.get("message") or ""])


def markdown(view):
    return view["root"]["props"]["markdown"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def options(view, field):
    node = next(n for n in view["root"]["children"] if n["props"].get("id") == field)
    return [child["props"]["value"] for child in node["children"]]


def shown(view):
    return json.dumps(view, ensure_ascii=False)


def names(view):
    return [a["title"] for a in view["actions"]]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def item(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def choose(port, session, view, value):
    """Picks a value in the dropdown of the search field."""
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def until(port, session, view, ready, limit=20):
    """Refreshes as the app does until `ready(view)`."""
    end = time.monotonic() + limit
    while not ready(view):
        assert time.monotonic() < end, f"It did not get there: {shown(view)[:900]}"
        time.sleep(0.05)
        reply = port.refresh(session)
        view = reply if reply["mode"] == "view" else view
    return view


def files_hide(folder, *secrets):
    for file in Path(folder).rglob("*"):
        if file.is_file():
            content = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in content, f"{secret} is readable in {file.name}"


class Service:
    """Answers through `handler(method, path, query, headers, body)` for one host, and first with
    whatever a test puts in `fail`. `log` has the method and the path of every request."""

    def __init__(self, host, handler):
        self.host, self.handler, self.fail, self.log, self.bodies = host, handler, [], [], []

    def __call__(self, method, host, path, query, headers, body):
        assert host == self.host, host
        headers = {name.lower(): value for name, value in headers.items()}
        self.log.append((method, path))
        if self.fail:
            return self.fail.pop(0)
        kind = headers.get("content-type", "")
        if kind.startswith("application/json"):
            body = json.loads(body)
        elif kind.startswith("application/x-www-form-urlencoded"):
            body = {name: values[0] for name, values in parse_qs(body.decode(), keep_blank_values=True).items()}
        self.bodies.append(body)
        return self.handler(method, path, parse_qs(query), headers, body)


def several(*services):
    """One server for more than one host."""
    def route(method, host, path, query, headers, body):
        service = next((s for s in services if s.host == host), None)
        return service(method, host, path, query, headers, body) if service else (404, "")
    return route


def host(answers=None, effects=None):
    """Synthetic host effects. `answers` are the answers to the questions; the default is yes."""
    ask = (lambda _: answers.pop(0)) if answers is not None else YES
    return {OPEN: True, COPY: True, ASK: ask, SETTINGS: True, WINDOW: True, SELECTION: "", PASTE: True, REVEAL: True, **(effects or {})}


BAD = [((500, "x"), "HTTP 500"), ((429, {}), "rate limiting"), ((404, {}), "could not find"), ((200, "<html>"), "invalid JSON")]


def recovers(port, service, command, good, preferences=None, bad=BAD):
    """Each kind of failure gives a page with Refresh, and Refresh brings the real page."""
    for answer, words in bad:
        service.fail = [answer]
        session, view = port.open(command, preferences=preferences)
        assert words in shown(view), view
        view = port.act(session, action(view, "Refresh"))
        assert good(view), view


def needs_settings(port, command, preferences, log=()):
    """Without a setting there is a page that says so, and nothing is sent."""
    before = len(log)
    session, view = port.open(command, preferences=preferences)
    port.act(session, action(view, "Open Settings"))
    assert calls(port, SETTINGS), port.calls
    assert "settings" in shown(view) and len(log) == before, "Asked the service without a key"


def unreachable(port, command, preferences=None):
    _, view = port.open(command, preferences=preferences)
    assert "Could not reach" in shown(view) and "Refresh" in names(view), view


@contextmanager
def streams(answer):
    """A server whose answers may be written bit by bit. `answer(method, path, query, headers,
    body, gone)` returns a status and bytes, text, JSON data or an iterator of bytes."""
    gone = Event()

    class Handler(BaseHTTPRequestHandler):
        def _any(self):
            path, _, query = self.path.partition("?")
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            headers = {name.lower(): value for name, value in self.headers.items()}
            status, payload = answer(self.command, path, parse_qs(query), headers, body, gone)
            self.send_response(status)
            if hasattr(payload, "__next__"):
                self.send_header("Connection", "close")
                self.end_headers()
                for part in payload:
                    self.wfile.write(part)
                    self.wfile.flush()
                return
            if not isinstance(payload, bytes):
                payload = (payload if isinstance(payload, str) else json.dumps(payload)).encode()
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        do_GET = do_POST = do_PUT = do_PATCH = _any

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    server.block_on_close = False
    server.handle_error = lambda *_: None
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
    finally:
        gone.set()
        server.shutdown()
        server.server_close()


def fake(folder, **sources):
    """Stand-ins that Windows can start too."""
    tools = FakeTools(folder, **sources)
    if not MAC:
        for name in sources:
            (tools.folder / f"{name}.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0{name}" %*\n', encoding="utf-8")
    return tools


# ---- feishu-document-creator and lark-applink ----


def test_feishu_opens_the_page_for_each_kind(data):
    with Port(BINS, LANE, "feishu-document-creator", data, host()) as port:
        for command in ["docx", "base", "sheet", "mindnote"]:
            _, reply = port.open(command, preferences={"appType": "lark"})
            assert reply["mode"] == "no-view", reply
        port.open("docx", preferences={"appType": "feishu"})
        site = "https://www.larksuite.com/drive/create/?type="
        assert opened(port) == [site + "docx", site + "base", site + "sheet", site + "mindnote", "https://www.feishu.cn/drive/create/?type=docx"]
        port.open("docx", preferences={"appType": ""}, error="settings")
        assert len(opened(port)) == 5
    with Port(BINS, LANE, "feishu-document-creator", data, host(effects={OPEN: False})) as port:
        port.open("sheet", preferences={"appType": "lark"}, error="could not open")


def test_applink_opens_each_place(data):
    places = {
        "open_calender": "calendar/open", "open_calender_account": "calendar/account", "open_calender_create": "calendar/event/create",
        "open_calender_view_meeting": "calendar/view?type=meeting", "open_calender_view_week": "calendar/view?type=week",
        "open_chat": "chat/open", "open_lark_app": "op/open", "open_todo": "todo/open", "open_todo_tab_all": "todo/view?tab=all",
        "open_todo_tab_assign_from_me": "todo/view?tab=assign_from_me", "open_todo_tab_followed": "todo/view?tab=followed",
    }
    with Port(BINS, LANE, "lark-applink", data, host()) as port:
        assert {c["name"] for c in port.manifest["commands"]} == set(places)
        for command in places:
            _, reply = port.open(command, preferences={"type": "feishu"})
            assert reply["mode"] == "no-view", reply
        assert opened(port) == ["https://applink.feishu.cn/client/" + place for place in places.values()]
        port.open("open_chat", preferences={"type": "lark"})
        assert opened(port)[-1] == "https://applink.larksuite.com/client/chat/open"
        port.open("open_chat", preferences={"type": "x"}, error="settings")


# ---- lark ----

LARK = {"type": "lark"}
SESSION = "XN0YXJ0-secret-session"


class LarkSite:
    """The three hosts of Lark. `phone` are the answers of the sign-in, the last one stays."""

    def __init__(self, phone=("scan", "ok")):
        self.phone, self.codes, self.valid = list(phone), 0, True
        self.nodes = {f"n{n}": self.node(f"n{n}", f"Plan {n}") for n in range(3)}
        self.nodes["n1"].update(name="", icon_info='{"type":1,"key":"1f600"}', type=8)
        self.login = Service("login.larksuite.com", self.sign_in)
        self.docs = Service("www.larksuite.com", self.space)
        self.tenant = Service("tenant.larksuite.com", self.minutes)
        self.minute = [{"topic": "Weekly &amp; <em>more</em>", "url": "https://x.larksuite.com/minutes/1", "start_time": 1700000000000, "owner_name": "Ann", "object_token": "m1"}]
        self.routes = several(self.login, self.docs, self.tenant)

    @staticmethod
    def node(token, name):
        return {"obj_token": token, "name": name, "url": f"https://x.larksuite.com/docx/{token}", "type": 22, "owner_id": "u1",
                "activity_time": 1700000000, "extra": {"parent_folder_name": "Folder"}}

    def sign_in(self, method, path, query, headers, body):
        assert (method, headers["x-app-id"], headers["x-api-version"]) == ("POST", "2", "1.0.8"), headers
        if path == "/accounts/qrlogin/init":
            assert body == {"biz_type": None, "redirect_uri": "https://www.larksuite.com"}, body
            self.codes += 1
            step = {"next_step": "qr_login_polling", "step_info": {"status": 0, "token": f"code-{self.codes}", "user": None}}
            return 200, {"code": 0, "data": step}, {"X-Flow-Key": f"flow-{self.codes}"}
        assert path == "/accounts/qrlogin/polling" and headers["x-flow-key"] == f"flow-{self.codes}", (path, headers)
        time.sleep(0.05)
        now = self.phone.pop(0) if len(self.phone) > 1 else self.phone[0]
        if now == "ok":
            return 200, {"code": 0, "data": {"next_step": "enter_app", "step_info": {"status": 4}}}, {"Set-Cookie": f"session={SESSION}; Domain=.larksuite.com; HttpOnly"}
        status = {"wait": 1, "scan": 2, "cancel": 3, "old": 5}[now]
        return 200, {"code": 0, "data": {"next_step": "qr_login_polling", "step_info": {"status": status}}}

    def signed_in(self, headers):
        return self.valid and f"session={SESSION}" in headers.get("cookie", "").split("; ")

    def space(self, method, path, query, headers, body):
        if not self.signed_in(headers):
            return 200, {"code": 5, "msg": "Login Required"}
        assert headers["referer"] == "https://www.larksuite.com"
        users = {"u1": {"name": "Ann"}}
        if path == "/space/api/explorer/recent/list/":
            assert query["length"] == ["15"], query
            return 200, {"code": 0, "data": {"node_list": list(self.nodes), "entities": {"nodes": self.nodes, "users": users}}}
        if path == "/space/api/explorer/recent/delete/":
            assert method == "POST"
            del self.nodes[body["obj_token"]]
            return 200, {"code": 0, "data": {}}
        assert path == "/space/api/search/refine_search/" and query["query"] == ["план & 1"], (path, query)
        found = {"title": "<em>План</em> &amp; 1", "preview": "about <em>it</em>", "url": "https://x.larksuite.com/space/sheet/s1", "type": 3, "owner_id": "u1", "edit_time": 1700000000}
        return 200, {"code": 0, "data": {"tokens": ["s1"], "entities": {"objs": {"s1": found}, "users": users}}}

    def minutes(self, method, path, query, headers, body):
        if path == "/minutes/me":
            return 302, "", {"Location": "https://tenant.larksuite.com/minutes/home"}
        if path == "/minutes/home":
            return 200, "<html>", {"Set-Cookie": "bv_csrf_token=csrf1; Path=/"}
        if not self.signed_in(headers):
            return 401, {"code": 99991641, "msg": "Login Required"}
        if path == "/minutes/api/space/list":
            assert (query["size"], query["space_name"]) == (["15"], ["1"]), query
            return 200, {"code": 0, "data": {"list": self.minute, "has_more": False}}
        if path == "/minutes/api/space/remove":
            assert headers["bv-csrf-token"] == "csrf1" and "bv_csrf_token=csrf1" in headers["cookie"], headers
            assert body == {"object_tokens": "m1", "space_name": "1"}, body
            self.minute = []
            return 200, {"code": 0, "data": {}}
        assert path == "/minutes/api/search" and query["query"] == ["weekly"], (path, query)
        return 200, {"code": 0, "data": {"meetings": self.minute}}


def sign_in(port, command):
    session, view = port.open(command, preferences=LARK)
    assert "Sign In" in markdown(view) and "data:image/png;base64," in markdown(view), view
    return session, until(port, session, view, lambda v: v["root"]["type"] == "List")


def test_lark_signs_in_with_a_code_and_lists_documents(data):
    site = LarkSite(["wait", "scan", "scan", "ok"])
    with web(site.routes) as (origin, _), Port(BINS, LANE, "lark", data, host(), origin) as port:
        session, view = port.open("search-docs", preferences=LARK)
        assert "scan this code" in markdown(view), view
        until(port, session, view, lambda v: "Confirm the sign-in" in shown(v) or v["root"]["type"] == "List")
        view = until(port, session, view, lambda v: v["root"]["type"] == "List")
        assert titles(view) == ["Plan 0", "Untitled", "Plan 2"], titles(view)
        assert item(view, "Untitled")["icon"] == "\U0001f600" and "Ann" in shown(view) and "Folder" in shown(view)
        assert port.refresh(session)["mode"] == "unchanged"
        first = items(view)[0]
        port.act(session, action(view, "Open in Browser", first))
        port.act(session, action(view, "Copy URL", first))
        assert opened(port) == copied(port) == ["https://x.larksuite.com/docx/n0"]
        view = port.search(session, "план & 1")
        assert titles(view) == ["План & 1"] and "Remove from Recent Documents" not in names(view), view
        port.act(session, action(view, "Open in Browser"))
        assert opened(port)[-1] == "https://x.larksuite.com/sheets/s1"
        view = port.search(session, "")
        view = port.act(session, action(view, "Remove from Recent Documents", items(view)[0]))
        assert titles(view) == ["Untitled", "Plan 2"] and "Removed" in said(view), view
        assert SESSION not in shown(view) and SESSION not in json.dumps(port.calls)
    files_hide(data, SESSION)
    # The next start needs no code.
    with web(site.routes) as (origin, _), Port(BINS, LANE, "lark", data, host([NO, YES]), origin) as port:
        session, view = port.open("search-docs", preferences=LARK)
        assert titles(view) == ["Untitled", "Plan 2"] and site.codes == 1, view
        assert len(titles(port.act(session, action(view, "Remove from Recent Documents")))) == 2
        view = port.act(session, action(port.search(session, ""), "Sign Out"))
        assert "Sign In" in markdown(view) and "Signed out" in said(view), view


def test_lark_minutes_are_searched_and_removed(data):
    site = LarkSite()
    with web(site.routes) as (origin, _), Port(BINS, LANE, "lark", data, host(), origin) as port:
        session, view = sign_in(port, "search-minutes")
        assert titles(view) == ["Weekly & more"], view
        port.act(session, action(view, "Open in Browser"))
        assert opened(port) == ["https://x.larksuite.com/minutes/1"]
        assert titles(port.search(session, "weekly")) == ["Weekly & more"]
        view = port.act(session, action(port.search(session, ""), "Remove from Recent Minutes"))
        assert not titles(view) and "Nothing Recent" in shown(view), view


def test_lark_codes_are_renewed_canceled_and_sessions_end(data):
    site = LarkSite(["old", "wait"])
    with web(site.routes) as (origin, _), Port(BINS, LANE, "lark", data, host(), origin) as port:
        session, first = port.open("search-docs", preferences=LARK)
        view = until(port, session, first, lambda v: markdown(v) != markdown(first))
        assert site.codes == 2 and "scan this code" in markdown(view)
        site.phone = ["cancel"]
        view = until(port, session, view, lambda v: "canceled" in shown(v))
        site.phone = ["ok"]
        view = port.act(session, action(view, "Refresh QR Code"))
        view = until(port, session, view, lambda v: v["root"]["type"] == "List")
        site.valid, site.phone = False, ["wait"]
        view = port.act(session, action(view, "Refresh"))
        assert "Your Session Has Ended" in markdown(view), view


def test_lark_explains_failures(data):
    site = LarkSite()
    with web(site.routes) as (origin, _), Port(BINS, LANE, "lark", data, host(), origin) as port:
        needs_settings(port, "search-docs", {"type": "self-hosted"}, site.login.log)
        needs_settings(port, "search-docs", {"type": "lark", "selfHostedDomain": "a b"}, site.login.log)
        recovers(port, site.login, "search-docs", lambda v: "Sign In" in shown(v), LARK)
        sign_in(port, "search-docs")
        recovers(port, site.docs, "search-docs", titles, LARK, BAD + [((200, {"code": 7, "msg": "Too odd"}), "Too odd")])
        recovers(port, site.tenant, "search-minutes", titles, LARK)
        site.nodes = {}
        assert "Nothing Recent" in shown(port.open("search-docs", preferences=LARK)[1])
    with Port(BINS, LANE, "lark", data, host(), DEAD) as port:
        unreachable(port, "search-docs", LARK)


# ---- flutter-documentation-search ----


def flutter_entry(name, kind=3, parent="widgets", rank=0):
    return {"name": name, "qualifiedName": f"{parent}.{name}", "href": f"{parent}/{name}-class.html", "kind": kind, "packageRank": rank,
            "desc": f"About {name}\n{TEXT}", "enclosedBy": {"name": parent, "kind": 9, "href": f"{parent}/"}}


def flutter_service(entries):
    body = gzip.compress(json.dumps(entries).encode())

    def handler(method, path, query, headers, _):
        assert path == "/flutter/index.json" and headers["accept-encoding"] == "gzip", (path, headers)
        return 200, body, {"Content-Encoding": "gzip"}
    return Service("api.flutter.dev", handler)


def test_flutter_finds_and_opens(data):
    entries = [flutter_entry("AnimatedContainer"), flutter_entry("Container"), flutter_entry("color", 16, "Container"), *[flutter_entry(f"Row{n}") for n in range(150)]]
    api = flutter_service(entries)
    with web(api) as (origin, _), Port(BINS, LANE, "flutter-documentation-search", data, host(), origin) as port:
        session, view = port.open("index")
        assert "Flutter Documentation" in titles(view) and "Install Flutter" in titles(view), view
        port.act(session, action(view, "Open in Browser", items(view)[0]))
        view = port.search(session, "container")
        assert titles(view) == ["Container", "AnimatedContainer", "color"], titles(view)
        first = items(view)[0]
        port.act(session, action(view, "Open in Browser", first))
        port.act(session, action(view, "Copy Link", first))
        port.act(session, action(view, "Copy Name", first))
        link = "https://api.flutter.dev/flutter/widgets/Container-class.html"
        assert opened(port) == ["https://docs.flutter.dev/", link] and copied(port) == [link, "Container"]
        assert len(titles(port.search(session, "row"))) == 100
        assert "Nothing Found" in shown(port.search(session, "zzz 🙂"))
        assert len(api.log) == 1, "A search must not load the index again"
        port.act(session, action(port.search(session, "row1"), "Refresh"))
        assert len(api.log) == 2
    # The saved index works without a network, and says so when the user asks for a new one.
    with Port(BINS, LANE, "flutter-documentation-search", data, host(), DEAD) as port:
        session, _ = port.open("index")
        view = port.search(session, "container")
        assert titles(view)[0] == "Container" and "Saved index" not in shown(view), view
        view = port.act(session, action(view, "Refresh"))
        assert titles(view)[0] == "Container" and "Saved index" in shown(view) and "Could not reach" in shown(view), view


def test_flutter_explains_failures(data):
    api = flutter_service([flutter_entry("Container")])
    bad = [*BAD[:3], ((200, "<html>"), "does not know"), ((200, gzip.compress(b"[]" * 99)[:20]), "damaged")]
    for index, failure in enumerate(bad):
        with web(api) as (origin, _), Port(BINS, LANE, "flutter-documentation-search", data / str(index), host(), origin) as port:
            recovers(port, api, "index", lambda v: "Install Flutter" in titles(v), None, [failure])
    with Port(BINS, LANE, "flutter-documentation-search", data / "x", host(), DEAD) as port:
        unreachable(port, "index")


# ---- sketch ----

SKETCH = {"email": "me@example.com", "password": " p&ss "}


class SketchSite:
    def __init__(self, documents=3):
        self.token, self.logins, self.documents = "tok-1", 0, documents
        self.service = Service("graphql.sketch.cloud", self.answer)
        self.asked = []

    def answer(self, method, path, query, headers, body):
        if path == "/oauth/token":
            self.logins += 1
            if body != {**SKETCH, "grant_type": "password"}:
                return 401, {"code": 401, "message": f"Wrong password {body['password']}"}
            return 200, {"access_token": self.token, "token_type": "bearer"}
        assert path == "/api"
        if headers.get("authorization") != f"Bearer {self.token}":
            return 200, {"data": None, "errors": [{"code": 401, "message": "no", "extensions": {"code": "UNAUTHORIZED"}}]}
        text, given = body["query"], body["variables"]
        self.asked.append(given)
        if "me{" in text:
            return 200, {"data": {"me": {"personalWorkspace": {"identifier": "w-me", "name": "Personal"}, "workspaces": [{"identifier": "w-1", "name": "Team"}]}}}
        if "projects(" in text:
            rows = [{"identifier": f"p{n}", "name": f"Project {n}", "shortId": f"short{n}"} for n in range(3)]
            return 200, {"data": {"workspace": {"projects": {"entries": rows, "meta": {"after": None, "totalCount": 3}}}}}
        start = int(given["after"] or 0)
        name = given["search"]["name"]
        rows = [self.share(n, given["id"]) for n in range(self.documents) if name.lower() in f"doc {n}"]
        shares = {"entries": rows[start:start + 50], "meta": {"after": str(start + 50) if start + 50 < len(rows) else None, "totalCount": len(rows)}}
        return 200, {"data": {"project" if "project(shortId" in text else "workspace": {"shares": shares}}}

    @staticmethod
    def share(n, place):
        return {"identifier": f"{place}-{n}", "name": f"Doc {n}", "updatedAt": "2026-01-02T03:04:05Z", "publicUrl": f"https://www.sketch.com/s/{place}-{n}",
                "project": {"name": "Icons"}, "version": {"previewFiles": [{"thumbnails": [{"url": "https://cdn.example/t.png"}]}]}}


def test_sketch_documents_are_searched_paged_and_opened(data):
    site = SketchSite(70)
    with web(site.service) as (origin, _), Port(BINS, LANE, "sketch", data, host(), origin) as port:
        session, view = port.open("searchDocuments", preferences=SKETCH)
        assert len(titles(view)) == 50 and "Team" in shown(view) and "Icons" in shown(view), view
        assert items(view)[0]["icon"] == {"source": "https://cdn.example/t.png"}
        assert len(titles(more(port, session))) == 70
        view = port.search(session, "doc 12")
        assert titles(view) == ["Doc 12"], titles(view)
        port.act(session, action(view, "Open in Browser"))
        port.act(session, action(view, "Copy Document ID"))
        assert opened(port) == ["https://www.sketch.com/s/w-1-12"] and copied(port) == ["w-1-12"]
        if MAC:
            port.act(session, action(view, "Open in Sketch"))
            assert opened(port)[-1] == "sketch://sketch.cloud/s/w-1-12"
        else:
            assert "Open in Sketch" not in names(view)
        view = port.act(session, action(view, "Switch Workspace"))
        assert titles(view) == ["Team", "Personal"], view
        view = port.act(session, action(view, "Show This Workspace", item(view, "Personal")))
        assert titles(view) == ["Doc 12"] and "Personal" in shown(view) and site.asked[-1]["id"] == "w-me", view
        assert site.logins == 1, "One sign-in is enough"
        # The sign-in ends: Tezbar signs in again without a word.
        site.token = "tok-2"
        view = port.search(session, "doc 13")
        assert titles(view) == ["Doc 13"] and site.logins == 2, view
        assert "deleted" in said(port.act(session, action(view, "Delete Saved Lists")))
    files_hide(data, "tok-1", "tok-2", "p&ss", "me@example.com")


def test_sketch_projects_lead_to_their_documents(data):
    site = SketchSite()
    with web(site.service) as (origin, _), Port(BINS, LANE, "sketch", data, host(), origin) as port:
        session, view = port.open("searchProjects", preferences=SKETCH)
        assert titles(view) == ["Project 0", "Project 1", "Project 2"], view
        view = port.search(session, "ject 2")
        assert titles(view) == ["Project 2"], view
        port.act(session, action(view, "Copy Web URL"))
        port.act(session, action(view, "Copy Project ID"))
        assert copied(port) == ["https://www.sketch.com/workspace/w-1/p/short2", "short2"]
        view = port.act(session, action(view, "Show Documents"))
        assert titles(view) == ["Doc 0", "Doc 1", "Doc 2"] and "Project 2" in shown(view), view
        assert view["root"]["props"]["searchText"] == "" and site.asked[-1]["id"] == "short2"
        view = back(port, session, view)
        assert titles(view) == ["Project 2"] and view["root"]["props"]["searchText"] == "ject 2", view


def test_sketch_explains_failures_and_keeps_the_last_list(data):
    site = SketchSite()
    with web(site.service) as (origin, _), Port(BINS, LANE, "sketch", data / "a", host(), origin) as port:
        needs_settings(port, "searchDocuments", {"email": "", "password": "x"}, site.service.log)
        needs_settings(port, "searchProjects", {"email": "a@b.c", "password": ""}, site.service.log)
        _, view = port.open("searchDocuments", preferences={**SKETCH, "password": "h1dden"})
        assert "did not accept" in shown(view) and "Open Settings" in names(view) and "h1dden" not in shown(view), view
        recovers(port, site.service, "searchDocuments", titles, SKETCH, [BAD[0], BAD[3]])
    with web(site.service) as (origin, _), Port(BINS, LANE, "sketch", data / "a", host(), origin) as port:
        site.service.fail = [(200, {"access_token": "tok-1"}), (429, {})]
        _, view = port.open("searchDocuments", preferences=SKETCH)
        assert len(titles(view)) == 3 and "Saved list" in shown(view) and "rate limiting" in shown(view), view
    with Port(BINS, LANE, "sketch", data / "a", host(), DEAD) as port:
        _, view = port.open("searchDocuments", preferences=SKETCH)
        assert len(titles(view)) == 3 and "Could not reach" in shown(view), view
        # Another account must not see the list.
        unreachable(port, "searchDocuments", {**SKETCH, "email": "you@example.com"})
        unreachable(port, "searchProjects", SKETCH)
    site.documents = 0
    with web(site.service) as (origin, _), Port(BINS, LANE, "sketch", data / "b", host(), origin) as port:
        assert "No Documents" in shown(port.open("searchDocuments", preferences=SKETCH)[1])


# ---- clash ----

SECRET = "s3cret-of-clash"


class Controller:
    def __init__(self, secret=SECRET):
        self.secret, self.mode, self.now, self.fail, self.log, self.levels = secret, "Rule", "Tokyo", [], [], []

    def __call__(self, method, path, query, headers, body, gone):
        self.log.append((method, unquote(path)))
        if self.fail and path not in ("/traffic", "/logs"):
            return self.fail.pop(0)
        if headers.get("authorization") != (f"Bearer {self.secret}" if self.secret else None):
            return 401, {"message": "Unauthorized"}
        body = json.loads(body) if body else None
        if path == "/version":
            return 200, {"version": "1.18"}
        if path == "/traffic":
            return 200, self.lines(gone, [{"up": 1500, "down": 2500000}])
        if path == "/logs":
            self.levels.append(query["level"][0])
            return 200, self.lines(gone, [{"type": "info", "payload": f"[TCP] {TEXT} {n}"} for n in range(3)])
        if path == "/connections":
            row = {"metadata": {"network": "tcp", "type": "HTTP", "sourceIP": "127.0.0.1", "destinationIP": "1.2.3.4", "destinationPort": "443", "host": "", "process": "curl"},
                   "upload": 1200, "download": 5_000_000, "start": "2026-01-02T03:04:05Z", "chains": ["Tokyo", "Proxy"], "rule": "DomainSuffix", "rulePayload": "example.com"}
            two = [{**row, "id": "c1"}, {**row, "id": "c2", "metadata": {**row["metadata"], "host": "example.com"}}]
            return 200, {"downloadTotal": 7_000_000_000, "uploadTotal": 8000, "connections": two}
        if path == "/configs":
            if method == "PATCH":
                if body["mode"] == "script":
                    return 400, {"message": "Body invalid"}
                self.mode = body["mode"]
                return 204, b""
            return 200, {"mode": self.mode}
        if path == "/rules":
            return 200, {"rules": [{"type": "DomainSuffix", "payload": f"site{n}.example", "proxy": "Proxy"} for n in range(150)] + [{"type": "Match", "payload": "", "proxy": "DIRECT"}]}
        if method == "PUT":
            assert unquote(path) == "/proxies/Proxy 🙂/a", path
            self.now = body["name"]
            return 204, b""
        assert path == "/proxies", path
        return 200, {"proxies": {
            "Auto": {"type": "URLTest", "name": "Auto", "now": "Osaka", "all": ["Osaka"]},
            "GLOBAL": {"type": "Selector", "name": "GLOBAL", "now": "DIRECT", "all": ["Proxy 🙂/a", "Auto"]},
            "Proxy 🙂/a": {"type": "Selector", "name": "Proxy 🙂/a", "now": self.now, "all": ["Tokyo", "Osaka"]},
            "Tokyo": {"type": "Vmess", "history": [{"delay": 42}]}, "Osaka": {"type": "Vmess", "history": [{"delay": 0}]}}}

    @staticmethod
    def lines(gone, rows):
        def parts():
            wire = b"".join((json.dumps(row) + "\n").encode() for row in rows)
            yield wire[:9]  # A line may arrive in two parts.
            time.sleep(0.05)
            yield wire[9:]
            gone.wait(30)
        return parts()


def add_backend(port, session, view, url, secret):
    view = port.act(session, action(view, "Add a Backend"))
    assert fields(view)["url"]["defaultValue"] == "http://127.0.0.1:9090"
    return port.act(session, action(view, "Save Backend"), url=url, secret=secret)


def show(port, session, view, title):
    return port.act(session, action(view, f"Show {title}"))


def test_clash_keeps_backends_and_their_secrets(data):
    clash = Controller()
    with streams(clash) as url, Port(BINS, LANE, "clash", data, host([NO, YES, NO, YES, YES])) as port:
        session, home = port.open("index")
        assert titles(home) == ["Overview", "Mode", "Proxies", "Rules", "Connections", "Logs", "Backends"], home
        view = show(port, session, home, "Rules")
        assert "No Backend Yet" in shown(view) and not clash.log, view
        view = back(port, session, view)
        view = show(port, session, view, "Backends")
        assert titles(view) == ["Add a Backend"], view
        # A wrong secret: the form stays, and saving is up to the user.
        form = port.act(session, action(view, "Add a Backend"))
        port.act(session, action(form, "Save Backend"), url="ftp://x", secret="", error="Enter the address")
        form = port.act(session, action(form, "Save Backend"), url=url, secret="wrong")
        assert form["root"]["type"] == "Form" and "refused the secret" in calls(port, ASK)[0]["message"], form
        view = port.act(session, action(form, "Save Backend"), url=url + "/", secret=SECRET)
        assert titles(view) == [url, "Add a Backend", "Remove All Backends"] and "With a secret" in shown(view), view
        assert SECRET not in shown(view) and SECRET not in json.dumps(port.calls)
        view = add_backend(port, session, view, "127.0.0.1:9", "")
        assert "http://127.0.0.1:9" in titles(view) and "saved" in said(view), view
        view = port.act(session, action(view, "Use This Backend", item(view, url)))
        view = port.act(session, action(view, "Remove Backend…", item(view, "http://127.0.0.1:9")))
        assert "http://127.0.0.1:9" in titles(view), "The user said no"
        view = port.act(session, action(view, "Remove Backend…", item(view, "http://127.0.0.1:9")))
        assert titles(view)[0] == url and len(titles(view)) == 3, view
    files_hide(data, SECRET)
    with streams(clash) as _, Port(BINS, LANE, "clash", data, host()) as port:
        session, home = port.open("index")
        assert url in shown(home) and port.refresh(session)["mode"] == "unchanged"
        view = show(port, session, home, "Backends")
        view = port.act(session, action(view, "Remove All Backends…"))
        assert titles(view) == ["Add a Backend"], view
        assert "No Backend Yet" in shown(port.open("mode")[1])


def with_backend(port, url, secret=SECRET):
    session, view = port.open("mode")
    add_backend(port, session, view, url, secret)
    return port.open("index")


def test_clash_shows_what_happens_now(data):
    clash = Controller()
    with streams(clash) as url, Port(BINS, LANE, "clash", data, host()) as port:
        session, home = with_backend(port, url)
        view = show(port, session, home, "Overview")
        view = until(port, session, view, lambda v: "2.5 MB/s" in shown(v))
        assert "1.5 KB/s" in shown(view) and "7.0 GB" in shown(view) and "8.0 KB" in shown(view), view
        view = show(port, session, back(port, session, view), "Connections")
        assert titles(view) == ["1.2.3.4:443", "example.com:443"] and "5.0 MB ↓  1.2 KB ↑" in shown(view), view
        view = port.act(session, action(view, "Show Rules"))
        assert "DomainSuffix (example.com)" in shown(view) and "HTTP (tcp)" in shown(view), view
        assert "DomainSuffix" in shown(port.refresh(session)), "A refresh must keep the choice"
        assert titles(port.search(session, "example")) == ["example.com:443"]
        view = port.refresh(session)
        port.act(session, action(view, "Copy Address"))
        assert titles(view) == ["example.com:443"] and copied(port) == ["example.com:443"]
        view = show(port, session, back(port, session, view), "Logs")
        view = until(port, session, view, lambda v: len(titles(v)) == 3)
        assert titles(view)[0] == f"[TCP] {TEXT} 2", titles(view)
        choose(port, session, view, "debug")
        assert clash.levels[0] == "info"
        until(port, session, view, lambda _: clash.levels[-1] == "debug")


def test_clash_switches_proxies_and_modes(data):
    clash = Controller()
    with streams(clash) as url, Port(BINS, LANE, "clash", data, host()) as port:
        session, home = with_backend(port, url)
        view = show(port, session, home, "Proxies")
        assert titles(view) == ["Proxy 🙂/a", "Auto", "GLOBAL"], titles(view)
        view = port.act(session, action(view, "Show Proxies", items(view)[0]))
        assert titles(view) == ["Tokyo", "Osaka"] and "42 ms" in shown(view) and "No answer" in shown(view), view
        view = port.act(session, action(view, "Use This Proxy", items(view)[1]))
        assert clash.now == "Osaka" and "Osaka" in said(view) and "Current" in shown(items(view)[1]), view
        view = back(port, session, view)
        assert "Osaka" in shown(items(view)[0]), view
        view = port.act(session, action(view, "Show Proxies", items(view)[1]))
        assert "Use This Proxy" not in names(view), "Clash chooses in this group"
        view = show(port, session, back(port, session, back(port, session, view)), "Rules")
        assert len(titles(view)) == 100 and len(titles(more(port, session))) == 151
        assert titles(port.search(session, "direct")) == ["Everything else"]
        session, view = port.open("mode")
        assert "Current" in shown(item(view, "Rule")), view
        view = port.act(session, action(view, "Use This Mode", item(view, "Direct")))
        assert clash.mode == "direct" and "Current" in shown(item(view, "Direct")), view
        port.act(session, action(view, "Use This Mode", item(view, "Script")), error="Body invalid")


def test_clash_explains_failures(data):
    clash = Controller(secret="")
    bad = [((500, "x"), "HTTP 500"), ((404, {}), "HTTP 404"), ((200, "<html>"), "invalid JSON"), ((401, {}), "refused the secret")]
    with streams(clash) as url, Port(BINS, LANE, "clash", data, host()) as port:
        session, home = with_backend(port, url, "")
        for answer, words in bad:
            clash.fail = [answer]
            view = show(port, session, home, "Proxies")
            assert words in shown(view), view
            view = port.act(session, action(view, "Refresh"))
            assert len(titles(view)) == 3, view
            home = back(port, session, view)
        # A screen that refreshes itself also recovers by itself.
        clash.fail = [(500, "x")]
        view = show(port, session, home, "Connections")
        assert "HTTP 500" in shown(view) and len(titles(port.refresh(session))) == 2
    with Port(BINS, LANE, "clash", data, host()) as port:
        session, view = port.open("mode")
        assert "Clash does not answer" in shown(view) and "Refresh" in names(view), view


# ---- node-js-evaluate ----


def node_folder():
    found = shutil.which("node") if not MAC else None
    found = found or next(iter(sorted(Path("/opt/homebrew/Cellar/node").glob("*/bin/node"), reverse=True)), None)
    assert found, "These tests need Node.js"
    return {"TEZBAR_PORT_FIXTURE_TOOLS": str(Path(found).parent)}


def test_node_runs_code_when_asked(data):
    with Port(BINS, LANE, "node-js-evaluate", data, host(), env=node_folder()) as port:
        session, view = port.open("index")
        assert "Type Some JavaScript" in shown(view), view

        def result(code):
            view = port.search(session, code)
            assert titles(view) == [" ".join(code.split())] and "Copy Result" not in names(view), view
            view = port.act(session, action(view, "Run Code"))
            return view, items(view)[0]

        view, row = result("[1, 2, 3].map(n => n * 2)")
        assert row["title"] == "[ 2, 4, 6 ]" and "Array" in shown(view), view
        port.act(session, action(view, "Copy Result"))
        port.act(session, action(view, "Copy Code"))
        assert copied(port) == ["[ 2, 4, 6 ]", "[1, 2, 3].map(n => n * 2)"]
        for code, wanted in [
            ("{a: 'Привет 🙂'}", "{ a: 'Привет 🙂' }"), ("'a' + `b` // note", "ab"), ("const a = 40; a + 2", "42"), ("", None),
            ("await Promise.resolve(7)", "7"), ("const b = await Promise.resolve(8); return b", "8"), ("Promise.reject(new TypeError('no'))", "TypeError: no"),
            ("require('path').basename('/a/b.txt')", "b.txt"), ("undefined", "undefined"), ("null", "null"), ("'a\\nb'", "a"),
            ("setTimeout(() => { throw new Error('late') }, 0); new Promise(() => {})", "Error: late"),
        ]:
            if code:
                view, row = result(code)
                assert row["title"] == wanted, (code, row["title"], shown(view)[-600:])
        view, row = result("let c = 1 +")
        assert row["title"].startswith("SyntaxError") and "Copy Error" in names(view), view
        view, row = result("console.log('hi', {a: 1}); process.stdout.write('raw'); 5")
        assert row["title"] == "5" and "hi { a: 1 }\nraw" in json.loads(shown(view))["root"]["children"][0]["children"][0]["props"]["markdown"], view
        port.act(session, action(view, "Copy Console Output"))
        assert copied(port)[-1] == "hi { a: 1 }\nraw"
        view, row = result("while (true) {}")
        assert "did not finish within 8 seconds" in row["title"], view


def test_node_runs_while_typing_if_allowed(data):
    with Port(BINS, LANE, "node-js-evaluate", data, host(), env=node_folder()) as port:
        session, _ = port.open("index", preferences={"fastEvaluation": True})
        view = port.search(session, "6 * 7")
        assert titles(view) == ["42"] and "number" in shown(view), view
        view = port.act(session, action(view, "Run Again"))
        assert titles(view) == ["42"], view
        assert "Type Some JavaScript" in shown(port.search(session, " "))


def test_node_that_is_missing_or_broken_is_explained(data):
    tools = fake(data)
    with Port(BINS, LANE, "node-js-evaluate", data, host(), env=tools.env) as port:
        session, view = port.open("index")
        assert "nodejs.org" in shown(view) and not tools.calls(), view
        tools = fake(data, node="sys.stderr.write('out of memory'); sys.exit(3)")
        view = port.act(session, action(view, "Refresh"))
        assert "Type Some JavaScript" in shown(view), view
        view = port.act(session, action(port.search(session, "1"), "Run Code"))
        assert "without an answer: out of memory" in shown(view), view


# ---- kubectx ----

KUBECTX = """
import os, pathlib
state = pathlib.Path(__file__).with_name('current')
now = state.read_text(encoding='utf-8') if state.exists() else ''
args = sys.argv[1:]
print(os.environ.get('KUBECONFIG', '-'), file=open(__file__ + '.env', 'a', encoding='utf-8'))
sys.stdout.reconfigure(encoding='utf-8')
if args == ['-c']:
    if not now:
        sys.exit('error: current-context is not set')
    print(now)
elif not args:
    print('\\x1b[33mprod\\x1b[0m\\ndev\\narn:aws:eks:eu:1:cluster/a b\\n-d')
elif args == ['dev']:
    sys.exit('error: no permission')
else:
    state.write_text(args[0], encoding='utf-8')
    print('Switched to context', args[0], file=sys.stderr)
"""


def test_kubectx_lists_and_switches(data):
    tools = fake(data, kubectx=KUBECTX)
    with Port(BINS, LANE, "kubectx", data, host(), env=tools.env) as port:
        config = os.pathsep.join([str(data / "one"), str(data / "two")])
        session, view = port.open("context", preferences={"kubeConfig": config})
        assert titles(view) == ["prod", "dev", "arn:aws:eks:eu:1:cluster/a b", "-d"] and "Current" not in shown(view), view
        assert (tools.folder / "kubectx.env").read_text(encoding="utf-8").split("\n")[0] == config
        view = port.act(session, action(view, "Switch to This Context", items(view)[2]))
        assert "Current" in shown(items(view)[2]) and "Switched to arn:aws" in said(view), view
        assert calls(port, WINDOW) == [{"visible": False}] and "Switch to This Context" not in [a["title"] for a in view["actions"] if a["id"] in items(view)[2]["actionIds"]]
        port.act(session, action(view, "Switch to This Context", items(view)[1]), error="no permission")
        port.act(session, action(view, "Switch to This Context", items(view)[3]), error="cannot switch")
        port.act(session, action(view, "Copy Name", items(view)[0]))
        assert copied(port) == ["prod"] and ["kubectx", "-d"] not in tools.calls()


def test_kubectx_falls_back_to_kubectl_and_explains_failures(data):
    tools = fake(data)
    with Port(BINS, LANE, "kubectx", data, host(), env=tools.env) as port:
        session, view = port.open("context")
        assert "neither kubectx nor kubectl" in shown(view) and "Open Settings" in names(view), view
        source = "a = sys.argv[1:]\nprint({'get-contexts': 'one\\ntwo', 'current-context': 'two'}.get(a[1], 'Switched'))"
        fake(data, kubectl=source)
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["one", "two"] and "Current" in shown(items(view)[1]), view
        port.act(session, action(view, "Switch to This Context"))
        assert ["kubectl", "config", "use-context", "one"] in tools.calls("kubectl")
        needs_settings(port, "context", {"kubectxPath": str(data / "nothing")})
        fake(data, kubectx="sys.exit('error: broken file')")
        _, view = port.open("context", preferences={"kubectxPath": str(tools.folder)})
        assert "broken file" in shown(view) and "Refresh" in names(view), view
        fake(data, kubectx="")
        assert "No Contexts" in shown(port.open("context")[1])


# ---- huggingcast ----

TOKEN = {"token": "hf_secret1"}


def sse(*parts, end=True):
    wire = "".join(f"data: {json.dumps({'choices': [{'delta': {'content': part}}]}, ensure_ascii=False)}\n\n" for part in parts)
    return wire + ("data: [DONE]\n\n" if end else "")


class HuggingFace:
    def __init__(self):
        self.service = Service("router.huggingface.co", self.answer)
        self.asked, self.reply, self.offered = [], sse("При", "вет ", "![x](https://a.example/x)"), (200, {"data": [{"id": "org/Chat-2"}, {"id": "org/Chat-1"}, {"id": "../bad"}]})

    def answer(self, method, path, query, headers, body):
        if path == "/v1/models":
            assert "authorization" not in headers
            return self.offered
        assert (method, headers["authorization"]) == ("POST", "Bearer hf_secret1"), headers
        self.asked.append(body)
        if path == "/v1/chat/completions":
            return 200, self.reply
        assert path == "/hf-inference/models/facebook/bart-large-cnn", path
        return 200, [{"summary_text": f"Short *{body['inputs']}*"}]


def answered(view):
    return bool(titles(view)) and "Answering" not in shown(view)


def ask(port, session, question):
    view = port.search(session, question)
    view = port.act(session, action(view, "Ask Question"))
    return until(port, session, view, answered)


def detail(view, index=0):
    row = [n for n in view["root"]["children"] if n["type"] == "List.Item"][index]
    return row["children"][0]["props"]["markdown"]


def test_huggingcast_summarizes(data):
    api = HuggingFace()
    with web(api.service) as (origin, _), Port(BINS, LANE, "huggingcast", data, host(effects={SELECTION: TEXT}), origin) as port:
        session, view = port.open("summarize", preferences=TOKEN)
        assert options(view, "model") == ["facebook/bart-large-cnn", "sshleifer/distilbart-cnn-12-6"], view
        view = port.act(session, action(view, "Use Selected Text"), text="", model="facebook/bart-large-cnn")
        assert fields(view)["text"]["defaultValue"] == TEXT and [c["visible"] for c in calls(port, WINDOW)] == [False, True], view
        view = port.act(session, action(view, "Summarize"), text=TEXT, model="facebook/bart-large-cnn")
        assert api.asked == [{"inputs": TEXT}] and "Short \\*Привет" in markdown(view), view
        port.act(session, action(view, "Copy Summary"))
        port.act(session, action(view, "Paste Summary"))
        assert copied(port) == [f"Short *{TEXT}*"] == [c["text"] for c in calls(port, PASTE)]
        view = back(port, session, view)
        assert fields(view)["text"]["defaultValue"] == TEXT
        port.act(session, action(view, "Summarize"), text=" ", model="x", error="Enter a text")
        api.service.fail = [(503, {"error": "hf_secret1 loading"})]
        port.act(session, action(view, "Summarize"), text="a", model="facebook/bart-large-cnn", error="HTTP 503). *** loading")
        needs_settings(port, "summarize", {}, api.service.log)
    with Port(BINS, LANE, "huggingcast", data, host(), DEAD) as port:
        session, view = port.open("summarize", preferences=TOKEN)
        port.act(session, action(view, "Use Selected Text"), error="No text is selected")
        port.act(session, action(view, "Summarize"), text="a", model="gpt2", error="Could not reach")


def test_huggingcast_chats_with_context_and_custom_models(data):
    api = HuggingFace()
    with web(api.service) as (origin, _), Port(BINS, LANE, "huggingcast", data, host([NO, YES, YES]), origin) as port:
        session, view = port.open("models", preferences=TOKEN)
        assert "No Models Yet" in shown(view), view
        view = port.act(session, action(view, "New Model"))
        assert options(view, "model") == ["meta-llama/Llama-3.1-8B-Instruct", "org/Chat-1", "org/Chat-2"], options(view, "model")
        port.act(session, action(view, "Save Model"), name="Pirate", prompt=" ", model="org/Chat-1", error="instructions")
        view = port.act(session, action(view, "Save Model"), name="Pirate", prompt="Talk like a pirate", model="org/Chat-1")
        assert titles(view) == ["Pirate"] and "saved" in said(view), view
        chat, view = port.open("ask-question", preferences=TOKEN)
        assert "Ask a Question" in shown(view) and port.refresh(chat)["mode"] == "unchanged", view
        view = ask(port, chat, "Как дела? 🙂")
        assert titles(view) == ["Как дела? 🙂"] and detail(view).startswith("Привет !\\[x]"), view
        assert view["root"]["props"]["searchText"] == ""
        assert api.asked[-1]["model"] == "meta-llama/Llama-3.1-8B-Instruct" and api.asked[-1]["max_tokens"] == 500 and api.asked[-1]["stream"] is True
        port.act(chat, action(view, "Copy Answer"))
        assert copied(port) == ["Привет ![x](https://a.example/x)"]
        choice = view["root"]["props"]["searchBarAccessory"]["children"][1]["props"]
        assert choice["title"] == "Pirate"
        view = choose(port, chat, view, choice["value"])
        view = ask(port, chat, "Second")
        assert titles(view) == ["Second", "Как дела? 🙂"] and api.asked[-1]["model"] == "org/Chat-1"
        assert [m["role"] for m in api.asked[-1]["messages"]] == ["system", "user", "assistant", "user"] and api.asked[-1]["messages"][0]["content"] == "Talk like a pirate"
        # A longer question from a form lands in the same conversation.
        form = port.act(chat, action(view, "Write a Longer Question"))
        port.act(chat, action(form, "Ask"), question=" ", error="Type a question")
        view = until(port, chat, port.act(chat, action(form, "Ask"), question="Line 1\nLine 2"), answered)
        assert len(titles(view)) == 3 and len(api.asked[-1]["messages"]) == 6, view
        view = port.act(chat, action(view, "Delete Question…", items(view)[0]))
        assert len(titles(view)) == 3, "The user said no"
        view = port.act(chat, action(view, "Delete Question…", items(view)[0]))
        assert titles(view) == ["Second", "Как дела? 🙂"], view
        # Deleting the model keeps its questions.
        session, view = port.open("models", preferences=TOKEN)
        view = port.act(session, action(view, "Edit Model"))
        assert fields(view)["prompt"]["defaultValue"] == "Talk like a pirate"
        view = port.act(session, action(view, "Save Model"), name="", prompt="p", model="org/Chat-2")
        assert titles(view) == ["Untitled Model"] and "org/Chat-2" in shown(view), view
        assert "No Models Yet" in shown(port.act(session, action(view, "Delete Model…")))
    files_hide(data, "hf_secret1")
    with web(api.service) as (origin, _), Port(BINS, LANE, "huggingcast", data, host(), origin) as port:
        session, view = port.open("conversations", preferences=TOKEN)
        assert titles(view) == ["Как дела? 🙂"] and "2 questions" in shown(view), view
        view = port.act(session, action(view, "Rename Conversation"))
        view = port.act(session, action(view, "Rename"), title="Small talk")
        assert titles(view) == ["Small talk"], view
        view = port.act(session, action(view, "Open Conversation"))
        assert len(titles(view)) == 2 and view["root"]["props"]["searchText"] == "", view
        view = port.act(session, action(back(port, session, view), "Delete Conversation…"))
        assert "No Conversations Yet" in shown(view), view
        store = json.loads((data / "data.json").read_text(encoding="utf-8")) if (data / "data.json").exists() else None
        assert store is None or store["questions"] == []


def test_huggingcast_can_be_stopped_and_explains_failures(data):
    waiting = Event()

    def slow(method, path, query, headers, body, gone):
        def parts():
            yield sse("Half ", "an answer", end=False).encode()
            waiting.set()
            gone.wait(30)
        return 200, parts()

    with streams(slow) as origin, Port(BINS, LANE, "huggingcast", data / "a", host(), origin) as port:
        session, view = port.open("ask-question", preferences=TOKEN)
        view = port.act(session, action(port.search(session, "Long one"), "Ask Question"))
        view = until(port, session, view, lambda v: "Half an answer" in shown(v))
        assert "Answering" in shown(view) and "Ask Question" not in names(view) and waiting.is_set(), view
        port.act(session, action(view, "Stop Answer"))
        view = until(port, session, view, answered)
        assert "Half an answer" in detail(view) and "You stopped this answer" in detail(view), view
        port.act(session, action(port.search(session, "Next"), "Ask Question"))
    # The program ended while an answer arrived.
    api = HuggingFace()
    with web(api.service) as (origin, _), Port(BINS, LANE, "huggingcast", data / "a", host(), origin) as port:
        session, view = port.open("conversations", preferences=TOKEN)
        view = port.act(session, action(view, "Open Conversation"))
        assert "interrupted" in shown(view) and "Answering" not in shown(view), view
        failures = [((401, {"error": "hf_secret1 is bad"}), "does not accept this token"), ((402, {}), "credits"), ((404, {}), "does not run this model"),
                    ((429, {}), "rate limiting"), ((500, "x"), "HTTP 500"), ((200, sse("cut", end=False)), "before the answer was complete"),
                    ((200, "data: {half\n\n"), "could not read"), ((200, sse(" ")), "empty answer")]
        for answer, words in failures:
            api.service.fail = [answer]
            view = ask(port, session, f"Try {words}")
            assert words.replace(" ", "") in detail(view).replace(" ", "").replace("\\", "") and "hf_secret1" not in shown(view), detail(view)
        view = ask(port, session, "Again")
        assert detail(view).startswith("Привет"), "The next question must work"
        api.offered = (500, "x")
        form, view = port.open("models", preferences=TOKEN)
        assert len(options(port.act(form, action(view, "New Model")), "model")) == 3
        needs_settings(port, "ask-question", {"token": " "}, api.service.log)


def test_huggingcast_moves_data_between_computers(data):
    api = HuggingFace()
    folder = data / "папка"
    folder.mkdir()
    file = folder / "hugging-face-ai-data.json"
    with web(api.service) as (origin, _), Port(BINS, LANE, "huggingcast", data / "a", host([NO]), origin) as port:
        session, _ = port.open("ask-question", preferences=TOKEN)
        ask(port, session, "Keep me")
        session, view = port.open("export-data", preferences=TOKEN)
        port.act(session, action(view, "Export"), folders=[], error="Choose a folder")
        port.act(session, action(view, "Export"), folders=[str(data / "none")], error="Choose a folder")
        view = port.act(session, action(view, "Export"), folders=[str(folder)])
        assert "Saved as" in said(view), view
        saved = json.loads(file.read_text(encoding="utf-8"))
        assert saved["raycast-hugging-face"] is True and saved["version"] == "1.0" and saved["questions"][0]["prompt"] == "Keep me"
        assert [Path(c["path"]).name for c in calls(port, REVEAL)] == [file.name] and "hf_secret1" not in file.read_text(encoding="utf-8")
        file.write_text("mine", encoding="utf-8")
        port.act(session, action(view, "Export"), folders=[str(folder)])
        assert file.read_text(encoding="utf-8") == "mine", "The user said no"
        file.write_text(json.dumps(saved), encoding="utf-8")
    with web(api.service) as (origin, _), Port(BINS, LANE, "huggingcast", data / "b", host([NO, YES]), origin) as port:
        session, view = port.open("import-data", preferences=TOKEN)
        odd = folder / "odd.json"
        odd.write_text('{"version": "1.0"}', encoding="utf-8")
        port.act(session, action(view, "Import"), files=[], error="Choose a file")
        port.act(session, action(view, "Import"), files=[str(odd)], error="was not exported")
        port.act(session, action(view, "Import"), files=[str(folder)], error="Choose a JSON file")
        port.act(session, action(view, "Import"), files=[str(file)])
        assert "No Conversations Yet" in shown(port.open("conversations", preferences=TOKEN)[1]), "The user said no"
        reply = port.act(session, action(view, "Import"), files=[str(file)])
        assert "Imported 1 question, 1 conversation and 0 models" in said(reply), reply
        assert titles(port.open("conversations", preferences=TOKEN)[1]) == ["Keep me"]


# ---- binance ----

BINANCE = {"binance_api_key": "KEYkey", "binance_api_secret": "SECRETsecret"}


class Exchange:
    def __init__(self, balances=None, ahead=0):
        self.ahead, self.service = ahead, Service("api.binance.com", self.answer)
        rows = {"USDT": ("100.5", "0"), "BTC": ("0.5", "0.25"), "OLD": ("3", "0"), "ETH": ("0", "0"), "BNB": ("0.001", "0")}
        self.balances = [{"asset": coin, "free": free, "locked": locked} for coin, (free, locked) in (rows if balances is None else balances).items()]

    def answer(self, method, path, query, headers, _):
        assert method == "GET", "This extension must never change anything"
        now = int(time.time() * 1000) + self.ahead
        if path == "/api/v3/time":
            return 200, {"serverTime": now}
        if path == "/api/v3/ticker/price":
            return 200, [{"symbol": "BTCUSDT", "price": "100000.00"}, {"symbol": "ETHUSDT", "price": "4000"}, {"symbol": "BNBBTC", "price": "0.006"}]
        assert path == "/api/v3/account" and headers["x-mbx-apikey"] == "KEYkey", (path, headers)
        signed = f"recvWindow={query['recvWindow'][0]}&timestamp={query['timestamp'][0]}"
        assert query["signature"] == [hmac.new(b"SECRETsecret", signed.encode(), hashlib.sha256).hexdigest()], query
        if abs(now - int(query["timestamp"][0])) > 10_000:
            return 400, {"code": -1021, "msg": "Timestamp for this request is outside of the recvWindow."}
        return 200, {"balances": self.balances}


def test_binance_adds_up_the_portfolio(data):
    api = Exchange(ahead=3_600_000)
    with web(api.service) as (origin, _), Port(BINS, LANE, "binance", data, host(), origin) as port:
        session, view = port.open("index", preferences=BINANCE)
        assert titles(view) == ["BTC", "USDT", "BNB", "OLD"], view
        assert "Total: 75,101.10 USDT" in shown(view) and "0.25 in orders" in shown(view) and "No price" in shown(view), view
        assert ("GET", "/api/v3/time") in api.service.log, "The clock of the test runs ahead"
        port.act(session, action(view, "Open on Binance", items(view)[2]))
        port.act(session, action(view, "Copy Amount", items(view)[0]))
        port.act(session, action(view, "Copy Value in USDT", items(view)[0]))
        assert opened(port) == ["https://www.binance.com/en/trade/BNB_BTC?layout=basic"] and copied(port) == ["0.75", "75000.00"]
        count = len(api.service.log)
        view = port.search(session, "eth")
        assert titles(view) == ["ETH"] and "4,000.00 USDT" in shown(view) and len(api.service.log) == count, view
        assert "No Coin Found" in shown(port.search(session, "🙂"))
        assert not any(secret in shown(view) for secret in BINANCE.values())
    files_hide(data, *BINANCE.values())


def test_binance_explains_failures(data):
    api = Exchange()
    with web(api.service) as (origin, _), Port(BINS, LANE, "binance", data, host(), origin) as port:
        for missing in BINANCE:
            needs_settings(port, "index", {**BINANCE, missing: ""}, api.service.log)
        for answer, words in [((500, "x"), "HTTP 500"), ((429, {}), "rate limiting"), ((451, {}), "location"), ((200, "<html>"), "invalid JSON"),
                              ((401, {"code": -2015, "msg": "KEYkey"}), "does not accept"), ((400, {"code": -1100, "msg": "SECRETsecret odd"}), "*** odd")]:
            # Both requests run at once, so both get the answer.
            api.service.fail = [answer, answer]
            session, view = port.open("index", preferences=BINANCE)
            assert words in shown(view) and "KEYkey" not in shown(view) and "SECRETsecret" not in shown(view), view
            api.service.fail = []
            assert titles(port.act(session, action(view, "Refresh"))), view
    with web(Exchange({}).service) as (origin, _), Port(BINS, LANE, "binance", data, host(), origin) as port:
        assert "No Coins" in shown(port.open("index", preferences=BINANCE)[1])
    with Port(BINS, LANE, "binance", data, host(), DEAD) as port:
        unreachable(port, "index", BINANCE)


# ---- color-hunt ----


class Hunt:
    def __init__(self):
        self.service, self.liked, self.feeds = Service("colorhunt.co", self.answer), [], []

    @staticmethod
    def code(n):
        return f"{n:06x}0b43520f1c38fa932c"

    def answer(self, method, path, query, headers, body):
        assert method == "POST", method
        if path == "/php/like.php":
            self.liked.append(body["code"])
            return 200, ""
        if path == "/php/single.php":
            return 200, [{"date": "2 days", "likes": "1,204", "tags": "blue cold night"}]
        assert path == "/php/feed.php", path
        self.feeds.append(body)
        step = int(body["step"])
        rows = [{"code": self.code(step * 40 + n), "likes": str(n), "date": "Yesterday"} for n in range(40)]
        return 200, [] if step > 1 or body["tags"] == "gold" else rows + rows[:1]


def test_color_hunt_is_browsed_and_filtered(data):
    api = Hunt()
    with web(api.service) as (origin, _), Port(BINS, LANE, "color-hunt", data, host([NO, YES]), origin) as port:
        session, view = port.open("index")
        cells = items(view, "Grid.Item")
        assert len(cells) == 40 and cells[1]["title"] == "❤ 1" and cells[1]["subtitle"] == "Yesterday" and "FA932C" in cells[1]["keywords"], cells[:2]
        assert base64.b64decode(cells[0]["content"].split(",")[1]).startswith(b"<svg")
        assert api.feeds == [{"step": "0", "sort": "new", "tags": "", "timeframe": "30"}]
        view = more(port, session)
        assert len(items(view, "Grid.Item")) == 80 and view["root"]["props"]["pagination"] == {"hasMore": True}
        view = more(port, session)
        assert view["root"]["props"]["pagination"] == {"hasMore": False}
        view = choose(port, session, view, "popular-year")
        assert api.feeds[-1] == {"step": "0", "sort": "popular", "tags": "", "timeframe": "365"} and len(items(view, "Grid.Item")) == 40
        form = port.act(session, action(view, "Filter by Tag"))
        assert "teal" in options(form, "colors") and "halloween" in options(form, "collections")
        view = port.act(session, action(form, "Show Palettes"), colors=["blue"], collections=["pastel"])
        assert api.feeds[-1]["tags"] == "blue-pastel" and api.feeds[-1]["sort"] == "popular" and "Tags: blue, pastel" in shown(view), view
        form = port.act(session, action(view, "Filter by Tag"))
        assert fields(form)["colors"]["defaultValue"] == ["blue"], form
        view = port.act(session, action(form, "Show Palettes"), colors=[], collections=["gold"])
        assert "No Palettes Found" in shown(view), view
        view = port.act(session, action(port.act(session, action(view, "Filter by Tag")), "Clear All Tags"))
        first = items(view, "Grid.Item")[0]
        view = port.act(session, action(view, "View Details", first))
        assert "rgb(11, 67, 82)" in markdown(view) and "1,204" in shown(view) and "blue, cold, night" in shown(view), view
        port.act(session, action(view, "Copy #0B4352"))
        port.act(session, action(view, "Copy rgb(250, 147, 44)"))
        port.act(session, action(view, "Copy All Colors"))
        port.act(session, action(view, "Open on Color Hunt"))
        assert copied(port) == ["#0B4352", "rgb(250, 147, 44)", "#000000, #0B4352, #0F1C38, #FA932C"]
        assert opened(port) == [f"https://colorhunt.co/palette/{Hunt.code(0)}"]
        view = port.act(session, action(view, "Like on Color Hunt…"))
        assert not api.liked, "The user said no"
        view = port.act(session, action(view, "Like on Color Hunt…"))
        assert api.liked == [Hunt.code(0)] and "Remove from Favorites" in names(view), view


def test_color_hunt_keeps_favorites(data):
    api = Hunt()
    with web(api.service) as (origin, _), Port(BINS, LANE, "color-hunt", data, host(), origin) as port:
        session, view = port.open("index")
        view = port.act(session, action(view, "Add to Favorites", items(view, "Grid.Item")[3]))
        assert "★" in items(view, "Grid.Item")[3]["title"] and not api.liked, "A favorite must stay on this computer"
    with Port(BINS, LANE, "color-hunt", data, host(), DEAD) as port:
        session, view = port.open("index")
        assert "Could not reach" in shown(view), view
    with web(api.service) as (origin, _), Port(BINS, LANE, "color-hunt", data, host(), origin) as port:
        session, view = port.open("index")
        view = choose(port, session, view, "favorite")
        assert titles(view, "Grid.Item") == ["#000003"], view
        view = port.act(session, action(view, "Remove from Favorites"))
        assert "No Favorites Yet" in shown(view), view


def test_color_hunt_explains_failures(data):
    api = Hunt()
    with web(api.service) as (origin, _), Port(BINS, LANE, "color-hunt", data, host(), origin) as port:
        recovers(port, api.service, "index", lambda v: len(items(v, "Grid.Item")) == 40, None, BAD + [((200, {"a": 1}), "does not know")])
        session, view = port.open("index")
        api.service.fail = [(500, "x")]
        view = port.act(session, action(view, "View Details"))
        assert "could not be loaded" in shown(view).replace("\\", "") and "#0B4352" in shown(view), "The colors are known anyway"
        api.service.fail = [(500, "x")]
        port.act(session, action(view, "Like on Color Hunt…"), error="HTTP 500")
        assert "1,204" in shown(port.act(session, action(view, "Refresh")))


if __name__ == "__main__":
    run(globals())
