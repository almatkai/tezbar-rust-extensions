"""Exercise gitmoji and thesaurus binaries over beta.24 JSONL and local HTTP fixtures."""
import argparse
from contextlib import contextmanager
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import urlsplit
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
                if isinstance(result, Exception):
                    self.send(
                        dict(
                            type="response",
                            id=frame["id"],
                            error={"code": "host-error", "message": str(result)},
                        )
                    )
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


def walk_nodes(node):
    yield node
    for child in node.get("children", []):
        yield from walk_nodes(child)
    if node.get("metadata"):
        yield from walk_nodes(node["metadata"])


def rows(view):
    return [
        node["props"]
        for node in walk_nodes(view["root"])
        if node["type"] in ("List.Item", "Grid.Item")
    ]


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
    json_rows = {
        e["storeId"]: e
        for e in queue_json.get("entries", [])
        if isinstance(e, dict) and "storeId" in e
    }

    expected_notices = {
        "gitmoji": [
            "licenses/RAYCAST-LICENSE",
            "licenses/gitmojis-LICENSE",
            "NOTICE",
            "resources/icon.png",
            "resources/gitmojis.json",
        ],
        "thesaurus": [
            "licenses/RAYCAST-LICENSE",
            "NOTICE",
            "resources/extension_icon.png",
        ],
    }

    suffix = ".exe" if os.name == "nt" else ""
    for slug, pin in pins["sources"].items():
        csv_row = csv_rows[pin["storeId"]]
        json_row = json_rows[pin["storeId"]]
        assert csv_row["storeUrl"] == pin["storeUrl"], slug
        assert csv_row["sourceCommit"] == pin["sourceCommit"], slug
        assert json_row["sourcePath"] == pin["sourcePath"], slug
        assert int(csv_row["position"]) == pin["queuePosition"], slug
        assert int(json_row["observedPopularityRank"]) == pin["storeInventoryRank"], slug
        assert set(json_row["ordinaryCommandIds"]) == set(pin["commands"].keys()), slug

        for rel in expected_notices[slug]:
            assert (ROOT / slug / rel).is_file(), f"Missing {slug}/{rel}"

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


