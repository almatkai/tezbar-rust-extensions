"""Run all three extension executables over beta.24 protocol-1 stdio."""

import json
import os
from pathlib import Path
import queue
import subprocess
import tempfile
import threading
import time
import uuid


HERE = Path(__file__).resolve().parent
BIN = HERE / "target" / "debug"
SUFFIX = ".exe" if os.name == "nt" else ""
TRAY_GRANTS = ("tray.set", "tray.remove", "background.retain", "background.release")


class ExtensionError(RuntimeError):
    pass


class Peer:
    def __init__(self, executable, slug, directory, grants=()):
        binary = BIN / f"tezbar-{executable}{SUFFIX}"
        manifest = json.loads((HERE / executable / "extension.json").read_text(encoding="utf-8"))
        info = json.loads(subprocess.check_output([binary, "--protocol-info"], timeout=20))
        assert info["id"] == manifest["id"]
        assert info["protocol"] == manifest["protocolVersion"]
        assert info["version"] == manifest["version"]
        assert set(info["commands"]) == {command["name"] for command in manifest["commands"]}
        self.process = subprocess.Popen(
            [binary],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            encoding="utf-8",
            bufsize=1,
        )
        self.process.stdin.reconfigure(newline="\n")
        self.frames = queue.Queue()
        self.thread = threading.Thread(target=self.read, daemon=True)
        self.thread.start()
        self.slug = slug
        self.directory = directory
        self.grants = grants
        self.confirm = False
        self.on_confirm = None
        self.calls = []

    def read(self):
        for line in self.process.stdout:
            self.frames.put(json.loads(line))
        self.frames.put(None)

    def __enter__(self):
        try:
            hello = self.frames.get(timeout=20)
            assert hello["type"] == "hello" and hello["protocol"] == 1, hello
            assert hello["id"] == f"com.tezbar.native.{self.slug}", hello
            result = self.request(
                "initialize",
                protocol=1,
                extensionId=hello["id"],
                platform="Windows" if os.name == "nt" else "macOS",
                packageDir=str(HERE),
                dataDir=str(self.directory / self.slug),
                tempDir=str(self.directory / "tmp"),
                grantedCapabilities=self.grants,
                reason="command",
                migrationPaths={},
            )
            assert result["ready"], result
            return self
        except BaseException as error:
            self.__exit__(type(error), None, None)
            raise

    def __exit__(self, error_type, *_):
        try:
            if error_type is None:
                self.request("shutdown")
        finally:
            self.process.stdin.close()
            try:
                status = self.process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                status = self.process.wait()
            self.thread.join(timeout=5)
            self.process.stdout.close()
        if error_type is None:
            assert status == 0, f"{self.slug} exited with {status}"

    def send(self, frame):
        self.process.stdin.write(json.dumps(frame) + "\n")
        self.process.stdin.flush()

    def request(self, method, **params):
        identifier = f"h:{uuid.uuid4()}"
        self.send({"type": "request", "id": identifier, "method": method, "params": params})
        while True:
            frame = self.frames.get(timeout=20)
            assert frame is not None, "Extension exited before its response"
            if frame["type"] == "event":
                continue
            if frame["type"] == "request":
                name = frame["method"]
                assert name.startswith("host.")
                self.calls.append((name, frame["params"]))
                if name == "host.dialog.confirm":
                    if self.on_confirm:
                        self.on_confirm()
                    result = {"response": int(self.confirm)}
                else:
                    result = {"ok": True}
                self.send({"type": "response", "id": frame["id"], "result": result})
                continue
            assert frame["type"] == "response" and frame["id"] == identifier, frame
            if "error" in frame:
                raise ExtensionError(frame["error"])
            return frame["result"]

    def open(self, session, command, **preferences):
        return self.request(
            "session.open",
            sessionId=session,
            commandName=command,
            preferences=preferences,
            argumentValues={},
        )

    def call(self, session, operation, **payload):
        return self.request("session.call", sessionId=session, operation=f"extension:{operation}", payload=payload)

    def act(self, session, name):
        return self.call(session, "invoke-action", actionId=name)


def rows(view):
    assert view["ok"] and view["mode"] == "view", view
    return {p["id"]: p for node in view["root"]["children"] if (p := node["props"])}


