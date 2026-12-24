"""Exercise both shortening providers over a loopback server."""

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

TARGET = "https://example.test/articles/a?x=1&y=2#section"


class Provider(BaseHTTPRequestHandler):
    seen = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        path = urlsplit(self.path)
        query = parse_qs(path.query)
        self.seen.append((path.path, query))
        short = {
            "/api-create.php": b"https://tinyurl.com/fixture",
            "/create.php": b"https://v.gd/fixture",
        }.get(path.path)
        self.send_response(200 if short else 404)
        self.end_headers()
        if short:
            self.wfile.write(short)


def smoke(binary, folder, origin=None):
    identity = "com.tezbar.native.url-shortener"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    environment = dict(os.environ)
    environment.pop("TEZBAR_URL_SHORTENER_FIXTURE", None)
    if origin:
        environment["TEZBAR_URL_SHORTENER_FIXTURE"] = origin
    with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=environment) as process:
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

        def launch(session, command, prefs=None, args=None, effects=()):
            return request("session.open", {
                "sessionId": session, "commandName": command,
                "preferences": prefs or {}, "argumentValues": args or {},
            }, effects)

        try:
            hello = receive()
            assert hello["id"] == identity and hello["protocol"] == 1
            ready = request("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "packageDir": folder, "dataDir": folder, "tempDir": folder,
                "grantedCapabilities": ["selection.read", "clipboard.write", "clipboard.pasteText"],
            })
            assert ready["result"]["ready"], ready
            invalid = launch("invalid", "shorten-url-withargs", args={"url": "ftp://example.test"})
            assert "Only HTTP and HTTPS" in invalid["error"]["message"], invalid
            if origin:
                paste = launch("paste", "shorten-url", {"domain": "4", "clipboard": "1"}, effects=(
                    ("host.selection.read", {"kind": "text"}, TARGET),
                    ("host.clipboard.pasteText", {"text": "https://tinyurl.com/fixture"}, {"ok": True}),
                ))
                assert paste["result"]["message"] == "Pasted the shortened URL", paste
                copy = launch("copy", "shorten-url-withargs", {"domain": "5"}, {"url": TARGET}, effects=(
                    ("host.clipboard.write", {"text": "https://v.gd/fixture"}, {"ok": True}),
                ))
                assert copy["result"]["message"] == "Copied the shortened URL", copy
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()


if __name__ == "__main__":
    binary = Path(sys.argv[1]).resolve()
    with TemporaryDirectory() as folder:
        if "--production" in sys.argv:
            smoke(binary, folder)
        else:
            with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
                worker = Thread(target=server.serve_forever, daemon=True)
                worker.start()
                try:
                    smoke(binary, folder, f"http://127.0.0.1:{server.server_port}/")
                finally:
                    server.shutdown()
                    worker.join(timeout=5)
            assert Provider.seen == [
                ("/api-create.php", {"url": [TARGET]}),
                ("/create.php", {"format": ["simple"], "url": [TARGET]}),
            ], Provider.seen
    print("URL Shortener JSONL checks passed")
