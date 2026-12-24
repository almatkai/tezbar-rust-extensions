from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from threading import Thread
from urllib.parse import parse_qs, urlsplit

TOKEN = "synthetic-local-token"


@contextmanager
def http_fixture(route):
    calls = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def respond(self):
            target = urlsplit(self.path)
            params = parse_qs(target.query)
            token = self.headers.get("Authorization")
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"]))) if self.command == "POST" else None
            calls.append((self.command, target.path, params, body, token))
            assert token == f"Token {TOKEN}"
            status, headers, result = route(self.command, target.path, params, body)
            encoded = json.dumps(result).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Length", str(len(encoded)))
            for name, value in headers.items():
                self.send_header(name, value)
            self.end_headers()
            try:
                self.wfile.write(encoded)
            except (BrokenPipeError, ConnectionResetError):
                pass  # A protocol cancellation can close the fixture connection before the reply.

        do_GET = respond
        do_POST = respond

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", calls
        finally:
            server.shutdown()
            thread.join()
