"""Exercise all three reference-catalogs binaries over beta.24 JSONL and local HTTP fixtures."""
import argparse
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
REPO_ROOT = ROOT.parents[1]
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"


def load_manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))


class Process:
    def __init__(self, slug, bins, data, effects=None, **environment):
        self.slug = slug
        self.data = data
        self.data.mkdir(parents=True, exist_ok=True)
        self.manifest = load_manifest(slug)
        self.effects = effects or {}
        self.calls = []
        self.frames = Queue()
        suffix = ".exe" if os.name == "nt" else ""
        self.executable = bins / (slug + suffix)
        self.env = dict(os.environ)
        self.env.update(environment)

    def __enter__(self):
        self.pipe = subprocess.Popen(
            [str(self.executable)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            env=self.env,
        )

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
            assert self.request(
                "initialize",
                protocol=1,
                extensionId=hello["id"],
                packageDir=str(ROOT / self.slug),
                dataDir=str(self.data),
                tempDir=str(self.data),
                platform=TARGET,
                reason="command",
                grantedCapabilities=self.manifest["capabilities"],
            )["ready"]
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
                assert (
                    host_method in self.manifest["capabilities"]
                    or host_method.removeprefix("host.") in self.manifest["capabilities"]
                ), frame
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
        return self.request(
            "session.open",
            sessionId=session,
            commandName=command,
            argumentValues=arguments or {},
            preferences=preferences or {},
            launchContext=launch or {},
            error=error,
        )

    def call(self, session, operation, *, error=None, **payload):
        return self.request(
            "session.call",
            sessionId=session,
            operation="extension:" + operation,
            payload=payload,
            error=error,
        )

    def act(self, session, action_id, *, error=None, **values):
        return self.call(
            session, "invoke-action", actionId=action_id, formValues=values, error=error
        )

    def search(self, session, text):
        return self.call(session, "search-text-changed", searchText=text)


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
        options = [a for a in options if a["id"] in item.get("actionIds", [])]
    return next(a["id"] for a in options if a["title"] == title)


def check_pins_and_identities(bins):
    pins = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    queue_csv = REPO_ROOT / "rust-ports-wave1/queue.csv"
    with queue_csv.open(encoding="utf-8", newline="") as f:
        csv_rows = {row["storeId"]: row for row in csv.DictReader(f)}

    queue_json = json.loads(
        (REPO_ROOT / "docs/rust-ports-store/PORTING-QUEUE.json").read_text(encoding="utf-8")
    )
    entries = queue_json if isinstance(queue_json, list) else queue_json.get("entries", [])
    if not entries and isinstance(queue_json, dict):
        for v in queue_json.values():
            if isinstance(v, list):
                entries = v
                break
    json_rows = {e["storeId"]: e for e in entries if isinstance(e, dict) and "storeId" in e}

    suffix = ".exe" if os.name == "nt" else ""
    for slug, pin in pins["sources"].items():
        csv_row = csv_rows[pin["storeId"]]
        json_row = json_rows[pin["storeId"]]
        assert csv_row["storeUrl"] == pin["storeUrl"], slug
        assert csv_row["sourceCommit"] == pin["sourceCommit"], slug
        assert json_row["sourcePath"] == pin["sourcePath"], slug

        manifest = load_manifest(slug)
        assert manifest["schemaVersion"] == 3 and manifest["protocolVersion"] == 1
        assert manifest["id"] == pin["nativeId"]
        assert manifest["runtime"] == "rust" and manifest["execution"] == "process"
        assert manifest["platforms"] == pin["portPlatforms"], slug
        assert {c["name"]: c["mode"] for c in manifest["commands"]} == pin["commands"], slug
        assert all(
            c["launcher"]["id"] == f"extcmd:raycast.{slug}:{c['name']}"
            for c in manifest["commands"]
        )

        exe = bins / f"{slug}{suffix}"
        assert exe.is_file(), f"Missing binary {exe}"
        info = json.loads(
            subprocess.check_output([str(exe), "--protocol-info"], text=True, timeout=15)
        )
        assert info["id"] == manifest["id"]
        assert info["version"] == manifest["version"]
        assert info["protocol"] == 1
        assert set(info["commands"]) == set(pin["commands"].keys())
        self_test = subprocess.run(
            [str(exe), "--self-test"], capture_output=True, text=True, timeout=15
        )
        assert self_test.returncode == 0, self_test.stderr


@contextmanager
def http_fixture(handler_cls):
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler_cls)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}"
    finally:
        server.shutdown()
        server.server_close()


