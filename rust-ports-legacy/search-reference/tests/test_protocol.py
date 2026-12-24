"""Run all four default binaries against synthetic beta.24 JSONL and HTTP hosts."""
import csv
from contextlib import contextmanager
from datetime import date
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
BINS = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/debug"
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
        self.env = dict(os.environ, TEZBAR_WIKIPEDIA_FIXTURE_ORIGIN=origin,
                        TEZBAR_CHEATSHEETS_FIXTURE_ORIGIN=origin)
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


def fields(view):
    return {c["props"]["id"]: c["props"] for c in view["root"]["children"]}


@contextmanager
def fixture_server():
    requests = []
    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            parsed = urlsplit(self.path)
            params = parse_qs(parsed.query)
            language = self.headers.get("Accept-Language")
            requests.append((parsed.path, params, language))
            status = 200
            if parsed.path == "/w/api.php" and params.get("action") == ["query"]:
                query = params.get("srsearch", [""])[0]
                result = {"query": {"search": [] if query == "none" else [
                    {"title": "Fixture & Article", "pageid": 1}, {"title": "Duplicate", "pageid": 1},
                    {"title": "Second Article", "pageid": 2},
                ]}}
                if query == "http error":
                    status = 503
            elif parsed.path == "/w/api.php" and params.get("action") == ["parse"]:
                name = params["page"][0]
                if name == "Missing":
                    result = {"error": {"code": "missingtitle"}}
                else:
                    result = {"parse": {"title": name,
                        "text": '<h2>Overview</h2><p>Owned article content. <a href="/wiki/Second_Article">Second</a></p>',
                        "langlinks": [{"lang": "fr", "title": "Article français"}] if language != "fr" else []}}
            elif parsed.path == "/api/rest_v1/page/random/summary":
                result = {"title": "Random Fixture", "content_urls": {"desktop": {
                    "page": "https://zh.wikipedia.org/wiki/Random_Fixture"}}}
            elif parsed.path.startswith("/api/rest_v1/feed/featured/"):
                result = {"tfa": {"title": "Featured Fixture"}}
            elif parsed.path == "/repos/rstacruz/cheatsheets/git/trees/master":
                names = ["README.md", "CONTRIBUTING.md", "index.md", "index@2016.md",
                         "directory", "../nested.md", "dot/child.md", "binary.txt",
                         "rust-tooling.md", "vim.md", "python.md"]
                result = {"tree": [dict(type="tree" if n == "directory" else "blob", path=n) for n in names]
                          + [dict(type="blob", path=f"fixture-{i:03}.md") for i in range(80)]}
            elif parsed.path == "/rstacruz/cheatsheets/master/rust-tooling.md":
                result = ("---\r\ntitle: fixture metadata\r\n---\r\n\r\n## Cargo\r\n"
                          "{: .-one-column}\r\n{% raw %}\r\n\r\n"
                          "| Key | Value |\r\n| --- | --- |\r\n| build | fixture |\r\n\r\n"
                          "```text\r\n{% preserve inside code %}\r\n```")
            else:
                status, result = 404, {"missing": parsed.path}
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
            worker.join(timeout=5)


def test_pins():
    queue = Path(os.environ.get("TEZBAR_PORT_QUEUE", ROOT.parents[1] / "rust-ports-wave1/queue.csv"))
    with queue.open(encoding="utf-8", newline="") as file:
        records = {row["storeId"]: row for row in csv.DictReader(file)}
    for slug, pinned in PINS["ports"].items():
        record = records[pinned["storeId"]]
        assert record["storeUrl"] == pinned["storeUrl"]
        assert record["sourceCommit"] == pinned["sourceCommit"]
        package = manifest(slug)
        assert package["schemaVersion"] == 3 and package["protocolVersion"] == 1
        assert package["id"] == "com.tezbar.native." + slug
        assert package["execution"] == "process" and package["runtime"] == "rust"
        assert {cmd["name"]: cmd["mode"] for cmd in package["commands"]} == pinned["commands"]
        assert all(cmd["runtime"] == "rust" for cmd in package["commands"])


