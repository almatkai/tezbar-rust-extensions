"""Drive the three fixture-feature binaries through protocol-v1 JSONL."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
CALLS = []
TEST_TOKEN = "synthetic-fixture-token"


def entity(entity_id, label, state="on", **attributes):
    return {"entity_id": entity_id, "state": state,
            "attributes": {"friendly_name": label, **attributes}}


ENTITIES = {
    row["entity_id"]: row for row in [
        entity("light.desk", "Desk Light"),
        entity("switch.lamp", "Desk Switch"),
        entity("sensor.power", "Battery", "42", device_class="battery", unit_of_measurement="%"),
        entity("sensor.temperature", "Temperature", "20", unit_of_measurement="C"),
        entity("binary_sensor.window", "Office Window", "off", device_class="window"),
        entity("climate.living", "Living Room AC", "cool", hvac_modes=["off", "cool"]),
        entity("weather.home", "House Weather", "clear"),
        entity("update.integration", "Integration Update"),
    ]
}


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def serve(self):
        target = urlsplit(self.path)
        params = parse_qs(target.query)
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length)) if length else None
        authorization = self.headers.get("Authorization")
        CALLS.append((self.command, target.path, params, body, authorization))

        if target.path.startswith("/home/"):
            if authorization != "Bearer " + TEST_TOKEN:
                return self.reply(401, {})
            return self.home(target.path.removeprefix("/home"), body)
        if target.path.startswith("/ollama/"):
            if authorization != "Bearer " + TEST_TOKEN:
                return self.reply(401, {})
            return self.ollama(target.path.removeprefix("/ollama"), body)
        if self.command == "GET" and target.path == "/v0.1/servers" and not authorization:
            if params.get("search") == ["redirect"]:
                return self.reply(302, {}, {"Location": "/unexpected"})
            if params.get("search") == ["empty"]:
                return self.reply(200, {"servers": [], "metadata": {}})
            page_two = params.get("cursor") == ["a+/=?"]
            server = {"name": "com.fixture/second" if page_two else "com.fixture/example",
                      "title": "Second Server" if page_two else "Fixture Server",
                      "description": "A catalog entry <img src=x>",
                      "version": "1.2.3", "websiteUrl": "javascript:invalid",
                      "repository": {"url": "https://example.invalid/docs"},
                      "packages": [{"registryType": "npm", "identifier": "fixture-package"}],
                      "remotes": [{"type": "streamable-http", "url": "https://example.invalid/run"}]}
            return self.reply(200, {"servers": [{"server": server}],
                                    "metadata": {} if page_two else {"nextCursor": "a+/=?"}})
        self.reply(404, {})

    do_GET = do_POST = do_DELETE = serve

    def reply(self, status, value, headers=None):
        raw = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        for name, value in (headers or {}).items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(raw)

    def home(self, path, body):
        if self.command == "GET":
            values = {
                "/api/config": {"version": "fixture", "location_name": "Mock Home"},
                "/api/states": list(ENTITIES.values()),
                "/api/services": [{"domain": "light", "services": {"toggle": {"description": "Toggle a light"}}}],
                "/api/calendars": [{"name": "Mock Calendar", "entity_id": "calendar.mock"}],
                "/api/calendars/calendar.mock": [{"summary": "Mock Event", "start": {"date": "2026-12-06"},
                                                  "description": "JSONL calendar test"}],
            }
            if path.startswith("/api/states/"):
                value = ENTITIES.get(path.rsplit("/", 1)[-1])
            else:
                value = values.get(path)
            return self.reply(200 if value is not None else 404, value)
        if path == "/api/conversation/process":
            return self.reply(200, {"conversation_id": "mock-conversation",
                                   "response": {"speech": {"plain": {"speech": "Fixture reply"}}}})
        if path == "/api/services/light/toggle" and body == {"entity_id": "light.desk"}:
            return self.reply(200, [])
        self.reply(404, {})

    def ollama(self, path, body):
        if self.command == "GET":
            model = {"name": "mock:latest", "model": "mock:latest", "size": 1_500_000_000}
            values = {"/api/version": {"version": "fixture"}, "/api/tags": {"models": [model]},
                      "/api/ps": {"models": [model]}}
            return self.reply(200 if path in values else 404, values.get(path))
        if path == "/api/chat" and body["model"] == "mock:latest":
            return self.reply(200, {"message": {"role": "assistant", "content": "Fixture response"}, "done": True})
        if path == "/api/show":
            return self.reply(200, {"details": {"family": "fixture"}, "capabilities": ["vision"]})
        if path == "/api/pull":
            return self.reply(200, {"status": "success"})
        if path == "/api/generate" and body.get("keep_alive") == 0:
            return self.reply(200, {"done": True})
        if self.command == "DELETE" and path == "/api/delete":
            return self.reply(200, {})
        self.reply(404, {})


class Process:
    def __init__(self, binary, slug, directory, origin):
        self.manifest = json.loads((ROOT / slug / "extension.json").read_text())
        self.env = {**os.environ, "TEZBAR_MCP_REGISTRY_FIXTURE": origin}
        self.folder = directory
        self.slug = slug
        self.binary = binary
        self.frames = queue.Queue()
        self.effects = []
        self.approve = False

    def __enter__(self):
        manifest = self.manifest
        marker = subprocess.check_output([self.binary, "--fixture-network"], env=self.env, timeout=5)
        assert marker.strip() == b"loopback-only", "Use binaries built with --features fixture-network"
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
            assert TEST_TOKEN not in json.dumps(arguments), arguments
            if name == "host.dialog.confirm":
                assert arguments["defaultId"] == 0
                result = {"response": 1 if self.approve else 0}
            elif (name, arguments) == ("host.clipboard.read", {"format": "image"}):
                result = {"mimeType": "image/png",
                          "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+kc6kAAAAASUVORK5CYII="}
            elif name == "host.selection.read":
                result = {"text": "Selected synthetic text"}
            elif (name, arguments) == ("host.clipboard.read", {"format": "text"}):
                result = {"text": "Clipboard synthetic text"}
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
        assert "error" not in reply and TEST_TOKEN not in json.dumps(reply), reply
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


def recent(path):
    return [call for call in CALLS if call[1].endswith(path)][-1]


def test_registry(process):
    command = "search-servers"
    view = process.launch(command)
    assert shown(view, "Fixture Server"), view
    view = process.search(command, "x + & /")
    assert recent("/v0.1/servers")[2] == {"limit": ["40"], "version": ["latest"], "search": ["x + & /"]}
    details = process.action(command, view, "Show Server Details")
    assert r"fixture\-package" in details["root"]["props"]["markdown"] and shown(details, "&lt;img") and not shown(details, "example.invalid/run")
    assert not shown(details, "Open Project Website")
    process.action(command, details, "Copy Server Name")
    assert process.effects[-1] == ("host.clipboard.write", {"text": "com.fixture/example"})
    process.action(command, details, "Open Source Repository")
    assert process.effects[-1] == ("host.shell.open", {"target": "https://example.invalid/docs"})
    first = process.action(command, details, "Back")
    process.action(command, details, "Copy Server Name", expected_error="no longer available")
    second = process.action(command, first, "Next Page")
    assert shown(second, "Second Server") and recent("/v0.1/servers")[2]["cursor"] == ["a+/=?"]
    assert shown(process.search(command, "empty"), "No matching servers")
    process.search(command, "redirect", expected_error="HTTP 302")
    assert not any(path == "/unexpected" for _, path, *_ in CALLS)


def test_ollama(process, origin):
    prefs = {"ollamaEndpoint": origin + "/ollama", "ollamaApiKey": TEST_TOKEN}
    config = process.launch("ollama-configure", prefs)
    saved = process.action("ollama-configure", config, "Verify and Save", {"endpoint": prefs["ollamaEndpoint"]})
    assert shown(saved, "Connected to Ollama fixture")
    all_commands = process.manifest["commands"]
    views = {}
    for entry in all_commands:
        cmd = entry["name"]
        if cmd == "ollama-configure":
            continue
        views[cmd] = process.launch(cmd, prefs, {"command": "casual", "target": "French"})
        assert views[cmd]["mode"] == "view", (cmd, views[cmd])
    chat = views["ollama-chat"]
    chat = process.action("ollama-chat", chat, "Use Selected Text")
    assert shown(chat, "Selected synthetic text")
    detail = process.action("ollama-chat", chat, "Send to Ollama", {"prompt": "first"})
    assert shown(detail, "Fixture response")
    process.action("ollama-chat", detail, "Copy Response")
    chat = process.action("ollama-chat", detail, "Continue Chat")
    process.action("ollama-chat", chat, "Send to Ollama", {"prompt": "second"})
    assert [item["content"] for item in recent("/ollama/api/chat")[3]["messages"]] == ["first", "Fixture response", "second"]
    process.action("ollama-casual", views["ollama-casual"], "Send to Ollama", {"prompt": "something formal"})
    assert "casual tone" in recent("/ollama/api/chat")[3]["messages"][0]["content"]
    process.action("ollama-translate", views["ollama-translate"], "Send to Ollama",
                   {"prompt": "translator input", "source": "German", "target": "French"})
    assert "from German into French" in recent("/ollama/api/chat")[3]["messages"][0]["content"]
    process.action("ollama-image-to-text", views["ollama-image-to-text"], "Analyze Clipboard Image")
    assert recent("/ollama/api/chat")[3]["messages"][-1]["images"][0].startswith("iVBOR")
    process.action("ollama-custom-create", views["ollama-custom-create"], "Save Template",
                   {"name": "Test", "prompt": "Explain {selection}", "model": "mock:latest"})
    process.close("ollama-custom-command")
    custom = process.launch("ollama-custom-command", prefs)
    custom = process.action("ollama-custom-command", custom, "Use Template: Test")
    process.action("ollama-custom-command", custom, "Send to Ollama", {"prompt": "this text"})
    assert recent("/ollama/api/chat")[3]["messages"][-1]["content"] == "Explain this text"
    models = views["ollama-models"]
    assert shown(models, "mock:latest")
    info = process.action("ollama-models", models, "Show Model Details")
    assert shown(info, "vision")
    models = process.action("ollama-models", info, "Back")
    count = len(CALLS)
    process.action("ollama-models", models, "Delete Model")
    assert len(CALLS) == count
    process.approve = True
    models = process.action("ollama-models", models, "Delete Model")
    assert recent("/ollama/api/delete")[0] == "DELETE"
    pull = process.action("ollama-models", models, "Download Model")
    process.action("ollama-models", pull, "Download Model", {"model": "mock:latest"})
    assert recent("/ollama/api/pull")[3] == {"model": "mock:latest", "stream": False}
    process.action("ollama-ps", views["ollama-ps"], "Unload Model")
    assert recent("/ollama/api/generate")[3]["keep_alive"] == 0
    process.action("ollama-mcp-server", views["ollama-mcp-server"], "Open MCP Registry Documentation")
    assert process.effects[-1][0] == "host.shell.open"
    assert all(call[1].startswith("/ollama/") for call in CALLS)


def test_home(process, origin):
    prefs = {"instance": origin + "/home", "token": TEST_TOKEN,
             "includedEntities": "light.*,switch.*", "excludedEntities": "switch.*"}
    views = {}
    for entry in process.manifest["commands"]:
        cmd, mode = entry["name"], entry["mode"]
        options = {**prefs, "entity": "weather.home"} if cmd == "weathermenu" else dict(prefs)
        if cmd.startswith("entitymenu"):
            options["entity"] = "light.desk"
        if cmd not in {"customentities","entitiesmenu","lightsmenu"}:
            options.pop("includedEntities", None)
            options.pop("excludedEntities", None)
        views[cmd] = process.launch(cmd, options)
        assert views[cmd]["mode"] == ("view" if mode == "view" else "no-view"), (cmd, views[cmd])
    assert shown(views["customentities"], "Desk Light") and not shown(views["customentities"], "Desk Switch")
    assert shown(views["windows"], "Office Window") and shown(views["batteries"], "42 %")
    assert shown(views["connection"], "Mock Home")
    assert any(method == "host.window.launchCommand" and arg["commandName"] == "services" for method, arg in process.effects)
    lights = views["lights"]
    attributes = process.action("lights", lights, "Show Attributes")
    assert shown(attributes, "friendly")
    calls = len(CALLS)
    process.action("lights", attributes, "Toggle")
    assert len(CALLS) == calls
    process.approve = True
    process.action("lights", attributes, "Toggle")
    assert recent("/home/api/services/light/toggle")[3] == {"entity_id": "light.desk"}
    service = process.action("services", views["services"], "Enter Service Data")
    invalid = process.action("services", service, "Call Service", {"data": "[]"})
    assert shown(invalid, "JSON object") and invalid["effects"][0]["kind"] == "toast"
    success = process.action("services", service, "Call Service", {"data": "{\"entity_id\":\"light.desk\"}"})
    assert "Called" in json.dumps(success)
    event = process.action("calendar", views["calendar"], "Show Upcoming Events")
    assert shown(event, "Mock Event") and set(recent("/home/api/calendars/calendar.mock")[2]) == {"start", "end"}
    assist = process.action("assist", views["assist"], "Send to Assist", {"prompt": "Mock conversation"})
    assist = process.action("assist", assist, "Continue Conversation")
    process.action("assist", assist, "Send to Assist", {"prompt": "Next message"})
    assert recent("/home/api/conversation/process")[3]["conversation_id"] == "mock-conversation"
    edit = process.action("entity-settings", views["entity-settings"], "Edit Entity")
    updated = process.action("entity-settings", edit, "Save Entity Settings", {"alias": "Mock Alias", "hidden": True})
    assert shown(updated, "Mock Alias") and shown(updated, "Hidden"), updated
    tray = next(payload for method, payload in process.effects if method == "host.tray.set"
                and payload["resourceId"] == "lightsmenu")
    assert "Desk Light" in tray["items"][0]["title"]
    process.request("background.event", resourceId="lightsmenu", actionId=tray["items"][0]["id"])
    assert process.effects[-1] == ("host.window.launchCommand",
                                  {"commandName": "attributes", "launchContext": {"entityId": "light.desk"}})
    process.request("background.event", resourceId="lightsmenu", actionId="hide")
    assert [method for method, _ in process.effects[-2:]] == ["host.tray.remove", "host.background.release"]
    process.close("runService")
    process.launch("runService", prefs, context={"domain": "light", "service": "toggle", "data": {"entity_id": "light.desk"}})
    assert recent("/home/api/services/light/toggle")[0] == "POST"
    assert all(call[1].startswith("/home/") for call in CALLS)


def main():
    binaries = Path(sys.argv[1]).resolve()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
    serving = Thread(target=server.serve_forever, daemon=True)
    serving.start()
    origin = f"http://127.0.0.1:{server.server_port}"
    tests = {"model-context-protocol-registry": test_registry,
             "raycast-ollama": lambda process: test_ollama(process, origin),
             "homeassistant": lambda process: test_home(process, origin)}
    try:
        for slug, test in tests.items():
            CALLS.clear()
            suffix = ".exe" if sys.platform == "win32" else ""
            with TemporaryDirectory() as folder, Process(binaries / (slug + suffix), slug, folder, origin) as process:
                test(process)
                for path in Path(folder).rglob("*"):
                    if path.is_file():
                        assert TEST_TOKEN.encode() not in path.read_bytes(), path
                print(f"{slug}: {len(process.manifest['commands'])} command IDs verified, "
                      f"{len(CALLS)} loopback HTTP requests and {len(process.effects)} mock host requests")
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()