def test_gitmoji(bins, data):
    mode = {"status": 200}
    requests = []

    synthetic_feed = {
        "gitmojis": [
            {
                "emoji": "🎨",
                "entity": "&#x1f3a8;",
                "code": ":art:",
                "description": "Improve structure / format of the code.",
                "name": "art",
            },
            {
                "emoji": "✨",
                "entity": "&#x2728;",
                "code": ":sparkles:",
                "description": "Introduce new features.",
                "name": "sparkles",
            },
            {
                "emoji": "🐛",
                "entity": "&#x1f41b;",
                "code": ":bug:",
                "description": "Fix a bug.",
                "name": "bug",
            },
            {
                "emoji": "✅",
                "entity": "&#x2705;",
                "code": ":white_check_mark:",
                "description": "Add, update, or pass tests.",
                "name": "white-check-mark",
            },
        ]
    }
    synthetic_feed["gitmojis"].append({
        **synthetic_feed["gitmojis"][0],
        "emoji": "https://example.invalid/i",
        "name": "untrusted-icon",
    })

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            requests.append(self.path)
            if self.path != "/api/gitmojis" or mode["status"] != 200:
                self.send_response(mode["status"])
                self.end_headers()
                self.wfile.write(b"error")
                return
            body = json.dumps(synthetic_feed).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    copied = []
    pasted = []
    effects = {
        "host.clipboard.write": lambda p: copied.append(p["text"]) or True,
        "host.clipboard.pasteText": lambda p: pasted.append(p["text"]) or True,
    }

    with http_fixture(Handler) as origin:
        env = {"TEZBAR_GITMOJI_FIXTURE_ORIGIN": origin}
        with Process("gitmoji", bins, data / "gitmoji-1", effects, **env) as proc:
            view = proc.open("s1", "gitmoji", preferences={"action": "paste", "copy": "emoji"})
            assert view["root"]["props"]["__hasServerSearch"] is True
            assert requests == ["/api/gitmojis"]
            assert titles(view) == [
                "Improve structure / format of the code.",
                "Introduce new features.",
                "Fix a bug.",
                "Add, update, or pass tests.",
            ]
            # Check emoji icon and code tag accessory
            first = rows(view)[0]
            assert first["icon"] == "🎨"
            assert first["accessories"] == [{"tag": {"value": ":art:", "color": "Yellow"}}]
            shortcuts = []
            for a in view["actions"]:
                if a["id"] not in first["actionIds"] or "shortcut" not in a:
                    continue
                shortcut = a["shortcut"]
                modifiers = (
                    "ctrl" if os.name == "nt" and mod == "cmd" else mod
                    for mod in shortcut["modifiers"]
                )
                shortcuts.append((shortcut["key"], tuple(sorted(modifiers))))
            assert len(set(shortcuts)) == len(shortcuts) == 8

            # Search by hyphenated name vs underscore code
            hyphen_view = proc.search("s1", ":white-check-mark:")
            assert titles(hyphen_view) == ["Add, update, or pass tests."]
            code_view = proc.search("s1", "white_check_mark")
            assert titles(code_view) == ["Add, update, or pass tests."]

            # Empty view on unmatched query
            empty_view = proc.search("s1", "zzzz-nomatch")
            assert any(
                n["type"] == "List.EmptyView" and n["props"]["title"] == "No Gitmoji Found"
                for n in walk_nodes(empty_view["root"])
            )

            # Clear search, test primary paste & secondary copy actions + frecency
            view = proc.search("s1", "")
            view = proc.act(
                "s1",
                action(view, "Paste to Active App", "Introduce new features."),
            )
            assert pasted[-1] == "✨"
            assert titles(view)[0] == "Introduce new features."

            # Copy Code + Description for Fix a bug
            view = proc.act(
                "s1",
                action(view, "Copy Code + Description", "Fix a bug."),
            )
            assert copied[-1] == ":bug: Fix a bug."

            # Visit sparkles a second time so sparkles > bug across restart
            view = proc.act(
                "s1",
                action(view, "Copy Emoji", "Introduce new features."),
            )
            assert copied[-1] == "✨"

        # Restart with same data dir and copy=description-code, action=copy
        with Process("gitmoji", bins, data / "gitmoji-1", effects, **env) as proc:
            view = proc.open(
                "s2", "gitmoji", preferences={"action": "copy", "copy": "description-code"}
            )
            assert titles(view)[:2] == ["Introduce new features.", "Fix a bug."]
            view = proc.act(
                "s2",
                action(view, "Copy to Clipboard", "Introduce new features."),
            )
            assert copied[-1] == ":sparkles: Introduce new features."

            # Reset ranking for sparkles -> bug becomes first
            view = proc.act(
                "s2",
                action(view, "Reset Ranking", "Introduce new features."),
            )
            assert titles(view)[0] == "Fix a bug."

        # HTTP 500 fallback uses bundled 74 gitmojis and shows failure toast
        mode["status"] = 500
        with Process("gitmoji", bins, data / "gitmoji-fallback", effects, **env) as proc:
            view = proc.open("s3", "gitmoji")
            assert len(rows(view)) == 74
            assert any(
                e["kind"] == "toast" and e["title"] == "Failed to fetch latest gitmojis"
                for e in view.get("effects", [])
            )


