"""Exercise beta.24 JSONL commands with disposable storage and a loopback TickTick API."""

from collections import Counter
from datetime import date, timedelta
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
TOKEN = "fixture-bearer-which-must-not-leak"
REJECTED = "fixture-bearer-rejected"
EXPECTED = {
    "todo-list": {
        "index": "view", "menu_bar": "menu-bar", "export-todos": "view", "import-todos": "view",
    },
    "ticktick": {
        "index": "view", "next7Days": "view", "inbox": "view",
        "search": "view", "create": "view", "quickAdd": "no-view",
    },
    "things": {
        "show-today-list": "view", "show-inbox-list": "view", "show-anytime-list": "view",
        "show-upcoming-list": "view", "show-someday-list": "view", "add-new-todo": "view",
        "add-new-project": "view", "quick-find": "view", "show-today-in-menu-bar": "menu-bar",
        "quick-add-todo": "no-view",
    },
}


def verify_manifest(slug, program):
    manifest = json.loads((ROOT / slug / "extension.json").read_bytes())
    pin = json.loads((ROOT / "source-pins.json").read_bytes())["sources"][slug]
    info = json.loads(subprocess.check_output([str(program), "--protocol-info"]))
    assert info["id"] == pin["nativeId"] == manifest["id"]
    assert info["version"] == manifest["version"]
    assert info["protocol"] == manifest["protocolVersion"] == 1
    platform = "Windows" if sys.platform == "win32" else "macOS"
    supported = [c["name"] for c in manifest["commands"]
                 if platform in c.get("platforms", manifest["platforms"])]
    if slug == "things" and platform == "Windows":
        supported = list(EXPECTED[slug])  # The Windows build is a fixture for this macOS package.
    assert supported == info["commands"]
    assert {command["name"]: command["mode"] for command in manifest["commands"]} == pin["commands"] == EXPECTED[slug]
    assert manifest["minHostVersion"] == "0.3.0-beta.24"
    assert sha256((ROOT / slug / manifest["icon"]).read_bytes()).hexdigest() == pin["iconSha256"]
    if slug == "things":
        assert manifest["platforms"] == ["macOS"]
        assert all(c["platforms"] == ["macOS"] for c in manifest["commands"])
    return manifest


