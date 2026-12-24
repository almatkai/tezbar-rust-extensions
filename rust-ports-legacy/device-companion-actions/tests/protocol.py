"""Run real protocol workers with a disposable home and a synthetic desktop."""
import json
from pathlib import Path
from queue import Queue
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
SLUGS = ("quicktime", "warp", "keyboard-brightness")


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
            "host.shell.open": {"ok": True},
            "host.tray.set": True,
            "host.tray.remove": True,
            "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
            "host.background.release": lambda p: {"retained": False, "key": p["key"]},
        }

    def __enter__(self):
        data = self.folder / "profile"
        data.mkdir()
        self.native_log = self.folder / "synthetic-effects.jsonl"
        self.level = self.folder / "keyboard-level"
        env = {"PATH": "/usr/bin:/bin", "HOME": str(data), "TMPDIR": str(data),
               "TEZBAR_DEVICE_EFFECTS": str(self.native_log), "TEZBAR_DEVICE_LEVEL": str(self.level), **self.environment}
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
                capability = name.removeprefix("host.")
                assert (capability in self.manifest["capabilities"]
                        or capability.split(".")[0] in self.manifest["capabilities"]), frame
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

    def open(self, session, command=None, *, prefs=None, args=None, error=None):
        return self.request("session.open", sessionId=session, commandName=command or session,
                            argumentValues=args or {}, preferences=prefs or {}, launchContext={}, error=error)

    def call(self, session, operation, *, error=None, **payload):
        return self.request("session.call", sessionId=session, operation="extension:" + operation,
                            payload=payload, error=error)

    def act(self, session, action_id, *, error=None, **values):
        return self.call(session, "invoke-action", actionId=action_id, formValues=values, error=error)

    def effects(self):
        return [json.loads(line) for line in self.native_log.read_text().splitlines()]


def quicktime(worker, fixture):
    commands = [c["name"] for c in worker.manifest["commands"]]
    for command in commands:
        worker.open("absent-" + command, command, error="QuickTime Player is unavailable")
    worker.replies["host.apps.list"] = [{"bundleId": "com.apple.QuickTimePlayerX"}]
    worker.replies["host.window.visibility"] = False
    for command in commands:
        worker.open("blocked-" + command, command, error="did not acknowledge")
    assert not worker.native_log.exists()
    if fixture:
        worker.replies["host.window.visibility"] = None
        for command in commands:
            assert "request sent" in worker.open(command)["message"]
            worker.call(command, "refresh-session")
        assert worker.effects() == [{"effect": "quicktime", "kind": kind}
                                    for kind in ("movie", "screen", "audio")]


def warp(worker, _fixture):
    from urllib.parse import quote

    home = worker.folder / "profile"
    project = home / "Project & tab=?"
    project.mkdir()
    document = project / "synthetic.txt"
    document.write_text("fixture")
    tab = home / ".warp/tab_configs"
    tab.mkdir(parents=True)
    (tab / "Demo & Tab.toml").write_text('name = "Synthetic"\n')
    launch = home / ".warp/launch_configurations"
    launch.mkdir(parents=True)
    (launch / "legacy.yaml").write_text('name: "Local & Legacy"\n')
    preview = home / ".warp-preview/tab_configs"
    preview.mkdir(parents=True)
    (preview / "Preview.toml").write_text('name = "Preview"\n')

    opened = []
    worker.replies["host.shell.open"] = lambda params: opened.append(params["target"]) or {"ok": True}
    commands = [c["name"] for c in worker.manifest["commands"]]
    for command in commands:
        worker.open("missing-" + command, command, error="Warp is unavailable")
    assert not opened
    worker.replies["host.apps.list"] = [{"bundleId": "dev.warp.Warp-Stable"}]
    worker.open("wrong-release", "new-window", prefs={"warpApp": "preview"}, error="Warp Preview is unavailable")
    worker.replies["host.apps.list"].append({"bundleId": "dev.warp.Warp-Preview"})

    worker.open("new-tab")
    worker.open("new-window", prefs={"warpApp": "preview"})
    assert opened == ["warp://action/new_tab?path=~", "warppreview://action/new_window?path=~"]
    worker.replies["host.selection.read"] = []
    worker.open("no-finder", "open-selected-finder-item", error="Select between")
    worker.replies["host.selection.read"] = [str(project)] * 9
    worker.open("oversized-finder", "open-selected-finder-item", error="Select between")
    worker.replies["host.selection.read"] = [str(project), str(document)]
    worker.open("open-selected-finder-item")
    assert worker.calls[-2] == ("host.selection.read", {
        "kind": "files", "includeDirectories": True, "fallbackToCurrentDirectory": True})
    expected_dir = "warp://action/new_tab?path=" + quote(str(project.resolve()), safe="")
    assert opened[-1] == expected_dir and opened.count(expected_dir) == 1

    form = worker.open("open-directory")
    assert form["root"]["type"] == "Form"
    worker.act("open-directory", "open-directory", path="some/relative", error="absolute directory")
    worker.act("open-directory", "open-directory", path=str(document), error="not a directory")
    worker.act("open-directory", "open-directory", path="~/Project & tab=?")
    assert opened[-1] == expected_dir and opened.count(expected_dir) == 2

    view = worker.open("launch-config")
    rows = {row["props"]["title"]: row["props"]["actionIds"][0] for row in view["root"]["children"]}
    assert set(rows) == {"Demo & Tab", "Local & Legacy"}
    view = worker.call("launch-config", "search-text-changed", searchText="demo")
    action = view["root"]["children"][0]["props"]["actionIds"][0]
    worker.act("launch-config", rows["Demo & Tab"], error="stale")
    worker.act("launch-config", action)
    assert opened[-1] == "warp://tab_config/Demo%20%26%20Tab"
    view = worker.call("launch-config", "search-text-changed", searchText="legacy")
    action = view["root"]["children"][0]["props"]["actionIds"][0]
    worker.act("launch-config", action)
    assert opened[-1] == "warp://launch/Local%20%26%20Legacy"
    (launch / "legacy.yaml").unlink()
    worker.act("launch-config", action, error="config is unavailable")
    preview = worker.open("preview-config", "launch-config", prefs={"warpApp": "preview"})
    row = preview["root"]["children"][0]["props"]
    assert row["title"] == "Preview"
    worker.act("preview-config", row["actionIds"][0])
    assert opened[-1] == "warppreview://tab_config/Preview"
    worker.replies["host.shell.open"] = False
    worker.open("no-handler", "new-window", error="did not acknowledge")