def test_wikipedia(data, origin, requests):
    effects = {name: (lambda _params: {"ok": True}) for name in
               ("host.shell.open", "host.clipboard.write", "host.window.launchCommand")}
    with Process("wikipedia", data, origin, effects) as host:
        result = host.open("search", "search-page", arguments={"title": "A & B"})
        assert titles(result) == ["Fixture & Article", "Second Article"]
        path, params, lang = requests[-1]
        assert path == "/w/api.php" and lang == "en"
        assert params == {"action": ["query"], "list": ["search"], "format": ["json"],
                          "srsearch": ["A & B"], "srlimit": ["9"]}
        initial = action(result, "Show Details", "Fixture & Article")
        changed = host.act("search", dropdown(result), value="zh-tw")
        assert requests[-1][2] == "zh-tw"
        host.act("search", initial, error="no longer available")
        detail = host.act("search", action(changed, "Show Details", "Fixture & Article"))
        assert detail["root"]["type"] == "Detail"
        assert "Owned article content" in detail["root"]["props"]["markdown"]
        assert "https://zh.wikipedia.org/wiki/Second_Article" in detail["root"]["props"]["markdown"]
        host.act("search", action(detail, "Copy URL"))
        assert host.calls[-1] == ("host.clipboard.write", {"text": "https://zh.wikipedia.org/wiki/Fixture_%26_Article"})
        french = host.act("search", action(detail, "Read in French"))
        assert french["title"] == "Article français" and requests[-1][2] == "fr"
        back = host.act("search", french["root"]["props"]["backActionId"])
        assert back["title"] == "Fixture & Article"
        search = host.act("search", back["root"]["props"]["backActionId"])
        assert search["root"]["props"]["searchText"] == "A & B"
        recents = host.search("search", "")
        assert titles(recents) == ["Fixture & Article"]
        assert not titles(host.act("search", action(recents, "Remove Recent Article", "Fixture & Article")))
        assert not titles(host.search("search", "none"))
        host.call("search", "search-text-changed", searchText="http error", error="HTTP 503")
        grid = host.open("grid", "search-page", preferences={"viewType": "grid", "openIn": "browser"},
                         arguments={"title": "grid"})
        assert grid["root"]["type"] == "Grid"
        first_id = rows(grid)[0]["actionIds"][0]
        assert first_id == action(grid, "Open in Browser", "Fixture & Article")
        host.dispose("grid")
        host.request("session.call", sessionId="grid", operation="extension:invoke-action",
                     payload={"actionId": first_id}, error="session")
        assert host.open("random", "random-page", preferences={"openIn": "browser"})["mode"] == "no-view"
        assert host.calls[-1][1]["target"] == "https://zh.wikipedia.org/wiki/Random_Fixture"
        assert host.open("featured", "featured-page")["mode"] == "no-view"
        assert requests[-1][0].endswith(date.today().strftime("/%Y/%m/%d"))
        method, launch = host.calls[-1]
        assert method == "host.window.launchCommand" and launch["commandName"] == "open-page"
        opened = host.open("launch", "open-page", launch=launch["launchContext"])
        assert opened["title"] == "Featured Fixture"
        assert host.open("direct", "open-page", arguments={"title": "Direct Fixture"})["title"] == "Direct Fixture"
        host.open("missing", "open-page", arguments={"title": "Missing"}, error="article unavailable")
    with Process("wikipedia", data, origin) as host:
        assert "Direct Fixture" in titles(host.open("recent", "search-page"))
    with Process("wikipedia", data, origin, TEZBAR_WIKIPEDIA_FIXTURE_ORIGIN="http://192.0.2.1:8000") as host:
        host.open("reject", "search-page", arguments={"title": "fixture"}, error="loopback HTTP origin")