def test_amazon_search(bins, data):
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            parsed = urlsplit(self.path)
            params = parse_qs(parsed.query)
            requests.append((parsed.path, params))
            if parsed.path != "/suggestions":
                self.send_response(404)
                self.end_headers()
                return
            prefix = params.get("prefix", [""])[0]
            if prefix == "trigger-500":
                self.send_response(500)
                self.end_headers()
                return
            if prefix == "desk":
                body = {"suggestions": [{"value": "desk mat"}, {"value": "desk"}]}
            else:
                body = {
                    "suggestions": [
                        {"value": f"{prefix} paperwhite"},
                        {"value": f"{prefix} scribe"},
                    ]
                }
            payload = json.dumps(body).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    confirm_response = {"response": 0}
    effects = {
        "host.shell.open": lambda _: {"ok": True},
        "host.dialog.confirm": lambda _: dict(confirm_response),
    }

    with http_fixture(Handler) as origin:
        with Process(
            "amazon-search",
            bins,
            data,
            effects=effects,
            TEZBAR_AMAZON_FIXTURE_ORIGIN=origin,
        ) as p:
            initial = p.open("a1", "index", preferences={"top_level_domain": "de"})
            assert initial["root"]["type"] == "List"
            empty = initial["root"]["children"][0]
            assert empty["type"] == "List.EmptyView"
            assert empty["props"]["title"] == "What's on your shopping list?"

            # Search prepends exact query when not already in suggestions
            s1 = p.search("a1", "kindle")
            assert requests[-1][1]["mid"] == ["A1PA6795UKMFR9"]
            assert titles(s1) == ["kindle", "kindle paperwhite", "kindle scribe"]

            # Open suggestion records recent search and calls host.shell.open
            s1 = p.act("a1", action(s1, "Open in Browser", "kindle paperwhite"))
            assert p.calls[-1] == (
                "host.shell.open",
                {"target": "https://www.amazon.de/s?k=kindle%20paperwhite"},
            )

            # Search where exact query is already included avoids duplication
            s2 = p.search("a1", "desk")
            assert titles(s2) == ["desk mat", "desk"]
            p.act("a1", action(s2, "Open in Browser", "desk mat"))

            # HTTP 500 degrades to the typed search term
            s500 = p.search("a1", "trigger-500")
            assert titles(s500) == ["trigger-500"]

            # Clearing search shows recent searches most-recent-first
            cleared = p.search("a1", "")
            assert cleared["root"]["children"][0]["props"]["title"] == "Recent Searches"
            assert titles(cleared) == ["desk mat", "kindle paperwhite"]

            # Remove one search item
            after_remove = p.act(
                "a1", action(cleared, "Remove Search Item", "kindle paperwhite")
            )
            assert titles(after_remove) == ["desk mat"]

            # Cancel clear history
            confirm_response["response"] = 0
            assert (
                p.act("a1", action(after_remove, "Clear Search History", "desk mat"))["mode"]
                == "unchanged"
            )

            # Confirm clear history
            confirm_response["response"] = 1
            after_clear = p.act(
                "a1", action(after_remove, "Clear Search History", "desk mat")
            )
            assert after_clear["root"]["children"][0]["type"] == "List.EmptyView"

            # Add one search to verify persistence across process restart
            s3 = p.search("a1", "coffee")
            p.act("a1", action(s3, "Open in Browser", "coffee"))

        with Process(
            "amazon-search",
            bins,
            data,
            effects=effects,
            TEZBAR_AMAZON_FIXTURE_ORIGIN=origin,
        ) as p:
            reopened = p.open("a2", "index", preferences={"top_level_domain": "com"})
            assert titles(reopened) == ["coffee"]


