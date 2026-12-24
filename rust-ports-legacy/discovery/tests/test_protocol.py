"""Drive Windows binaries through beta.24 JSONL using synthetic data and loopback HTTP."""
import argparse
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
PINS = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
TARGET = "x86_64-pc-windows-msvc"
ORIGIN = "TEZBAR_DISCOVERY_FIXTURE_ORIGIN"
PH_TOKEN = "synthetic-ph-token"
DOCKER_PAT = "synthetic-pat"
DOCKER_SESSION = "synthetic-session"
DOCKER_BEARER = "synthetic-token-management-bearer"


class Process:
    def __init__(self, bins, slug, data, fixture):
        self.exe = bins / f"{slug}.exe"
        self.manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
        self.data = data / slug
        self.data.mkdir(exist_ok=True)
        self.env = dict(os.environ, **{ORIGIN: fixture})
        self.messages = Queue()
        self.host_calls = []

    def __enter__(self):
        self.proc = subprocess.Popen(
            [str(self.exe)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=self.env,
        )

        def read():
            try:
                for line in self.proc.stdout:
                    self.messages.put(json.loads(line))
            except Exception as exc:
                self.messages.put(exc)
            finally:
                self.messages.put(EOFError(self.exe))

        Thread(target=read, daemon=True).start()
        try:
            hello = self.frame()
            assert (hello["type"], hello["id"], hello["protocol"]) == (
                "hello", self.manifest["id"], 1,
            ), hello
            assert self.request(
                "initialize", protocol=1, extensionId=hello["id"], packageDir=str(self.exe.parent),
                dataDir=str(self.data), tempDir=str(self.data), platform=TARGET,
                reason="command", grantedCapabilities=self.manifest["capabilities"],
            )["ready"]
        except BaseException:
            self.close()
            raise
        return self

    def close(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(5)
        self.proc.stdin.close()
        self.proc.stdout.close()

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
                assert self.proc.wait(10) == 0
        finally:
            self.close()

    def frame(self):
        frame = self.messages.get(timeout=30)
        if isinstance(frame, Exception):
            raise frame
        return frame

    def send(self, frame):
        self.proc.stdin.write((json.dumps(frame) + "\n").encode())
        self.proc.stdin.flush()

    def request(self, method, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                assert frame["method"].removeprefix("host.") in self.manifest["capabilities"], frame
                self.host_calls.append((frame["method"], frame["params"]))
                self.send(dict(type="response", id=frame["id"], result={"ok": True}))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, session, command, **preferences):
        return self.request("session.open", sessionId=session, commandName=command,
                            preferences=preferences, argumentValues={})

    def call(self, session, op, error=None, **payload):
        return self.request("session.call", error=error, sessionId=session,
                            operation=f"extension:{op}", payload=payload)

    def search(self, session, query):
        return self.call(session, "search-text-changed", searchText=query)

    def act(self, session, action, error=None):
        return self.call(session, "invoke-action", error=error, actionId=action)


def titles(view):
    return [item["props"]["title"] for item in view["root"]["children"]]


def action(view, label, row=None):
    ids = None
    if row is not None:
        ids = next(i["props"]["actionIds"] for i in view["root"]["children"] if i["props"]["title"] == row)
    return next(a["id"] for a in view["actions"] if a["title"] == label and (ids is None or a["id"] in ids))


def detail(view, body):
    assert view["root"]["type"] == "Detail", view
    assert body in view["root"]["props"]["markdown"], view


def verify_identity(bins):
    with (ROOT.parents[1] / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as f:
        queue = {int(row["position"]): row for row in csv.DictReader(f)}
    for pin in PINS:
        row = queue[pin["queueRow"]]
        for key in ("storeId", "storeUrl", "sourceCommit"):
            assert pin[key] == row[key], (pin, row)
        slug = pin["slug"]
        manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
        assert pin["storeId"] in manifest["replaces"] and manifest["id"] == pin["nativeId"]
        assert manifest["repository"].endswith(f"/{pin['sourceCommit']}/{pin['sourcePath']}")
        assert {c["name"]: c["mode"] for c in manifest["commands"]} == pin["commands"]
        info = json.loads(subprocess.check_output([bins / f"{slug}.exe", "--protocol-info"], timeout=15))
        assert (info["id"], info["version"], info["protocol"]) == (manifest["id"], manifest["version"], 1)
        assert set(info["commands"]) == set(pin["commands"])


ATOM = """<?xml version="1.0"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry><id>tag:ph:Post/1</id><title>Fixture &amp; Co</title>
    <link rel="alternate" href="https://www.producthunt.com/products/fixture"/>
    <updated>2026-12-05T13:00:00Z</updated><author><name>Ada</name></author>
    <content type="html">&lt;p&gt;Synthetic tagline&lt;/p&gt;</content>
  </entry>
  <entry><id>tag:ph:Post/1</id><title>Duplicate</title>
    <link href="https://www.producthunt.com/products/fixture"/></entry>
  <entry><id>tag:ph:Post/2</id><title>Unsafe</title>
    <link href="https://www.producthunt.com@evil.invalid/product"/></entry>
</feed>"""


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def send_body(self, data, status=200):
        raw = data.encode() if isinstance(data, str) else json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        try:
            self.wfile.write(raw)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def record(self, path, args, body=None):
        auth = self.headers.get("Authorization")
        self.server.records.append((self.command, path, args, auth, body))
        return auth

    def do_POST(self):
        path = urlsplit(self.path).path
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        auth = self.record(path, {}, body)
        if path == "/v2/api/graphql":
            if auth == "Bearer reject-this-token":
                self.send_response(307)
                self.send_header("Location", f"http://127.0.0.1:{self.server.server_port}/unexpected-redirect")
                self.send_header("Content-Length", 0)
                self.end_headers()
            elif auth != f"Bearer {PH_TOKEN}":
                self.send_body({}, 401)
            else:
                post = {"id": "42", "slug": "signed", "name": "Signed Fixture", "tagline": "API launch",
                        "votesCount": 7, "commentsCount": 2, "url": "https://www.producthunt.com/posts/signed"}
                if "PostDetail" in body["query"]:
                    self.send_body({"data": {"post": dict(post, description="Detail from GraphQL",
                                                         website="https://vendor.example/")}})
                else:
                    self.send_body({"data": {"posts": {"edges": [{"node": post}]}}})
        elif path == "/v2/auth/token" and body == {"identifier": "fixture", "secret": DOCKER_PAT} and not auth:
            self.send_body({"access_token": DOCKER_SESSION})
        else:
            self.send_body({}, 401)

    def do_GET(self):
        parts = urlsplit(self.path)
        path, query = parts.path, parse_qs(parts.query, keep_blank_values=True)
        auth = self.record(path, query)
        if path == "/feed":
            self.send_body(ATOM)
        elif path == "/api/search/v3/catalog/search":
            term = query["query"][0]
            if term == "oversized":
                self.send_response(200)
                self.send_header("Content-Length", 9999999)
                self.end_headers()
                return
            results = [{"slug": "fixture/tool", "name": "Fixture Tool", "short_description": "Fixture description"},
                       {"slug": "-unsafe", "name": "Unsafe"}]
            if term == "bulk":
                results += [{"slug": f"org/tool-{i}", "name": f"Item {i}"} for i in range(35)]
            if query["type"] == ["plugin"]:
                results = [{"slug": "fixture/plugin", "name": "Fixture Plugin"}]
            self.send_body({"results": results} if not auth else {}, 200 if not auth else 401)
        elif path == "/v2/extensions/marketplace.json":
            self.send_body({"extensions": ["fixture/desktop-extension", "../malicious"]})
        elif path == "/v2/extensions/fixture_desktop-extension/metadata.json":
            self.send_body({"LatestVersion": {"Labels": {"org.opencontainers.image.description": "Extension metadata"}}})
        elif path == "/v2/namespaces/fixture/repositories" and auth == f"Bearer {DOCKER_SESSION}":
            self.send_body({"results": [{"namespace": "fixture", "name": "private-fixture", "description": "Synthetic repository"}]})
        elif path in ("/v2/repositories/fixture/tool/tags/", "/v2/repositories/fixture/private-fixture/tags/"):
            expected = f"Bearer {DOCKER_SESSION}" if "private-fixture" in path else None
            self.send_body({"results": [{"name": "1.0", "images": [{"os": "linux", "architecture": "amd64"}]},
                                        {"name": "-flag"}]} if auth == expected else {}, 200 if auth == expected else 401)
        elif path == "/v2/access-tokens" and auth == f"Bearer {DOCKER_BEARER}":
            self.send_body({"results": [{"uuid": "123", "token_label": "Example credential", "is_active": True,
                                        "scopes": ["repo:read"], "token": "secret-field-must-not-render"}]})
        elif path in ("/api/", "/api/popular/"):
            if getattr(self.server, "cursor_unavailable", False):
                self.send_body({}, 429)
                return
            self.send_body({"data": [{"slug": "fixture-rule", "title": "Fixture Rule", "tags": ["Rust"],
                                      "content": "Keep input bounded\n![remote](https://example.invalid/pixel)",
                                      "author": {"name": "Ada"}, "count": 3},
                                     {"slug": "../../bad", "title": "Unsafe", "content": "ignored"}]})
        else:
            self.send_body({}, 404)


def product(bins, data, origin):
    with Process(bins, "producthunt", data, origin) as p:
        feed = p.open("feed", "frontpage")
        assert titles(feed) == ["Fixture & Co"], feed
        view = p.search("feed", "fixture")
        p.act("feed", action(feed, "Copy URL"), error="no longer available")
        opened = p.act("feed", action(view, "Show Details"))
        detail(opened, "Synthetic tagline")
        p.act("feed", action(opened, "Copy URL"))
        assert p.host_calls.pop() == ("host.clipboard.write", {"text": "https://www.producthunt.com/products/fixture"})
        p.act("feed", action(opened, "Open in Browser"))
        assert p.host_calls.pop()[0] == "host.shell.open"
        assert titles(p.act("feed", action(opened, "Back to Results"))) == ["Fixture & Co"]
        featured = p.open("featured", "frontpage", developerToken=PH_TOKEN)
        assert titles(featured) == ["Signed Fixture"] and "Featured" in featured["title"]
        opened = p.act("featured", action(featured, "Show Details"))
        detail(opened, "Detail from GraphQL")
        p.act("featured", action(opened, "Open Product Website"))
        assert p.host_calls.pop() == ("host.shell.open", {"target": "https://vendor.example/"})
        rejected = p.open("rejected", "frontpage", developerToken="reject-this-token")
        assert titles(rejected) == ["Fixture & Co"] and "Recent" in rejected["title"]


def docker(bins, data, origin):
    with Process(bins, "dockerhub", data, origin) as p:
        view = p.open("image", "search-image", username="fixture", personalAccessToken=DOCKER_PAT)
        assert titles(view) == ["Fixture Tool"], view
        p.act("image", action(view, "Copy Pull Command"))
        assert p.host_calls.pop() == ("host.clipboard.write", {"text": "docker pull fixture/tool"})
        tags = p.act("image", action(view, "Show Tags"))
        assert titles(tags) == ["1.0"], tags
        opened = p.act("image", action(tags, "Show Details"))
        detail(opened, "linux/amd64")
        tags = p.act("image", action(opened, "Back to Results"))
        p.act("image", action(tags, "Copy Pull Command"))
        assert p.host_calls.pop() == ("host.clipboard.write", {"text": "docker pull fixture/tool:1.0"})
        p.act("image", action(tags, "Back to Results"))
        p.search("image", "filter & x")
        bulk = p.search("image", "bulk")
        assert len(titles(bulk)) == 30 and bulk["root"]["props"]["__hasMore"]
        assert len(titles(p.call("image", "load-more"))) == 36
        large = p.search("image", "oversized")
        assert titles(large) == ["Provider response exceeded the size limit"]
        p.act("image", action(bulk, "Copy Pull Command"), error="no longer available")
        assert titles(p.open("plugins", "search-plugin")) == ["Fixture Plugin"]
        extension = p.open("extension", "search-extension")
        assert titles(extension) == ["fixture/desktop-extension"]
        detail(p.act("extension", action(extension, "Show Details")), "Extension metadata")
        repo = p.open("repos", "search-repository", username="fixture", personalAccessToken=DOCKER_PAT)
        assert titles(repo) == ["private-fixture"]
        assert titles(p.act("repos", action(repo, "Show Tags"))) == ["1.0"]
        tokens = p.open("tokens", "manage-access-token", accountBearerToken=DOCKER_BEARER)
        assert titles(tokens) == ["Example credential"] and "secret-field" not in json.dumps(tokens)
        opened = p.act("tokens", action(tokens, "Show Details"))
        detail(opened, "repo:read")
        assert "secret-field" not in json.dumps(opened)


def cursor(bins, data, origin, fixture):
    root = data / "Projects & examples"
    root.mkdir()
    project = root / "synthetic project"
    project.mkdir()
    (project / ".git").mkdir()
    transient = root / "gone"
    transient.mkdir()
    (transient / ".git").mkdir()
    with Process(bins, "cursor-directory", data, origin) as p:
        videos = p.open("videos", "youtube")
        assert len(titles(videos)) == 13
        filtered = p.search("videos", "beginner")
        assert titles(filtered) == ["Cursor AI tutorial for beginners"]
        p.act("videos", action(filtered, "Open in Browser"))
        assert p.host_calls.pop() == ("host.shell.open", {"target": "https://www.youtube.com/watch?v=gqUQbjsYZLQ"})
        assert "Projects Directory" in titles(p.open("no-path", "projects"))[0]
        projects = p.open("projects", "projects", projectsDirectory=str(root))
        (transient / ".git").rmdir()
        transient.rmdir()
        p.act("projects", action(projects, "Open Project", "gone"), error="no longer exists")
        filtered = p.search("projects", "synthetic")
        assert titles(filtered) == ["synthetic project"]
        p.act("projects", action(filtered, "Open Project"))
        method, params = p.host_calls.pop()
        assert method == "host.shell.open" and params["target"].startswith("cursor://file/"), params
        assert params["target"].endswith("/Projects%20&%20examples/synthetic%20project"), params
        p.act("projects", action(filtered, "Copy Project Path"))
        method, params = p.host_calls.pop()
        assert method == "host.clipboard.write" and Path(params["text"]).name == project.name
        if fixture:
            view = p.open("rules", "index")
            assert titles(view) == ["Fixture Rule"]
            found = p.search("rules", "rust")
            detail_view = p.act("rules", action(found, "Show Details"))
            detail(detail_view, "Keep input bounded")
            assert detail_view["root"]["props"]["markdown"].startswith("~~~text\n")
            p.act("rules", action(detail_view, "Copy Rule"))
            assert p.host_calls.pop() == ("host.clipboard.write", {
                "text": "Keep input bounded\n![remote](https://example.invalid/pixel)",
            })
            assert titles(p.open("all", "index", defaultCursorRulesList="all")) == ["Fixture Rule"]


def fixture_tests(args, work, server, origin):
    product(args.bins, work, origin)
    docker(args.bins, work, origin)
    cursor(args.bins, work, origin, fixture=True)
    server.cursor_unavailable = True
    exports = work / "Synthetic exports"
    exports.mkdir()
    (exports / "local.md").write_text("# Local synthetic rule", encoding="utf-8")
    with Process(args.bins, "cursor-directory", work, origin) as p:
        view = p.open("no-cache", "index")
        assert titles(view) == ["Provider returned HTTP 429"]
        p.act("no-cache", action(view, "Open Cursor Directory"))
        assert p.host_calls.pop() == ("host.shell.open", {"target": "https://cursor.directory/rules"})
        local = p.open("local", "index", exportDirectory=str(exports))
        assert titles(local) == ["local"] and "directory unavailable" in local["title"]
        p.act("local", action(local, "Copy Rule"))
        assert p.host_calls.pop() == ("host.clipboard.write", {"text": "# Local synthetic rule"})
    records = server.records
    assert not any(path == "/unexpected-redirect" for _, path, *_ in records)
    assert all(auth is None for _, path, _, auth, _ in records if path in
               ("/feed", "/api/", "/api/popular/", "/api/search/v3/catalog/search", "/v2/extensions/marketplace.json"))
    assert any(query.get("query") == ["filter & x"] for _, _, query, _, _ in records)
    assert any(path == "/v2/api/graphql" and "postedAfter" in body.get("variables", {})
               for _, path, _, _, body in records)
    with Process(args.bins, "dockerhub", work, "http://example.invalid:8") as p:
        assert "numeric loopback" in titles(p.open("denied", "search-image"))[0]
    print(f"Fixture JSONL passed for all 9 commands ({len(records)} loopback requests)")


def production_tests(args, work, server, origin):
    cursor(args.bins, work, origin, fixture=False)
    with Process(args.bins, "producthunt", work, origin) as p:
        view = p.open("public", "frontpage")
        # No test data or credentials are sent. A provider outage remains a valid
        # connection-isolation result and is reported as such.
        print("Product Hunt public smoke:", view["title"], "|", titles(view)[0])
        assert "Fixture & Co" not in titles(view) and "numeric loopback" not in titles(view)[0]
        if view["root"]["children"][0]["type"] == "List.Item":
            detail(p.act("public", action(view, "Show Details")), "Featured feed activity")
    with Process(args.bins, "dockerhub", work, origin) as p:
        assert "username" in titles(p.open("no-auth", "search-repository"))[0]
        view = p.open("public", "search-image")
        view = p.search("public", "nginx")
        print("Docker Hub public smoke:", view["title"], "|", titles(view)[0])
        assert "Fixture Tool" not in titles(view) and "numeric loopback" not in titles(view)[0]
        if view["root"]["children"][0]["type"] == "List.Item":
            p.act("public", action(view, "Copy Pull Command"))
            assert p.host_calls.pop()[1]["text"].startswith("docker pull ")
    assert not server.records, server.records
    print("Default JSONL passed: local project/video actions, auth guard, and no loopback override")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("mode", choices=("fixture", "production"))
    args = parser.parse_args()
    args.bins = args.bins.resolve()
    verify_identity(args.bins)
    with TemporaryDirectory(prefix="tezbar-discovery-") as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        server.records = []
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            origin = f"http://127.0.0.1:{server.server_port}"
            (fixture_tests if args.mode == "fixture" else production_tests)(args, Path(tmp), server, origin)
        finally:
            server.shutdown()
            thread.join()


if __name__ == "__main__":
    main()