def test_maps(data, origin):
    selection = {"text": "  Fixture &\r\nPark  "}
    effects = {
        "host.shell.open": lambda _: {"ok": True},
        "host.clipboard.write": lambda _: {"ok": True},
        "host.selection.read": lambda _: selection["text"],
        "host.clipboard.read": lambda _: " Fallback\nStation ",
    }
    with Process("google-maps-search", data, origin, effects) as host:
        host.open("quick", "quickSearchMaps", arguments={"query": "Café & Tea #2"})
        assert host.calls[-1][1]["target"].endswith("query=Caf%C3%A9%20%26%20Tea%20%232")
        host.open("home", "travelHome", preferences={"homeAddress": "101 Fixture Rd", "preferredMode": "walking"})
        assert host.calls[-1][1]["target"].endswith("origin=&destination=101%20Fixture%20Rd&travelmode=walking")
        host.open("no-home", "travelHome", error="Enter a destination")
        found = host.open("find", "find")
        assert titles(found) == ["Fixture & Park"]
        assert host.calls[-1][0] == "host.selection.read"
        host.act("find", action(found, "Open in Browser", "Fixture & Park"))
        assert host.calls[-1][1]["target"].endswith("query=Fixture%20%26%20Park")
        selection["text"] = " "
        form = host.open("route", "travelTo", preferences={"useSelected": True, "preferredOrigin": "home"})
        assert [m for m, _ in host.calls[-2:]] == ["host.selection.read", "host.clipboard.read"]
        assert fields(form)["destination"]["defaultValue"] == "Fallback Station"
        assert "originAddress" not in fields(form)
        form = host.act("route", fields(form)["origin"]["actionId"], value="custom")
        assert "originAddress" in fields(form)
        assert all(a["kind"] == "submit-form" for a in form["actions"])
        values = {"destination": "A & B", "origin": "custom", "originAddress": "C # D", "TransportType": "bicycling"}
        host.act("route", action(form, "Copy Directions URL"), **values)
        assert host.calls[-1] == ("host.clipboard.write", {
            "text": "https://www.google.com/maps/dir/?api=1&origin=C%20%23%20D&destination=A%20%26%20B&travelmode=bicycling"})
        host.act("route", action(form, "Open Directions in Browser"), error="Enter a custom",
                 **dict(values, originAddress=""))
        host.act("route", action(form, "Open Directions in Browser"), **dict(values, origin="curloc"))
        assert host.calls[-1][1]["target"].endswith("origin=&destination=A%20%26%20B&travelmode=bicycling")
    with Process("google-maps-search", data, origin, effects) as host:
        recent = host.open("recent", "find", launch={"query": "Any Fixture"})
        assert titles(recent) == ["Any Fixture"] and not host.calls
        recent = host.search("recent", "")
        assert titles(recent) == ["Fixture & Park"]
        again = host.act("recent", action(recent, "Search Again", "Fixture & Park"))
        assert again["root"]["props"]["searchText"] == "Fixture & Park"
        recent = host.search("recent", "")
        assert not titles(host.act("recent", action(recent, "Clear All Searches", "Fixture & Park")))
        hidden = host.open("disabled", "find", preferences={"saveSearchHistory": False}, launch={"query": "Unsaved Fixture"})
        host.act("disabled", action(hidden, "Open in Browser", "Unsaved Fixture"))
        assert not titles(host.search("disabled", ""))


