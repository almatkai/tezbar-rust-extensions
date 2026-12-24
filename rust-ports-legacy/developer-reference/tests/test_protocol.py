"""Exercise the developer reference binaries against synthetic beta.24 JSONL and HTTP hosts."""
import base64
import csv
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
BINS = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT.parents[1] / "rust-ports-wave4/search-reference/target/debug"
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"
PINS = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))


class Process:
    def __init__(self, slug, data, origin, effects=None, **environment):
        self.slug = slug
        self.data = data
        self.data.mkdir(exist_ok=True)
        self.manifest = manifest(slug)
        self.effects = effects or {}
        self.calls = []
        self.frames = Queue()
        suffix = ".exe" if os.name == "nt" else ""
        self.executable = BINS / (slug + suffix)
        self.env = dict(os.environ, TEZBAR_NPM_FIXTURE_ORIGIN=origin, TEZBAR_HN_FIXTURE_ORIGIN=origin)
        self.env.update(environment)

    def __enter__(self):
        self.pipe = subprocess.Popen([str(self.executable)], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, env=self.env)

        def read():
            try:
                for line in self.pipe.stdout:
                    self.frames.put(json.loads(line))
            except Exception as error:
                self.frames.put(error)
            finally:
                self.frames.put(EOFError(self.slug))

        Thread(target=read, daemon=True).start()
        try:
            hello = self.frame()
            assert hello["type"] == "hello" and hello["protocol"] == 1, hello
            assert hello["id"] == self.manifest["id"], hello
            assert hello["version"] == self.manifest["version"], hello
            assert self.request("initialize", protocol=1, extensionId=hello["id"],
                                packageDir=str(ROOT / self.slug), dataDir=str(self.data),
                                tempDir=str(self.data), platform=TARGET, reason="command",
                                grantedCapabilities=self.manifest["capabilities"])["ready"]
            return self
        except BaseException:
            self.__exit__(*sys.exc_info())
            raise

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
                assert self.pipe.wait(timeout=10) == 0
        finally:
            if self.pipe.poll() is None:
                self.pipe.kill()
                self.pipe.wait(timeout=5)
            self.pipe.stdin.close()
            self.pipe.stdout.close()

    def frame(self):
        value = self.frames.get(timeout=25)
        if isinstance(value, Exception):
            raise value
        return value

    def send(self, value):
        self.pipe.stdin.write((json.dumps(value) + "\n").encode("utf-8"))
        self.pipe.stdin.flush()

    def request(self, method, *, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                host_method = frame["method"]
                assert host_method in self.effects, frame
                assert (host_method in self.manifest["capabilities"] or
                        host_method.removeprefix("host.") in self.manifest["capabilities"]), frame
                self.calls.append((host_method, frame["params"]))
                result = self.effects[host_method](frame["params"])
                self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error in frame["error"]["message"], frame
                    return None
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, session, command, *, preferences=None, arguments=None, launch=None, error=None):
        return self.request("session.open", sessionId=session, commandName=command,
                            argumentValues=arguments or {}, preferences=preferences or {},
                            launchContext=launch or {}, error=error)

    def call(self, session, operation, *, error=None, **payload):
        return self.request("session.call", sessionId=session, operation="extension:" + operation,
                            payload=payload, error=error)

    def act(self, session, action_id, *, error=None, **values):
        return self.call(session, "invoke-action", actionId=action_id, formValues=values, error=error)

    def search(self, session, text):
        return self.call(session, "search-text-changed", searchText=text)

    def dispose(self, session):
        self.request("session.dispose", sessionId=session)


def rows(view):
    def walk(node):
        if node["type"] in ("List.Item", "Grid.Item"):
            yield node["props"]
        for child in node.get("children", []):
            yield from walk(child)
    return list(walk(view["root"]))


def titles(view):
    return [row["title"] for row in rows(view)]


def action(view, title, row_title=None):
    options = view["actions"]
    if row_title is not None:
        item = next(item for item in rows(view) if item["title"] == row_title)
        options = [a for a in options if a["id"] in item["actionIds"]]
    return next(a["id"] for a in options if a["title"] == title)


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]

