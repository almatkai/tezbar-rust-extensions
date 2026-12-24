"""Drive the four packaged Rust processes with synthetic beta.24 host effects."""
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
BINS = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else (
    ROOT.parents[1] / "rust-ports-wave4/search-reference/target/debug"
)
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
        self.env = dict(os.environ, TEZBAR_SEARCH_BROWSER_FIXTURE_ORIGIN=origin)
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
                if isinstance(result, Exception):
                    self.send(dict(type="response", id=frame["id"], error={"code": "host-error", "message": str(result)}))
                else:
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


QUERY = "C++ & テスト/#? % {}"
CHROME = {"name": "Google Chrome", "path": r"C:\Apps\Google Chrome.lnk"}
FIREFOX = {"name": "Firefox", "path": r"C:\Apps\Firefox.exe"}
SAFARI = {"name": "Safari", "path": "/Applications/Safari.app", "bundleId": "com.apple.Safari"}


@contextmanager
def providers():
    requests = []

    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            url = urlsplit(self.path)
            params = parse_qs(url.query)
            query = params.get("term", params.get("q", [""]))[0]
            requests.append((url.path, params, url.query))
            if query == "decline":
                self.send_error(429)
                return
            if query == "redirect":
                self.send_response(302)
                self.send_header("Location", "/unexpected")
                self.end_headers()
                return
            if query == "oversize":
                content = b"x" * (256 * 1024 + 1)
            elif url.path == "/ac/" and "type" not in params:
                content = json.dumps([{"phrase": query + " guide"}, {"phrase": query},
                                      {"phrase": "x" * 2000}]).encode()
            elif url.path == "/ac/" and params["type"] == ["list"]:
                content = json.dumps([query, [query, "Rock &amp; Roll"]]).encode()
            elif url.path == "/complete/search" and params["output"] == ["toolbar"]:
                content = b'<toplevel><CompleteSuggestion><suggestion data="A &amp; B &#9731; &quot;rocks&quot;"/></CompleteSuggestion></toplevel>'
            elif url.path == "/v0/autocomplete-extra":
                content = json.dumps({"results": [{"term": query, "preview": "A fixture definition."}]}).encode()
            elif url.path == "/v0/define":
                content = json.dumps({"list": [{"defid": 42, "definition": "An example of [a & b] and <img src=x>.",
                                           "example": "First line\nSecond line [C++]",
                                           "author": "Fixture Author", "written_on": "2022-03-05T01:00:00Z",
                                           "thumbs_up": 13, "thumbs_down": 2}]}).encode()
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)

    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}", requests
        finally:
            server.shutdown()
            thread.join(5)


def pins_match():
    queue = json.loads((ROOT.parents[1] / "docs/rust-ports-store/PORTING-QUEUE.json").read_text(encoding="utf-8"))
    items = {item["storeId"]: item for item in queue["entries"]}
    for pin in PINS:
        slug = pin["slug"]
        entry = items[pin["storeId"]]
        for key in ("slug", "storeId", "title", "storeUrl", "sourcePath", "sourceCommit", "ordinaryCommandIds"):
            assert pin[key] == entry[key], (pin, key)
        native = manifest(slug)
        upstream = json.loads((ROOT / slug / "upstream/package.json").read_text(encoding="utf-8"))
        assert native["replaces"] == ["raycast." + slug, pin["storeId"]]
        assert native["repository"] == pin["sourceUrl"] and native["name"] == pin["title"]
        assert {"Windows", "macOS"} == set(native["platforms"])
        assert {c["name"]: c["mode"] for c in native["commands"]} == pin["ordinaryModes"] == {
            c["name"]: c["mode"] for c in upstream["commands"]
        }
        for command in native["commands"]:
            source = next(item for item in upstream["commands"] if item["name"] == command["name"])
            assert command.get("arguments", []) == source.get("arguments", [])
            assert command["launcher"]["id"] == f"extcmd:raycast.{slug}:{source['name']}"
            assert all(pref in native["preferences"] for pref in source.get("preferences", []))
        assert all(pref in native["preferences"] for pref in upstream.get("preferences", []))
        assert (ROOT / slug / native["icon"]).is_file()
        assert "MIT License" in (ROOT / slug / "licenses/RAYCAST-LICENSE").read_text()
    print("PASS pinned Store identities, command contracts, preferences, resources and licenses")


