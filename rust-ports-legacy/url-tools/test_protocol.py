"""Exercise both URL Tools commands without touching the OS clipboard."""

import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from uuid import uuid4


def main(binary):
    identity = "com.tezbar.native.url-tools"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    with TemporaryDirectory() as folder, subprocess.Popen(
        [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as process:
        def receive():
            return json.loads(process.stdout.readline())

        def send(frame):
            process.stdin.write((json.dumps(frame) + "\n").encode())
            process.stdin.flush()

        def request(method, params, effects=()):
            request_id = f"h:{uuid4()}"
            send(dict(type="request", id=request_id, method=method, params=params))
            for host_method, host_params, effect_result in effects:
                call = receive()
                assert call["type"] == "request", call
                assert (call["method"], call["params"]) == (host_method, host_params), call
                send(dict(type="response", id=call["id"], result=effect_result))
            response = receive()
            assert response["id"] == request_id, response
            return response

        def launch(session, command, clipboard, expected=None, acknowledgement=True):
            effects = [("host.clipboard.read", {"format": "text"}, clipboard)]
            if expected is not None:
                effects.append(("host.clipboard.write", {"text": expected}, acknowledgement))
            return request("session.open", {"sessionId": session, "commandName": command}, effects)

        try:
            hello = receive()
            assert hello["id"] == identity and hello["protocol"] == 1
            ready = request("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "dataDir": folder, "tempDir": folder, "packageDir": folder,
                "grantedCapabilities": ["clipboard.read", "clipboard.write"],
            })
            assert ready["result"]["ready"], ready
            text = "🦀 café + /?"
            encoded = "%F0%9F%A6%80%20caf%C3%A9%20%2B%20%2F%3F"
            assert launch("encode", "encode", text, encoded)["result"]["mode"] == "no-view"
            assert launch("decode", "decode", encoded, text)["result"]["mode"] == "no-view"
            assert "invalid percent" in launch("malformed", "decode", "abc%ZZ")["error"]["message"]
            assert "valid UTF-8" in launch("bad-utf8", "decode", "%FF")["error"]["message"]
            assert "no text" in launch("empty", "encode", "")["error"]["message"]
            refused = launch("refused", "encode", text, encoded, False)
            assert "could not write" in refused["error"]["message"]
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
    print("URL Tools passed encode, decode, invalid input and clipboard failure checks")


if __name__ == "__main__":
    suffix = ".exe" if os.name == "nt" else ""
    main(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else Path(__file__).parent / f"target/debug/tezbar-url-tools{suffix}")
