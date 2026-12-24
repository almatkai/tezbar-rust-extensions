"""Exercise compiled Trello, Asana, and ClickUp executables over the SDK JSONL protocol."""

import argparse
from contextlib import contextmanager
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
from tempfile import TemporaryDirectory
from threading import Event, Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"
SUFFIX = ".exe" if os.name == "nt" else ""


def load(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


class Process:
    def __init__(self, bins, slug, data, fixture_origin=None):
        self.manifest = load(ROOT / slug / "extension.json")
        self.slug = slug
        self.data = data
        self.fixture_origin = fixture_origin
        self.binary = bins / (slug + SUFFIX)
        self.frames = Queue()
        self.host_calls = []
        self.confirm_reply = 1

    def __enter__(self):
        self.data.mkdir(parents=True, exist_ok=True)
        env = {k: os.environ[k] for k in ("PATH", "SystemRoot", "WINDIR") if k in os.environ}
        env.update({k: str(self.data) for k in ("USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP")})
        if self.fixture_origin is not None:
            env["TEZBAR_TASK_SERVICES_FIXTURE"] = self.fixture_origin
        self.proc = subprocess.Popen(
            [str(self.binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env
        )

        def receive():
            try:
                for line in self.proc.stdout:
                    self.frames.put(json.loads(line))
            except Exception as error:
                self.frames.put(error)
            finally:
                self.frames.put(EOFError(self.slug))

        Thread(target=receive, daemon=True).start()
        try:
            hello = self.frame()
            assert (hello["type"], hello["id"], hello["version"], hello["protocol"]) == (
                "hello",
                self.manifest["id"],
                self.manifest["version"],
                1,
            ), hello
            init = self.request(
                "initialize",
                protocol=1,
                extensionId=hello["id"],
                platform=TARGET,
                packageDir=str(ROOT / self.slug),
                dataDir=str(self.data),
                tempDir=str(self.data),
                reason="command",
                grantedCapabilities=self.manifest["capabilities"],
            )
            assert init["ready"] is True
        except BaseException:
            self.close()
            raise
        return self

    def close(self):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(timeout=5)
        self.proc.stdin.close()
        self.proc.stdout.close()

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
                assert self.proc.wait(timeout=5) == 0
        finally:
            self.close()

    def frame(self):
        frame = self.frames.get(timeout=20)
        if isinstance(frame, Exception):
            raise frame
        return frame

    def send(self, frame):
        self.proc.stdin.write((json.dumps(frame) + "\n").encode("utf-8"))
        self.proc.stdin.flush()

    def request(self, method, error=None, before_reply=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        if before_reply is not None:
            before_reply(request_id)
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                name = frame["method"]
                assert name in self.manifest["capabilities"] or name.removeprefix("host.") in self.manifest["capabilities"], frame
                self.host_calls.append((name, frame["params"]))
                if name == "host.dialog.confirm":
                    self.send(dict(type="response", id=frame["id"], result={"response": self.confirm_reply}))
                else:
                    self.send(dict(type="response", id=frame["id"], result={"ok": True}))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                payload = frame["result"]
                assert len(json.dumps(payload).encode()) < 900_000
                return payload
            else:
                assert frame["type"] in {"event", "cancel"}, frame

    def open(self, command, session="main", error=None, **inputs):
        return self.request("session.open", sessionId=session, commandName=command, error=error, **inputs)

    def call(self, operation, session="main", error=None, **payload):
        return self.request("session.call", sessionId=session, operation="extension:" + operation, payload=payload, error=error)

    def act(self, action_id, session="main", error=None, **values):
        return self.call("invoke-action", session, error=error, actionId=action_id, formValues=values)

    def search(self, text, session="main"):
        return self.call("search-text-changed", session, searchText=text)


def nodes(node, kind=None):
    if isinstance(node, dict) and "root" in node:
        node = node["root"]
    result = [node] if kind is None or node["type"] == kind else []
    for child in node.get("children", []):
        result.extend(nodes(child, kind))
    return result


def failure(view, message):
    assert view["effects"][0]["style"] == "failure", view
    assert message in view["effects"][0]["message"], view
    return view


def titles(view):
    return [n["props"]["title"] for n in nodes(view, "List.Item")]


def action(view, title, row=None):
    ids = None if row is None else next(n["props"]["actionIds"] for n in nodes(view, "List.Item") if n["props"]["title"] == row)
    return next(a["id"] for a in view["actions"] if a["title"] == title and (ids is None or a["id"] in ids))


def dropdown_action(view, field_id=None):
    if field_id is None:
        return view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
    field = next(n for n in nodes(view, "Form.Dropdown") if n["props"]["id"] == field_id)
    return field["props"]["actionId"]


def verify_identities(bins):
    pins = load(ROOT / "source-pins.json")
    queue_path = ROOT.parents[1] / "rust-ports-wave1/queue.csv"
    with queue_path.open(encoding="utf-8-sig", newline="") as stream:
        rows_by_pos = {int(row["position"]): row for row in csv.DictReader(stream)}
    for pin in pins["sources"]:
        queue = rows_by_pos[pin["waveRow"]]
        assert pin["storeId"] == queue["storeId"], pin["slug"]
        assert pin["storeUrl"] == queue["storeUrl"], pin["slug"]
        assert pin["sourceCommit"] == queue["sourceCommit"], pin["slug"]
        slug = pin["slug"]
        manifest = load(ROOT / slug / "extension.json")
        assert manifest["schemaVersion"] == 3 and manifest["protocolVersion"] == 1
        assert manifest["id"] == pin["nativeId"]
        assert manifest["runtime"] == "rust" and manifest["execution"] == "process"
        assert {c["name"]: c["mode"] for c in manifest["commands"]} == pin["ordinaryModes"]
        assert (ROOT / slug / manifest["icon"]).is_file()
        assert (ROOT / slug / "licenses/RAYCAST-LICENSE").is_file()
        assert (ROOT / slug / "NOTICE").is_file()
        binary = bins / (slug + SUFFIX)
        info = json.loads(subprocess.check_output([str(binary), "--protocol-info"], timeout=10))
        assert (info["id"], info["version"], info["protocol"], set(info["commands"])) == (
            pin["nativeId"], manifest["version"], 1, set(pin["ordinaryModes"])
        ), info
        subprocess.run([str(binary), "--self-test"], check=True, timeout=10, capture_output=True)


def test_production_unconnected(bins, data):
    expected_setup = {
        "trello": ("Open Trello Power-Ups Admin", "https://trello.com/power-ups/admin"),
        "asana": ("Open Asana Developer Console", "https://app.asana.com/0/my-apps"),
        "manage-clickup-tasks": ("Open ClickUp App Settings", "https://app.clickup.com/settings/apps"),
    }
    pins = load(ROOT / "source-pins.json")
    for pin in pins["sources"]:
        slug = pin["slug"]
        with Process(bins, slug, data / f"prod-{slug}") as port:
            for idx, cmd in enumerate(pin["ordinaryModes"]):
                sess = f"s-{idx}"
                view = port.open(cmd, sess)
                assert view["root"]["type"] == "Form"
                assert view["actions"][0]["kind"] == "submit-form"
                setup_title, setup_url = expected_setup[slug]
                port.act(action(view, setup_title), sess)
                assert port.host_calls[-1] == ("host.shell.open", {"target": setup_url})
                failure(port.act(action(view, "Connect Account"), sess, key="", token="bad\"tok"), "Enter your own valid API credential.")
                port.request("session.dispose", sessionId=sess)


@contextmanager
def mock_providers():
    traffic = []
    pending_refresh = Event()
    release_refresh = Event()
    state = {
        "cards": [
            {"id": "c1", "name": "Ship Beta", "desc": "Prepare release\nsecret_tok_trello", "url": "https://trello.com/c/c1", "shortUrl": "https://trello.com/c/c1", "due": "2026-12-10T12:00:00.000Z", "dueComplete": False, "idBoard": "b1", "idList": "l1", "labels": [{"name": "P1"}]},
            {"id": "c2", "name": "Second Card", "desc": "Move me", "url": "https://trello.com/c/c2", "shortUrl": "https://trello.com/c/c2", "due": None, "dueComplete": False, "idBoard": "b1", "idList": "l1", "labels": []},
        ],
        "asana_tasks": [
            {"gid": "at1", "id": "at1", "name": "Review PR", "completed": False, "due_on": "2026-12-12", "start_on": None, "permalink_url": "https://app.asana.com/0/p1/at1", "assignee": {"gid": "u1", "name": "Ada"}, "assignee_section": {"gid": "sec0", "name": "Today"}, "projects": [{"gid": "p1", "name": "Core"}], "memberships": [{"project": {"gid": "p1", "name": "Core"}, "section": {"gid": "s1", "name": "Backlog"}}], "tags": [{"gid": "t1", "name": "urgent"}], "parent": None, "html_notes": "<body>Check <b>tests</b> &amp; notes</body>"},
        ],
        "clickup_tasks": [
            {"id": "cu1", "name": "Draft Release", "description": "Check builds", "status": {"status": "to do"}, "priority": {"priority": "high"}, "due_date": "1796860800000", "url": "https://app.clickup.com/t/cu1", "list": {"id": "cl1"}, "assignees": [{"username": "ada"}], "subtasks": [{"name": "Verify ZIP"}]},
        ],
    }

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def send_json(self, code, payload):
            body = json.dumps(payload).encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def read_body(self):
            length = int(self.headers.get("Content-Length", "0"))
            return json.loads(self.rfile.read(length).decode("utf-8")) if length else None

        def handle_req(self, method):
            url = urlsplit(self.path)
            params = parse_qs(url.query, keep_blank_values=True)
            auth = self.headers.get("Authorization", "")
            body = self.read_body()
            assert "token=" not in url.query and "key=" not in url.query, url
            traffic.append((method, url.path, params, auth, body))
            path = url.path

            # Trello
            if path == "/1/members/me":
                if "bad_trello" in auth:
                    return self.send_json(401, {"message": "unauthorized"})
                return self.send_json(200, {"id": "tm1"})
            if path == "/1/members/me/boards":
                boards = [{"id": "b1", "name": "Main Board", "shortUrl": "https://trello.com/b/b1", "closed": False, "organization": {"displayName": "Tezbar"}}]
                if params.get("filter") == ["all"]:
                    boards.append({"id": "b2", "name": "Archive Board", "shortUrl": "https://trello.com/b/b2", "closed": True, "organization": {"displayName": "Old"}})
                else:
                    boards.append({"id": "b2", "name": "Second Board", "shortUrl": "https://trello.com/b/b2", "closed": False, "organization": {"displayName": "Ops"}})
                return self.send_json(200, boards)
            if path == "/1/boards/b1/lists":
                return self.send_json(200, [{"id": "l1", "name": "Todo", "idBoard": "b1"}, {"id": "l2", "name": "Done", "idBoard": "b1"}])
            if path == "/1/boards/b2/lists":
                return self.send_json(200, [{"id": "l3", "name": "Ops Queue", "idBoard": "b2"}])
            if path in ("/1/boards/b1/members", "/1/boards/b2/members"):
                return self.send_json(200, [{"id": "tm1", "username": "ada", "fullName": "Ada"}])
            if path == "/1/members/me/cards":
                return self.send_json(200, state["cards"])
            if path == "/1/search":
                q = params.get("query", [""])[0]
                if q == "rate-limit":
                    return self.send_json(429, {"message": "too many requests"})
                if q == "redirect":
                    self.send_response(302)
                    self.send_header("Location", "https://example.org/")
                    self.end_headers()
                    return
                matches = [c for c in state["cards"] if q.lower() in c["name"].lower()]
                return self.send_json(200, {"cards": matches})
            if path == "/1/lists/l1/cards":
                return self.send_json(200, [c for c in state["cards"] if c["idList"] == "l1"])
            if path == "/1/lists/l2/cards":
                return self.send_json(200, [c for c in state["cards"] if c["idList"] == "l2"])
            if path == "/1/lists/l3/cards":
                return self.send_json(200, [])
            if path == "/1/cards/c1" and method == "GET":
                card = next(c for c in state["cards"] if c["id"] == "c1")
                return self.send_json(200, {
                    **card,
                    "checklists": [{"name": "QA", "checkItems": [{"name": "Run Cargo", "state": "complete"}]}],
                    "attachments": [{"name": "Spec", "url": "https://trello.com/1/att", "bytes": 2048}],
                })
            if path == "/1/cards" and method == "POST":
                state["cards"].append({
                    "id": "c3", "name": body["name"], "desc": body.get("desc", ""),
                    "url": "https://trello.com/c/c3", "shortUrl": "https://trello.com/c/c3",
                    "due": body.get("due"), "dueComplete": False, "idBoard": "b2", "idList": body["idList"], "labels": []
                })
                return self.send_json(200, {"id": "c3"})
            if path.startswith("/1/cards/") and method == "PUT":
                cid = path.rsplit("/", 1)[-1]
                for c in state["cards"]:
                    if c["id"] == cid:
                        c["idList"] = body["idList"]
                return self.send_json(200, {"id": cid})
            if path.startswith("/1/cards/") and method == "DELETE":
                cid = path.rsplit("/", 1)[-1]
                state["cards"] = [c for c in state["cards"] if c["id"] != cid]
                return self.send_json(200, {})

            # Asana
            if path == "/api/1.0/users/me":
                return self.send_json(200, {"data": {"gid": "u1"}})
            if path == "/api/1.0/workspaces":
                return self.send_json(200, {"data": [{"gid": "w1", "name": "Eng"}, {"gid": "w2", "name": "Ops"}]})
            if path in ("/api/1.0/workspaces/w1/typeahead", "/api/1.0/workspaces/w2/typeahead"):
                return self.send_json(200, {"data": [{"gid": "p1", "name": "Core"}]})
            if path == "/api/1.0/users":
                return self.send_json(200, {"data": [{"gid": "u1", "name": "Ada"}]})
            if path in ("/api/1.0/workspaces/w1/tags", "/api/1.0/workspaces/w2/tags"):
                return self.send_json(200, {"data": [{"gid": "t1", "name": "urgent"}]})
            if path == "/api/1.0/projects/p1/sections":
                return self.send_json(200, {"data": [{"gid": "s1", "name": "Backlog"}, {"gid": "s2", "name": "Doing"}]})
            if path == "/api/1.0/users/me/user_task_list":
                ws = params["workspace"][0]
                return self.send_json(200, {"data": {"gid": f"utl-{ws}"}})
            if path in ("/api/1.0/user_task_lists/utl-w1/tasks", "/api/1.0/user_task_lists/utl-w2/tasks"):
                items = state["asana_tasks"]
                if "completed_since" in params:
                    items = [t for t in items if not t["completed"]]
                return self.send_json(200, {"data": items})
            if path == "/api/1.0/tasks/at1" and method == "GET":
                task = next(t for t in state["asana_tasks"] if t["gid"] == "at1")
                return self.send_json(200, {"data": task})
            if path == "/api/1.0/tasks/at1/subtasks" and method == "GET":
                return self.send_json(200, {"data": []})
            if path == "/api/1.0/tasks" and method == "POST":
                return self.send_json(200, {"data": {"gid": "at2"}})
            if path == "/api/1.0/tasks/at1" and method == "PUT":
                for t in state["asana_tasks"]:
                    if t["gid"] == "at1":
                        for k, v in body["data"].items():
                            t[k] = v
                return self.send_json(200, {"data": state["asana_tasks"][0]})
            if path in ("/api/1.0/tasks/at1/addProject", "/api/1.0/tasks/at1/addTag", "/api/1.0/tasks/at1/subtasks", "/api/1.0/sections/s2/addTask") and method == "POST":
                return self.send_json(200, {"data": {}})
            if path == "/api/1.0/tasks/at1" and method == "DELETE":
                state["asana_tasks"] = []
                return self.send_json(200, {"data": {}})

            # ClickUp
            if path == "/api/v2/user":
                return self.send_json(200, {"user": {"id": 12345, "username": "ada"}})
            if path == "/api/v2/team":
                return self.send_json(200, {"teams": [{"id": "team1", "name": "Tezbar Team"}]})
            if path == "/api/v2/team/team1/space":
                return self.send_json(200, {"spaces": [{"id": "sp1", "name": "Product"}]})
            if path == "/api/v2/space/sp1/folder":
                return self.send_json(200, {"folders": [{"id": "f1", "name": "Sprint 1", "task_count": 1}]})
            if path == "/api/v2/space/sp1/list":
                return self.send_json(200, {"lists": [{"id": "cl1", "name": "Default Inbox", "task_count": 1, "url": "https://app.clickup.com/t/l/cl1", "statuses": [{"status": "to do"}, {"status": "in progress"}]}]})
            if path == "/api/v2/folder/f1/list":
                return self.send_json(200, {"lists": [{"id": "cl2", "name": "Sprint Tasks", "task_count": 0, "url": "https://app.clickup.com/t/l/cl2", "statuses": [{"status": "open"}]}]})
            if path == "/api/v2/list/cl1":
                return self.send_json(200, {"id": "cl1", "name": "Default Inbox", "task_count": 1, "url": "https://app.clickup.com/t/l/cl1", "statuses": [{"status": "to do"}, {"status": "in progress"}]})
            if method == "GET" and path in ("/api/v2/list/cl1/task", "/api/v2/team/team1/task"):
                if path == "/api/v2/list/cl1/task":
                    follow_up = state.pop("clickup_refresh", None)
                    if follow_up == "fail":
                        return self.send_json(500, {"message": "temporarily unavailable"})
                    if follow_up == "cancel":
                        pending_refresh.set()
                        release_refresh.wait(timeout=8)
                        # The client cancels this request after the POST has succeeded.
                        return
                return self.send_json(200, {"tasks": state["clickup_tasks"]})
            if path == "/api/v2/task/cu1" and method == "GET":
                return self.send_json(200, state["clickup_tasks"][0])
            if path == "/api/v2/list/cl1/task" and method == "POST":
                task_id = f'cu{len(state["clickup_tasks"]) + 1}'
                state["clickup_tasks"].append({"id": task_id, "name": body["name"], "description": body.get("description", ""), "status": {"status": body.get("status", "to do")}, "priority": {"priority": "normal"}, "due_date": None, "url": "https://app.clickup.com/t/cu2", "list": {"id": "cl1"}, "assignees": [], "subtasks": []})
                if body["name"] == "Refresh Failure":
                    state["clickup_refresh"] = "fail"
                elif body["name"] == "Cancelled Refresh":
                    state["clickup_refresh"] = "cancel"
                return self.send_json(200, {"id": task_id})
            if path == "/api/v2/task/cu1" and method == "PUT":
                if "status" in body:
                    state["clickup_tasks"][0]["status"]["status"] = body["status"]
                if "name" in body:
                    state["clickup_tasks"][0]["name"] = body["name"]
                return self.send_json(200, state["clickup_tasks"][0])
            if path == "/api/v3/workspaces/team1/docs":
                return self.send_json(200, {"docs": [{"id": "doc1", "name": "Architecture", "public": False}]})
            if path == "/api/v3/workspaces/team1/docs/doc1/pages":
                return self.send_json(200, [{"id": "pg1", "name": "Overview", "content": "Native GPUI guide", "pages": [{"id": "pg2", "name": "Subpage", "content": "Nested content"}]}])

            return self.send_json(404, {"message": "not found"})

        def do_GET(self):
            self.handle_req("GET")

        def do_POST(self):
            self.handle_req("POST")

        def do_PUT(self):
            self.handle_req("PUT")

        def do_DELETE(self):
            self.handle_req("DELETE")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", traffic, pending_refresh, release_refresh
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def test_trello(bins, data, origin, traffic):
    trello_dir = data / "trello"
    with Process(bins, "trello", trello_dir, origin) as port:
        connect = port.open("searchTodos")
        connect = failure(port.act(action(connect, "Connect Account"), key="bad_trello", token="secret_tok_trello"), "Authentication denied")
        view = port.act(action(connect, "Connect Account"), key="user_key_trello", token="secret_tok_trello")
        assert view["effects"][0]["style"] == "success"
        dpapi_bytes = (trello_dir / "task-services-account.dpapi").read_bytes()
        assert b"secret_tok_trello" not in dpapi_bytes and b"user_key_trello" not in dpapi_bytes

        found = port.search("Ship")
        assert titles(found) == ["Ship Beta"]
        # Secret present in mock response was redacted.
        assert "secret_tok_trello" not in json.dumps(found)
        detail = port.act(action(found, "View Details", "Ship Beta"))
        assert "Run Cargo" in detail["root"]["props"]["markdown"]
        port.act(action(detail, "Copy URL"))
        assert port.host_calls[-1] == ("host.clipboard.write", {"text": "https://trello.com/c/c1"})
        port.act(action(detail, "Open on Trello Web"))
        assert port.host_calls[-1] == ("host.shell.open", {"target": "https://trello.com/c/c1"})
        port.confirm_reply = 0
        cancelled_id = action(detail, "Delete Card")
        detail = port.act(cancelled_id)
        assert not any(m == "DELETE" for m, *_ in traffic)
        port.act(cancelled_id, error="Action is no longer available")
        port.confirm_reply = 1
        after_del = port.act(action(detail, "Delete Card"))
        assert after_del["effects"][0]["style"] == "success"
        assert any(m == "DELETE" and p == "/1/cards/c1" for m, p, *_ in traffic)

        # Error handling: 429 and redirect
        port.call("search-text-changed", searchText="rate-limit", error="rate limit")
        port.call("search-text-changed", searchText="redirect", error="redirect")

    # Fresh process reuses DPAPI store without reconnecting.
    with Process(bins, "trello", trello_dir, origin) as port:
        boards = port.open("searchBoards", "boards")
        assert "Main Board" in titles(boards)
        closed = port.act(action(boards, "Include Closed Boards"), "boards")
        assert "Archive Board" in titles(closed)
        blists = port.act(action(closed, "View Lists", "Main Board"), "boards")
        assert "Todo" in titles(blists)

        create = port.open("createTodo", "create")
        create2 = port.act(dropdown_action(create, "idBoard"), "create", value="b2")
        res = port.act(action(create2, "Create Card"), "create", idBoard="b2", idList="l3", name="New Card", desc="Body", due="2026-12-20", idMember="tm1")
        assert res["effects"][0]["style"] == "success"
        port.act(action(create2, "Create Card"), "create", error="Action is no longer available", idList="l3", name="Duplicate")
        assert sum(m == "POST" and p == "/1/cards" for m, p, *_ in traffic) == 1
        post_req = next(b for m, p, _, _, b in traffic if m == "POST" and p == "/1/cards")
        assert post_req["name"] == "New Card" and post_req["idList"] == "l3" and post_req["idMembers"] == "tm1"

        mine = port.open("index", "mine")
        assert "Second Card" in titles(mine)

        lcards = port.open("listCards", "lcards")
        lcards_b2 = port.act(dropdown_action(lcards), "lcards", value="b2")
        assert "Ops Queue" in titles(lcards_b2)
        view_c = port.act(action(lcards_b2, "View Cards", "Ops Queue"), "lcards")
        assert view_c["root"]["children"][0]["type"] == "List.EmptyView"

        mv = port.open("moveCard", "move")
        mv_res = port.act(action(mv, "Move Card"), "move", sourceListId="l1", cardId="c2", targetListId="l2")
        assert mv_res["effects"][0]["style"] == "success"

        dc = port.open("deleteCard", "del")
        calls_before = len(port.host_calls)
        deletes_before = sum(m == "DELETE" for m, *_ in traffic)
        dc = failure(port.act(action(dc, "Delete Card"), "del", sourceListId="l2", cardId="c2"), "displayed list")
        assert len(port.host_calls) == calls_before
        assert sum(m == "DELETE" for m, *_ in traffic) == deletes_before
        selected = port.act(dropdown_action(dc, "sourceListId"), "del", value="l2")
        dc_res = port.act(action(selected, "Delete Card"), "del", sourceListId="l2", cardId="c2")
        assert dc_res["effects"][0]["style"] == "success"
        assert port.host_calls[-1][1]["detail"] == "Second Card"

        # Disconnect and reconnect while a different session still shows the old account.
        disconnected = port.act(action(mv_res, "Disconnect Account"), "move")
        assert disconnected["root"]["type"] == "Form"
        assert not (trello_dir / "task-services-account.dpapi").exists()
        port.act(action(disconnected, "Connect Account"), "move", key="replacement_key", token="replacement_token")
        stale = action(res, "Create Card")
        switched = failure(port.act(stale, "create", idList="l3", name="Wrong Account"), "active account changed")
        assert switched["root"]["type"] == "Form"
        port.act(stale, "create", error="Action is no longer available", idList="l3", name="Wrong Account")
        assert sum(m == "POST" and p == "/1/cards" for m, p, *_ in traffic) == 1


def test_asana(bins, data, origin, traffic):
    asana_dir = data / "asana"
    with Process(bins, "asana", asana_dir, origin) as port:
        connect = port.open("create-task", preferences={"showStartDate": False})
        form = port.act(action(connect, "Connect Account"), token="asana_pat_123")
        assert not any(n["props"]["id"] == "start_on" for n in nodes(form) if "id" in n["props"])
        form_w2 = port.act(dropdown_action(form, "workspace"), value="w2")
        form_p1 = port.act(dropdown_action(form_w2, "project"), value="p1")
        created = port.act(action(form_p1, "Create Task"), workspace="w2", name="Write Tests", project="p1", section="s1", due_on="2026-12-15")
        assert created["effects"][0]["style"] == "success"
        port.act(action(form_p1, "Create Task"), error="Action is no longer available", workspace="w2", name="Duplicate")
        assert sum(m == "POST" and p == "/api/1.0/tasks" for m, p, *_ in traffic) == 1

    with Process(bins, "asana", asana_dir, origin) as port:
        ct = port.open("create-task", "ct", preferences={"showStartDate": True})
        assert any(n["props"].get("id") == "start_on" for n in nodes(ct))

        mt = port.open("my-tasks", "mt", preferences={"showCompletedTasks": False})
        assert titles(mt) == ["Review PR"]
        mt_w2 = port.act(dropdown_action(mt), "mt", value="w2")
        assert titles(mt_w2) == ["Review PR"]
        detail = port.act(action(mt_w2, "View Details", "Review PR"), "mt")
        assert "Check tests" in detail["root"]["props"]["markdown"]
        done = port.act(action(detail, "Mark Complete"), "mt")
        assert done["effects"][0]["style"] == "success"
        rename = port.act(action(done, "Rename Task"), "mt")
        renamed = port.act(action(rename, "Save Name"), "mt", name="Review PR v2")
        assert renamed["effects"][0]["style"] == "success"
        sub = port.act(action(renamed, "Create Subtask"), "mt")
        sub_done = port.act(action(sub, "Create Subtask"), "mt", name="Child Step")
        assert sub_done["effects"][0]["style"] == "success"
        deleted = port.act(action(sub_done, "Delete Task"), "mt")
        assert deleted["effects"][0]["style"] == "success"
        assert any(m == "DELETE" and p == "/api/1.0/tasks/at1" for m, p, *_ in traffic)


def test_clickup(bins, data, origin, traffic, pending_refresh, release_refresh):
    cu_dir = data / "clickup"
    with Process(bins, "manage-clickup-tasks", cu_dir, origin) as port:
        connect = port.open("capture")
        pick_default = port.act(action(connect, "Connect Account"), token="pk_clickup_123")
        assert "Default Inbox" in titles(pick_default)
        capture_form = port.act(action(pick_default, "Set as Default List", "Default Inbox"))
        assert capture_form["root"]["type"] == "Form"
        res = port.act(action(capture_form, "Create Task"), name="Package Beta", description="Build zip", dueDate="2026-12-10", priority="2", status="to do")
        assert res["effects"][0]["style"] == "success"
        port.act(action(capture_form, "Create Task"), error="Action is no longer available", name="Duplicate")
        assert sum(m == "POST" and p == "/api/v2/list/cl1/task" for m, p, *_ in traffic) == 1

    # A fresh process reloads the saved default from DPAPI.
    with Process(bins, "manage-clickup-tasks", cu_dir, origin) as port:
        dl = port.open("view-default-list", "dl")
        assert "Draft Release" in titles(dl) and "Package Beta" in titles(dl)
        create = port.act(action(dl, "Create Task"), "dl")
        submit = action(create, "Create Task")
        result = port.act(submit, "dl", name="Refresh Failure")
        assert result["effects"][0]["style"] == "success"
        assert "change was saved" in result["effects"][0]["message"]
        port.act(submit, "dl", error="Action is no longer available", name="Refresh Failure")
        dl = port.act(action(result, "Refresh"), "dl")
        assert "Refresh Failure" in titles(dl)

        create = port.act(action(dl, "Create Task"), "dl")
        submit = action(create, "Create Task")

        def cancel_after_write(request_id):
            assert pending_refresh.wait(timeout=5)
            port.send(dict(type="cancel", requestId=request_id))

        try:
            port.request(
                "session.call", error="Operation cancelled", before_reply=cancel_after_write,
                sessionId="dl", operation="extension:invoke-action",
                payload={"actionId": submit, "formValues": {"name": "Cancelled Refresh"}},
            )
        finally:
            release_refresh.set()
        port.act(submit, "dl", error="Action is no longer available", name="Cancelled Refresh")
        dl = port.call("refresh-session", "dl")
        if dl["root"]["type"] == "Form":
            dl = port.act(action(dl, "Back"), "dl")
        assert {"Refresh Failure", "Cancelled Refresh", "Draft Release"} <= set(titles(dl))
        writes = [b["name"] for m, p, _, _, b in traffic if m == "POST" and p == "/api/v2/list/cl1/task"]
        assert writes == ["Package Beta", "Refresh Failure", "Cancelled Refresh"]
        detail = port.act(action(dl, "View Details", "Draft Release"), "dl")
        assert "Verify ZIP" in detail["root"]["props"]["markdown"]
        st_form = port.act(action(detail, "Change Status"), "dl")
        st_done = port.act(action(st_form, "Update Status"), "dl", status="in progress")
        assert st_done["effects"][0]["style"] == "success"

        exp = port.open("explore", "exp")
        sp = port.act(action(exp, "View Spaces", "Tezbar Team"), "exp")
        sc = port.act(action(sp, "View Space", "Product"), "exp")
        fl = port.act(action(sc, "View Lists", "Sprint 1"), "exp")
        assert "Sprint Tasks" in titles(fl)

        docs = port.open("explore-docs", "docs")
        dlist = port.act(action(docs, "View Docs", "Tezbar Team"), "docs")
        pages = port.act(action(dlist, "Browse Pages", "Architecture"), "docs")
        assert titles(pages) == ["Overview", "Subpage"]
        pdetail = port.act(action(pages, "Read Page", "Subpage"), "docs")
        assert "Nested content" in pdetail["root"]["props"]["markdown"]

        mt = port.open("my-tasks", "mt")
        assert "Draft Release" in titles(mt)
        mt_ws = port.act(dropdown_action(mt), "mt", value="workspace")
        assert any("assignees%5B%5D=12345" in json.dumps(p) or p.get("assignees[]") == ["12345"] for _, path, p, *_ in traffic if path == "/api/v2/team/team1/task")
        mt_due = port.act(action(mt_ws, "Show Due Dates Only"), "mt")
        assert "Draft Release" in titles(mt_due)

        lists = port.open("lists", "lists")
        assert "Default Inbox" in titles(lists) and "Sprint Tasks" in titles(lists)
        port.act(action(lists, "Copy List ID", "Sprint Tasks"), "lists")
        assert port.host_calls[-1] == ("host.clipboard.write", {"text": "cl2"})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("mode", choices=["fixture", "production"])
    args = parser.parse_args()
    bins = args.bins.resolve()
    verify_identities(bins)
    with TemporaryDirectory(prefix="tezbar-task-services-jsonl-") as tmp:
        data = Path(tmp)
        if args.mode == "production":
            for slug in ("trello", "asana", "manage-clickup-tasks"):
                assert b"TEZBAR_TASK_SERVICES_FIXTURE" not in (bins / (slug + SUFFIX)).read_bytes(), slug
            test_production_unconnected(bins, data)
            print("Task services production unconnected JSONL passed")
        else:
            with mock_providers() as (origin, traffic, pending_refresh, release_refresh):
                test_trello(bins, data, origin, traffic)
                print("Trello fixture JSONL passed")
                test_asana(bins, data, origin, traffic)
                print("Asana fixture JSONL passed")
                test_clickup(bins, data, origin, traffic, pending_refresh, release_refresh)
                print("ClickUp fixture JSONL passed")
            # Invalid fixture origin is rejected.
            with Process(bins, "trello", data / "bad-origin", "https://example.org:4000") as port:
                connect = port.open("searchTodos")
                failure(port.act(action(connect, "Connect Account"), key="k1", token="t1"), "IPv4 loopback fixture port")
                print("Fixture origin validation passed")


if __name__ == "__main__":
    main()