def duck(root, origin, requests):
    slug = "duck-duck-go-search"
    host = {"confirm": 0, "open": True}
    effects = {
        "host.shell.open": lambda p: {"ok": host["open"]},
        "host.clipboard.write": lambda p: None,
        "host.dialog.confirm": lambda p: {"response": host["confirm"]},
        "host.window.visibility": lambda p: {"ok": True},
    }
    with Process(slug, root, origin, effects) as p:
        p.open("main", "index")
        view = p.search("main", QUERY)
        assert titles(view) == [QUERY, QUERY + " guide"], view
        assert requests[-1][1]["q"] == [QUERY]
        p.act("main", action(view, "Copy URL to Clipboard", QUERY))
        copied = p.calls[-1][1]["text"]
        assert "%2B%2B%20%26%20" in copied and "%23%3F%20%25%20%7B%7D" in copied
        assert parse_qs(urlsplit(copied).query) == {"q": [QUERY]}
        p.act("main", action(view, "Copy Suggestion to Clipboard", QUERY))
        assert p.calls[-1][1] == {"text": QUERY}
        host["open"] = False
        p.act("main", action(view, "Open in Browser", QUERY), error="could not open")
        assert not (root / "duckduckgo-search/storage.json").exists()
        host["open"] = True
        p.act("main", action(view, "Open in Browser", QUERY))
        assert p.calls[-2:] == [
            ("host.shell.open", {"target": copied}), ("host.window.visibility", {"visible": False})
        ]
        view = p.search("main", "!w a/b & 100%")
        p.act("main", action(view, "Open in Browser", "!w a/b & 100%"))
        assert p.calls[-2][1]["target"] == "https://en.wikipedia.org/wiki/a%2Fb%20%26%20100%25"
        view = p.search("main", "!gh")
        p.act("main", action(view, "Open in Browser", "!gh"))
        assert p.calls[-2][1]["target"] == "https://github.com/"
        for query in ("decline", "redirect", "oversize"):
            view = p.search("main", query)
            assert titles(view) == [query, "Suggestions unavailable"]
            assert action(view, "Open in Browser", query)
        assert all(path != "/unexpected" for path, *_ in requests)
    with Process(slug, root, origin, effects) as p:
        view = p.open("disabled", "index", preferences={"rememberSearchHistory": False})
        assert titles(view) == []
        view = p.search("disabled", "private fixture")
        p.act("disabled", action(view, "Open in Browser", "private fixture"))
        view = p.open("main", "index")
        assert titles(view) == ["!gh", "!w a/b & 100%", QUERY]
        assert p.act("main", action(view, "Clear All History"))["mode"] == "unchanged"
        assert p.calls[-1][1]["buttons"] == ["Cancel", "Delete"]
        view = p.act("main", action(view, "Remove from History", "!gh"))
        assert titles(view) == ["!w a/b & 100%", QUERY]
        host["confirm"] = 1
        view = p.act("main", action(view, "Clear All History"))
        assert titles(view) == []
        assert p.open("fresh", "index")["root"]["children"][0]["type"] == "List.EmptyView"
        p.call("fresh", "search-text-changed", searchText="x" * 1025, error="1024 bytes")
    print("PASS DuckDuckGo executable encoding, history, confirmation, provider declines and response bounds")


