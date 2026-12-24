"""Exercise Apple's three commands through an isolated beta.24 fake host."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4


def main(binary):
    identity = "com.tezbar.native.apple-maps-search"
    base = "maps://" if sys.platform == "darwin" else "https://maps.apple.com/"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    with TemporaryDirectory() as folder, subprocess.Popen(
        [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as process:
        def read():
            return json.loads(process.stdout.readline())

        def write(frame):
            process.stdin.write((json.dumps(frame) + "\n").encode())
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
            assert reply["id"] == request_id, reply
            return reply

        def result(method, params, effect=None):
            reply = request(method, params, effect)
            assert "error" not in reply, reply
            return reply["result"]

        def open_command(session, command, preferences=None, arguments=None, effect=None):
            return result("session.open", {
                "sessionId": session, "commandName": command, "preferences": preferences or {},
                "argumentValues": arguments or {},
            }, effect)

        def invoke(action, values, effect=None):
            return result("session.call", {
                "sessionId": "route", "operation": "extension:invoke-action",
                "payload": {"actionId": action, "formValues": values},
            }, effect)

        try:
            hello = read()
            assert hello["id"] == identity and hello["protocol"] == 1
            assert result("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "dataDir": folder, "tempDir": folder, "packageDir": folder,
                "grantedCapabilities": ["shell.open", "clipboard.write"],
            })["ready"]
            assert open_command("home", "directionsHome",
                                preferences={"homeAddress": "1 A & B", "preferredMode": "w"},
                                effect=("host.shell.open", {"target": f"{base}?saddr=&daddr=1%20A%20%26%20B&dirflg=w"}))["mode"] == "no-view"
            assert open_command("search", "searchMaps", arguments={"query": "café + tea"},
                                effect=("host.shell.open", {"target": f"{base}?q=caf%C3%A9%20%2B%20tea"}))["mode"] == "no-view"
            form = open_command("route", "directionsTo", preferences={"homeAddress": "Home"})
            assert form["root"]["children"][1]["props"]["defaultValue"] == "home"
            custom = invoke("change-origin", {"value": "custom"})
            assert custom["root"]["children"][2]["props"]["id"] == "originAddress"
            values = {"destination": "Museum", "origin": "custom", "originAddress": "Home & Main", "transport-type": "c"}
            url = f"{base}?saddr=Home%20%26%20Main&daddr=Museum&dirflg=c"
            assert invoke("copy-directions", values, ("host.clipboard.write", {"text": url}))["mode"] == "unchanged"
            assert invoke("open-directions", values, ("host.shell.open", {"target": url}))["mode"] == "unchanged"
            missing = request("session.open", {"sessionId": "missing", "commandName": "directionsHome"})
            assert "Set a home address" in missing["error"]["message"]
            result("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
    print("All three Apple Maps Search commands passed")


if __name__ == "__main__":
    suffix = ".exe" if os.name == "nt" else ""
    main(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else Path(__file__).parent / f"target/debug/tezbar-apple-maps-search{suffix}")