class Peer:
    def __init__(self, program, manifest, directory, *args):
        self.frames = Queue()
        self.confirm = 1
        self.process = subprocess.Popen(
            [str(program), *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )

        def read():
            for line in self.process.stdout:
                try:
                    self.frames.put(json.loads(line))
                except ValueError as error:
                    self.frames.put(error)
            self.frames.put(EOFError("Extension closed stdout"))

        Thread(target=read, daemon=True).start()
        assert self.receive()["id"] == manifest["id"]
        self.call("initialize", {
            "protocol": 1, "extensionId": manifest["id"],
            "platform": "Windows" if sys.platform == "win32" else "macOS",
            "packageDir": str(ROOT), "dataDir": str(directory), "tempDir": str(directory.parent),
            "grantedCapabilities": manifest["capabilities"],
        })

    def __enter__(self):
        return self

    def __exit__(self, *error):
        if self.process.poll() is None:
            try:
                self.call("shutdown", {})
                assert self.process.wait(timeout=10) == 0
            finally:
                if self.process.poll() is None:
                    self.process.kill()
        for handle in (self.process.stdin, self.process.stdout):
            handle.close()
        with self.process.stderr as stderr:
            assert not stderr.read()

    def receive(self):
        frame = self.frames.get(timeout=30)
        if isinstance(frame, Exception):
            raise frame
        wire = json.dumps(frame)
        assert TOKEN not in wire and REJECTED not in wire
        return frame

    def send(self, frame):
        self.process.stdin.write((json.dumps(frame) + '\n').encode())
        self.process.stdin.flush()

    def call(self, method, params, *, error=None):
        request_id = f"h:{uuid4()}"
        self.send({"type": "request", "id": request_id, "method": method, "params": params})
        while True:
            reply = self.receive()
            if reply.get("id") == request_id:
                if error:
                    assert error in reply.get("error", {}).get("message", ""), reply
                    return None
                assert "result" in reply, reply
                return reply["result"]
            assert reply["type"] == "request", reply
            assert reply["method"] == "host.dialog.confirm", reply
            self.send({"type": "response", "id": reply["id"], "result": {"response": self.confirm}})

    def open(self, session, command, preferences=None, arguments=None, *, error=None):
        return self.call("session.open", {
            "sessionId": session, "commandName": command,
            "preferences": preferences or {}, "argumentValues": arguments or {},
        }, error=error)

    def op(self, session, operation, payload=None, *, error=None):
        return self.call("session.call", {
            "sessionId": session, "operation": f"extension:{operation}", "payload": payload or {},
        }, error=error)

    def invoke(self, session, view, action, fields=None, *, row=None, error=None):
        candidates = view["actions"]
        if row is not None:
            row = next(n["props"] for n in view["root"]["children"] if n["props"]["title"] == row)
            ids = row.get("actionIds") or [row["actionId"]]
            candidates = [candidate for candidate in candidates if candidate["id"] in ids]
        action_id = next(candidate["id"] for candidate in candidates if candidate["title"] == action)
        return self.op(session, "invoke-action", {"actionId": action_id, "formValues": fields or {}}, error=error)


def rows(view):
    return [node["props"]["title"] for node in view["root"]["children"]]


def todo_workflow(program, manifest, folder):
    with Peer(program, manifest, folder / "todo") as first:
        listing = first.open("todos", "index")
        new = first.invoke("todos", listing, "Add Todo")
        assert new["root"]["type"] == "Form"
        first.invoke("todos", new, "Save Todo", {"title": "   "}, error="Enter a title")
        task = {"title": "Plan & review", "tag": "#Work", "date": "2027-01-31", "priority": "3"}
        listing = first.invoke("todos", new, "Save Todo", task)
        assert task["title"] in rows(listing)
        filtered = first.invoke("todos", listing, "Filter by Tag", {"value": "#Work"})
        assert filtered["root"]["props"]["searchBarAccessory"]["props"]["value"] == "#Work"
        listing = first.invoke("todos", filtered, "Pin", row=task["title"])
        assert "Pinned / #Work / 2027-01-31 / High" in listing["root"]["children"][1]["props"]["subtitle"]

        if sys.platform == "darwin":
            menu = first.open("menu", "menu_bar")
            assert menu["root"]["type"] == "MenuBarExtra"
            first.invoke("menu", menu, "Complete", row="[ ] Plan & review")
        else:
            alternate = first.open("alternate", "index")
            first.invoke("alternate", alternate, "Complete", row=task["title"])
        first.invoke("todos", listing, "Complete", row=task["title"], error="changed in another view")
        listing = first.op("todos", "refresh-session")
        edited = first.invoke("todos", listing, "Edit Todo", row=task["title"])
        task["title"] = "Plan revised"
        listing = first.invoke("todos", edited, "Save Todo", task)
        first.confirm = 0
        first.invoke("todos", listing, "Delete Todo", row=task["title"])
        first.confirm = 1

        export = first.open("export", "export-todos")
        backup_path = folder / "backup.json"
        first.invoke("export", export, "Export Todo Backup", {"path": str(backup_path)})
        backup = json.loads(backup_path.read_bytes())
        assert backup["pinned"][0]["completed"] is True and backup["pinned"][0]["title"] == task["title"]
        export = first.open("export-again", "export-todos")
        first.invoke("export-again", export, "Export Todo Backup", {"path": str(backup_path)}, error="Choose a new file name")

        restore = first.open("restore", "import-todos")
        invalid = folder / "broken.json"
        invalid.write_text('{"todo":false}')
        first.invoke("restore", restore, "Import Todo Backup", {"path": str(invalid)}, error="Expected a Todo List JSON")
        legacy = folder / "todo.json"
        legacy.write_text(json.dumps([[], [{"title": "Legacy fixture", "completed": False, "timeAdded": 42}]]))
        restored = first.invoke("restore", restore, "Import Todo Backup", {"path": str(legacy)})
        assert "Legacy fixture" in rows(restored)
        assert json.loads((folder / "todo" / "todos" / "storage.json").read_bytes())["beforeImport"][0]["item"]["title"] == task["title"]

    with Peer(program, manifest, folder / "todo") as reopened:
        listing = reopened.open("new-process", "index")
        assert "Legacy fixture" in rows(listing)


class TickFixture:
    def __enter__(self):
        fixture = self
        self.requests = []
        self.errors = Queue()
        def timestamp(offset):
            return (date.today() + timedelta(days=offset)).isoformat() + "T00:00:00.000+0000"

        now = timestamp(0)
        self.tasks = {
            "focus": {"id": "focus", "projectId": "work", "title": "Review plan",
                      "content": "Synthetic review notes", "isAllDay": True, "startDate": now,
                      "dueDate": now, "priority": 3, "status": 0, "tags": ["focus"]},
            "inbox-one": {"id": "inbox-one", "projectId": "inbox-fixture", "title": "Inbox task", "status": 0},
        }
        for task_id, task_title, offset in [
            ("overdue", "Overdue fixture", -1),
            ("soon", "Later this week", 6),
            ("beyond", "Beyond seven days", 7),
        ]:
            self.tasks[task_id] = {
                "id": task_id, "projectId": "work", "title": task_title, "status": 0,
                "isAllDay": True, "startDate": timestamp(offset),
            }

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def request_api(self):
                try:
                    bearer = self.headers["Authorization"]
                    assert bearer in {f"Bearer {TOKEN}", f"Bearer {REJECTED}"}
                    path = self.path.removeprefix("/open/v1/")
                    assert path != self.path
                    raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
                    body = json.loads(raw) if raw else None
                    fixture.requests.append((self.command, path, body))
                    if bearer == f"Bearer {REJECTED}":
                        status, value = 401, {"error": REJECTED}
                    else:
                        status, value = fixture.reply(self.command, path, body)
                    self.send_response(status)
                    self.send_header("Content-Type", "application/json")
                    if status == 302:
                        self.send_header("Location", "/open/v1/credential-sink")
                    self.end_headers()
                    if value is not None:
                        self.wfile.write(json.dumps(value).encode())
                except Exception as error:
                    fixture.errors.put(error)
                    self.send_error(500)

            do_GET = do_POST = do_DELETE = request_api

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.worker = Thread(target=self.server.serve_forever, daemon=True)
        self.worker.start()
        return self

    def __exit__(self, *_error):
        self.server.shutdown()
        self.server.server_close()
        self.worker.join(timeout=10)
        assert self.errors.empty(), list(self.errors.queue)

    def reply(self, method, path, body):
        if (method, path) == ("GET", "project"):
            return 200, [{"id": "work", "name": "Work"}]
        if (method, path) == ("POST", "task/filter"):
            assert body["status"] == [0]
            tasks = [task for task in self.tasks.values() if task["status"] == 0]
            if "projectIds" in body:
                assert body["projectIds"] in (["inbox"], ["inbox-fixture"])
                tasks = [task for task in tasks if task["projectId"] == "inbox-fixture"]
            return 200, tasks
        if (method, path) == ("POST", "task/search"):
            assert body["status"] == [0] and body["keywords"] == "review"
            return 200, [self.tasks["focus"]]
        if (method, path) == ("POST", "task"):
            if body["title"] == "redirect probe":
                return 302, None
            assert body["projectId"] in {"work", "inbox"}
            item = dict(body, id="created-one", status=0)
            if item["projectId"] == "inbox":
                item["projectId"] = "inbox-fixture"
            self.tasks[item["id"]] = item
            return 200, item
        if (method, path) == ("POST", "task/focus"):
            assert body == {"id": "focus", "projectId": "work", "title": "Review revised",
                            "content": "Revised"}
            self.tasks["focus"].update(body)
            return 200, self.tasks["focus"]
        if (method, path) == ("POST", "project/work/task/focus/complete"):
            self.tasks["focus"]["status"] = 2
            return 204, None
        if (method, path) == ("DELETE", "project/inbox-fixture/task/inbox-one"):
            del self.tasks["inbox-one"]
            return 204, None
        raise AssertionError(f"Unexpected request {method} {path}")


def tick_workflow(program, manifest, folder):
    with TickFixture() as api:
        host, port = api.server.server_address
        with Peer(program, manifest, folder / "tick", f"{host}:{port}") as peer:
            assert rows(peer.open("setup", "index")) == ["Connect TickTick"]
            assert not api.requests
            assert rows(peer.open("denied", "index", {"accessToken": REJECTED})) == ["Connect TickTick"]
            prefs = {"accessToken": TOKEN}
            today = peer.open("today", "index", prefs)
            assert rows(today) == ["Review plan", "Overdue fixture"]
            assert rows(peer.open("week", "next7Days", prefs)) == ["Review plan", "Later this week"]
            inbox = peer.open("inbox", "inbox", prefs)
            assert rows(inbox) == ["Inbox task"]
            search = peer.open("search", "search", prefs)
            assert "Inbox task" in rows(search)
            search = peer.op("search", "search-text-changed", {"searchText": "review"})
            assert rows(search) == ["Review plan"]
            edit = peer.invoke("search", search, "Edit Task", row="Review plan")
            updated = peer.invoke("search", edit, "Save Task", {
                "title": "Review revised", "content": "Revised", "priority": "3",
                "due": date.today().isoformat(), "tags": "focus",
            })
            assert rows(updated) == ["Review revised"]
            peer.invoke("today", today, "Complete Task", row="Review plan")
            assert rows(peer.op("today", "refresh-session")) == ["Overdue fixture"]

            peer.confirm = 0
            peer.invoke("inbox", inbox, "Delete Task", row="Inbox task")
            assert "inbox-one" in api.tasks
            peer.confirm = 1
            peer.invoke("inbox", inbox, "Delete Task", row="Inbox task")
            assert "inbox-one" not in api.tasks

            create = peer.open("create", "create", prefs)
            peer.invoke("create", create, "Add Task", {
                "title": "Created fixture task", "project": "work", "content": "Synthetic",
                "priority": "5", "due": "2027-03-01",
            })
            assert api.tasks["created-one"]["projectId"] == "work"
            assert api.tasks["created-one"]["isAllDay"] is True
            quick = peer.open("quick", "quickAdd", prefs, {"text": "A + B", "description": "fixture"})
            assert quick["message"] == "Task created."
            assert api.tasks["created-one"]["title"] == "A + B"
            peer.open("redirect", "quickAdd", prefs, {"text": "redirect probe"}, error="302")
            assert sum(path == "credential-sink" for _, path, _ in api.requests) == 0

        counts = Counter((method, path) for method, path, _ in api.requests)
        assert counts[("POST", "task")] == 3
        assert counts[("POST", "task/focus")] == 1
        assert counts[("DELETE", "project/inbox-fixture/task/inbox-one")] == 1


def main():
    target = Path(sys.argv[1]).resolve()
    suffix = ".exe" if sys.platform == "win32" else ""
    programs = {slug: target / f"{slug}{suffix}" for slug in EXPECTED}
    manifests = {slug: verify_manifest(slug, program) for slug, program in programs.items()}
    with TemporaryDirectory(prefix="tezbar-tasks-fixture-") as directory:
        folder = Path(directory)
        todo_workflow(programs["todo-list"], manifests["todo-list"], folder)
        tick_workflow(target / "examples" / f"ticktick_loopback{suffix}", manifests["ticktick"], folder)
        if sys.platform == "win32":
            with Peer(programs["things"], manifests["things"], folder / "things") as p:
                p.open("unsupported", "show-today-list", error="requires the macOS application")
    print("20 pinned commands checked; Todo List and TickTick protocol workflows passed")


if __name__ == "__main__":
    main()