def urban(root, origin, requests):
    effects = {"host.shell.open": lambda p: True, "host.clipboard.write": lambda p: {"ok": True}}
    with Process("urban-dictionary", root, origin, effects) as p:
        view = p.open("main", "index", arguments={"query": QUERY})
        assert titles(view) == [QUERY]
        assert requests[-1][0] == "/v0/autocomplete-extra" and requests[-1][1]["term"] == [QUERY]
        assert "C%2B%2B+%26+" in requests[-1][2]
        p.act("main", action(view, "Copy Term to Clipboard", QUERY))
        assert p.calls[-1][1] == {"text": QUERY}
        view = p.act("main", action(view, "See Results", QUERY))
        assert requests[-1][0] == "/v0/define" and requests[-1][1]["term"] == [QUERY]
        detail = view["root"]["children"][0]["children"][0]
        md = detail["props"]["markdown"]
        assert "term=a%20%26%20b" in md and "term=C%2B%2B" in md and "\\<img" in md
        assert [n["props"]["text"] for n in detail["children"][0]["children"]] == [
            "13", "2", "Fixture Author", "2022-03-05"
        ]
        p.act("main", action(view, "Open in Browser"))
        assert parse_qs(urlsplit(p.calls[-1][1]["target"]).query) == {"term": [QUERY]}
        view = p.act("main", view["root"]["props"]["backActionId"])
        assert titles(view) == [QUERY]
        view = p.search("main", "decline")
        assert "429" in view["root"]["children"][0]["props"]["title"]
        assert titles(p.search("main", "")) == []
    print("PASS Urban Dictionary executable argument, request encoding, details, browser/copy and failure")


def sites(root, origin, requests):
    flags = {"confirm": False}
    effects = {
        "host.clipboard.read": lambda p: {"text": QUERY},
        "host.shell.open": lambda p: True,
        "host.dialog.confirm": lambda p: {"response": int(flags["confirm"])},
    }
    with Process("any-website-search", root, origin, effects) as p:
        n = len(requests)
        view = p.open("none", "search-any-site", preferences={"searchSuggestionsProvider": "__NONE__",
                                                             "prefillFromClipboard": True})
        assert titles(view) == [QUERY] and p.calls == [("host.clipboard.read", {"format": "text"})]
        p.act("none", action(view, "Search on Google", QUERY))
        assert parse_qs(urlsplit(p.calls[-1][1]["target"]).query) == {"q": [QUERY]}
        assert len(requests) == n
        view = p.search("none", "https://example.invalid/a?x=y")
        p.act("none", action(view, "Open URL"))
        assert p.calls[-1][1]["target"] == "https://example.invalid/a?x=y"
        for invalid in ("file:///secret", "javascript:alert(1)", "https://user:password@example.invalid/"):
            view = p.search("none", invalid)
            assert [a["title"] for a in view["actions"]] == ["Manage Sites"]
        view = p.act("none", action(view, "Manage Sites"))
        assert len(titles(view)) == 8 and "Google" in titles(view)
        view = p.act("none", action(view, "Add New Site"))
        save = view["root"]["props"]["submitActionId"]
        for invalid in ("file:///{}", "https://{}.invalid/search", "https://example.invalid/no-placeholder"):
            p.act("none", save, title="Fixture Site", url=invalid, default=True, error="valid HTTP")
        view = p.act("none", save, title="Fixture Site", url="https://example.invalid/wiki/{}?keep=1",
                     default=True)
        assert "Fixture Site" in titles(view)
        view = p.act("none", action(view, "Edit Site", "Fixture Site"))
        view = p.act("none", view["root"]["props"]["submitActionId"], title="Edited Site",
                     url="https://example.invalid/wiki/{}?keep=1", default=True)
        view = p.act("none", action(view, "Back to Search"))
        view = p.search("none", QUERY)
        p.act("none", action(view, "Search on Edited Site", QUERY))
        target = p.calls[-1][1]["target"]
        assert target == "https://example.invalid/wiki/C%2B%2B%20%26%20%E3%83%86%E3%82%B9%E3%83%88%2F%23%3F%20%25%20%7B%7D?keep=1"
        view = p.open("ddg", "search-any-site", preferences={"interpretDdgBangs": True})
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "Edited Site"
        view = p.act("ddg", dropdown(view), value="DuckDuckGo")
        view = p.search("ddg", "!w " + QUERY)
        assert requests[-1][1] == {"q": [QUERY], "type": ["list"]}
        assert titles(view) == ["!w " + QUERY, "!w Rock & Roll"]
        p.act("ddg", action(view, "Search on DuckDuckGo", "!w Rock & Roll"))
        assert parse_qs(urlsplit(p.calls[-1][1]["target"]).query) == {"q": ["!w Rock & Roll"]}
        view = p.open("google", "search-any-site", preferences={"searchSuggestionsProvider": "google"})
        view = p.search("google", QUERY)
        assert titles(view) == [QUERY, 'A & B ☃ "rocks"']
        assert requests[-1][1] == {"q": [QUERY], "output": ["toolbar"]}
        view = p.search("google", "decline")
        assert titles(view) == ["decline", "Suggestions unavailable"]
        p.act("google", action(view, "Search on Edited Site", "decline"))
        view = p.act("google", action(view, "Manage Sites"))
        delete = action(view, "Delete Site", "Edited Site")
        assert p.act("google", delete)["mode"] == "unchanged"
        flags["confirm"] = True
        view = p.act("google", delete)
        assert "Edited Site" not in titles(view)
        assert "Edited Site" not in (root / "website-search/storage.json").read_text()
    print("PASS Universal Website Search executable providers, bangs, clipboard, URL encoding, site CRUD and confirmation")