def test_mac_app_store_search(bins, data):
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            parsed = urlsplit(self.path)
            params = parse_qs(parsed.query)
            requests.append((parsed.path, params))
            if parsed.path != "/search":
                self.send_response(404)
                self.end_headers()
                return
            term = params.get("term", [""])[0]
            if term == "http-error":
                self.send_response(503)
                self.end_headers()
                return
            if term == "no-match":
                body = {"resultCount": 0, "results": []}
            else:
                body = {
                    "resultCount": 3,
                    "results": [
                        {
                            "bundleId": "com.apple.dt.Xcode",
                            "trackName": "Xcode",
                            "description": "Developer\nTools\tIDE",
                            "sellerName": "Apple",
                            "trackViewUrl": "https://apps.apple.com/us/app/xcode/id497799835?mt=12",
                            "artistViewUrl": "https://apps.apple.com/us/developer/apple/id284417353?mt=12",
                            "artworkUrl60": "https://is1-ssl.mzstatic.com/image/thumb/Xcode60.png",
                        },
                        {
                            "bundleId": "com.example.Notes",
                            "trackName": "Simple Notes",
                            "description": "Lightweight notes",
                            "sellerName": "Indie Dev",
                            "trackViewUrl": "https://apps.apple.com/us/app/simple-notes/id123456?mt=12",
                        },
                        {
                            "bundleId": "bad.xss",
                            "trackName": "Bad App",
                            "trackViewUrl": "javascript:alert(1)",
                        },
                    ],
                }
            payload = json.dumps(body).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    effects = {
        "host.shell.open": lambda _: {"ok": True},
        "host.clipboard.write": lambda _: {"ok": True},
    }

    with http_fixture(Handler) as origin:
        with Process(
            "mac-app-store-search",
            bins,
            data,
            effects=effects,
            TEZBAR_MAC_APP_STORE_FIXTURE_ORIGIN=origin,
        ) as p:
            initial = p.open("m1", "index")
            assert initial["root"]["children"][0]["type"] == "List.EmptyView"

            res = p.search("m1", "xcode")
            assert requests[-1][1]["media"] == ["software"]
            assert requests[-1][1]["entity"] == ["macSoftware"]
            assert requests[-1][1]["term"] == ["xcode"]
            assert titles(res) == ["Xcode", "Simple Notes"]
            xcode = rows(res)[0]
            assert xcode["subtitle"] == "Developer Tools IDE"
            assert xcode["accessories"][0]["text"] == "Apple"

            p.act("m1", action(res, "Open in App Store", "Xcode"))
            assert p.calls[-1] == (
                "host.shell.open",
                {"target": "https://apps.apple.com/us/app/xcode/id497799835?mt=12"},
            )
            copy_id_res = p.act("m1", action(res, "Copy ID to Clipboard", "Xcode"))
            assert p.calls[-1] == ("host.clipboard.write", {"text": "com.apple.dt.Xcode"})
            assert copy_id_res["effects"][0]["kind"] == "hud"

            p.act("m1", action(res, "Copy URL to Clipboard", "Xcode"))
            assert p.calls[-1] == (
                "host.clipboard.write",
                {"text": "https://apps.apple.com/us/app/xcode/id497799835?mt=12"},
            )
            p.act("m1", action(res, "Open Author Page in App Store", "Xcode"))
            assert p.calls[-1] == (
                "host.shell.open",
                {"target": "https://apps.apple.com/us/developer/apple/id284417353?mt=12"},
            )

            empty = p.search("m1", "no-match")
            assert empty["root"]["children"][0]["type"] == "List.EmptyView"
            assert empty["root"]["children"][0]["props"]["title"] == "No Apps Found"

            err = p.search("m1", "http-error")
            assert err["root"]["children"][0]["type"] == "List.EmptyView"
            assert err["root"]["children"][0]["props"]["title"] == "Search Failed"
            assert err["effects"][0]["style"] == "failure"


