"""Verify conversion against a synthetic Jina Reader endpoint and desktop host."""

import argparse
import importlib.util
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread


ROOT = Path(__file__).resolve().parents[1]
HARNESS = ROOT.parents[1] / "rust-ports-wave4/search-reference/tests/test_protocol.py"
COMMAND = "webpage-to-markdown"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--production-smoke", action="store_true")
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT.parent
    wire.BINS = args.bins.resolve(strict=True)
    effects = {"host.clipboard.write": lambda _: {"ok": True},
               "host.shell.open": lambda _: {"ok": True}}
    with TemporaryDirectory(prefix="tezbar-webpage-markdown-qa-") as temporary:
        data = Path(temporary)
        if args.production_smoke:
            with wire.Process(COMMAND, data, "", effects=effects) as worker:
                view = worker.open("invalid", COMMAND, arguments={"url": "http://127.0.0.1/"})
                assert "public HTTP or HTTPS" in view["root"]["props"]["markdown"]
                assert not worker.calls
        else:
            check_fixtures(wire, data, effects)
    print("Webpage to Markdown executable protocol checks passed")


def check_fixtures(wire, data, effects):
    requests = []

    class ReaderFixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            requests.append((self.path, dict(self.headers)))
            if "/rate-limit" in self.path:
                self.send_error(429)
                return
            if "/redirect" in self.path:
                self.send_response(307)
                self.send_header("Location", "/must-not-follow")
                self.end_headers()
                return
            if "/large-stream" in self.path:
                self.send_response(200)
                self.end_headers()
                try:
                    self.wfile.write(b"x" * (1024 * 1024 + 1))
                except (BrokenPipeError, ConnectionResetError):
                    pass
                return
            if "/large" in self.path:
                self.send_response(200)
                self.send_header("Content-Length", str(1024 * 1024 + 1))
                self.end_headers()
                return
            content = "Hello world. ![image](https://images.example.com/a.png)"
            if "/long-preview" in self.path:
                content = ("é" * 50_000) + " Full copy suffix."
            reply = json.dumps({"data": {
                "title": "Article fixture-key",
                "content": content,
                "links": {"Reference": "https://example.com/ref", "Invalid": "file:///tmp/x"},
            }}, ensure_ascii=False).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(reply)))
            self.end_headers()
            self.wfile.write(reply)

    with ThreadingHTTPServer(("127.0.0.1", 0), ReaderFixture) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        env = {"TEZBAR_WEBPAGE_MARKDOWN_FIXTURE_ORIGIN": f"http://127.0.0.1:{server.server_port}/"}
        try:
            with wire.Process(COMMAND, data, "", effects=effects, **env) as worker:
                prefs = {"jinaApiKey": "fixture-key", "includeMetadata": True,
                         "prependFrontMatter": True, "includeLinksSummary": True}
                source = "https://example.com/page?lang=fr#heading"
                view = worker.open("article", COMMAND, arguments={"url": source}, preferences=prefs)
                path, headers = requests[0]
                headers = {k.lower(): v for k, v in headers.items()}
                assert path == "/https://example.com/page?lang=fr"
                assert headers["authorization"] == "Bearer fixture-key"
                assert headers["x-with-links-summary"] == "true"
                assert "x-retain-images" not in headers
                assert "fixture-key" not in json.dumps(view)
                preview = view["root"]["props"]["markdown"]
                assert preview.startswith("---\ntitle: \"Article [redacted]\"")
                for field in ("source_url", "word_count", "reading_time", "date_converted"):
                    assert f"\n{field}: " in preview
                assert "&#33;[image]" in preview and "## Links" in preview and "file:///" not in preview
                assert view["root"]["children"][0]["type"] == "Detail.Metadata"

                worker.act("article", "copy")
                assert worker.calls[-1][0] == "host.clipboard.write"
                assert "![image]" in worker.calls[-1][1]["text"]
                assert "fixture-key" not in worker.calls[-1][1]["text"]
                worker.act("article", "open")
                assert worker.calls[-1] == ("host.shell.open", {"target": source})

                long_view = worker.open("long", COMMAND,
                    arguments={"url": "https://example.com/long-preview"})
                assert "Preview shortened" in long_view["root"]["props"]["markdown"]
                worker.act("long", "copy")
                assert worker.calls[-1][1]["text"].endswith("Full copy suffix.")

                errors = {
                    "rate-limit": "rate limit reached",
                    "redirect": "HTTP 307",
                    "large": "too large",
                    "large-stream": "too large",
                }
                for path, message in errors.items():
                    result = worker.open(path, COMMAND,
                        arguments={"url": "https://example.com/" + path}, preferences=prefs)
                    assert message in result["root"]["props"]["markdown"]
                    assert not result["actions"]
                assert len(requests) == 6
                assert all("must-not-follow" not in path for path, _ in requests)
                result = worker.open("bad-url", COMMAND, arguments={"url": "http://10.0.0.1/"})
                assert "public HTTP or HTTPS" in result["root"]["props"]["markdown"]
                assert len(requests) == 6
        finally:
            server.shutdown()
            thread.join(timeout=5)


if __name__ == "__main__":
    main()