@contextmanager
def fixture_server():
    requests = []

    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            parsed = urlsplit(self.path)
            params = parse_qs(parsed.query)
            requests.append((parsed.path, params))
            status = 200
            if parsed.path == "/-/v1/search":
                query = params["text"][0]
                if query == "network failure":
                    status, result = 503, {}
                elif query == "no matches":
                    result = {"objects": [], "total": 0}
                else:
                    assert query == "@fixture/tool & stuff", query
                    if params["from"] == ["0"]:
                        result = {"objects": [
                            {"package": {"name": "@fixture/tool", "version": "1.2.3",
                                         "description": "Fixture toolkit",
                                         "links": {"repository": "git+https://github.com/fixture/tool.git",
                                                   "homepage": "file:///forbidden"}},
                             "downloads": {"weekly": 123}},
                            {"package": {"name": "--unsafe"}},
                        ], "total": 3}
                    else:
                        assert params["from"] == ["2"]
                        result = {"objects": [{"package": {
                            "name": "second-package",
                            "links": {"repository": "https://github.com/fixture/second-package"},
                        }}], "total": 3}
            elif parsed.path == "/repos/fixture/tool/readme":
                assert self.headers["Accept"] == "application/json"
                content = base64.b64encode(b"# Fixture README\n\nUsage on Windows.").decode()
                result = {"content": content[:8] + "\n" + content[8:], "encoding": "base64"}
            elif parsed.path == "/repos/fixture/second-package/readme":
                status, result = 403, {}
            elif parsed.path == "/fixture/second-package/HEAD/README.md":
                result = "# Raw fallback README"
            elif parsed.path in {"/frontpage", "/ask", "/best", "/jobs", "/newest", "/newcomments"}:
                assert params in ({}, {"count":["30"]})
                if parsed.path == "/newcomments":
                    result = "<not-rss>"
                else:
                    title = {"frontpage":"Rust &amp; Vim", "ask":"Ask HN: Favorite editor?",
                             "best":"Best toolkit", "jobs":"Editor Engineer",
                             "newest":"Latest release"}[parsed.path[1:]]
                    link = "https://example.test/article?q=rust&amp;mode=vim"
                    if parsed.path == "/ask":
                        link = "javascript:alert(1)"
                    result = f"""<?xml version="1.0" encoding="UTF-8"?>
<rss xmlns:dc="http://purl.org/dc/elements/1.1/"><channel>
<item><title>{title}</title><link>{link}</link>
<guid>https://news.ycombinator.com/item?id=41</guid><dc:creator>fixture-author</dc:creator>
<description><![CDATA[<p>Points: 29</p><p># Comments: 7</p>]]></description></item>
<item><title>Unsafe only</title><link>file:///never</link></item>
</channel></rss>"""
                    if parsed.path == "/newest" and params:
                        status, result = 502, {}
            else:
                status, result = 404, {"route": parsed.path}
            body = (result if isinstance(result, str) else json.dumps(result)).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", requests
        finally:
            server.shutdown()
            worker.join()


def verify_pins():
    queue = ROOT.parents[1] / "rust-ports-wave1/queue.csv"
    with queue.open(encoding="utf-8-sig", newline="") as handle:
        entries = {row[4]: row for row in list(csv.reader(handle))[1:]}
    assert set(PINS["ports"]) == {"search-npm", "vim-bro", "can-i-use", "hacker-news"}
    for slug, pin in PINS["ports"].items():
        entry = entries[pin["storeId"]]
        assert entry[5:7] == [pin["storeUrl"], pin["sourceCommit"]]
        package = manifest(slug)
        assert package["slug"] == slug and package["id"] == f"com.tezbar.native.{slug}"
        assert package["schemaVersion"] == 3 and package["execution"] == "process"
        assert package["name"] == entry[3]
        assert {command["name"]:command["mode"] for command in package["commands"]} == pin["commands"]
        assert package["platforms"] == pin["platforms"] == ["macOS", "Windows"]
        assert all(cmd["platforms"] == pin["platforms"] for cmd in package["commands"])