def test_folders(data, origin):
    tree = data / "fixture"
    dest = tree / "Projects" / "Alpha Fixture"
    (dest / "Nested").mkdir(parents=True)
    (tree / ".Hidden Alpha Fixture").mkdir()
    (tree / "Control").mkdir()
    (tree / "Alpha Fixture.txt").write_text("not a directory", encoding="utf-8")
    src = tree / "Control" / "fixture.txt"
    src.write_text("owned fixture", encoding="utf-8")
    other = tree / "Control" / "other.txt"
    other.write_text("owned second fixture", encoding="utf-8")
    paths = [str(src)]
    effects = {"host.selection.read": lambda _: paths,
               **{name: (lambda _params: {"ok": True}) for name in
                  ("host.shell.open", "host.shell.reveal", "host.clipboard.write", "host.quicklinks.create")}}
    prefs = {"searchRoot": str(tree)}
    with Process("folder-search", data, origin, effects) as host:
        assert not titles(host.open("search", "search", preferences=prefs))
        result = host.search("search", "alpha fixture")
        assert titles(result) == ["Alpha Fixture"]
        assert rows(result)[0]["subtitle"] == str(dest)
        host.act("search", action(result, "Copy Path", "Alpha Fixture"))
        assert host.calls[-1] == ("host.clipboard.write", {"text": str(dest)})
        host.act("search", action(result, "Create Quicklink", "Alpha Fixture"))
        assert host.calls[-1] == ("host.quicklinks.create", {"link": str(dest), "name": "Alpha Fixture"})
        result = host.act("search", action(result, "Pin", "Alpha Fixture"))
        pinned = host.act("search", dropdown(result), value="pinned")
        nested = host.act("search", action(pinned, "Enter Folder", "Alpha Fixture"))
        assert titles(nested) == ["Back to Parent View", "Nested"]
        back = host.act("search", nested["root"]["props"]["backActionId"])
        assert titles(back) == ["Alpha Fixture"]
        result = host.open("move", "move", preferences=prefs)
        item = action(result, "Move Selected Files Here", "Alpha Fixture")
        (dest / src.name).write_text("existing fixture", encoding="utf-8")
        paths[:] = [str(other), str(src)]
        host.act("move", item, error="already contains")
        assert src.exists() and other.exists() and not (dest / other.name).exists()
        assert (dest / src.name).read_text(encoding="utf-8") == "existing fixture"
        (dest / src.name).unlink()
        assert host.act("move", item)["mode"] == "no-view"
        assert host.calls[-1] == ("host.shell.open", {"target": str(dest)})
        assert (dest / src.name).read_text(encoding="utf-8") == "owned fixture"
        assert (dest / other.name).exists() and not src.exists() and not other.exists()
        paths.clear()
        host.act("move", item, error="Select up to 128")
    with Process("folder-search", data, origin) as host:
        result = host.open("pinned", "search", preferences=prefs)
        assert titles(result) == ["Alpha Fixture"]
        assert not titles(host.act("pinned", action(result, "Unpin", "Alpha Fixture")))
        assert not titles(host.search("pinned", "unmatched"))


def test_cheatsheets(data, origin, requests):
    with Process("cheatsheets", data, origin, {"host.shell.open": lambda _: True}) as host:
        first = host.open("sheets", "show-cheatsheets")
        assert titles(first)[-1] == "Next Page" and len(rows(first)) == 71
        second = host.act("sheets", action(first, "Next Page", "Next Page"))
        assert "vim" in titles(second) and "README" not in titles(second)
        assert "Previous Page" in titles(second) and "directory" not in titles(second)
        result = host.search("sheets", "rust tooling")
        assert titles(result) == ["rust-tooling"]
        detail = host.act("sheets", action(result, "Open Cheatsheet", "rust-tooling"))
        md = detail["root"]["props"]["markdown"]
        assert md.startswith("# Rust Tooling") and "## Cargo" in md
        assert "fixture metadata" not in md and "{: .-one-column}" not in md and "{% raw %}" not in md
        assert "```\n| Key | Value |" in md and "{% preserve inside code %}" in md
        assert requests[-1][0] == "/rstacruz/cheatsheets/master/rust-tooling.md"
        host.act("sheets", action(detail, "Open in Browser"))
        assert host.calls[-1][1]["target"] == "https://devhints.io/rust-tooling"
        restored = host.act("sheets", detail["root"]["props"]["backActionId"])
        assert titles(restored) == ["rust-tooling"]
        missing = host.search("sheets", "vim")
        host.act("sheets", action(missing, "Open Cheatsheet", "vim"), error="HTTP 404")
        assert not titles(host.search("sheets", "no matches"))
        assert sum(path.endswith("/git/trees/master") for path, *_ in requests) == 1


if __name__ == "__main__":
    test_pins()
    scratch = ROOT / "target"
    scratch.mkdir(exist_ok=True)
    with TemporaryDirectory(prefix="fixtures-", dir=scratch) as directory, fixture_server() as (origin, requests):
        data = Path(directory)
        test_wikipedia(data / "wiki", origin, requests)
        print("Wikipedia: PASS")
        test_maps(data / "maps", origin)
        print("Google Maps Search: PASS")
        (data / "folders").mkdir()
        test_folders(data / "folders", origin)
        print("Folder Search: PASS")
        test_cheatsheets(data / "sheets", origin, requests)
        print("Cheatsheets: PASS")
    print("All 11 pinned commands passed beta.24 JSONL fixture checks.")