def test_thesaurus(bins, data):
    requests = []
    happy_html = """<!doctype html>
    <html><body>
      <div class="parts-of-speech">adjective</div>
      <div class="parts-of-speech">noun</div>
      <div id="thesaurus-entry-1-about">ignored nav</div>
      <div id="thesaurus-entry-1-1">
        <div class="sense-content">
          <span class="as-in-word">as in cheerful</span>
          <span class="dtText">feeling or showing joy &amp; gladness</span>
        </div>
        <div class="sim-list-scored">
          <ul>
            <li><span class="color-4">joyful</span></li>
            <li><span class="color-3">glad</span></li>
          </ul>
        </div>
        <div class="opp-list-scored">
          <ul>
            <li><span class="color-4">sad</span></li>
            <li><span class="color-2">gloomy</span></li>
            <li><span class="color-4">sad</span></li>
          </ul>
        </div>
      </div>
      <div id="thesaurus-entry-2-1">
        <div class="sense-content">
          <span class="as-in-word">as in delight</span>
          <span class="dtText">a state of contentment</span>
        </div>
        <div class="sim-list-scored">
          <ul>
            <li><span class="color-4">bliss</span></li>
          </ul>
        </div>
      </div>
    </body></html>"""

    joyful_html = """<!doctype html>
    <html><body>
      <div class="parts-of-speech">adjective</div>
      <div id="thesaurus-entry-1-1">
        <div>
          <span class="as-in-word">as in jubilant</span>
          <span class="dtText">full of joy</span>
        </div>
        <div class="sim-list-scored">
          <ul><li><span class="color-4">merry</span></li></ul>
        </div>
      </div>
    </body></html>"""

    happpy_html = """<!doctype html>
    <html><body>
      <div class="spelling-suggestions">happpy</div>
      <div class="spelling-suggestions">happy</div>
      <div class="spelling-suggestions">happily</div>
    </body></html>"""

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            path = urlsplit(self.path).path
            requests.append(path)
            if path == "/thesaurus/happy":
                body = happy_html.encode("utf-8")
                self.send_response(200)
            elif path == "/thesaurus/joyful":
                body = joyful_html.encode("utf-8")
                self.send_response(200)
            elif path == "/thesaurus/happpy":
                body = happpy_html.encode("utf-8")
                self.send_response(404)
            else:
                body = b"Server Error"
                self.send_response(500)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    copied = []
    opened = []
    selection = {"value": "happy", "visible": True}
    launches = []

    def visibility(params):
        selection["visible"] = params["visible"]

    def launch(params):
        assert not selection["visible"]
        selection["visible"] = True
        launches.append(params)
        return {"status": "accepted"}

    def read_selection(_params):
        assert not selection["visible"]
        val = selection["value"]
        if isinstance(val, Exception):
            return val
        return val

    effects = {
        "host.clipboard.write": lambda p: copied.append(p["text"]) or True,
        "host.shell.open": lambda p: opened.append(p["target"]) or True,
        "host.selection.read": read_selection,
        "host.window.visibility": visibility,
        "host.window.launchCommand": launch,
    }

    def open_selected(proc, session):
        proc.open(session, "thesaurus-search-selected")
        target = launches.pop()
        assert target["commandName"] == "thesaurus"
        return proc.open(session + "-lookup", target["commandName"], launch=target["launchContext"])

    with http_fixture(Handler) as origin:
        env = {"TEZBAR_THESAURUS_FIXTURE_ORIGIN": origin}
        with Process("thesaurus", bins, data / "thesaurus-1", effects, **env) as proc:
            view = proc.open("s1", "thesaurus")
            assert view["root"]["props"]["__hasServerSearch"] is True
            assert any(
                n["type"] == "List.EmptyView" and n["props"]["title"] == "Type to begin searching!"
                for n in walk_nodes(view["root"])
            )

            # Search "happy"
            view = proc.search("s1", "happy")
            assert requests == ["/thesaurus/happy"]
            assert view["root"]["props"]["isShowingDetail"] is True
            assert titles(view) == ["as in cheerful", "as in delight"]
            tags = [
                n["props"]["text"]
                for n in walk_nodes(view["root"])
                if n["type"] == "List.Item.Detail.Metadata.TagList.Item"
            ]
            assert "joyful" in tags and "glad" in tags and tags.count("sad") == 1

            # Open in Browser
            proc.act("s1", action(view, "Open in Browser", "as in cheerful"))
            assert opened[-1] == "https://www.merriam-webster.com/thesaurus/happy#thesaurus-entry-1-1"

            # Push Antonyms WordList (verify deduplication and back action)
            ant_view = proc.act("s1", action(view, "View Antonyms as List", "as in cheerful"))
            assert titles(ant_view) == ["sad", "gloomy"]
            assert "backActionId" in ant_view["root"]["props"]
            back_view = proc.act("s1", ant_view["root"]["props"]["backActionId"])
            assert titles(back_view) == ["as in cheerful", "as in delight"]

            # Push Synonyms WordList -> Copy Synonym + View Definition + Search for Word
            syn_view = proc.act("s1", action(back_view, "View Synonyms as List", "as in cheerful"))
            assert titles(syn_view) == ["joyful", "glad"]
            syn_view = proc.act("s1", action(syn_view, "Copy Synonym", "joyful"))
            assert copied[-1] == "joyful"
            proc.act("s1", action(syn_view, "View Definition", "joyful"))
            assert opened[-1] == "https://www.merriam-webster.com/dictionary/joyful"

            joyful_view = proc.act("s1", action(syn_view, "Search for Word", "joyful"))
            assert requests[-1] == "/thesaurus/joyful"
            assert titles(joyful_view) == ["as in jubilant"]

            # Misspelled word (404 with .spelling-suggestions)
            miss_view = proc.search("s1", "happpy")
            assert titles(miss_view) == ["happy", "happily"]
            # Clicking suggestion loads cached "happy"
            reqs_before = len(requests)
            recovered = proc.act("s1", action(miss_view, "Search for Word", "happy"))
            assert titles(recovered) == ["as in cheerful", "as in delight"]
            assert len(requests) == reqs_before

            # Error state (HTTP 500)
            err_view = proc.search("s1", "brokenword")
            assert any(
                n["type"] == "List.EmptyView"
                and n["props"]["title"] == "Uh oh, an error occurred!"
                for n in walk_nodes(err_view["root"])
            )

        # Persistent cache check across restart
        reqs_before = len(requests)
        with Process("thesaurus", bins, data / "thesaurus-1", effects, **env) as proc:
            view = open_selected(proc, "s2")
            assert titles(view) == ["as in cheerful", "as in delight"]
            assert len(requests) == reqs_before

        # Empty selection notice + error selection notice
        selection["value"] = "   "
        with Process("thesaurus", bins, data / "thesaurus-2", effects, **env) as proc:
            view = open_selected(proc, "s3")
            assert any(
                e["kind"] == "hud" and "No text selected" in e["title"]
                for e in view.get("effects", [])
            )

        selection["value"] = RuntimeError("Selection unavailable")
        with Process("thesaurus", bins, data / "thesaurus-3", effects, **env) as proc:
            view = open_selected(proc, "s4")
            assert any(
                e["kind"] == "hud" and "previous application's selection" in e["title"]
                for e in view.get("effects", [])
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--fixture-network", action="store_true")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    bins = args.bins.resolve()
    check_pins_and_identities(bins)
    summary = {"pins": "passed", "fixtureNetwork": args.fixture_network, "ports": ["gitmoji", "thesaurus"]}

    if args.fixture_network:
        with TemporaryDirectory(prefix="tezbar-gitmoji-thesaurus-") as temp:
            data = Path(temp)
            test_gitmoji(bins, data)
            test_thesaurus(bins, data)
        summary["protocol"] = "passed"
    else:
        with TemporaryDirectory(prefix="tezbar-gitmoji-thesaurus-smoke-") as temp:
            data = Path(temp)
            # Production binaries compile without fixture-network; verify JSONL initialize + shutdown cleanly
            for slug in ("gitmoji", "thesaurus"):
                with Process(slug, bins, data / slug, {}) as _:
                    pass
        summary["protocol"] = "smoke-passed"

    if args.report:
        args.report.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(summary))


if __name__ == "__main__":
    main()
