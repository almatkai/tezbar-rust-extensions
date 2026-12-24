"""Drive the Windows or macOS executable through the beta.24 JSONL contract."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4


COMMANDS = {
    "word-synonym-search": "ml", "word-antonym-search": "rel_ant", "word-rhyme-search": "rel_rhy",
    "word-spell": "sp", "word-adjective-search": "rel_jjb", "word-missing-letters-search": "sp",
    "word-sound-like-search": "sl", "word-suggest": "s",
}


class Provider(BaseHTTPRequestHandler):
    calls = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        path = urlsplit(self.path)
        self.calls.append((path.path, parse_qs(path.query)))
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps([{"word": "fixture", "tags": ["n"], "defs": ["n\tA fixed test result."]}]).encode())


def run(binary, folder, origin=None, live=False):
    identity = "com.tezbar.native.word-search"
    environment = dict(os.environ)
    environment.pop("TEZBAR_DATAMUSE_FIXTURE", None)
    if origin:
        environment["TEZBAR_DATAMUSE_FIXTURE"] = origin
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    info = json.loads(subprocess.check_output([binary, "--protocol-info"], env=environment))
    assert info["commands"] == list(COMMANDS), info
    with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=environment) as process:
        def read():
            return json.loads(process.stdout.readline())

        def send(frame):
            process.stdin.write((json.dumps(frame) + "\n").encode())
            process.stdin.flush()

        def request(method, params, effect=None, error=None):
            request_id = f"h:{uuid4()}"
            send(dict(type="request", id=request_id, method=method, params=params))
            if effect:
                name, arguments, result = effect
                frame = read()
                assert (frame["type"], frame["method"], frame["params"]) == ("request", name, arguments), frame
                send(dict(type="response", id=frame["id"], result=result))
            reply = read()
            assert reply["id"] == request_id, reply
            if error:
                assert error in reply["error"]["message"], reply
                return
            assert "error" not in reply, reply
            return reply["result"]

        def launch(command, session, preferences=None, effect=None):
            return request("session.open", {"sessionId": session, "commandName": command,
                "preferences": preferences or {}}, effect)

        def search(session, query):
            return request("session.call", {"sessionId": session, "operation": "extension:search-text-changed",
                "payload": {"searchText": query}})

        def action(session, item, values=None, effect=None, error=None):
            return request("session.call", {"sessionId": session, "operation": "extension:invoke-action",
                "payload": {"actionId": item, "formValues": values or {}}}, effect, error)

        def items(view, section):
            result = next((child["children"] for child in view["root"]["children"] if child["props"]["title"] == section), [])
            return [item["props"] for item in result]

        def item_action(view, row, action_title):
            return next(item["id"] for item in view["actions"] if item["title"] == action_title and item["id"] in row["actionIds"])

        try:
            hello = read()
            assert hello["id"] == identity and hello["protocol"] == 1
            assert request("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "dataDir": folder, "tempDir": folder, "packageDir": folder,
                "grantedCapabilities": ["selection.read", "clipboard.write", "clipboard.pasteText"],
            })["ready"]
            if origin:
                for command in COMMANDS:
                    assert "List" == launch(command, command)["root"]["type"]
                    result = search(command,"Sp??e")
                    assert items(result,"Results")[0]["title"] == "fixture", result
                options = {"useSelectionHere": "true", "defaultAction": "copy", "maxResults": "1020", "capitalizeResults": True}
                selection = ("host.selection.read", {"kind": "text"}, {"text": "  Tree  "})
                result = launch("word-rhyme-search", "selected", options, selection)
                row = items(result,"Results")[0]
                assert row["title"] == "Fixture" and row["subtitle"] == "A fixed test result."
                copy = item_action(result, row, "Copy Word to Clipboard")
                assert copy == row["actionIds"][0]
                copied = action("selected", copy, effect=("host.clipboard.write", {"text": "Fixture"}, True))
                action("selected", copy, error="no longer available")
                detail = item_action(copied, items(copied,"Results")[0], "Show Definitions")
                viewed = action("selected", detail)
                assert "A fixed test result." in items(viewed,"Results")[0]["detail"]["props"]["markdown"]
                history = launch("word-spell", "history")
                existing = items(history,"History")[0]
                paste = item_action(history, existing, "Paste Word in Active App")
                action("history", paste, effect=("host.clipboard.pasteText", {"text": "Fixture"}, {"ok": True}))
                remove = item_action(history, existing, "Remove from History")
                assert not items(action("history", remove), "History")
                suggestions = search("word-suggest", "mar")
                dropdown = suggestions["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
                assert items(action("word-suggest",dropdown,{"value":"es"}), "Results")
            else:
                for command in COMMANDS:
                    assert "List" == launch(command, command)["root"]["type"]
                if live:
                    result = search("word-rhyme-search", "tree")
                    assert any(row["title"] == "free" for row in items(result,"Results")), result
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    with TemporaryDirectory() as folder:
        if "--production" in sys.argv or "--live" in sys.argv:
            run(binary, folder, live="--live" in sys.argv)
        else:
            with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
                worker = Thread(target=server.serve_forever, daemon=True)
                worker.start()
                try:
                    run(binary, folder, f"http://127.0.0.1:{server.server_port}/")
                finally:
                    server.shutdown()
                    worker.join(timeout=5)
            expected = [("/sug" if field == "s" else "/words", {field: ["Sp??e"], "max": ["50"],
                **({} if field == "s" else {"md": ["dp"]})}) for field in COMMANDS.values()]
            expected.extend([("/words", {"rel_rhy": ["Tree"], "max": ["1000"], "md": ["dp"]}),
                ("/sug", {"s": ["mar"], "max": ["50"]}), ("/sug", {"s": ["mar"], "max": ["50"], "v": ["es"]})])
            assert Provider.calls == expected, Provider.calls
    print("Word Search JSONL checks passed")