def keyboard(worker, fixture):
    menu = "menubar-keyboard-brightness"
    inc, dec, toggle, set_level = [f"{prefix}-keyboard-brightness" for prefix in ("increase", "decrease", "toggle", "set")]
    for n, invalid in enumerate(("", "101", "-1", "20.5", "nan")):
        worker.open(f"invalid-{n}", set_level, args={"percentage": invalid}, error="whole keyboard brightness percentage")
    assert worker.calls == []
    worker.replies["host.window.visibility"] = False
    for command in (inc, dec, toggle, set_level, menu):
        worker.open("blocked-" + command, command, args={"percentage": "20"}, error="did not acknowledge")
    assert not worker.native_log.exists()
    if not fixture:
        return
    worker.replies["host.window.visibility"] = None
    for command in (inc, dec, toggle, set_level, menu):
        worker.open("unsupported-" + command, command, args={"percentage": "20"}, error="Keyboard backlight is unsupported")
    assert not worker.native_log.exists()
    assert not any(call == "host.background.retain" for call, _ in worker.calls)
    worker.level.write_text("95")
    assert "100%" in worker.open(inc)["message"]
    assert "100%" in worker.open("increase-at-limit", inc)["message"]
    assert "90%" in worker.open(dec)["message"]
    assert "0%" in worker.open(toggle)["message"]
    assert "90%" in worker.open("restore-toggle", toggle)["message"]
    assert "23%" in worker.open(set_level, args={"percentage": " 23 "})["message"]
    assert "0%" in worker.open("set-zero", set_level, args={"percentage": "0"})["message"]
    assert "23%" in worker.open("restore-after-set-zero", toggle)["message"]
    worker.open("menu", menu)
    assert worker.calls[-1][1]["tooltip"].endswith("23%")
    assert worker.request("background.activate", key=menu, data={})
    assert worker.request("background.event", resourceId=menu, actionId=dec)
    assert worker.calls[-1][1]["tooltip"].endswith("13%")
    assert worker.request("background.event", resourceId=menu, actionId=toggle)
    assert worker.calls[-1][1]["tooltip"].endswith("0%")
    assert worker.request("background.event", resourceId=menu, actionId="read")
    assert worker.request("background.event", resourceId=menu, actionId="remove")
    worker.request("background.event", resourceId=menu, actionId=inc, error="menu is inactive")
    assert worker.effects() == [{"effect": "keyboard", "percent": v} for v in (100, 90, 0, 90, 23, 0, 23, 13, 0)]


def run(binary, trace, fixture):
    with TemporaryDirectory(prefix="tezbar-device-fixture-") as name, trace.open("w", encoding="utf-8") as stream:
        with Worker(binary, Path(name), stream) as worker:
            {"quicktime": quicktime, "warp": warp, "keyboard-brightness": keyboard}[binary.name](worker, fixture)
            for entry in worker.effects() if worker.native_log.exists() else []:
                worker.record("fixture", entry)