def browser(root, origin):
    flags = {"select": QUERY, "clip": "https://example.invalid/a%2Fb?x=1%26y", "confirm": 0,
             "apps": [CHROME, FIREFOX, SAFARI, {"name": "Notepad", "path": r"C:\Apps\Notepad.exe"}],
             "open": True, "tray": None, "retain": True}

    def tray_set(params):
        flags["tray"] = params
        return True

    effects = {
        "host.apps.list": lambda p: flags["apps"],
        "host.selection.read": lambda p: flags["select"],
        "host.clipboard.read": lambda p: flags["clip"],
        "host.shell.openWithApp": lambda p: {"ok": flags["open"]},
        "host.shell.open": lambda p: {"ok": flags["open"]},
        "host.dialog.confirm": lambda p: {"response": flags["confirm"]},
        "host.window.visibility": lambda p: None,
        "host.tray.set": tray_set,
        "host.tray.remove": lambda p: True,
        "host.background.retain": lambda p: {"retained": flags["retain"], "key": p["key"]},
        "host.settings.open": lambda p: True,
    }
    slug = "open-link-in-specific-browser"
    with Process(slug, root, origin, effects) as p:
        view = p.open("picker", slug, preferences={"layout": "Grid", "columns": "5", "itemInset": "md",
                                                  "surfEngine": "Brave"})
        assert titles(view) == ["Firefox", "Google Chrome", "Safari"] and view["root"]["type"] == "Grid"
        assert view["root"]["props"]["columns"] == 5 and view["root"]["props"]["inset"] == "md"
        assert [name for name, _ in p.calls] == ["host.apps.list", "host.selection.read"]
        launch = action(view, "Search in Google Chrome", "Google Chrome")
        p.act("picker", launch)
        opened = p.calls[-1][1]
        assert p.calls[-1][0] == "host.shell.openWithApp" and opened["appPath"] == CHROME["path"]
        assert urlsplit(opened["path"]).netloc == "search.brave.com"
        assert parse_qs(urlsplit(opened["path"]).query) == {"q": [QUERY]}
        flags["open"] = False
        p.act("picker", launch, error="could not open Google Chrome")
        flags["open"] = True
        flags["apps"].remove(CHROME)
        p.act("picker", launch, error="no longer installed")
        assert p.calls[-1][0] == "host.apps.list"
        flags["apps"].append(CHROME)
        flags["select"] = RuntimeError("No desktop text selected")
        view = p.act("picker", action(view, "Refresh Link"))
        p.act("picker", action(view, "Open in Firefox", "Firefox"))
        assert p.calls[-1][1] == {"appPath": FIREFOX["path"], "path": flags["clip"]}
        hide = action(view, "Hide Browser", "Firefox")
        assert p.act("picker", hide)["mode"] == "unchanged"
        flags["confirm"] = 1
        view = p.act("picker", hide)
        assert "Firefox" not in titles(view)
        view = p.act("picker", action(view, "Show Hidden Browsers"))
        assert "Firefox" in titles(view)
        view = p.act("picker", action(view, "Unhide Browser", "Firefox"))
        assert "Firefox" in titles(view)
        flags["select"] = "example.invalid/path?a=1"
        assert p.open("selected", "open-selected-link")["mode"] == "no-view"
        assert p.calls[-3:] == [
            ("host.window.visibility", {"visible": False}),
            ("host.selection.read", {"kind": "text"}),
            ("host.shell.open", {"target": "https://example.invalid/path?a=1"}),
        ]
        flags["select"] = " "
        assert "No text selected" in p.open("blank", "open-selected-link")["message"]
        assert p.calls[-1][0] == "host.selection.read"
        flags["select"] = "javascript:alert(1)"
        p.open("invalid", "open-selected-link", error="valid HTTP")
        view = p.open("invalid-picker", slug, preferences={"layout": "List"})
        assert view["root"]["type"] == "List" and not any(a["title"].startswith("Open in ") for a in view["actions"])
        flags["apps"].clear()
        view = p.open("missing", slug)
        assert view["root"]["children"][0]["props"]["title"] == "No compatible browsers found"
        flags["apps"] = [CHROME, FIREFOX]
        index = len(p.calls)
        assert p.open("tray", "open-link-from-menubar", preferences={"surfEngine": "Bing"})["mode"] == "no-view"
        assert [name for name, _ in p.calls[index:]] == ["host.apps.list", "host.tray.set", "host.background.retain"]
        tray = flags["tray"]
        chrome = next(item["id"] for item in tray["items"] if item["title"] == "Google Chrome")
        flags["select"] = QUERY
        p.request("background.event", resourceId=tray["resourceId"], actionId=chrome)
        assert p.calls[-1][1]["appPath"] == CHROME["path"]
        url = urlsplit(p.calls[-1][1]["path"])
        assert url.netloc == "www.bing.com" and parse_qs(url.query) == {"q": [QUERY]}
        p.request("background.activate", key=tray["resourceId"], data={"surfEngine": "Baidu"})
        p.request("background.event", resourceId=tray["resourceId"], actionId=chrome, error="no longer available")
        tray = flags["tray"]
        chrome = next(item["id"] for item in tray["items"] if item["title"] == "Google Chrome")
        flags["apps"].remove(CHROME)
        p.request("background.event", resourceId=tray["resourceId"], actionId=chrome, error="no longer available")
        flags["retain"] = False
        p.open("unretained", "open-link-from-menubar", error="could not keep")
        assert p.calls[-1] == ("host.tray.remove", {"resourceId": tray["resourceId"]})
    print("PASS browser executable view, no-view and menu-bar modes, host selection/fallback, confirmations and missing apps")


def main():
    pins_match()
    with TemporaryDirectory(prefix="tezbar-search-browser-fixtures-") as folder, providers() as (origin, requests):
        root = Path(folder)
        duck(root / "duck", origin, requests)
        urban(root / "urban", origin, requests)
        sites(root / "sites", origin, requests)
        browser(root / "browser", origin)
        with Process("duck-duck-go-search", root / "invalid-origin", "http://localhost:1") as p:
            p.open("origin", "index", preferences={"rememberSearchHistory": False})
            assert titles(p.search("origin", "fixture")) == ["fixture", "Suggestions unavailable"]
    print("PASS all four native executables")


if __name__ == "__main__":
    main()

