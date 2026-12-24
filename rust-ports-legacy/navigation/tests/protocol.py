"""Drive standalone executables against a synthetic beta.24 JSONL host."""

import csv
import hashlib
import json
import os
import sqlite3
import ssl
import subprocess
import tempfile
import time
import unittest
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Queue
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target" / "debug"
TOKEN = "synthetic-navigation-token"
URL = "https://example.test/notes"
CERT = ROOT / "tests" / "tls" / "server.pem"
WINDOWS = os.name == "nt"
SUFFIX = ".exe" if WINDOWS else ""
PLATFORM = "x86_64-pc-windows-msvc" if WINDOWS else "aarch64-apple-darwin"
BOOKMARK = dict(_id=123, title="Rust Notes", link=URL, tags=["rust"], lastUpdate="2026-12-05T00:00:00Z")


def load(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


class Host:
    def __init__(self, slug, directory, *, executable=None, env=None, effects=None):
        self.manifest = load(ROOT / slug / "extension.json")
        self.package = ROOT / slug
        self.data = directory
        self.binary = BIN / f"{executable or slug}{SUFFIX}"
        self.env = dict(os.environ, HOME=str(directory), USERPROFILE=str(directory),
                        LOCALAPPDATA=str(directory), APPDATA=str(directory))
        self.env.pop("NAVIGATION_QA_ORIGIN", None)
        self.env.pop("NAVIGATION_QA_CERT", None)
        self.env.update(env or {})
        self.effects = effects or {}
        self.calls = []
        self.stdout = Queue()

    def __enter__(self):
        self.child = subprocess.Popen(
            [self.binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=self.env,
        )

        def capture():
            for line in self.child.stdout:
                self.stdout.put(line)
            self.stdout.put(None)

        Thread(target=capture, daemon=True).start()
        try:
            hello = self.receive()
            assert hello["type"] == "hello" and hello["protocol"] == 1, hello
            assert (hello["id"], hello["version"]) == (self.manifest["id"], self.manifest["version"]), hello
            ready = self.request(
                "initialize", protocol=1, extensionId=hello["id"], platform=PLATFORM,
                packageDir=str(self.package), dataDir=str(self.data), tempDir=str(self.data),
                reason="command", hostFeatures=["navigation.session.v1"],
                grantedCapabilities=self.manifest["capabilities"],
            )
            assert ready["ready"], ready
        except BaseException:
            self.child.kill()
            self.child.communicate()
            raise
        return self

    def __exit__(self, exception, *_):
        try:
            if exception is None:
                self.request("shutdown")
                assert self.child.wait(timeout=10) == 0
        finally:
            if self.child.poll() is None:
                self.child.kill()
                self.child.wait(timeout=10)
            self.child.stdin.close()
            self.child.stdout.close()

    def receive(self):
        wire = self.stdout.get(timeout=12)
        assert wire is not None, "Child closed stdout"
        assert TOKEN.encode() not in wire, "Synthetic credential leaked to stdout"
        return json.loads(wire)

    def send(self, frame):
        self.child.stdin.write((json.dumps(frame) + "\n").encode())
        self.child.stdin.flush()

    def request(self, method, *, rejected=False, **params):
        id_ = f"h:{uuid4()}"
        self.send(dict(type="request", id=id_, method=method, params=params))
        while True:
            frame = self.receive()
            if frame["type"] == "request":
                name = frame["method"]
                self.calls.append((name, frame["params"]))
                assert name in self.effects, frame
                self.send(dict(type="response", id=frame["id"], result=self.effects[name]))
            elif frame["type"] == "response":
                assert frame["id"] == id_, frame
                assert ("error" in frame) == rejected, frame
                return frame["error" if rejected else "result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, command, session="test", *, preferences=None, args=None, rejected=False, **context):
        return self.request("session.open", sessionId=session, commandName=command, rejected=rejected,
                            preferences=preferences or {}, argumentValues=args or {}, **context)

    def call(self, name, session="test", **payload):
        return self.request("session.call", sessionId=session, operation=f"extension:{name}", payload=payload)

    def act(self, id_, session="test", **values):
        return self.call("invoke-action", session, actionId=id_, formValues=values)

    def settle(self, session="test"):
        for _ in range(40):
            view = self.call("refresh-session", session)
            if view.get("mode") == "view" and not view["root"]["props"].get("isLoading"):
                return view
            time.sleep(0.03)
        raise AssertionError("Async query did not settle")


def actions(view, word):
    return [action["id"] for action in view["actions"] if word in action["title"]]


def find_nodes(node, kind):
    result = [node["props"]] if node["type"] == kind else []
    for child in node.get("children", []):
        result.extend(find_nodes(child, kind))
    return result


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def respond(self, status, payload):
        encoded = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def do_GET(self):
        path = urlsplit(self.path)
        q = parse_qs(path.query, keep_blank_values=True)
        auth = self.headers.get("Authorization")
        self.server.requests.append(("GET", path.path, q, auth, None))
        if path.path == "/api/v2/search":
            if auth:
                return self.respond(400, {})
            if q["q"] == ["denied"]:
                return self.respond(401, {})
            if q["q"] == ["malformed"]:
                return self.respond(200, {})
            return self.respond(200, {
                "accounts": [dict(id="a", display_name="Synthetic Person", acct="fixture@social.example.test",
                                  avatar="", url=URL, bot=False, followers_count=12)] if q["type"] == ["accounts"] else [],
                "hashtags": [dict(name="tezbar", url="https://example.test/tags/tezbar")] if q["type"] == ["hashtags"] else [],
            })
        if auth != "Bearer " + TOKEN:
            return self.respond(401, {})
        if path.path == "/rest/v1/collections/all":
            return self.respond(200, {"items": [{"_id": 42, "title": "Research"}]})
        if path.path.startswith("/rest/v1/raindrops/"):
            if q["search"] == ["broken"]:
                return self.respond(200, {})
            if q["search"] == ['title:"many"'] and q["page"] == ["0"]:
                return self.respond(200, {"items": [dict(BOOKMARK, _id=i+1) for i in range(50)]})
            return self.respond(200, {"items": [BOOKMARK]})
        self.respond(404, {})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        auth = self.headers.get("Authorization")
        self.server.requests.append(("POST", self.path, {}, auth, body))
        if auth != "Bearer " + TOKEN:
            return self.respond(401, {})
        if self.path == "/rest/v1/collection":
            return self.respond(200, {"result": True, "item": {"_id": 43}})
        if self.path == "/rest/v1/raindrops":
            if any(item["link"].endswith("/unconfirmed") for item in body["items"]):
                return self.respond(200, {"result": True, "items": []})
            return self.respond(200, {"result": True, "items": [{"_id": i+1} for i, _ in enumerate(body["items"])]})
        self.respond(404, {})


@contextmanager
def server(tls=False):
    with ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server:
        server.requests = []
        if tls:
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(CERT, CERT.with_name("server-key.pem"))
            server.socket = context.wrap_socket(server.socket, server_side=True)
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join(timeout=4)


class ProtocolTests(unittest.TestCase):
    def test_default_binaries_match_manifests_and_queue(self):
        pins = load(ROOT / "source-pins.json")
        self.assertEqual(pins["tezbar"], "03cc540")
        self.assertEqual(len(pins["ports"]), 4)
        queue = ROOT.parents[1] / "rust-ports-wave1" / "queue.csv"
        queued = {}
        if queue.is_file():
            with queue.open(encoding="utf-8", newline="") as file:
                queued = {int(row[0]): row for row in csv.reader(file) if row[1] == "wave5-navigation"}
            self.assertEqual(set(queued), {port["queueRow"] for port in pins["ports"]})
        for port in pins["ports"]:
            with self.subTest(port=port["nativeId"]):
                slug = port["upstreamPath"].split("/")[-1]
                manifest = load(ROOT / slug / "extension.json")
                if queued:
                    row = queued[port["queueRow"]]
                    self.assertEqual(tuple(row[4:7]), (port["storeId"], port["storeUrl"], port["upstreamCommit"]))
                proc = subprocess.run([BIN / f"{slug}{SUFFIX}", "--protocol-info"], check=True, capture_output=True, timeout=8)
                info = json.loads(proc.stdout)
                self.assertEqual((info["protocol"], info["id"], info["version"], info["commands"]),
                                 (1, port["nativeId"], manifest["version"], port["commands"]))
                for artifact, digest in (("reference/package.json", "manifestSha256"), (manifest["icon"], "iconSha256")):
                    self.assertEqual(hashlib.sha256((ROOT / slug / artifact).read_bytes()).hexdigest(), port[digest])

    def test_quick_event_preview_draft_and_stale_action(self):
        with tempfile.TemporaryDirectory() as temp:
            with Host("quick-event", Path(temp), effects={"host.shell.open": {"ok": True}}) as host:
                host.open("index", preferences={"calendars": "Synthetic Calendar"})
                old = host.call("search-text-changed", searchText="Old tomorrow")
                view = host.call("search-text-changed", searchText="Lunch tomorrow at 1pm UTC @(Room 1) with 15m reminder")
                self.assertEqual(find_nodes(view["root"], "List.Item")[0]["title"], "Lunch")
                title = "Open Calendar" if WINDOWS else "Add to 'Synthetic Calendar'"
                host.act(actions(old, title)[0])
                self.assertEqual(host.calls, [])
                if not WINDOWS:
                    # Leave the user's Apple Calendar untouched.
                    self.assertEqual(len(actions(view, title)), 1)
                    self.assertEqual(host.call("search-text-changed", searchText="Lunch at 99:00")["actions"], [])
                    return
                done = host.act(actions(view, "Open Calendar")[0])
                self.assertIn("Calendar draft opened", done["message"])
                draft = Path(host.calls[0][1]["target"])
                self.assertEqual(draft.parent, Path(temp))
                self.assertEqual(draft.suffix, ".ics")
                data = draft.read_bytes()
                self.assertIn(b"SUMMARY:Lunch\r\n", data)
                self.assertIn(b"LOCATION:Room 1\r\n", data)
                self.assertIn(b"TRIGGER:-PT15M\r\n", data)
                host.act(actions(view, "Open Calendar")[0])
                self.assertEqual(len(host.calls), 1)
                bad = host.call("search-text-changed", searchText="Lunch at 99:00")
                self.assertEqual(bad["actions"], [])

    def test_find_website_sqlite_and_open(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            chrome = "Google/Chrome/User Data" if WINDOWS else "Library/Application Support/Google/Chrome"
            database = root / chrome / "Synthetic Profile" / "History"
            database.parent.mkdir(parents=True)
            with closing(sqlite3.connect(database)) as connection:
                connection.execute("PRAGMA journal_mode = WAL")
                connection.execute("CREATE TABLE urls (id INTEGER, title TEXT, url TEXT, last_visit_time INTEGER, visit_count INTEGER, typed_count INTEGER, hidden INTEGER)")
                chrome_timestamp = (11644473600 + 1780000000) * 1_000_000
                connection.execute("INSERT INTO urls VALUES (?, ?, ?, ?, ?, ?, ?)", (1, "Synthetic Navigation Guide", URL, chrome_timestamp, 8, 0, 0))
                connection.commit()
                with Host("find-website", root, effects={"host.shell.open": {"ok": True}}) as host:
                    host.open("find", preferences={"browser": "chrome", "profile": "Synthetic Profile"})
                    view = host.call("search-text-changed", searchText="Navigation")
                    self.assertIn("Synthetic Navigation Guide", str(view))
                    action = actions(view, "Open in Browser")[0]
                    host.act(action)
                    self.assertEqual(host.calls, [("host.shell.open", {"target": URL})])
                    host.act(action)
                    self.assertEqual(len(host.calls), 1)
                    empty = host.call("search-text-changed", searchText="no matches")
                    self.assertEqual(find_nodes(empty["root"], "List.Item"), [])
                self.assertEqual(connection.execute("SELECT url FROM urls").fetchall(), [(URL,)])

    def test_mastodon_people_hashtags_and_denial(self):
        with server(tls=True) as fixture, tempfile.TemporaryDirectory() as temp:
            prefs = {"instance": f"127.0.0.1:{fixture.server_port}"}
            effects = {"host.clipboard.write": {"ok": True}, "host.shell.open": {"ok": True}}
            with Host("mastodon-search", Path(temp), executable="examples/mastodon-fixture",
                      env={"NAVIGATION_QA_CERT": str(CERT)}, effects=effects) as host:
                opened = host.open("search", preferences=prefs)
                host.call("search-text-changed", searchText="synthetic")
                view = host.settle()
                self.assertIn("Synthetic Person", str(view))
                host.act(actions(view, "Copy")[0])
                host.settle()
                self.assertEqual(host.calls[0][0], "host.clipboard.write")
                dropdown = opened["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
                host.act(dropdown, value="hashtags", searchText="tezbar")
                tags = host.settle()
                self.assertIn("tezbar", [row["title"] for row in find_nodes(tags["root"], "List.Item")])
                host.act(actions(tags, "Visit Hashtag")[0])
                host.settle()
                self.assertEqual(host.calls[-1], ("host.shell.open", {"target": "https://example.test/tags/tezbar"}))
                host.call("search-text-changed", searchText="denied")
                failure = host.settle()
                self.assertIn("401", str(failure))
                host.call("search-text-changed", searchText="malformed")
                self.assertIn("no accounts array", str(host.settle()))
            self.assertTrue(all(request[3] is None for request in fixture.requests))

    def test_raindrop_search_paging_collection_forms_and_quick_add(self):
        with server() as fixture, tempfile.TemporaryDirectory() as temp:
            origin = f"http://127.0.0.1:{fixture.server_port}/"
            prefs = {"token": TOKEN, "titleOnly": True, "sortBy": "title", "fetchAllResults": True, "useLastCollection": True}
            effects = {"host.clipboard.read": URL, "host.clipboard.write": {"ok": True}, "host.shell.open": {"ok": True}}
            with Host("raindrop-io", Path(temp), executable="raindrop-fixture",
                      env={"NAVIGATION_QA_ORIGIN": origin}, effects=effects) as host:
                opened = host.open("search", preferences=prefs)
                self.assertIn("Rust Notes", str(opened))
                searched = host.call("search-text-changed", searchText="many")
                self.assertEqual(len(find_nodes(searched["root"], "List.Item")), 51)
                dropdown = searched["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
                selected = host.act(dropdown, value="42", searchText="")
                host.act(actions(selected, "Copy")[0])
                self.assertIn(("host.clipboard.write", {"text": URL}), host.calls)
                self.assertEqual((Path(temp) / "bookmark-collection").read_text().strip(), "42")
                self.assertEqual(fixture.requests[-1][1], "/rest/v1/raindrops/42")
                self.assertEqual(fixture.requests[-1][2]["sort"], ["title"])
                bookmark_calls = len(fixture.requests)
                host.open("latest_bookmarks", "latest", preferences=prefs)
                filtered = host.call("search-text-changed", "latest", searchText="missing")
                self.assertEqual(find_nodes(filtered["root"], "List.Item"), [])
                self.assertEqual(len(fixture.requests), bookmark_calls + 2)
                self.assertEqual(fixture.requests[-1][1], "/rest/v1/raindrops/42")

                form = host.open("add", "add", preferences=prefs)
                save = actions(form, "Save")[0]
                original_count = len(fixture.requests)
                invalid = host.act(save, "add", link="javascript:invalid", collection="42")
                self.assertIn("HTTP or HTTPS", str(invalid))
                self.assertEqual(len(fixture.requests), original_count)
                done = host.act(save, "add", link=f"{URL} https://example.test/second", title="Notes",
                                note="Synthetic note", tags="a, b", collection="42", newCollection="Archive")
                self.assertIn("Bookmarks saved.", str(done))
                saved_request = fixture.requests[-1]
                self.assertEqual(saved_request[4]["items"][0]["collection"], {"$id": 43})
                self.assertEqual(saved_request[4]["items"][0]["tags"], ["a", "b"])
                host.act(save, "add", link=URL, collection="42")
                self.assertEqual(fixture.requests[-1], saved_request)

                tab = host.open("save_browser_tab", "tab", preferences=prefs)
                self.assertIn(URL, str(tab))
                self.assertIn(("host.clipboard.read", {"format": "text"}), host.calls)
                uncertain = host.act(actions(tab, "Save")[0], "tab", link="https://example.test/unconfirmed", collection="-1")
                self.assertIn("may have saved", str(uncertain))
                self.assertEqual(uncertain["actions"], [])

                result = host.open("quick_add", "quick", preferences=prefs, args={"url": URL})
                self.assertEqual(result["mode"], "no-view")
                self.assertEqual(fixture.requests[-1][4]["items"][0]["collection"], {"$id": -1})
                denied = host.open("search", "denied", preferences={"token": "synthetic-incorrect"})
                self.assertIn("denied access", str(denied))
                host.open("search", "other", preferences={"token": TOKEN})
                self.assertIn("did not return an items list", str(host.call("search-text-changed", "other", searchText="broken")))


if __name__ == "__main__":
    unittest.main(verbosity=2)
