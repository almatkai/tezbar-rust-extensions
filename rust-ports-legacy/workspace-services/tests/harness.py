import json
import os
from pathlib import Path
import queue
import subprocess
import sys
from threading import Thread
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
TOKEN = "synthetic-credential"


class Process:
    def __init__(self, binary, slug, directory, origin):
        self.manifest = json.loads((ROOT / slug / "extension.json").read_text())
        self.env = {**os.environ, "TEZBAR_WORKSPACE_FIXTURE": origin or "https://invalid.example"}
        self.fixture = origin is not None
        self.folder = directory
        self.slug = slug
        self.binary = binary
        self.frames = queue.Queue()
        self.effects = []
        self.approve = False

    def __enter__(self):
        manifest = self.manifest
        marker = subprocess.check_output([self.binary, "--network-mode"], env=self.env, timeout=5)
        assert marker.strip() == (b"fixture-loopback-only" if self.fixture else b"production"), marker
        self.process = subprocess.Popen([self.binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        env=self.env)
        def read_frames():
            for line in self.process.stdout:
                self.frames.put(json.loads(line))
            self.frames.put(None)
        self.reader = Thread(target=read_frames, daemon=True)
        self.reader.start()
        hello = self.read()
        assert hello["id"] == manifest["id"] and hello["protocol"] == 1, hello
        info = json.loads(subprocess.check_output([self.binary, "--protocol-info"], env=self.env, text=True))
        assert info["commands"] == [command["name"] for command in manifest["commands"]], info
        assert self.request("initialize", protocol=1, extensionId=manifest["id"],
                            platform="x86_64-pc-windows-msvc" if sys.platform == "win32" else "aarch64-apple-darwin",
                            dataDir=self.folder, tempDir=self.folder, packageDir=self.folder,
                            grantedCapabilities=manifest["capabilities"])["ready"]
        return self

    def __exit__(self, *exc):
        try:
            self.process.stdin.close()
            self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
        self.process.stdout.close()
        self.reader.join(timeout=5)

    def read(self):
        value = self.frames.get(timeout=25)
        assert value is not None, f"{self.slug} closed its stdout"
        return value

    def send(self, frame):
        self.process.stdin.write((json.dumps(frame) + "\n").encode())
        self.process.stdin.flush()

    def request(self, method, expected_error=None, **params):
        key = f"h:{uuid4()}"
        self.send(dict(type="request", id=key, method=method, params=params))
        while True:
            reply = self.read()
            if reply["type"] != "request":
                break
            name, arguments = reply["method"], reply["params"]
            self.effects.append((name, arguments))
            assert TOKEN not in json.dumps(arguments), name
            if name == "host.dialog.confirm":
                assert arguments["defaultId"] == 0
                result = {"response": 1 if self.approve else 0}
            elif name == "host.background.retain":
                assert arguments["durable"] is False and "data" not in arguments
                result = {"retained": True}
            else:
                assert name in {"host.shell.open", "host.clipboard.write", "host.clipboard.pasteText",
                                "host.window.launchCommand", "host.tray.set", "host.tray.remove",
                                "host.background.release"}, reply
                result = True
            self.send(dict(type="response", id=reply["id"], result=result))
        assert reply["type"] == "response" and reply["id"] == key, reply
        if expected_error:
            assert expected_error in reply["error"]["message"], reply
            return None
        assert "error" not in reply and TOKEN not in json.dumps(reply), reply
        return reply["result"]

    def launch(self, command, prefs=None, args=None, context=None, expected_error=None):
        return self.request("session.open", expected_error, sessionId=command, commandName=command,
                            preferences=prefs or {}, argumentValues=args or {}, launchContext=context)

    def action(self, command, view, title, form=None, expected_error=None):
        action_id = next(action["id"] for action in view["actions"] if action["title"] == title)
        return self.request("session.call", expected_error, sessionId=command,
                            operation="extension:invoke-action", payload={"actionId": action_id, "formValues": form or {}})

    def search(self, command, text, expected_error=None):
        return self.request("session.call", expected_error, sessionId=command,
                            operation="extension:search-text-changed", payload={"searchText": text})

    def close(self, command):
        return self.request("session.dispose", sessionId=command)


def shown(view, name):
    return name in json.dumps(view, ensure_ascii=False)





