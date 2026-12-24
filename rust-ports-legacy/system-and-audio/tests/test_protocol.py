"""Drive the two worker binaries by JSONL without desktop mutations."""
import argparse
import hashlib
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
MAC = os.name != "nt"
TARGET = "aarch64-apple-darwin" if MAC else "x86_64-pc-windows-msvc"


class Worker:
    def __init__(self, bins, slug, data, effects, fixture):
        self.data = data
        self.effects = effects
        self.calls = []
        self.manifest = json.loads((ROOT / slug / "extension.json").read_bytes())
        self.executable = bins / (slug + ("" if MAC else ".exe"))
        self.version = self.manifest["version"] + ("-fixture" if fixture else "")
        self.data.mkdir(exist_ok=True)

    def __enter__(self):
        info = json.loads(subprocess.check_output([self.executable, "--protocol-info"], timeout=10))
        commands = {cmd["name"] for cmd in self.manifest["commands"]
                    if ("macOS" if MAC else "Windows") in cmd["platforms"]}
        assert (info["id"], info["version"], info["protocol"], set(info["commands"])) == (
            self.manifest["id"], self.version, 1, commands
        ), info
        self.pipe = subprocess.Popen([self.executable], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.frames = Queue()

        def read():
            try:
                for line in self.pipe.stdout:
                    self.frames.put(json.loads(line))
                self.frames.put(EOFError())
            except Exception as error:
                self.frames.put(error)

        Thread(target=read, daemon=True).start()
        try:
            hello = self.frame()
            assert hello["type"] == "hello" and hello["version"] == self.version
            ready = self.request("initialize", protocol=1, extensionId=hello["id"],
                                 packageDir=str(ROOT / self.manifest["slug"]),
                                 dataDir=str(self.data), tempDir=str(self.data), platform=TARGET,
                                 reason="command", grantedCapabilities=self.manifest["capabilities"])
            assert ready["ready"]
            return self
        except BaseException:
            self.pipe.stdin.close()
            self.pipe.wait(timeout=15)
            raise

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
        finally:
            self.pipe.stdin.close()
            assert self.pipe.wait(timeout=15) == 0
            self.pipe.stdout.close()

    def frame(self):
        frame = self.frames.get(timeout=40)
        if isinstance(frame, Exception):
            raise frame
        return frame

    def send(self, **frame):
        self.pipe.stdin.write(json.dumps(frame).encode() + b"\n")
        self.pipe.stdin.flush()

    def request(self, method, *, error=None, cancel=False, **params):
        request_id = f"h:{uuid4()}"
        self.send(type="request", id=request_id, method=method, params=params)
        seen_cancel = False
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                method = frame["method"]
                self.calls.append((method, frame["params"]))
                assert method.removeprefix("host.") in self.manifest["capabilities"], frame
                if cancel:
                    assert method == "host.dialog.confirm", frame
                    self.send(type="cancel", requestId=request_id)
                    seen_cancel = True
                    # Send a late positive answer. Cancellation still has to win.
                    self.send(type="response", id=frame["id"], result={"response": 1})
                else:
                    result = self.effects[method](frame["params"])
                    if isinstance(result, Exception):
                        self.send(type="response", id=frame["id"],
                                  error={"code": "fixture-error", "message": str(result)})
                    else:
                        self.send(type="response", id=frame["id"], result=result)
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                assert seen_cancel == cancel, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in {"event", "cancel"}, frame

    def open(self, session, command, *, prefs=None, level=None, **options):
        return self.request("session.open", sessionId=session, commandName=command,
                            preferences=prefs or {}, argumentValues={} if level is None else {"level": level},
                            **options)

    def act(self, action, **options):
        return self.request("session.call", sessionId="system", operation="extension:invoke-action",
                            payload={"actionId": action}, **options)


def pins():
    for pin in json.loads((ROOT / "source-pins.json").read_bytes()):
        source = ROOT / pin["slug"]
        manifest = json.loads((source / "extension.json").read_bytes())
        upstream = json.loads((source / "upstream/package.json").read_bytes())
        assert manifest["repository"] == pin["sourceUrl"]
        assert manifest["replaces"] == ["raycast." + pin["slug"], pin["storeId"]]
        assert manifest["platforms"] == pin["upstreamPlatforms"] == upstream["platforms"]
        assert (manifest["name"], manifest["author"], manifest["description"]) == (
            upstream["title"], upstream["author"], upstream["description"])
        assert manifest["preferences"] == [pref for cmd in upstream["commands"]
                                            for pref in cmd.get("preferences", [])]
        assert {cmd["name"]: cmd["mode"] for cmd in manifest["commands"]} == pin["ordinaryModes"]
        assert sorted(cmd["name"] for cmd in manifest["commands"]) == pin["ordinaryCommandIds"]
        assert len(manifest["commands"]) == len(upstream["commands"])
        for cmd, original in zip(manifest["commands"], upstream["commands"]):
            for key in ("name", "title", "description", "mode"):
                assert cmd[key] == original[key]
            assert cmd["launcher"]["id"] == f"extcmd:raycast.{pin['slug']}:{cmd['name']}"
            assert cmd["platforms"] == (["macOS"] if cmd["mode"] == "menu-bar" else upstream["platforms"])
        for name, digest in pin["upstreamFiles"].items():
            assert hashlib.sha256((source / "upstream" / name).read_bytes()).hexdigest() == digest
        assert (source / manifest["icon"]).read_bytes() == (source / "upstream/assets" / upstream["icon"]).read_bytes()
    print("PASS pinned Store identities, ordinary IDs, modes, platforms, preferences, and source hashes")


def item(view, title):
    return next(row["props"] for section in view["root"]["children"] for row in section["children"]
                if row["props"]["title"] == title)


def action(view, row, title):
    ids = item(view, row)["actionIds"]
    return next(action["id"] for action in view["actions"] if action["id"] in ids
                and action["title"] == title)


def check_system(bins, data):
    flags = {"confirm": {"response": 0}, "copy": {"ok": True}, "open": True}
    with Worker(bins, "system-information", data, {
        "host.clipboard.write": lambda _: flags["copy"],
        "host.shell.open": lambda _: flags["open"],
        "host.dialog.confirm": lambda _: flags["confirm"],
    }, fixture=True) as worker:
        view = worker.open("system", "index")
        assert view["mode"] == "view" and not worker.calls
        assert [section["props"]["title"] for section in view["root"]["children"]] == [
            "About This Mac" if MAC else "About This PC", "Storage", "macOS" if MAC else "Windows",
            "Network", "Running Processes"]
        assert item(view, "Hostname")["subtitle"] == "fixture-machine"
        assert item(view, "Serial Number")["subtitle"] == "FIXTURE-SERIAL"
        assert item(view, "fixture0")["subtitle"] == "192.0.2.10"
        assert item(view, "fixture-editor")["subtitle"] == "PID: 2000000001"
        assert len(item(view, "system-process")["actionIds"]) == 2
        assert len(item(view, "fixture-protected")["actionIds"]) == 2
        copy = action(view, "fixture-editor", "Copy PID")
        worker.act(copy)
        assert worker.calls[-1] == ("host.clipboard.write", {"text": "2000000001"})
        flags["copy"] = False
        worker.act(copy, error="could not copy")
        settings = action(view, "Macintosh HD" if MAC else "Storage", "Open Storage Settings")
        worker.act(settings)
        assert worker.calls[-1][0] == "host.shell.open"
        flags["open"] = False
        worker.act(settings, error="could not open")
        worker.act("unknown", error="no longer available")
        quit_id = action(view, "fixture-editor", "Quit Process")
        assert worker.act(quit_id)["mode"] == "unchanged"
        method, dialog = worker.calls[-1]
        assert method == "host.dialog.confirm" and dialog["defaultId"] == dialog["cancelId"] == 0
        assert "2000000001" in dialog["message"]
        worker.act(quit_id, cancel=True, error="cancelled")
        flags["confirm"] = {"confirmed": True}
        assert worker.act(quit_id)["mode"] == "unchanged"
        flags["confirm"] = {"response": 1}
        worker.act(action(view, "fixture-stale", "Quit Process"), error="original process")
        result = worker.act(quit_id)
        assert result["mode"] == "view"
        assert all(row["props"]["title"] != "fixture-editor"
                   for row in result["root"]["children"][-1]["children"])
        worker.act(quit_id, error="no longer available")
    print("PASS system JSONL read-only views, copy/open acks, protected rows, cancel, stale and simulated quit")


def check_audio(bins, data):
    flags = {"confirm": {"response": 0}, "tray": True, "retain": True}
    effects = {
        "host.dialog.confirm": lambda _: flags["confirm"],
        "host.tray.set": lambda _: flags["tray"],
        "host.tray.remove": lambda _: flags["tray"],
        "host.background.retain": lambda p: {"retained": flags["retain"], "key": p["key"]},
        "host.settings.open": lambda _: True,
    }
    with Worker(bins, "mute-microphone", data, effects, fixture=True) as worker:
        store = data / "audio-input/storage.json"
        denied = worker.open("denied", "toggle-mute")
        assert denied["message"] == "Cancelled" and not store.exists()
        worker.open("interrupted", "set-level", level="22", cancel=True, error="cancelled")
        assert not store.exists()
        for index, level in enumerate(("NaN", "101", "-0.5", "infinity", "1; command")):
            invalid = worker.open(f"invalid-{index}", "set-level", level=level)
            assert invalid["effects"][0]["style"] == "failure"
        invalid = worker.open("invalid-default", "set-level", prefs={"default-level": "101"})
        assert invalid["effects"][0]["style"] == "failure"
        assert len(worker.calls) == 2 and not store.exists()
        flags["confirm"] = RuntimeError("no dialog")
        failure = worker.open("dialog-error", "toggle-mute")
        assert failure["effects"][0]["style"] == "failure" and not store.exists()
        flags["confirm"] = {"response": 1}
        failure = worker.open("unacked", "set-level", level="13")
        assert failure["effects"][0]["style"] == "failure" and not store.exists()
        assert worker.open("muting", "toggle-mute")["message"] == "Audio input muted"
        assert json.loads(store.read_bytes()) == {"previous": 67}
        assert worker.open("restoring", "toggle-mute")["message"] == "Audio input unmuted"
        assert "67%" in worker.calls[-1][1]["message"]
        assert worker.open("default", "set-level", level="", prefs={"default-level": "41"})["message"] == "Audio input set to 41"
        assert worker.open("fraction", "set-level", level="37.6")["message"] == "Audio input set to 38"
        assert json.loads(store.read_bytes()) == {"previous": 38}
        if MAC:
            menu = "mute-menu-bar"
            flags["retain"] = False
            worker.open("rejected-menu", menu, error="could not retain")
            assert worker.calls[-1][0] == "host.tray.remove"
            flags["retain"] = True
            assert worker.open("menu", menu, prefs={"hideIconWhenUnmuted": True})["mode"] == "unchanged"
            assert worker.calls[-2][0] == "host.tray.remove"
            assert worker.open("mute-with-menu", "toggle-mute")["message"] == "Audio input muted"
            assert worker.calls[-1][1]["icon"] == "resources/microphone-muted-red.png"
            assert worker.calls[-1][1]["items"][0] == {"id": "unmute", "title": "Unmute"}
            flags["confirm"] = {"response": 0}
            params = {"resourceId": menu, "actionId": "unmute"}
            assert worker.request("background.event", **params)["message"] == "Cancelled"
            flags["confirm"] = {"response": 1}
            assert worker.request("background.event", **params)["message"] == "Audio input unmuted"
            assert worker.calls[-1][0] == "host.tray.remove"
            worker.request("background.event", resourceId=menu, actionId="settings")
            assert worker.calls[-1] == ("host.settings.open", {"section": "extensions"})
            worker.request("background.event", resourceId=menu, actionId="forged", error="Unknown")
            flags["retain"] = False
            before_restore = len(worker.calls)
            assert worker.request("background.activate", key=menu,
                                  data={"hide_unmuted": False, "red_when_muted": False}) is True

            def respond_to_background(method):
                frame = worker.frame()
                assert frame["type"] == "request" and frame["method"] == method, frame
                params = frame["params"]
                worker.send(type="response", id=frame["id"], result=effects[method](params))
                return params

            if len(worker.calls) == before_restore:
                respond_to_background("host.background.retain")
            else:
                assert [method for method, _ in worker.calls[before_restore:]] == ["host.background.retain"]
            flags["retain"] = True
            respond_to_background("host.background.retain")
            assert respond_to_background("host.tray.set")["icon"] == "resources/microphone.png"
            assert worker.open("system-tint", "toggle-mute")["message"] == "Audio input muted"
            assert worker.calls[-1][1]["icon"] == "resources/microphone-muted.png"
        else:
            worker.open("menu", "mute-menu-bar", error="Unknown command")
    print("PASS microphone JSONL validation, cancellation/late reply, setup, ack failure, restore, and platform menu")


def default_smoke(bins, data):
    with Worker(bins, "system-information", data / "system", {}, fixture=False) as worker:
        view = worker.open("system", "index")
        assert view["mode"] == "view" and item(view, "Hostname")["subtitle"] != "Not available"
        assert view["root"]["children"][-1]["children"]
        assert any(entry["title"] == "Quit Process" for entry in view["actions"])
        assert not worker.calls
    with Worker(bins, "mute-microphone", data / "audio", {}, fixture=False) as worker:
        result = worker.open("invalid", "set-level", level="invalid")
        assert result["effects"][0]["style"] == "failure" and not worker.calls
    print("PASS default binary read-only system snapshot and microphone input rejection")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path)
    parser.add_argument("--default", action="store_true", help="Run only safe default-binary smoke tests")
    args = parser.parse_args()
    pins()
    with TemporaryDirectory(prefix="tezbar-system-audio-fixture-") as folder:
        root = Path(folder)
        if args.default:
            default_smoke(args.binaries.resolve(), root)
        else:
            check_system(args.binaries.resolve(), root / "system")
            check_audio(args.binaries.resolve(), root / "audio")


if __name__ == "__main__":
    main()
