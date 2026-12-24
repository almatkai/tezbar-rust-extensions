"""Drive the compiled editor launcher using synthetic application and file choices."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4


def main(binary):
    identity = "com.tezbar.native.open-in-visual-studio-code"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    with TemporaryDirectory() as folder, subprocess.Popen(
        [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as process:
        def receive():
            return json.loads(process.stdout.readline())

        def send(message):
            process.stdin.write((json.dumps(message) + "\n").encode())
            process.stdin.flush()

        def request(method, params, expected=()):
            request_id = f"h:{uuid4()}"
            send(dict(type="request", id=request_id, method=method, params=params))
            for host_method, host_params, result in expected:
                call = receive()
                assert call["type"] == "request", call
                assert (call["method"], call["params"]) == (host_method, host_params), call
                send(dict(type="response", id=call["id"], result=result))
            response = receive()
            assert response["id"] == request_id, response
            return response

        def launch(session, expected, preferences=None):
            return request("session.open", {
                "sessionId": session, "commandName": "index",
                "preferences": preferences or {},
            }, expected)

        try:
            hello = receive()
            assert hello["id"] == identity and hello["protocol"] == 1
            ready = request("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "dataDir": folder, "tempDir": folder, "packageDir": folder,
                "grantedCapabilities": ["apps.list", "selection.read", "shell.openWithApp"],
            })
            assert ready["result"]["ready"], ready
            editor = str(Path(folder) / "VS Code")
            catalog = [
                {"name": "Visual Studio Code - Insiders", "bundleId": "com.microsoft.VSCodeInsiders",
                 "path": str(Path(folder) / "Insiders")},
                {"name": "Visual Studio Code", "bundleId": "com.microsoft.VSCode", "path": editor},
            ]
            file = str(Path(folder) / "Пример.rs")
            directory = str(Path(folder) / "project")
            list_apps = ("host.apps.list", {}, catalog)
            selection_query = {"kind": "files", "includeDirectories": True, "fallbackToCurrentDirectory": True}
            result = launch("selected", (
                list_apps,
                ("host.selection.read", selection_query, [file, directory, file]),
                ("host.shell.openWithApp", {"path": file, "appPath": editor}, {"ok": True}),
                ("host.shell.openWithApp", {"path": directory, "appPath": editor}, False),
            ))
            assert "Opened 1 of 2 items" in result["result"]["message"], result
            missing = launch("missing", (list_apps,), {"VSCodeVariant": "com.vscodium"})
            assert "VSCodium is missing" in missing["error"]["message"], missing
            empty = launch("empty", (list_apps, ("host.selection.read", selection_query, [])))
            assert "Select a file or open a folder" in empty["error"]["message"], empty
            folder_only = launch("folder", (
                list_apps,
                ("host.selection.read", selection_query, [directory]),
                ("host.shell.openWithApp", {"path": directory, "appPath": editor}, {"ok": True}),
            ))
            assert folder_only["result"]["mode"] == "no-view"
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
    print("Open in Visual Studio Code passed selection, current folder and partial failure checks")


if __name__ == "__main__":
    suffix = ".exe" if os.name == "nt" else ""
    main(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else Path(__file__).parent / f"target/debug/tezbar-open-in-visual-studio-code{suffix}")
