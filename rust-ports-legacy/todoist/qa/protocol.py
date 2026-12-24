"""Run the standalone Windows binaries against a fake beta.24 host and HTTP API."""
from collections import Counter
from datetime import datetime, timedelta
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from queue import Queue
import subprocess
import sys
import tempfile
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = json.loads((ROOT / "extension.json").read_bytes())
PIN = json.loads((ROOT / "reference" / "package.json").read_bytes())
TOKEN = "fake-local-fixture-bearer"
REJECTED = "fake-rejected-fixture-bearer"
OTHER = "fake-other-account-bearer"
TOKENS = (TOKEN, REJECTED, OTHER)
TASK = {"id": "T1", "content": "Plan & review", "project_id": "P1",
        "description": "Draft notes", "due": {"date": "2026-12-10", "string": "every day"},
        "priority": 4, "labels": ["Deep work"], "checked": False}
DONE = {"id": "T2", "content": "Completed report", "checked": True}
INBOX = {"id": "I1", "name": "Inbox", "inbox_project": True}
PROJECT = {"id": "P1", "name": "Product plan", "description": "Roadmap"}
SECTION = {"id": "S1", "name": "Design", "project_id": "P1"}
LABEL = {"id": "L1", "name": "Deep work"}
FILTER = {"id": "123", "name": "Planning", "query": "today & (#Product | @next)"}
COMMENT = {"id": "N1", "content": "Budget approved", "item_id": "T1"}


def page(items, cursor=None):
    return {"results": items, "next_cursor": cursor}


class Fixture:
    def __init__(self):
        self.requests = Queue()
        self.issues = Queue()
        self.complete = False
        self.fail_filter = False
        self.repeat_cursor = False
        self.redirect_task = False
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def do_GET(self):
                self.handle_api()

            def do_POST(self):
                self.handle_api()

            def do_DELETE(self):
                self.handle_api()

            def handle_api(self):
                try:
                    auth = self.headers.get("Authorization", "")
                    assert auth.startswith("Bearer ") and auth[7:] in TOKENS, "wrong bearer"
                    path = urlsplit(self.path)
                    assert path.path.startswith("/api/v1/"), "wrong API version"
                    route = path.path.removeprefix("/api/v1/")
                    query = {k: v[0] for k, v in parse_qs(path.query).items()}
                    raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                    body = None
                    if raw:
                        kind = self.headers.get_content_type()
                        if route == "sync":
                            assert kind == "application/x-www-form-urlencoded", kind
                            body = {k: v[0] for k, v in parse_qs(raw.decode()).items()}
                        else:
                            assert kind == "application/json", kind
                            body = json.loads(raw)
                    self.server.fixture.requests.put((self.command, route, query, body))
                    if auth[7:] == REJECTED:
                        code, response = 401, {"error": "Do not show " + REJECTED}
                    else:
                        code, response = fixture.reply(self.command, route, query, body, auth[7:] == OTHER)
                    self.send_response(code)
                    if code == 302:
                        self.send_header("Location", "/api/v1/credential-sink")
                    self.send_header("Content-Type", "application/json")
                    self.end_headers()
                    if response is not None:
                        self.wfile.write(json.dumps(response).encode())
                except (BrokenPipeError, ConnectionResetError):
                    pass
                except Exception as error:
                    fixture.issues.put(error)
                    self.send_error(500)

        self.http = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.http.fixture = self
        self.thread = Thread(target=self.http.serve_forever, daemon=True)
        self.thread.start()

    def close(self):
        self.http.shutdown()
        self.http.server_close()
        self.thread.join()

    def reply(self, method, path, query, body, other):
        if method == "GET":
            match path:
                case "user":
                    return 200, {"id": "U2" if other else "U1"}
                case "tasks/filter":
                    if self.fail_filter:
                        return 429, {"error": "private fixture data"}
                    if self.repeat_cursor:
                        return 200, page([TASK], "repeated.cursor")
                    if "cursor" in query:
                        assert query["cursor"] == "task.page"
                        return 200, page([dict(TASK, id="T3", content="Follow-up", priority=1)])
                    return 200, page([TASK], "task.page" if query["query"] == "today | overdue" else None)
                case "tasks/completed/by_completion_date":
                    since, until = (datetime.fromisoformat(query[k]) for k in ("since", "until"))
                    assert since.utcoffset() == timedelta(0) and until - since == timedelta(days=30)
                    return 200, {"items": [DONE]}  # Completed pages omit the last cursor.
                case "tasks":
                    return 200, page([TASK])
                case "tasks/T1":
                    if self.redirect_task:
                        return 302, None
                    return 200, dict(TASK, checked=self.complete)
                case "projects":
                    return 200, page([INBOX, PROJECT])
                case "projects/P1":
                    return 200, PROJECT
                case "sections":
                    return 200, page([SECTION])
                case "labels":
                    return 200, page([LABEL])
                case "comments":
                    assert ("project_id" in query) ^ ("task_id" in query)
                    return 200, page([COMMENT])
        if method == "POST":
            match path:
                case "sync":
                    if body == {"sync_token": "*", "resource_types": '["filters"]'}:
                        return 200, {"filters": [FILTER]}
                    assert body == {"sync_token": "*", "resource_types": '["notes"]'}
                    return 200, {"notes": [COMMENT], "project_notes": []}
                case "tasks/T1/close":
                    self.complete = True
                    return 204, None
                case "tasks/T2/reopen":
                    return 204, None
                case "tasks/quick" if body["text"] == "fixture uncertain":
                    return 503, {"error": "private fixture write error"}
                case "tasks" | "tasks/T1" | "tasks/T1/move" | "tasks/quick" | "projects" | "comments":
                    return 200, {"id": "created"}
        if method == "DELETE" and path == "tasks/T1":
            return 204, None
        raise AssertionError(f"unexpected fixture route {method} {path}")

    def take(self):
        assert self.issues.empty(), list(self.issues.queue)
        requests = []
        while not self.requests.empty():
            requests.append(self.requests.get_nowait())
        return requests


