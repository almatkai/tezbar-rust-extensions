"""Protocol 1 test host: drives a real extension executable with synthetic host effects.

A lane's tests/test_protocol.py imports this. See README.md, "Protocol tests".
"""
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import re
from pathlib import Path
from queue import Empty, Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import traceback
from uuid import uuid4

NODES = set("""List List.Section List.Item List.Item.Detail List.EmptyView List.Dropdown
List.Dropdown.Section List.Dropdown.Item Grid Grid.Section Grid.Item Grid.EmptyView Detail Form
Form.TextField Form.TextArea Form.PasswordField Form.Checkbox Form.DatePicker Form.Dropdown
Form.Dropdown.Section Form.Dropdown.Item Form.TagPicker Form.TagPicker.Item Form.FilePicker
Form.Description Form.Separator Detail.Metadata Detail.Metadata.Label Detail.Metadata.Link
Detail.Metadata.TagList Detail.Metadata.TagList.Item Detail.Metadata.Separator
List.Item.Detail.Metadata List.Item.Detail.Metadata.Label List.Item.Detail.Metadata.Link
List.Item.Detail.Metadata.TagList List.Item.Detail.Metadata.TagList.Item
List.Item.Detail.Metadata.Separator MenuBarExtra MenuBarExtra.Item MenuBarExtra.Section
MenuBarExtra.Submenu MenuBarExtra.Separator Tezbar.PreferenceSetup""".split())


def nodes(root):
    """Every node of a view, depth first, with the menu in the search bar."""
    yield root
    if (root.get("props") or {}).get("searchBarAccessory"):
        yield from nodes(root["props"]["searchBarAccessory"])
    for child in root.get("children") or []:
        yield from nodes(child)
    if root.get("metadata"):
        yield from nodes(root["metadata"])


def items(view, kind="List.Item"):
    return [n["props"] for n in nodes(view["root"]) if n["type"] == kind]


def titles(view, kind="List.Item"):
    return [props["title"] for props in items(view, kind)]


def action(view, title, item=None):
    """The id of the action called `title`, optionally one that `item` offers."""
    ids = item.get("actionIds") if item else None
    for candidate in view["actions"]:
        if candidate["title"] == title and (ids is None or candidate["id"] in ids):
            return candidate["id"]
    raise AssertionError(f"No action {title!r} in {[a['title'] for a in view['actions']]}")


def check_view(reply):
    """The rules the app enforces; it shows an error instead of a view that breaks them."""
    if reply.get("mode") != "view" or "root" not in reply:
        return reply
    known = {a["id"] for a in reply["actions"]}
    assert len(known) == len(reply["actions"]), "Duplicate action id"
    menu = (reply["root"].get("props") or {}).get("searchBarAccessory")
    if menu:  # the app leaves it out without a word when it cannot read it
        strange = {n["type"] for n in nodes(menu)} - {"List.Dropdown", "List.Dropdown.Section", "List.Dropdown.Item"}
        assert not strange and (menu.get("props") or {}).get("actionId"), f"The app cannot show this menu: {strange or 'no actionId'}"
    fields, count, size = set(), 0, 0
    for node in nodes(reply["root"]):
        count += 1
        size += len(json.dumps(node.get("props") or {}, ensure_ascii=False).encode())
        assert node["type"] in NODES, f"Unknown node {node['type']}"
        assert not any(c["type"] == "List.Dropdown" for c in node.get("children") or []), "The app shows the menu of a list only as props.searchBarAccessory, not as a child"
        props = node.get("props") or {}
        for key in props.get("actionIds") or []:
            assert key in known, f"{node['type']} refers to missing action {key}"
        if node["type"].startswith("Form.") and node["type"].count(".") == 1 and props.get("id"):
            assert props["id"] not in fields, f"Duplicate form field {props['id']}"
            fields.add(props["id"])
    assert count <= 20_000 and size <= 2 * 1024 * 1024, f"View too large: {count} nodes, {size} bytes"
    return reply