def test_lucide_icons(bins, data):
    nodes = {
        "home": [
            ["path", {"d": "M3 9l9-7 9 7v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"}],
            ["polyline", {"points": "9 22 9 12 15 12 15 22"}],
        ],
        "alarm-clock-check": [
            ["circle", {"cx": "12", "cy": "13", "r": "8"}],
            ["path", {"d": "m9 13 2 2 4-4"}],
        ],
        "evil": [["script", {"type": "text/javascript"}]],
    }
    tags = {"home": ["house", "main"], "alarm-clock-check": ["timer"], "evil": ["bad"]}
    categories = {"home": ["buildings"], "alarm-clock-check": ["time"], "evil": ["security"]}
    for i in range(88):
        name = f"zz-icon-{i:03d}"
        nodes[name] = [["circle", {"cx": "12", "cy": "12", "r": str(1 + (i % 8))}]]
        tags[name] = ["generated"]
        categories[name] = ["shapes"]

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            mapping = {
                "/api/icon-nodes": nodes,
                "/api/tags": tags,
                "/api/categories": categories,
            }
            if self.path not in mapping:
                self.send_response(404)
                self.end_headers()
                return
            payload = json.dumps(mapping[self.path]).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

    effects = {
        "host.clipboard.write": lambda _: {"ok": True},
        "host.clipboard.pasteText": lambda _: {"ok": True},
        "host.shell.open": lambda _: {"ok": True},
    }

    with http_fixture(Handler) as origin:
        with Process(
            "lucide-icons",
            bins,
            data,
            effects=effects,
            TEZBAR_LUCIDE_FIXTURE_ORIGIN=origin,
        ) as p:
            grid = p.open(
                "l1",
                "index",
                preferences={"primaryAction": "copy-svg", "pascalCaseName": True},
            )
            assert grid["root"]["type"] == "Grid"
            assert grid["root"]["props"]["columns"] == 8
            assert grid["root"]["props"]["__hasMore"] is True
            assert len(rows(grid)) == 80
            assert "evil" not in titles(grid)

            # Verify SVG data URI on first item
            first_row = rows(grid)[0]
            dark_uri = first_row["content"]["value"]["source"]["dark"]
            assert dark_uri.startswith("data:image/svg+xml;base64,")

            # Pagination load-more reveals remaining icons
            more = p.call("l1", "load-more")
            assert len(rows(more)) == 90
            assert more["root"]["props"]["__hasMore"] is False

            # Change color via searchBarAccessory List.Dropdown
            accessory = more["root"]["props"]["searchBarAccessory"]
            assert accessory["type"] == "List.Dropdown"
            red_grid = p.act("l1", accessory["props"]["actionId"], value="Red")
            red_uri = rows(red_grid)[0]["content"]["value"]["source"]
            red_svg = base64.b64decode(red_uri.split(",", 1)[1]).decode("utf-8")
            assert 'stroke="#FF453A"' in red_svg

            # Search by tag ("house" -> "home")
            found = p.search("l1", "house")
            assert titles(found) == ["home"]
            home_row = rows(found)[0]
            first_action = next(
                a for a in found["actions"] if a["id"] == home_row["actionIds"][0]
            )
            assert first_action["title"] == "Copy SVG"

            # Copy SVG preserves stroke="currentColor" and class="lucide lucide-home"
            p.act("l1", action(found, "Copy SVG", "home"))
            copied_svg = p.calls[-1][1]["text"]
            assert 'stroke="currentColor"' in copied_svg
            assert 'class="lucide lucide-home"' in copied_svg

            # Copy Name respects pascalCaseName=True
            p.act("l1", action(found, "Copy Name", "home"))
            assert p.calls[-1] == ("host.clipboard.write", {"text": "Home"})

            # Paste SVG
            p.act("l1", action(found, "Paste SVG", "home"))
            assert p.calls[-1][0] == "host.clipboard.pasteText"
            assert 'class="lucide lucide-home"' in p.calls[-1][1]["text"]

            # Copy Component
            p.act("l1", action(found, "Copy Component", "home"))
            assert p.calls[-1] == ("host.clipboard.write", {"text": "<Home />"})

            # Open In Browser
            p.act("l1", action(found, "Open In Browser", "home"))
            assert p.calls[-1] == (
                "host.shell.open",
                {"target": "https://lucide.dev/api/icons/home"},
            )

            # Empty search state
            empty = p.search("l1", "nonexistent-icon-xyz")
            assert empty["root"]["children"][0]["type"] == "Grid.EmptyView"

    # Restart offline (server closed) and verify 24h store cache works
    with Process("lucide-icons", bins, data, effects=effects) as p:
        cached = p.open("l2", "index")
        assert len(rows(cached)) == 80
        found = p.search("l2", "timer")
        assert titles(found) == ["alarm-clock-check"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("bins", nargs="?", type=Path, default=ROOT / "target/debug")
    args = parser.parse_args()
    bins = args.bins.resolve()
    check_pins_and_identities(bins)
    with TemporaryDirectory(prefix="tezbar-ref-catalogs-test-") as tmp:
        root = Path(tmp)
        test_amazon_search(bins, root / "amazon-search")
        test_mac_app_store_search(bins, root / "mac-app-store-search")
        test_lucide_icons(bins, root / "lucide-icons")
    print("ALL REFERENCE CATALOGS PROTOCOL TESTS PASSED")


if __name__ == "__main__":
    main()