class Peer:
    def __init__(self, exe, fixture, data):
        self.frames = Queue()
        self.effects = []
        self.confirm = 0
        self.commands = set()
        address, port = fixture.http.server_address
        self.process = subprocess.Popen(
            [str(exe), f"{address}:{port}"], stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )

        def reader():
            for line in self.process.stdout:
                try:
                    self.frames.put(json.loads(line))
                except ValueError as error:
                    self.frames.put(error)
            self.frames.put(EOFError("extension closed its stdout"))

        Thread(target=reader, daemon=True).start()
        assert self.receive()["id"] == MANIFEST["id"]
        self.call("initialize", {
            "protocol": 1, "extensionId": MANIFEST["id"], "platform": "Windows",
            "packageDir": str(ROOT), "dataDir": str(data), "tempDir": str(data.parent),
            "grantedCapabilities": MANIFEST["capabilities"],
        })

    def receive(self):
        frame = self.frames.get(timeout=25)
        if isinstance(frame, Exception):
            raise frame
        assert not any(token in json.dumps(frame) for token in TOKENS), "credential appeared on protocol stdout"
        return frame

    def send(self, frame):
        self.process.stdin.write((json.dumps(frame) + "\n").encode())
        self.process.stdin.flush()

    def call(self, method, params, *, error=None):
        ident = f"h:{uuid4()}"
        self.send({"type": "request", "id": ident, "method": method, "params": params})
        while True:
            frame = self.receive()
            if frame.get("id") == ident:
                if error:
                    assert error in frame.get("error", {}).get("message", ""), frame
                    return None
                assert "result" in frame, frame
                return frame["result"]
            assert frame["type"] == "request", frame
            self.effects.append((frame["method"], frame["params"]))
            assert frame["method"] in {"host.settings.open", "host.window.visibility",
                                       "host.shell.open", "host.dialog.confirm"}
            result = {"response": self.confirm} if frame["method"] == "host.dialog.confirm" else {"ok": True}
            self.send({"type": "response", "id": frame["id"], "result": result})

    def open(self, sid, command, prefs=None, args=None, *, token=TOKEN, error=None):
        self.commands.add(command)
        return self.call("session.open", {
            "sessionId": sid, "commandName": command,
            "preferences": dict(prefs or {}, token=token), "argumentValues": args or {},
        }, error=error)

    def op(self, sid, operation, params=None, *, error=None):
        return self.call("session.call", {
            "sessionId": sid, "operation": f"extension:{operation}", "payload": params or {},
        }, error=error)

    def invoke(self, sid, view, title, fields=None, *, error=None):
        return self.op(sid, "invoke-action", {
            "actionId": action(view, title), "formValues": fields or {},
        }, error=error)

    def close(self):
        try:
            if self.process.poll() is None:
                self.call("shutdown", {})
        finally:
            self.process.stdin.close()
            try:
                assert self.process.wait(15) == 0
            finally:
                self.process.kill()
            assert not self.process.stderr.read(), "unexpected extension stderr"
            self.process.stdout.close()
            self.process.stderr.close()


