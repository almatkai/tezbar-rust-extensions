"""Verify GitHub search, releases, and typed host effects."""

import argparse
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


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        request = urlsplit(self.path)
        query = parse_qs(request.query)
        if request.path == "/search/repositories" and query.get("q") == ["fd repo:sharkdp/fd"]:
            data = {"items": [{"full_name": "sharkdp/fd", "has_issues": True, "language": "Rust"}]}
        elif request.path == "/repos/sharkdp/fd/releases":
            data = [{"name": "Test release", "tag_name": "v1.0.0", "body": "# Test release"}]
        else:
            self.send_response(404)
            self.end_headers()
            return
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps(data).encode())


def main(binary, origin=None):
    identity = "com.tezbar.native.github-repository-search"
    platform = "aarch64-apple-darwin" if sys.platform == "darwin" else "x86_64-pc-windows-msvc"
    repo_url = "https://github.com/sharkdp/fd"
    env = dict(os.environ)
    env.pop("TEZBAR_GITHUB_SEARCH_FIXTURE", None)
    if origin:
        env["TEZBAR_GITHUB_SEARCH_FIXTURE"] = origin
    with TemporaryDirectory() as folder, subprocess.Popen(
        [binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env
    ) as process:
        def receive():
            return json.loads(process.stdout.readline())

        def send(message):
            process.stdin.write((json.dumps(message) + "\n").encode())
            process.stdin.flush()

        def request(method, params, effect=None):
            request_id = f"h:{uuid4()}"
            send(dict(type="request", id=request_id, method=method, params=params))
            if effect:
                call = receive()
                assert call["type"] == "request", call
                assert (call["method"], call["params"]) == effect, call
                send(dict(type="response", id=call["id"], result={"ok": True}))
            response = receive()
            assert response["id"] == request_id and "error" not in response, response
            return response["result"]

        def open_session(session, prefs=None):
            return request("session.open", {"sessionId": session, "commandName": "index", "preferences": prefs or {}})

        def invoke(session, action, effect=None):
            return request("session.call", {
                "sessionId": session, "operation": "extension:invoke-action", "payload": {"actionId": action},
            }, effect)

        def search(session, text):
            return request("session.call", {
                "sessionId": session, "operation": "extension:search-text-changed", "payload": {"searchText": text},
            })

        def action(view, title):
            return next(button["id"] for button in view["actions"] if button["title"] == title)

        try:
            hello = receive()
            assert hello["id"] == identity and hello["protocol"] == 1
            assert request("initialize", {
                "protocol": 1, "extensionId": identity, "platform": platform,
                "tempDir": folder, "dataDir": folder, "packageDir": folder,
                "grantedCapabilities": ["shell.open", "clipboard.write"],
            })["ready"]
            open_session("repository")
            results = search("repository", "fd repo:sharkdp/fd")
            assert results["root"]["children"][0]["children"][0]["props"]["title"] == "sharkdp/fd", results
            copy = action(results, "Copy Clone Command")
            assert invoke("repository", copy, ("host.clipboard.write", {"text": f"git clone {repo_url}"}))["mode"] == "unchanged"
            if not origin:
                request("shutdown", {})
                assert process.wait(timeout=10) == 0
                print("Public GitHub repository search and clone copying passed")
                return
            releases = invoke("repository", action(results, "Browse Releases"))
            assert releases["root"]["children"][0]["type"] == "List.Item", releases
            detail = invoke("repository", action(releases, "View Release Detail"))
            assert detail["root"]["type"] == "Detail"
            releases = invoke("repository", action(detail, "Back to Releases"))
            results = invoke("repository", action(releases, "Back to Repositories"))
            invoke("repository", action(results, "Open in Browser"), ("host.shell.open", {"target": repo_url}))
            recent = open_session("recent")
            assert recent["root"]["children"][0]["props"]["title"] == "Visited Repositories"
            open_session("needs-key", {"users": "@me"})
            setup = search("needs-key", "fd")
            assert any("Set a GitHub token" in child["props"].get("title", "")
                       for child in setup["root"]["children"]), setup
            request("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
    print("GitHub search, release details, clone copying, visited repositories, and token guidance passed")


if __name__ == "__main__":
    suffix = ".exe" if os.name == "nt" else ""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path,
                        default=Path(__file__).parent / f"target/debug/tezbar-github-repository-search{suffix}")
    parser.add_argument("--fixture", action="store_true")
    options = parser.parse_args()
    if options.fixture:
        with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
            worker = Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                main(options.binary.resolve(), f"http://127.0.0.1:{server.server_port}/")
            finally:
                server.shutdown()
                worker.join(timeout=5)
    else:
        main(options.binary.resolve())
