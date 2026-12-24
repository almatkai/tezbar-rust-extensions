"""Drive process binaries with synthetic host responses and isolated storage."""

from pathlib import Path
import json
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[1]
MAC = sys.platform == "darwin"


class Runner:
    def __init__(self, binary_dir, slug, data):
        self.manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf8"))
        binary = binary_dir / (slug if MAC else slug + ".exe")
        self.process = subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        hello = self.read()
        assert hello["type"] == "hello" and hello["protocol"] == 1
        assert hello["id"] == self.manifest["id"] and hello["version"] == self.manifest["version"]
        platform = "aarch64-apple-darwin" if MAC else "x86_64-pc-windows-msvc"
        ready = self.request("initialize", {
            "protocol": 1, "extensionId": hello["id"], "platform": platform,
            "dataDir": str(data), "tempDir": str(data), "packageDir": str(data),
            "grantedCapabilities": self.manifest["capabilities"],
        })
        assert ready["result"]["ready"], ready

    def send(self, message):
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()

    def read(self):
        return json.loads(self.process.stdout.readline())

    def request(self, method, params, effects=()):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        for expected, arguments, result in effects:
            call = self.read()
            assert call["type"] == "request" and (call["method"], call["params"]) == (expected, arguments), call
            self.send(dict(type="response", id=call["id"], result=result))
        reply = self.read()
        assert reply["id"] == request_id, reply
        return reply

    def open(self, command, effects=(), **params):
        return self.request("session.open", dict(sessionId="fixture", commandName=command, **params), effects)

    def action(self, reply, title, values=None):
        action = next(item for item in reply["result"]["actions"] if item["title"] == title)
        payload = {"actionId": action["id"]}
        if values is not None:
            assert action["kind"] == "submit-form", action
            payload["formValues"] = values
        return self.request("session.call", {
            "sessionId": "fixture", "operation": "extension:invoke-action", "payload": payload,
        })

    def close(self):
        try:
            self.request("shutdown", {})
            assert self.process.wait(timeout=10) == 0
        finally:
            if self.process.poll() is None:
                self.process.kill()


def mac_finder(runner, data):
    path = data / "fixture's path $HOME & another"
    path.mkdir()
    app = data / "Fixture Ghostty.app"
    effects = [
        ("host.clipboard.read", {"format": "text"}, str(path)),
        ("host.apps.list", {}, [{"bundleId": "com.mitchellh.ghostty", "name": "Ghostty", "path": str(app)}]),
        ("host.shell.openWithApp", {"path": str(path), "appPath": str(app)}, {"ok": True}),
    ]
    reply = runner.open("index", effects, argumentValues={"from": "Clipboard", "to": "Ghostty"})
    assert reply["result"]["mode"] == "no-view", reply


def mac_ghostty(runner):
    reply = runner.open("open-ghostty-launch-configuration")
    created = runner.action(reply, "Create Launch Configuration")
    assert created["result"]["root"]["type"] == "Form", created
    yaml = "name: Fixture Layout\nwindows:\n  - tabs:\n    - layout: {}\n"
    saved = runner.action(created, "Save", {"value": yaml})
    assert saved["result"]["root"]["children"][0]["props"]["title"] == "Fixture Layout", saved
    preview = runner.action(saved, "Preview YAML")
    assert yaml in preview["result"]["root"]["props"]["markdown"], preview
    returned = runner.action(preview, "Back")
    confirm = runner.action(returned, "Remove Configuration")
    rejected = runner.action(confirm, "Save", {"value": "cancel"})
    assert "Type REMOVE" in rejected["error"]["message"], rejected
    removed = runner.action(confirm, "Save", {"value": "REMOVE"})
    assert removed["result"]["root"]["children"][0]["props"]["title"] == "No Launch Configurations"


def main():
    binary_dir = Path(sys.argv[1]).resolve()
    cases = {
        "terminal": (2, "new-termninal-window"),
        "iterm": (11, "search-projects"),
        "ghostty": (7, "open-ghostty-launch-configuration"),
        "terminalfinder": (25, "index"),
    }
    for slug, (count, command) in cases.items():
        with TemporaryDirectory() as folder:
            data = Path(folder)
            runner = Runner(binary_dir, slug, data)
            try:
                assert runner.manifest["platforms"] == ["macOS"]
                assert len(runner.manifest["commands"]) == count
                assert all(definition["platforms"] == ["macOS"] for definition in runner.manifest["commands"])
                if not MAC:
                    for definition in runner.manifest["commands"]:
                        reply = runner.open(definition["name"])
                        assert "requires macOS" in reply["error"]["message"], reply
                elif slug == "terminalfinder":
                    mac_finder(runner, data)
                elif slug == "ghostty":
                    mac_ghostty(runner)
                elif slug == "iterm":
                    (data / "Fixture Project").mkdir()
                    reply = runner.open(command, preferences={"projectsDirectory": folder})
                    assert reply["result"]["root"]["children"][0]["props"]["title"] == "Fixture Project", reply
                else:
                    reply = runner.open("fixture-unknown-command")
                    assert "Unknown command" in reply["error"]["message"], reply
            finally:
                runner.close()
    print("Four process identities and 45 macOS command declarations verified")


if __name__ == "__main__":
    main()