def action(view, title):
    return next(a["id"] for a in view["actions"] if a["title"] == title)


def rows(view):
    return [n["props"]["title"] for n in view["root"]["children"]]


def signature(reqs):
    return Counter((method, path) for method, path, _, _ in reqs)


def request(fixture, method, path, query=None, body=None):
    found = fixture.take()
    assert found == [(method, path, query or {}, body)], found


def check_manifest(production):
    assert sha256((ROOT / "reference" / "package.json").read_bytes()).hexdigest() == (
        "bde6c909d7b32bbcf3a6eefcf156dfc2a335ee99fc10e740797fe3ead989045a"
    )
    assert [c["name"] for c in MANIFEST["commands"]] == [c["name"] for c in PIN["commands"]]
    for actual, pinned in zip(MANIFEST["commands"], PIN["commands"]):
        for key in ("name", "title", "mode", "disabledByDefault", "arguments", "interval"):
            assert actual.get(key) == pinned.get(key), (actual["name"], key)
        assert actual["platforms"] == PIN["platforms"]
    assert next(c for c in MANIFEST["commands"] if c["name"] == "menu-bar")["refreshMs"] == 600000
    assert MANIFEST["preferences"][0]["type"] == "password"
    info = json.loads(subprocess.check_output([str(production), "--protocol-info"]))
    assert info["protocol"] == 1 and info["id"] == MANIFEST["id"]
    assert info["version"] == MANIFEST["version"]
    assert info["commands"] == [c["name"] for c in PIN["commands"]]