def smoke_pomodoro(root):
    with Peer("pomodoro", "pomodoro", root) as peer:
        prefs = {"focusIntervalDuration": "1"}
        assert "start-focus" in rows(peer.open("timer", "pomodoro-control-timer", **prefs))
        assert "Running" in rows(peer.act("timer", "start-focus"))["timer"]["subtitle"]
        assert "Paused" in rows(peer.act("timer", "pause"))["timer"]["subtitle"]
        peer.request("session.dispose", sessionId="timer")
    with Peer("pomodoro", "pomodoro", root, TRAY_GRANTS) as peer:
        assert "Paused" in rows(peer.open("resumed", "pomodoro-control-timer"))["timer"]["subtitle"]
        menu = peer.open("menu", "pomodoro-menu-bar")
        assert menu["mode"] == "no-view"
        assert "Focus" in peer.calls[-2][1]["title"]
        assert peer.calls[-1][0] == "host.background.retain"
        assert peer.request("background.event", resourceId="pomodoro-menu-bar", actionId="remove")["removed"]
        assert [name for name, _ in peer.calls[-2:]] == ["host.background.release", "host.tray.remove"]
        assert "Running" in rows(peer.act("resumed", "continue"))["timer"]["subtitle"]
        assert "Short Break" == rows(peer.act("resumed", "skip"))["timer"]["title"]
        assert "start-focus" in rows(peer.act("resumed", "stop"))
        stats = rows(peer.open("stats", "stats-pomodoro-timer", showDailyStats=True, showWeeklyStats=True))
        assert set(stats) == {"total", "today", "week"}, stats


def smoke_monitor(root):
    with Peer("system-monitor", "raycast-system-monitor", root, TRAY_GRANTS) as peer:
        opened = peer.open("monitor", "system-monitor", displayModeCpu="free")
        assert opened["refreshMs"] == 3000
        assert rows(opened)["cpu"]["subtitle"].endswith("% free")
        refreshed = rows(peer.call("monitor", "refresh-session"))
        assert set(refreshed) >= {"cpu", "memory", "network", "temperature", "battery", "uptime"}
        assert "Unavailable" not in refreshed["memory"]["subtitle"]
        menu = peer.request("background.activate", key="menubar-system-monitor", data={})
        assert menu["active"]
        assert peer.calls[-2][0] == "host.tray.set"
        assert any(item.get("commandName") == "system-monitor" for item in peer.calls[-2][1]["items"])
        assert peer.request("background.event", resourceId="menubar-system-monitor", actionId="remove")["removed"]


def smoke_downloads(root):
    downloads = root / "synthetic-downloads"
    downloads.mkdir()
    first = downloads / "older.txt"
    latest = downloads / "latest.txt"
    first.write_text("first synthetic file", encoding="utf-8")
    latest.write_text("second synthetic file", encoding="utf-8")
    now = time.time()
    os.utime(first, (now - 30, now - 30))
    os.utime(latest, (now, now))
    (downloads / ".hidden.txt").write_text("hidden synthetic file", encoding="utf-8")
    prefs = {"downloadsFolder": str(downloads)}
    grants = ("shell.open", "shell.reveal", "clipboard.writeFiles", "clipboard.paste", "dialog.confirm")
    with Peer("downloads-manager", "downloads-manager", root, grants) as peer:
        managed = rows(peer.open("manage", "manage-downloads", **prefs))
        assert [r["title"] for r in managed.values()] == ["latest.txt", "older.txt"]
        filtered = rows(peer.call("manage", "search-text-changed", searchText="OLDER"))
        assert [r["title"] for r in filtered.values()] == ["older.txt"]
        action_id = filtered["download-0"]["actionIds"][0]
        first.write_text("changed synthetic file since listing", encoding="utf-8")
        try:
            peer.act("manage", action_id)
        except ExtensionError as error:
            assert "changed" in str(error), error
        else:
            raise AssertionError("changed download was accepted")
        assert not peer.calls
        os.utime(first, (now - 30, now - 30))
        peer.open("open", "open-latest-download", **prefs)
        assert peer.calls[-1] == ("host.shell.open", {"target": str(latest)})
        peer.open("copy", "copy-latest-download", **prefs)
        assert peer.calls[-1] == ("host.clipboard.writeFiles", {"paths": [str(latest)]})
        peer.open("paste", "paste-latest-download", **prefs)
        assert [name for name, _ in peer.calls[-2:]] == ["host.clipboard.writeFiles", "host.clipboard.paste"]
        peer.open("reveal", "show-latest-download", **prefs)
        assert peer.calls[-1] == ("host.shell.reveal", {"path": str(latest)})
        assert peer.open("cancel", "delete-latest-download", **prefs)["message"] == "Cancelled"
        assert latest.exists()
        assert peer.open("toggle", "toggle-deletion-behavior", **prefs)["message"] == "Permanent deletion selected"
        peer.confirm = True
        peer.on_confirm = lambda: latest.write_text("changed while confirming", encoding="utf-8")
        try:
            peer.open("changed", "delete-latest-download", **prefs)
        except ExtensionError as error:
            assert "changed" in str(error), error
        else:
            raise AssertionError("changed download was deleted")
        assert latest.exists()
        peer.on_confirm = None
        assert peer.open("delete", "delete-latest-download", **prefs)["message"] == "Deleted download"
        assert not latest.exists() and first.exists()


def main():
    with tempfile.TemporaryDirectory(prefix="smoke-", dir=HERE / "target") as directory:
        root = Path(directory)
        (root / "tmp").mkdir()
        for run in (smoke_pomodoro, smoke_monitor, smoke_downloads):
            run(root)
            print(f"PASS {run.__name__}", flush=True)


if __name__ == "__main__":
    main()
