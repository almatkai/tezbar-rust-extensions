"""Check public MDN search and article APIs through the compiled extension."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4


def main(binary):
    identity = "com.tezbar.native.search-mdn"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    with TemporaryDirectory() as folder, subprocess.Popen(
        [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as process:
        def read():
            return json.loads(process.stdout.readline())

        def write(message):
            process.stdin.write((json.dumps(message) + "\n").encode())
            process.stdin.flush()

        def request(method, params, effect=None):
            request_id = f"h:{uuid4()}"
            write(dict(type="request", id=request_id, method=method, params=params))
            if effect:
                call = read()
                assert call["type"] == "request", call
                assert (call["method"], call["params"]) == effect, call
                write(dict(type="response", id=call["id"], result={"ok": True}))
            reply = read()
            assert reply["id"] == request_id and "error" not in reply, reply
            return reply["result"]

        def call(operation, payload, effect=None):
            return request("session.call", {
                "sessionId": "search", "operation": operation, "payload": payload,
            }, effect)

        def invoke(action_id, values=None, effect=None):
            return call("extension:invoke-action", {"actionId": action_id, "formValues": values or {}}, effect)

        try:
            hello = read()
            assert hello["id"] == identity and hello["protocol"] == 1
            assert request("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "dataDir": folder, "tempDir": folder, "packageDir": folder,
                "grantedCapabilities": ["shell.open", "clipboard.write"],
            })["ready"]
            initial = request("session.open", {
                "sessionId": "search", "commandName": "index",
                "preferences": {"language": "en-US", "defaultAction": "preview"},
            })
            assert initial["root"]["children"][0]["type"] == "List.EmptyView"
            results = call("extension:search-text-changed", {"searchText": "css display"})
            article = next(row for row in results["root"]["children"]
                           if row["props"]["id"].endswith("/Properties/display"))
            read_id, _, copy_id, _ = article["props"]["actionIds"]
            url = "https://developer.mozilla.org" + article["props"]["id"]
            assert invoke(copy_id, effect=("host.clipboard.write", {"text": url}))["mode"] == "unchanged"
            detail = invoke(read_id)
            assert detail["root"]["type"] == "Detail", detail
            text = detail["root"]["props"]["markdown"]
            assert "Browser compatibility" in text and "Chrome" in text
            assert "Syntax" in text
            assert invoke("article-open", effect=("host.shell.open", {"target": url}))["mode"] == "unchanged"
            assert invoke("article-back")["root"]["type"] == "List"
            localized = invoke("language", {"value": "fr"})
            assert localized["root"]["props"]["searchBarAccessory"]["props"]["value"] == "fr"
            assert any(row["type"] == "List.Item" for row in localized["root"]["children"])
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
    print("Passed live MDN search, locale, article, compatibility, and simulated host actions")


if __name__ == "__main__":
    suffix = ".exe" if os.name == "nt" else ""
    main(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else Path(__file__).parent / f"target/debug/tezbar-search-mdn{suffix}")