def exercise(fixture, peer):
    setup = peer.open("setup", "home", token="")
    assert setup["title"] == "Connect Todoist" and not fixture.take()
    peer.invoke("setup", setup, "Open Tezbar Preferences")
    peer.invoke("setup", setup, "Open Todoist Token Settings")
    assert peer.effects[-2:] == [
        ("host.settings.open", {"surface": "settings-extensions"}),
        ("host.shell.open", {"target": "https://app.todoist.com/app/settings/integrations/developer"}),
    ]
    denied = peer.open("denied", "home", token=REJECTED)
    assert "rejected" in denied["root"]["children"][0]["props"]["subtitle"]
    request(fixture, "GET", "tasks/filter", {"query": "today | overdue", "limit": "100"})
    peer.open("no-token", "quick-add-task", token="", error="personal API token")
    assert not fixture.take()

    home = peer.open("home", "home")
    assert rows(home)[:2] == ["Plan & review", "Follow-up"]
    sent = fixture.take()
    assert [r[2] for r in sent] == [
        {"query":"today | overdue","limit":"100"},
        {"query":"today | overdue","limit":"100","cursor":"task.page"},
    ]
    upcoming = peer.invoke("home", home, "Switch to Upcoming")
    assert upcoming["title"] == "Upcoming"
    request(fixture,"GET","tasks/filter",{"query":"today | due after: today","limit":"100"})
    inbox = peer.invoke("home", upcoming, "Switch to Inbox")
    assert inbox["title"] == "Inbox"
    assert signature(fixture.take()) == {("GET","projects"):1,("GET","tasks"):1}
    completed = peer.invoke("home", inbox, "Switch to Completed")
    assert rows(completed)[0] == DONE["content"]
    assert fixture.take()[0][1] == "tasks/completed/by_completion_date"
    reopened = peer.invoke("home", completed, "Reopen Task")
    assert reopened["message"] == "Task reopened."
    assert signature(fixture.take()) == {("POST","tasks/T2/reopen"):1,("GET","tasks/completed/by_completion_date"):1}
    peer.invoke("home", completed, "Reopen Task", error="expired")
    assert not fixture.take()
    assert reopened["root"]["props"]["backActionId"] == action(reopened, "Back")

    search = peer.open("search", "search")
    assert search["root"]["props"]["__hasServerSearch"]
    assert rows(search) == ["Plan & review", "Inbox", "Product plan", "@Deep work", "Budget approved"]
    assert signature(fixture.take()) == {("GET","tasks"):1,("GET","projects"):1,("GET","labels"):1,("POST","sync"):1}
    search = peer.op("search", "search-text-changed", {"searchText":"BUDGET"})
    assert rows(search) == ["Budget approved"] and not fixture.take()
    comments = peer.invoke("search", search, "Show Comments")
    assert rows(comments) == ["Budget approved", "Add Comment"]
    request(fixture,"GET","comments",{"task_id":"T1","limit":"100"})
    form = peer.invoke("search", comments, "Add Comment")
    assert form["root"]["type"] == "Form"
    saved = peer.invoke("search", form, "Add Comment", {"content":"Fixture comment"})
    assert saved["message"] == "Comment added."
    assert fixture.take() == [
        ("POST","comments",{},{"task_id":"T1","content":"Fixture comment"}),
        ("GET","comments",{"task_id":"T1","limit":"100"},None),
    ]

    create = peer.open("create", "create-task", {"shouldCloseMainWindow":True})
    assert create["root"]["type"] == "Form"
    assert signature(fixture.take()) == {("GET","projects"):1,("GET","sections"):1}
    peer.invoke("create", create, "Create Task", {"content":"bad","destination":"fake"}, error="Choose a destination")
    assert not fixture.take()
    created = peer.invoke("create", create, "Create Task", {
        "content":"Write report", "description":"Scope", "priority":"4", "labels":"next, Deep work",
        "destination":"section:S1", "due_string":"tomorrow", "deadline_date":"2026-12-31",
    })
    assert created["title"] == "Task Created"
    request(fixture, "POST", "tasks", body={
        "content":"Write report","description":"Scope","priority":4,"labels":["next","Deep work"],
        "project_id":"P1","section_id":"S1","due_string":"tomorrow","deadline_date":"2026-12-31",
    })
    assert peer.effects[-1] == ("host.window.visibility", {"visible":False})
    peer.invoke("create", create, "Create Task", {"content":"replay"}, error="expired")
    assert not fixture.take()

    peer.open("quick", "quick-add-task", args={}, error="Enter a task")
    assert not fixture.take()
    reply = peer.open("quick2", "quick-add-task", {"shouldCloseMainWindow":True},
                      {"text":"Check notes tomorrow #Product p2", "description":"Before launch"})
    assert reply["mode"] == "no-view"
    request(fixture,"POST","tasks/quick",body={
        "text":"Check notes tomorrow #Product p2 // Before launch","auto_reminder":True,
    })
    assert peer.effects[-1] == ("host.window.visibility", {"visible":False})
    peer.open("uncertain", "quick-add-task", args={"text":"fixture uncertain"},
              error="Check Todoist before submitting it again")
    request(fixture, "POST", "tasks/quick", body={"text":"fixture uncertain","auto_reminder":True})

    project = peer.open("new-project", "create-project")
    request(fixture,"GET","projects",{"limit":"100"})
    assert peer.invoke("new-project", project, "Create Project", {
        "name":"Delivery", "description":"Release scope", "parent_id":"P1", "view_style":"board", "is_favorite":True,
    })["title"] == "Project Created"
    request(fixture,"POST","projects",body={
        "name":"Delivery","description":"Release scope","parent_id":"P1","view_style":"board","is_favorite":True,
    })

    projects = peer.open("projects", "show-projects", {"showTaskCount":True})
    assert projects["root"]["children"][1]["props"]["subtitle"] == "1 active tasks"
    assert signature(fixture.take()) == {("GET","projects"):1,("GET","tasks"):1}
    project = peer.invoke("projects", projects, "Product plan")
    assert {"Plan & review","Design","Project Comments"} <= set(rows(project))
    assert signature(fixture.take()) == {("GET","projects/P1"):1,("GET","sections"):1,("GET","tasks"):1}
    section = peer.invoke("projects", project, "Design")
    assert rows(section) == [TASK["content"]]
    request(fixture,"GET","tasks",{"section_id":"S1","limit":"100"})
    project = peer.invoke("projects", section, "Back")
    fixture.take()
    peer.invoke("projects", project, "Project Comments")
    request(fixture,"GET","comments",{"project_id":"P1","limit":"100"})

    labels = peer.open("labels","show-labels")
    assert rows(labels) == ["@Deep work"]
    request(fixture,"GET","labels",{"limit":"100"})
    peer.invoke("labels",labels,"@Deep work")
    request(fixture,"GET","tasks",{"label":"Deep work","limit":"100"})
    filters = peer.open("filters","show-filters")
    assert rows(filters) == ["Planning"]
    request(fixture,"POST","sync",body={"sync_token":"*","resource_types":'["filters"]'})
    tasks = peer.invoke("filters",filters,"Show Filter Tasks")
    request(fixture,"GET","tasks/filter",{"query":FILTER["query"],"limit":"100"})
    detail = peer.invoke("filters",tasks,"Show Task")
    request(fixture,"GET","tasks/T1")
    edit = peer.invoke("filters",detail,"Edit Task")
    request(fixture,"GET","tasks/T1")
    detail = peer.invoke("filters", edit, "Save Task", {
        "content":TASK["content"],"description":"New description","priority":"4",
        "labels":"Deep work","due_string":"tomorrow",
    })
    assert fixture.take() == [
        ("POST","tasks/T1",{},{"description":"New description","due_string":"tomorrow"}),
        ("GET","tasks/T1",{},None),
    ]
    move = peer.invoke("filters",detail,"Move Task")
    assert signature(fixture.take()) == {("GET","projects"):1,("GET","sections"):1}
    detail = peer.invoke("filters",move,"Move Task",{"destination":"section:S1"})
    assert fixture.take() == [("POST","tasks/T1/move",{},{"section_id":"S1"}),("GET","tasks/T1",{},None)]
    peer.invoke("filters",detail,"Delete Task")
    assert peer.effects[-1][0] == "host.dialog.confirm" and not fixture.take()
    peer.confirm = 1
    current = peer.invoke("filters",detail,"Delete Task")
    assert current["message"] == "Task deleted."
    assert signature(fixture.take()) == {("DELETE","tasks/T1"):1,("GET","tasks/filter"):1}

    menu = peer.open("menu","menu-bar",{"upcomingDays":"9","showNextTask":True})
    assert menu["root"]["type"] == "MenuBarExtra" and menu["refreshMs"] == 600000
    assert menu["root"]["props"]["title"] == TASK["content"]
    assert fixture.take() == [("GET","user",{},None),("GET","tasks/filter",{"query":"9 days","limit":"100"},None)]
    filter_menu = peer.open("filter-menu","menu-bar",{
        "view":"filter","filter":FILTER["query"],"hideMenuBarCount":True,"taskWidth":"8",
    })
    assert filter_menu["root"]["props"]["title"] == "Todoist"
    assert rows(filter_menu)[0] == "Plan & r…"
    assert fixture.take() == [
        ("GET","user",{},None),
        ("GET","tasks/filter",{"query":FILTER["query"],"limit":"100"},None),
    ]
    focused = peer.invoke("menu",menu,"Focus Plan & review")
    assert "Focused · Plan & review" in rows(focused)
    assert signature(fixture.take()) == {("GET","tasks/T1"):2,("GET","user"):2,("GET","tasks/filter"):1}
    fixture.redirect_task = True
    peer.open("redirect","open-focused-task",error="HTTP 302")
    assert signature(fixture.take()) == {("GET","user"):1,("GET","tasks/T1"):1}
    fixture.redirect_task = False
    peer.open("other","open-focused-task",token=OTHER,error="No task is focused.")
    request(fixture,"GET","user")
    assert peer.open("open-focus","open-focused-task")["mode"] == "no-view"
    assert peer.effects[-1] == ("host.shell.open",{"target":"https://todoist.com/app/task/T1"})
    assert signature(fixture.take()) == {("GET","user"):1,("GET","tasks/T1"):1}
    refreshed = peer.op("menu","refresh-session")
    assert "Focused · Plan & review" in rows(refreshed)
    fixture.take()

    fixture.fail_filter = True
    peer.open("throttle","home",error="rate limit")
    request(fixture,"GET","tasks/filter",{"query":"today | overdue","limit":"100"})
    fixture.fail_filter = False
    fixture.repeat_cursor = True
    peer.open("cursor","home",error="invalid pagination cursor")
    assert len(fixture.take()) == 2
    fixture.repeat_cursor = False

    peer.call("session.dispose", {"sessionId":"search"})
    peer.op("search","refresh-session",error="Unknown session")
    assert not fixture.take()
    return peer.commands