def verify_npm(data, origin, requests):
    query = "@fixture/tool & stuff"
    package = "@fixture/tool"
    preferences = {"size":"2","defaultOpenAction":"npmxPackagePage","defaultCopyAction":"bun",
                   "secondaryCopyAction":"pnpm","searchResultsProvider":"npmx"}
    with Process("search-npm", data, origin, EFFECTS) as port:
        port.open("index", "index", preferences=preferences)
        assert not rows(port.search("index", "x"))
        assert not requests
        port.call("index", "search-text-changed", searchText="network failure", error="HTTP 503")
        view = port.search("index", query)
        assert package in titles(view) and "--unsafe" not in titles(view)
        item = next(r for r in rows(view) if r["title"] == package)
        primary = next(a for a in view["actions"] if a["id"] == item["actionIds"][0])
        assert primary["title"] == "Open npmx Package Page"
        copy = action(view, "Copy bun Install Command", package)
        assert next(a for a in view["actions"] if a["id"] == copy)["shortcut"]["key"] == "c"
        port.act("index", copy)
        assert port.calls[-1] == ("host.clipboard.write", {"text":"bun add @fixture/tool"})
        port.act("index", action(view, "Open Repository", package))
        assert list(port.calls[-1][1].values()) == ["https://github.com/fixture/tool"]
        port.act("index", action(view, "Open Bundlephobia", package))
        assert list(port.calls[-1][1].values()) == ["https://bundlephobia.com/package/@fixture/tool"]
        port.act("index", action(view, "Open Snyk Vulnerability Check", package))
        assert list(port.calls[-1][1].values()) == ["https://snyk.io/vuln/npm:@fixture/tool"]
        assert not any(a["title"] == "Open Homepage" for a in view["actions"])
        view = port.act("index", action(view, "Add to Favorites", package))
        details = port.act("index", action(view, "View README", package))
        assert details["root"]["type"] == "Detail"
        assert "# Fixture README" in details["root"]["props"]["markdown"]
        view = port.act("index", details["root"]["props"]["backActionId"])
        assert view["root"]["props"]["searchText"] == query
        next_page = port.act("index", action(view, "Next Page", package))
        assert "second-package" in titles(next_page)
        port.act("index", copy, error="Action is no longer available")
        details = port.act("index", action(next_page, "View README", "second-package"))
        assert details["root"]["props"]["markdown"] == "# Raw fallback README"
        next_page = port.act("index", details["root"]["props"]["backActionId"])
        view = port.act("index", action(next_page, "Previous Page", "second-package"))
        assert package in titles(view)
        favorite = port.act("index", action(view, "View Favorites", package))
        assert titles(favorite) == [package]
        view = port.act("index", favorite["root"]["props"]["backActionId"])
        assert package in titles(view)
        assert [("/-/v1/search", {"text":[query],"size":["2"],"from":["0"]}),
                ("/-/v1/search", {"text":[query],"size":["2"],"from":["2"]})] == [
            entry for entry in requests if entry[0] == "/-/v1/search"
            and entry[1]["text"] == [query]][:2]
        assert titles(port.search("index", "no matches")) == ["Search on npmx.dev"]
        history = port.search("index", "")
        assert {query, package}.issubset(titles(history))
        rerun = port.act("index", action(history, "Search Package", query))
        assert package in titles(rerun)
        port.dispose("index")

    with Process("search-npm", data, origin, EFFECTS) as port:
        view = port.open("favorites", "favorites")
        assert titles(view) == [package]
        view = port.search("favorites", "toolkit")
        assert titles(view) == [package]
        view = port.act("favorites", action(view, "Remove from Favorites", package))
        assert not rows(view)
        assert not rows(port.open("verify", "favorites"))
        history = port.open("history", "index")
        history = port.act("history", action(history, "Remove from History", query))
        assert query not in titles(history)
        history = port.act("history", action(history, "Clear All Items from History"))
        assert not rows(history)


def verify_vim(data, origin):
    with Process("vim-bro", data, origin, EFFECTS) as port:
        initial = port.open("vim", "index")
        catalog = json.loads((ROOT / "data/vim-commands.json").read_text(encoding="utf-8"))
        assert len(rows(initial)) == sum(len(group["commands"]) for group in catalog)
        view = port.search("vim", "save file as")
        command = ":sav[eas] file"
        assert command in titles(view)
        port.act("vim", action(view, "Copy Command", command))
        assert port.calls[-1] == ("host.clipboard.write", {"text":"sav[eas] file"})
        view = port.act("vim", action(view, "Add to Favorites", command))
        view = port.act("vim", dropdown(view), value="favorites")
        assert titles(view) == [command]
        assert not rows(port.search("vim", "a-bogus-query"))
        port.dispose("vim")
    with Process("vim-bro", data, origin, EFFECTS) as port:
        view = port.open("vim", "index")
        view = port.act("vim", dropdown(view), value="favorites")
        assert titles(view) == [command]
        view = port.act("vim", action(view, "Remove from Favorites", command))
        assert not rows(view)


