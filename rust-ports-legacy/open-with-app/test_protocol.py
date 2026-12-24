"""Exercise the chooser with synthetic files and applications."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4


def app(binary):
    identity = "com.tezbar.native.open-with-app"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    with TemporaryDirectory() as folder, subprocess.Popen(
        [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as process:
        def receive():
            return json.loads(process.stdout.readline())

        def send(message):
            process.stdin.write((json.dumps(message) + "\n").encode())
            process.stdin.flush()

        def request(method, params, effects=()):
            request_id = f"h:{uuid4()}"
            send(dict(type="request", id=request_id, method=method, params=params))
            for host_method, host_params, result in effects:
                call = receive()
                assert call["type"] == "request", call
                assert (call["method"], call["params"]) == (host_method, host_params), call
                send(dict(type="response", id=call["id"], result=result))
            response = receive()
            assert response["id"] == request_id, response
            return response

        def invoke(action_id, effects=()):
            return request("session.call", {
                "sessionId": "picker", "operation": "extension:invoke-action",
                "payload": {"actionId": action_id},
            }, effects)

        def items(reply):
            sections = reply["result"]["root"]["children"]
            return [item for section in sections for item in section.get("children", [])]

        try:
            hello = receive()
            assert hello["id"] == identity and hello["protocol"] == 1
            ready = request("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "packageDir": folder, "dataDir": folder, "tempDir": folder,
                "grantedCapabilities": ["selection.read", "apps.list", "shell.openWithApp"],
            })
            assert ready["result"]["ready"]
            first = str(Path(folder) / "A.txt")
            second = str(Path(folder) / "B.txt")
            editor = str(Path(folder) / "Editor App")
            viewer = str(Path(folder) / "Viewer App")
            params = {"kind": "files", "includeDirectories": True}
            selection = ("host.selection.read", params, [first, second, first])
            catalog = ("host.apps.list", {}, [{"name": "Viewer", "path": viewer}, {"name": "Editor", "path": editor}])
            initial = request("session.open", {"sessionId": "picker", "commandName": "index"}, (selection, catalog))
            assert [row["props"]["title"] for row in items(initial)] == ["Editor", "Viewer"]
            old_id = items(initial)[0]["props"]["actionIds"][0]
            filtered = request("session.call", {
                "sessionId": "picker", "operation": "extension:search-text-changed",
                "payload": {"searchText": "view"},
            })
            assert [row["props"]["title"] for row in items(filtered)] == ["Viewer"]
            assert "no longer available" in invoke(old_id)["error"]["message"]
            action = items(filtered)[0]["props"]["actionIds"][0]
            opened = invoke(action, (
                ("host.shell.openWithApp", {"path": first, "appPath": viewer}, {"ok": True}),
                ("host.shell.openWithApp", {"path": second, "appPath": viewer}, False),
            ))
            children = opened["result"]["root"]["children"]
            assert children[0]["props"]["title"] == "Opened 1 of 2 selected items"
            recent = invoke("refresh", (selection, catalog))
            assert recent["result"]["root"]["children"][0]["props"]["title"] == "Recent for this file type"
            empty = invoke("refresh", (("host.selection.read", params, []),))
            assert empty["result"]["root"]["children"][0]["type"] == "List.EmptyView"
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
    print("Open With App passed selection, search, stale actions, partial success and recent-app checks")


if __name__ == "__main__":
    suffix = ".exe" if os.name == "nt" else ""
    app(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else Path(__file__).parent / f"target/debug/tezbar-open-with-app{suffix}")