def main():
    target = ROOT / "target" / "debug"
    production = Path(sys.argv[1]) if len(sys.argv) > 1 else target / "tezbar-todoist.exe"
    loopback = Path(sys.argv[2]) if len(sys.argv) > 2 else target / "examples" / "loopback.exe"
    check_manifest(production)
    work = ROOT / "qa" / ".work"
    work.mkdir(exist_ok=True)
    fixture = Fixture()
    try:
        with tempfile.TemporaryDirectory(dir=work) as directory:
            data = Path(directory) / "data"
            peer = Peer(loopback, fixture, data)
            try:
                tested = exercise(fixture, peer)
            finally:
                peer.close()
            saved = json.loads((data / "todoist-focus" / "storage.json").read_bytes())
            assert saved == {"U1": "T1"}, "only provider user/task IDs are stored"
            peer = Peer(loopback, fixture, data)
            try:
                assert peer.open("restart","open-focused-task")["mode"] == "no-view"
                assert signature(fixture.take()) == {("GET","user"):1,("GET","tasks/T1"):1}
                assert peer.open("unfocus","unfocus-current-task")["message"] == "No task is focused."
                request(fixture,"GET","user")
                peer.open("unfocused","open-focused-task",error="No task is focused.")
                request(fixture,"GET","user")
                home = peer.open("complete","home")
                fixture.take()
                completed = peer.invoke("complete",home,"Complete Task")
                assert completed["message"] == "Task completed."
                assert signature(fixture.take()) == {("POST","tasks/T1/close"):1,("GET","tasks/filter"):2}
                tested |= peer.commands
            finally:
                peer.close()
            assert tested == {c["name"] for c in MANIFEST["commands"]}
    finally:
        fixture.close()
    print(f"Protocol and loopback HTTP checks passed for all {len(tested)} commands.")


if __name__ == "__main__":
    main()
