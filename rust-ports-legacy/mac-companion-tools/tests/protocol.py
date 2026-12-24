"""Run real protocol workers with a disposable home and a synthetic desktop."""
import json
from pathlib import Path
from queue import Queue
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
SLUGS = ("podcasts", "granola", "1-click-confetti")


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_bytes())


class Worker:
    def __init__(self, binary, folder, trace, *, environment=None):
        self.binary, self.folder, self.trace = binary, folder, trace
        self.manifest = manifest(binary.name)
        self.frames, self.calls = Queue(), []
        self.environment = environment or {}
        self.replies = {
            "host.apps.list": [],
            "host.window.visibility": None,
            "host.dialog.confirm": {"response": 0},
            "host.shell.open": {"ok": True},
            "host.clipboard.write": {"ok": True},
            "host.tray.set": True,
            "host.tray.remove": True,
            "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
            "host.background.release": lambda p: {"retained": False, "key": p["key"]},
        }

    def __enter__(self):
        data = self.folder / "profile"
        data.mkdir()
        self.native_log = self.folder / "synthetic-effects.jsonl"
        env = {"PATH": "/usr/bin:/bin", "HOME": str(data), "TMPDIR": str(data),
               "TEZBAR_COMPANION_EFFECTS": str(self.native_log), **self.environment}
        self.pipe = subprocess.Popen([self.binary], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        Thread(target=self.collect, daemon=True).start()
        try:
            hello = self.receive()
            assert (hello["type"], hello["protocol"], hello["id"], hello["version"]) == (
                "hello", 1, self.manifest["id"], self.manifest["version"])
            assert self.request("initialize", protocol=1, extensionId=hello["id"],
                                packageDir=str(ROOT / self.binary.name), dataDir=str(data),
                                tempDir=str(data), platform="aarch64-apple-darwin", reason="command",
                                grantedCapabilities=self.manifest["capabilities"])["ready"]
        except BaseException:
            self.close()
            raise
        return self

    def collect(self):
        try:
            for line in self.pipe.stdout:
                self.frames.put(json.loads(line))
        except Exception as error:
            self.frames.put(error)
        finally:
            self.frames.put(EOFError(self.binary))

    def __exit__(self, exc, *_):
        try:
            if exc is None:
                self.request("shutdown")
                assert self.pipe.wait(timeout=10) == 0
        finally:
            self.close()

    def close(self):
        if self.pipe.poll() is None:
            self.pipe.kill()
            self.pipe.wait(timeout=5)
        self.pipe.stdin.close()
        self.pipe.stdout.close()

    def record(self, direction, frame):
        self.trace.write(json.dumps({"direction": direction, "frame": frame}) + "\n")
        self.trace.flush()

    def receive(self):
        frame = self.frames.get(timeout=20)
        if isinstance(frame, Exception):
            raise frame
        self.record("worker", frame)
        return frame

    def send(self, frame):
        self.record("host", frame)
        self.pipe.stdin.write((json.dumps(frame) + "\n").encode())
        self.pipe.stdin.flush()

    def request(self, method, *, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.receive()
            if frame["type"] == "request":
                name = frame["method"]
                assert name.removeprefix("host.") in self.manifest["capabilities"], frame
                self.calls.append((name, frame["params"]))
                result = self.replies[name]
                if callable(result):
                    result = result(frame["params"])
                self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, session, command=None, *, prefs=None, error=None):
        return self.request("session.open", sessionId=session, commandName=command or session,
                            argumentValues={}, preferences=prefs or {}, launchContext={}, error=error)

    def call(self, session, operation, *, error=None, **payload):
        return self.request("session.call", sessionId=session, operation="extension:" + operation,
                            payload=payload, error=error)

    def act(self, session, action_id, *, error=None, **values):
        return self.call(session, "invoke-action", actionId=action_id, formValues=values, error=error)

    def effects(self):
        return [json.loads(line) for line in self.native_log.read_text().splitlines()]


def action(view, label, row=None):
    entries = view["actions"]
    if row is not None:
        available = next(x["props"]["actionIds"] for x in view["root"]["children"]
                         if x["props"].get("title") == row)
        entries = [x for x in entries if x["id"] in available]
    return next(x["id"] for x in entries if x["title"] == label)


def titles(view):
    return [x["props"]["title"] for x in view["root"]["children"]]


def podcasts(worker, fixture):
    commands = [x["name"] for x in worker.manifest["commands"]]
    for cmd in commands:
        worker.open("missing-" + cmd, cmd, error="Apple Podcasts is unavailable")
    assert worker.calls == [("host.apps.list", {})] * len(commands)
    assert not worker.native_log.exists()
    worker.replies["host.apps.list"] = [{"bundleId": "com.apple.podcasts"}]
    worker.replies["host.window.visibility"] = False
    worker.open("hide-denied", "play", error="did not acknowledge")
    assert not worker.native_log.exists()
    if fixture:
        worker.replies["host.window.visibility"] = None
        for cmd in commands:
            assert worker.open(cmd)["mode"] == "no-view"
        assert worker.effects() == [{"effect":"podcasts", "command":cmd} for cmd in commands]
    assert ("host.window.visibility", {"visible": False}) in worker.calls


def granola(worker, _fixture):
    sample = worker.folder / "meetings.json"
    sample.write_text(json.dumps({"notes": [
        {"title":"Onboarding", "date":"2026-11-17", "folders":["R&D"],
         "markdown":"Synthetic onboarding note.", "transcript":"Alex: Welcome.",
         "attendees":[{"name":"Alex Chen","company":"North Star"}]},
        {"title":"Roadmap", "date":"2026-11-18", "markdown":"Synthetic roadmap note.",
         "transcript":"Sam: Start here.", "attendees":[{"name":"Sam Lo","company":"north star"}]},
        {"title":"No transcript","markdown":"A third note."},
    ]}), encoding="utf-8")
    prefs = {"collectionPath": str(sample)}
    unset = worker.open("unset", "search-notes")
    assert "Set Granola API Key" in unset["root"]["props"]["markdown"]
    symlink = worker.folder / "symlink.json"
    symlink.symlink_to(sample)
    malformed = worker.open("symlink", "search-notes", prefs={"collectionPath": str(symlink)})
    assert "Cannot open" in malformed["root"]["props"]["markdown"]
    search = worker.open("search-notes", prefs=prefs)
    assert titles(search) == ["Onboarding", "Roadmap", "No transcript"]
    detail = worker.act("search-notes", action(search,"View Meeting","Onboarding"))
    assert "Alex: Welcome" in detail["root"]["props"]["markdown"]
    worker.act("search-notes", action(detail, "Copy Transcript"))
    assert "Alex: Welcome" in worker.calls[-1][1]["text"]
    filtered = worker.call("search-notes","search-text-changed",searchText="r&d")
    assert titles(filtered) == ["Onboarding"]
    worker.act("search-notes", action(search,"View Meeting","Roadmap"), error="no longer available")
    people = worker.open("search-people", prefs=prefs)
    assert titles(people) == ["Alex Chen","Sam Lo"]
    companies = worker.open("search-companies", prefs=prefs)
    assert titles(companies) == ["North Star"]
    for session, view, name in [("search-people", people,"Alex Chen"),("search-companies",companies,"North Star")]:
        detail = worker.act(session, action(view,"Open Meeting History",name))
        assert "Onboarding" in detail["root"]["props"]["markdown"]
    for command, expected in [
        ("export-notes", ["Synthetic onboarding note.", "Synthetic roadmap note."]),
        ("export-transcripts", ["Alex: Welcome.", "Sam: Start here."]),
    ]:
        view = worker.open(command, prefs=prefs)
        assert ("No transcript" in titles(view)) == (command == "export-notes")
        view = worker.act(command, action(view,"Select Meeting","Onboarding"))
        view = worker.call(command, "search-text-changed", searchText="Roadmap")
        view = worker.act(command, action(view,"Select Meeting","Roadmap"))
        worker.act(command, action(view,"Copy Selected as Markdown","Export 2 selected"))
        name, params = worker.calls[-1]
        assert name == "host.clipboard.write" and all(part in params["text"] for part in expected)
    draft = worker.open("create-note-from-transcript")
    submit = action(draft,"Preview Local Draft")
    worker.act("create-note-from-transcript", submit, error="Enter a title", title="draft", transcript="")
    draft = worker.act("create-note-from-transcript", submit, title="Synthetic draft",
                       transcript="Bea: literal [link](https://example.invalid/).")
    assert r"\[link\]" in draft["root"]["props"]["markdown"]
    worker.replies["host.clipboard.write"] = {"ok": False}
    worker.act("create-note-from-transcript", action(draft, "Copy Local Markdown Draft"),
               error="did not acknowledge")
    worker.replies["host.clipboard.write"] = {"ok": True}
    worker.act("create-note-from-transcript", action(draft, "Copy Local Markdown Draft"))
    assert worker.calls[-1][1]["text"].startswith("# Synthetic draft\n\n## Transcript")
    worker.act("create-note-from-transcript", action(draft, "Open Granola Transcript Import Guide"))
    assert worker.calls[-1] == ("host.shell.open", {"target": (
        "https://docs.granola.ai/help-center/sharing/integrations/import-transcripts-with-mcp"
    )})
    worker.open("cancel", "create-note")
    assert worker.calls[-1][0] == "host.dialog.confirm"
    worker.replies["host.dialog.confirm"] = {"response": 1}
    assert worker.open("create-note")["mode"] == "no-view"
    assert worker.calls[-1] == ("host.shell.open", {"target": "granola://new-document?creation_source=raycast"})
    assert not worker.native_log.exists()


def confetti(worker, fixture):
    def event(action_id, error=None):
        return worker.request("background.event", resourceId="confetti-menu",
                              actionId=action_id, error=error)
    # Avoid activating AppKit or playing audio on the live test host.
    if fixture:
        assert worker.open("sound-default", "confetti-no-view")["mode"] == "no-view"
        assert worker.open("sound-off", "confetti-no-view", prefs={"confettiSound": False})["mode"] == "no-view"
    worker.replies["host.tray.set"] = False
    worker.open("tray-rejected", "confetti-menu", error="did not acknowledge")
    assert worker.calls[-1] == ("host.background.release", {"key": "confetti-menu"})
    worker.replies["host.tray.set"] = True
    worker.open("confetti-menu", prefs={"confettiSound": False})
    retained = next(params for method, params in reversed(worker.calls) if method == "host.background.retain")
    assert retained == {"key":"confetti-menu", "durable":True, "data":{"sound":False}}
    assert [item["id"] for item in worker.calls[-1][1]["items"]] == ["fire", "remove"]
    event("unknown", error="Unknown Confetti tray action")
    if fixture:
        event("fire")
    event("remove")
    assert worker.calls[-2:] == [("host.background.release", {"key":"confetti-menu"}),
                                 ("host.tray.remove", {"resourceId":"confetti-menu"})]
    event("fire", error="inactive")
    assert worker.request("background.activate", key=retained["key"], data=retained["data"])
    if fixture:
        event("fire")
        assert worker.effects() == [{"effect":"confetti","sound":flag} for flag in (True,False,False,False)]
    else:
        assert not worker.native_log.exists()
    event("remove")


def run(binary, record, fixture):
    suite = {"podcasts": podcasts, "granola": granola, "1-click-confetti": confetti}[binary.name]
    with TemporaryDirectory(prefix="tezbar-companion-fixture-") as directory:
        with record.open("w", encoding="utf-8") as trace, Worker(binary, Path(directory), trace) as worker:
            suite(worker, fixture)
            if worker.native_log.exists():
                for entry in worker.effects():
                    worker.record("synthetic-native-effect", entry)