def verify_caniuse(data, origin):
    project = data / "project"
    project.mkdir(parents=True)
    (project / ".browserslistrc").write_text("[production]\nie 11\n[modern]\nchrome 120\n", encoding="utf-8")
    prefs = {"path":str(project),"environment":"modern","showReleaseDate":False,"showPartialSupport":True}
    with Process("can-i-use", data, origin, EFFECTS) as port:
        view = port.open("modern", "index", preferences=prefs)
        assert len(rows(view)) == 80
        next_page = port.act("modern", action(view, "Next Page"))
        assert rows(next_page)[0]["id"] != rows(view)[0]["id"]
        view = port.search("modern", "css-grid")
        by_id = {item["id"]: item for item in rows(view)}
        feature = by_id["css-grid"]
        assert feature["accessories"][0]["text"] == "Supported by targets"
        details = port.act("modern", action(view, "Show Details", feature["title"]))
        assert {"IE", "Chrome", "Safari", "Firefox"} <= set(titles(details))
        filtered = port.search("modern", "safari")
        assert {"Safari", "Safari on iOS"} <= set(titles(filtered))
        assert all("Released" not in item["subtitle"] for item in rows(filtered))
        port.act("modern", action(filtered, "Open in Browser", "Safari"))
        assert list(port.calls[-1][1].values()) == ["https://caniuse.com/css-grid"]
        returned = port.act("modern", filtered["root"]["props"]["backActionId"])
        assert returned["root"]["props"]["searchText"] == "css-grid"
        port.open("legacy", "index", preferences={"defaultQuery":"ie 11","showPartialSupport": True})
        legacy = port.search("legacy", "css-grid")
        feature = next(item for item in rows(legacy) if item["id"] == "css-grid")
        assert feature["accessories"][0]["text"] == "Not fully supported by targets"
        details = port.act("legacy", action(legacy, "Show Details", feature["title"]))
        ie = next(item for item in rows(details) if item["id"] == "ie")
        assert "Partial support 10" in ie["subtitle"]
        assert "2012" in ie["subtitle"]
        invalid = port.open("invalid", "index", preferences={"defaultQuery":"foo fake invalid"})
        assert "Browserslist:" in invalid["root"]["children"][0]["props"]["title"]
        assert len(rows(invalid)) == 80


def verify_hn(data, origin, requests):
    with Process("hacker-news", data, origin, EFFECTS) as port:
        view = port.open("hn", "frontpage")
        assert titles(view) == ["Rust & Vim"]
        item = rows(view)[0]
        assert item["subtitle"] == "fixture-author"
        assert [a["text"] for a in item["accessories"]] == ["#1","29 points","7 comments"]
        config = view["root"]["props"]["searchBarAccessory"]
        assert len(config["children"]) == 15 and config["props"]["value"] == "frontpage"
        port.act("hn", action(view, "Open Comments in Browser", "Rust & Vim"))
        assert list(port.calls[-1][1].values()) == ["https://news.ycombinator.com/item?id=41"]
        port.act("hn", action(view, "Copy Link", "Rust & Vim"))
        assert port.calls[-1][1]["text"] == "https://example.test/article?q=rust&mode=vim"
        view = port.search("hn", "fixture-author vim")
        assert titles(view) == ["Rust & Vim"]
        assert sum(route == "/frontpage" for route, _ in requests) == 1
        view = port.search("hn", "")
        for topic, title in [("ask","Favorite editor?"),("best","Best toolkit"),("newest","Latest release"),
                             ("jobs","Editor Engineer")]:
            view = port.act("hn", dropdown(view), value=topic)
            assert titles(view) == [title]
            if topic == "ask":
                port.act("hn", action(view, "Open in Browser", title))
                assert list(port.calls[-1][1].values()) == ["https://news.ycombinator.com/item?id=41"]
        port.act("hn", dropdown(view), value="newcomments", error="Invalid Hacker News RSS")
        port.act("hn", dropdown(view), value="bogus", error="Invalid Hacker News action")
        port.act("hn", action(view, "Refresh Feed", "Editor Engineer"))
        assert sum(route == "/jobs" for route, _ in requests) == 2
        assert [params for route, params in requests if route == "/newest"] == [{"count":["30"]}, {}]
    with Process("hacker-news", data, origin, EFFECTS) as port:
        view = port.open("restart", "frontpage")
        assert titles(view) == ["Editor Engineer"]
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "jobs"


EFFECTS = {"host.shell.open": lambda _: {"ok": True}, "host.clipboard.write": lambda _: True}


def main():
    verify_pins()
    with TemporaryDirectory(prefix="tezbar-developer-fixture-") as tmp, fixture_server() as (origin, requests):
        path = Path(tmp)
        verify_npm(path / "npm", origin, requests)
        print("PASS Search npm Packages index and favorites")
        verify_vim(path / "vim", origin)
        print("PASS Vim Bro index")
        verify_caniuse(path / "can-i-use", origin)
        print("PASS Can I Use index")
        verify_hn(path / "hacker-news", origin, requests)
        print("PASS Hacker News frontpage")
        assert all(route.startswith(("/-/v1/search", "/repos/fixture/")) or route in {
            "/fixture/second-package/HEAD/README.md", "/frontpage", "/ask", "/best", "/newest",
            "/jobs", "/newcomments"} for route, _ in requests)
    print("PASS all four identities, five commands, and scoped process workflows")


if __name__ == "__main__":
    main()