class Port:
    """One running extension. Use as a context manager."""

    # What Tezbar beta.35 offers. Empty the list on an instance to act as an older version.
    features = ["audio.local.v1", "navigation.session.v1"]

    def __init__(self, bins, lane, slug, data, effects=None, origin=None, env=None):
        self.slug, self.data, self.effects = slug, Path(data), effects or {}
        self.data.mkdir(parents=True, exist_ok=True)
        self.package = Path(lane) / slug
        self.manifest = json.loads((self.package / "extension.json").read_text(encoding="utf-8"))
        self.calls, self.events, self.frames, self.offered, self.shown = [], [], Queue(), {}, {}
        self.executable = Path(bins) / (slug + (".exe" if os.name == "nt" else ""))
        self.env = dict(os.environ, **(env or {}))
        self.env.pop("TEZBAR_PORT_FIXTURE_ORIGIN", None)
        if origin:
            self.env["TEZBAR_PORT_FIXTURE_ORIGIN"] = origin

    def __enter__(self):
        flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
        self.pipe = subprocess.Popen([str(self.executable)], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, env=self.env, creationflags=flags)
        Thread(target=self._read, daemon=True).start()
        try:
            hello = self._frame(90)
            assert (hello["type"], hello["protocol"], hello["id"], hello["version"]) == (
                "hello", 1, self.manifest["id"], self.manifest["version"]), hello
            ready = self.request("initialize", protocol=1, extensionId=hello["id"],
                                 packageDir=str(self.package), dataDir=str(self.data),
                                 tempDir=str(self.data),
                                 platform="x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin",
                                 reason="command", grantedCapabilities=self.manifest["capabilities"],
                                 hostFeatures=self.features)
            assert ready["ready"], ready
        except BaseException:
            self.pipe.kill()
            raise
        return self

    def __exit__(self, failed, *_):
        try:
            if failed is None:
                self.request("shutdown")
                assert self.pipe.wait(timeout=10) == 0
        finally:
            if self.pipe.poll() is None:
                self.pipe.kill()
                self.pipe.wait(timeout=60)
            self.pipe.stdin.close()
            self.pipe.stdout.close()

    def _read(self):
        try:
            for line in self.pipe.stdout:
                self.frames.put(json.loads(line))
        except Exception as error:
            self.frames.put(error)
        self.frames.put(EOFError(self.slug + " exited"))

    def _frame(self, timeout):
        try:
            value = self.frames.get(timeout=timeout)
        except Empty:
            raise AssertionError(f"{self.slug} did not answer within {timeout}s") from None
        if isinstance(value, Exception):
            raise value
        return value

    def request(self, method, *, error=None, **params):
        """Sends one request and serves the extension's host calls until it answers."""
        key = f"h:{uuid4()}"
        frame = {"type": "request", "id": key, "method": method, "params": params}
        self.pipe.stdin.write((json.dumps(frame) + "\n").encode())
        self.pipe.stdin.flush()
        while True:
            frame = self._frame(60)
            if frame["type"] == "request":
                self._serve(frame)
            elif frame["type"] == "response":
                assert frame["id"] == key, frame
                newest = frame.get("result")
                if isinstance(newest, dict) and newest.get("mode") == "view" and "root" in newest:
                    # Every action it offers, also of dropdowns and "back"; and the view without the ids, which are new every time.
                    ids = r'"(a-\d+)"'
                    self.offered[params.get("sessionId")] = set(re.findall(ids, json.dumps(newest)))
                    self.shown[params.get("sessionId")] = re.sub(ids, '""', json.dumps(newest["root"]))
                if error is not None:
                    # A command that cannot open answers with an error. In an open view the lane
                    # turns the error into a visible failure notice; see common/src/reply.rs.
                    said = frame["error"]["message"] if "error" in frame else " ".join(
                        e.get("title") or "" for e in (frame["result"] or {}).get("effects") or []
                        if e.get("style") == "failure")
                    assert error and error in said, frame  # an empty text would match anything
                    return newest  # the redrawn view, for example a form with its field errors
                assert "error" not in frame, frame
                for effect in (frame["result"] or {}).get("effects") or [] if isinstance(frame["result"], dict) else []:
                    if effect.get("style") == "failure":
                        # Not an error of the test by itself, but nobody asked for it with `error=`.
                        test = next((f.name for f in traceback.extract_stack() if f.name.startswith("test_")), "?")
                        print("UNEXPECTED NOTICE", self.slug, test, json.dumps([effect.get("title"), effect.get("message")], ensure_ascii=True)[:300], flush=True)
                return check_view(frame["result"]) if isinstance(frame["result"], dict) else frame["result"]
            else:
                self.events.append(frame)

    def _serve(self, frame):
        method, short = frame["method"], frame["method"].removeprefix("host.")
        grants = self.manifest["capabilities"]
        assert {method, short, short.split(".")[0]} & set(grants), f"{method} is not in capabilities"
        assert method in self.effects, f"Unexpected host call {method} {frame['params']}"
        self.calls.append((method, frame["params"]))
        effect = self.effects[method]
        result = effect(frame["params"]) if callable(effect) else effect
        reply = {"type": "response", "id": frame["id"]}
        if isinstance(result, Exception):
            reply["error"] = {"code": "host-error", "message": str(result)}
        else:
            reply["result"] = result
        self.pipe.stdin.write((json.dumps(reply) + "\n").encode())
        self.pipe.stdin.flush()

    def open(self, command, *, session=None, preferences=None, arguments=None, error=None):
        """Opens a command. Returns (session id, reply)."""
        session = session or str(uuid4())
        defaults = {}
        spec = next(c for c in self.manifest["commands"] if c["name"] == command)
        for p in [*self.manifest.get("preferences", []), *spec.get("preferences", [])]:
            if "default" in p:
                defaults[p["name"]] = p["default"]
        reply = self.request("session.open", sessionId=session, commandName=command,
                             argumentValues=arguments or {},
                             preferences={**defaults, **(preferences or {})},
                             launchContext={}, error=error)
        if isinstance(reply, dict) and reply.get("mode") == "no-view":
            # The app ends such a session at once. That must not run the command a second time.
            before = len(self.calls)
            self.dispose(session)
            assert len(self.calls) == before, f"{command} acted again when it was closed: {self.calls[before:]}"
        return session, reply

    def act(self, session, action_id, *, error=None, **values):
        old, before = action_id not in self.offered.get(session, {action_id}), (len(self.calls), self.shown.get(session))
        reply = self.request("session.call", sessionId=session, operation="extension:invoke-action",
                             payload={"actionId": action_id, "formValues": values}, error=error)
        if old and error is None and (len(self.calls), self.shown.get(session)) == before and not (isinstance(reply, dict) and reply.get("effects")):
            # The port may have ignored it without a word, and then the test checked nothing.
            at = next((f for f in traceback.extract_stack() if f.name.startswith("test_")), None)
            print("UNEXPECTED NOTICE", self.slug, at and at.name, f"line {at and at.lineno}: pressed an action of an earlier view and nothing visible happened", flush=True)
        return reply

    def search(self, session, text):
        return self.request("session.call", sessionId=session,
                            operation="extension:search-text-changed", payload={"searchText": text})

    def refresh(self, session):
        return self.request("session.call", sessionId=session, operation="extension:refresh-session",
                            payload={})

    def dispose(self, session):
        self.request("session.dispose", sessionId=session)


@contextmanager
def web(routes):
    """A local server. `routes(method, host, path, query, headers, body)` returns
    (status, body) or (status, body, headers); body is bytes, text or JSON data.
    Yields (origin, seen) where `seen` lists the same request tuples."""
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def _any(self):
            raw, _, query = self.path.partition("?")
            _, host, *rest = raw.split("/", 2)
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            call = (self.command, host, "/" + (rest[0] if rest else ""), query, dict(self.headers), body)
            seen.append(call)
            status, payload, *extra = routes(*call)
            if not isinstance(payload, bytes):
                payload = (payload if isinstance(payload, str) else json.dumps(payload)).encode()
            self.send_response(status)
            for name, value in (extra[0] if extra else {}).items():
                self.send_header(name, value)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = do_HEAD = _any

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    # A client that cancels a request drops the connection; that is not a test failure.
    server.handle_error = lambda *_: None
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", seen
    finally:
        server.shutdown()
        server.server_close()


MAC = sys.platform == "darwin"


def windows_only(test):
    """For behaviour that exists only on Windows."""
    test.platform = "win32"
    return test


def mac_only(test):
    test.platform = "darwin"
    return test


class FakeTools:
    """Stand-ins for the macOS programs that a test build starts, such as `osascript`.

    Each value is Python source; `sys.argv` holds the arguments. Pass `env` to `Port`. Programs
    that are not given do not exist, so nothing real can ever start."""

    def __init__(self, folder, **sources):
        self.folder, self.log = Path(folder) / "fake-tools", Path(folder) / "fake-tools.log"
        self.folder.mkdir(parents=True, exist_ok=True)
        self.env = {"TEZBAR_PORT_FIXTURE_TOOLS": str(self.folder)}
        for name, source in sources.items():
            self.put(name, source)

    def put(self, name, source):
        path = self.folder / name
        path.write_text(f"#!{sys.executable} -IB\nimport json, sys\nwith open({str(self.log)!r}, 'a') as log:\n"
                        f"    log.write(json.dumps([{name!r}, *sys.argv[1:]]) + '\\n')\n{source}\n", encoding="utf-8")
        path.chmod(0o755)

    def calls(self, name=None):
        """Every start so far, as [program, argument, ...]."""
        lines = self.log.read_text(encoding="utf-8").splitlines() if self.log.exists() else []
        return [call for call in map(json.loads, lines) if name in (None, call[0])]


def run(tests):
    """Runs `test_*` functions, each with a fresh data directory. Exits non-zero on failure."""
    failed = 0
    chosen = [t for name, t in sorted(tests.items()) if name.startswith("test_") and callable(t)]
    skipped = [t.__name__ for t in chosen if getattr(t, "platform", sys.platform) != sys.platform]
    if skipped:
        print("skipped on this system:", ", ".join(skipped))
    chosen = [t for t in chosen if t.__name__ not in skipped]
    for test in chosen:
        with TemporaryDirectory(prefix="tezbar-w17-", ignore_cleanup_errors=True) as folder:
            try:
                test(Path(folder))
                print("ok  ", test.__name__, flush=True)
            except Exception as error:
                failed += 1
                at = [f for f in traceback.extract_tb(error.__traceback__) if "test_" in f.filename]
                where = " < ".join(f"line {f.lineno}: {f.line}" for f in reversed(at[-3:]))
                print("FAIL", test.__name__, type(error).__name__, str(error)[:1500], "at", where, flush=True)
    print(f"{len(chosen) - failed} passed, {failed} failed")
    sys.exit(1 if failed or not chosen else 0)
