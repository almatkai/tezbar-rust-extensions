"""Exercise the shipped Windows process protocol with synthetic loopback fixtures."""

import argparse
import base64
from collections import Counter
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import struct
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, unquote, urlsplit
from uuid import uuid4
import zlib

ROOT = Path(__file__).resolve().parents[1]
PLATFORM = "x86_64-pc-windows-msvc"
SLUGS = ("google-fonts", "iconify", "tinypng", "unsplash")
SECRETS = ("fixture-tinypng-key", "fixture-unsplash-access", "fixture-unsplash-user", "fixture-refused-key")
# What a person enters in the settings. The programs always get one here, so that a production build
# never has a reason to open the real Credential Manager or keychain.
KEYS = {"tinypng": {"apiKey": "fixture-tinypng-key"},
        "unsplash": {"accessKey": "fixture-unsplash-access", "userToken": "fixture-unsplash-user"}}
# Stand-ins for entries of an older version; only builds with fixture-network look at them.
STORED = {"tinypng": {"TEZBAR_TINYPNG_API_KEY_FIXTURE": "fixture-tinypng-key"},
          "unsplash": {"TEZBAR_UNSPLASH_ACCESS_KEY_FIXTURE": "fixture-unsplash-access",
                       "TEZBAR_UNSPLASH_USER_TOKEN_FIXTURE": "fixture-unsplash-user"}}


def png(rgb):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    header = struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes((0, *rgb)))) + chunk(b"IEND", b"")


INPUT = png((255, 0, 0))
OUTPUT = png((0, 0, 255))
RESIZED = png((0, 255, 0))


class Child:
    def __init__(self, slug, bins, data, fixture, keys=None, stored=None):
        self.slug = slug
        self.bins = bins
        self.data = data / f"{slug}-{uuid4().hex[:8]}"
        self.keys = KEYS.get(slug, {}) if keys is None else keys
        self.stored = stored or {}
        self.fixture = fixture
        self.queue = Queue()
        self.calls = []
        self.selection = []
        self.manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))

    def __enter__(self):
        self.data.mkdir()
        env = os.environ.copy()
        env["TEZBAR_FONT_IMAGE_FIXTURE"] = self.fixture
        env.update(self.stored)
        exe = self.bins / f"{self.slug}.exe"
        self.process = subprocess.Popen([exe], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, env=env)
        Thread(target=self.read, daemon=True).start()
        try:
            hello = self.frame()
            assert hello["type"] == "hello" and hello["protocol"] == 1
            assert hello["id"] == self.manifest["id"] and hello["version"] == self.manifest["version"]
            ready = self.request("initialize", protocol=1, extensionId=hello["id"],
                                 packageDir=str(ROOT / self.slug), dataDir=str(self.data),
                                 tempDir=str(self.data), platform=PLATFORM,
                                 grantedCapabilities=self.manifest["capabilities"], reason="command")
            assert ready["ready"]
            return self
        except BaseException:
            self.stop()
            raise

    def __exit__(self, exception, *_):
        try:
            if exception is None:
                self.request("shutdown")
                assert self.process.wait(timeout=5) == 0
                assert not self.process.stderr.read()
        finally:
            self.stop()

    def stop(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=5)
        for pipe in (self.process.stdin, self.process.stdout, self.process.stderr):
            pipe.close()

    def read(self):
        try:
            for line in self.process.stdout:
                self.queue.put(json.loads(line))
        finally:
            self.queue.put(None)

    def frame(self):
        result = self.queue.get(timeout=30)
        assert result is not None, f"{self.slug} exited before responding"
        return result

    def send(self, frame):
        self.process.stdin.write((json.dumps(frame) + "\n").encode())
        self.process.stdin.flush()

    def request(self, method, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.frame()
            assert not any(secret in json.dumps(frame) for secret in SECRETS), "a key left the process"
            if frame["type"] == "request":
                host, fields = frame["method"], frame["params"]
                group = host.split(".")[1]
                assert group in self.manifest["capabilities"] or host.removeprefix("host.") in self.manifest["capabilities"]
                self.calls.append((host, fields))
                result = self.selection if host == "host.selection.read" else True
                self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                assert frame["id"] == request_id
                if error:
                    # Release builds answer with a notice, because the app shows no error replies.
                    notices = [e.get("title", "") for e in (frame.get("result") or {}).get("effects") or [] if e.get("style") == "failure"]
                    assert any(error in message for message in [frame.get("error", {}).get("message", ""), *notices]), frame
                    return None
                assert "error" not in frame, frame
                return frame["result"]

    def run(self, command, preferences=None, arguments=None, error=None):
        session = uuid4().hex
        response = self.request("session.open", sessionId=session, commandName=command,
                                preferences={**self.keys, **(preferences or {})}, argumentValues=arguments or {}, error=error)
        expected = next(c["mode"] for c in self.manifest["commands"] if c["name"] == command)
        if error is None:
            assert response["mode"] == expected, response
        return session, response

    def search(self, session, text, error=None):
        return self.request("session.call", sessionId=session, operation="extension:search-text-changed",
                            payload={"searchText": text}, error=error)

    def act(self, session, action_id, error=None, **fields):
        return self.request("session.call", sessionId=session, operation="extension:invoke-action",
                            payload={"actionId": action_id, "formValues": fields}, error=error)

    def effect(self, method):
        return [params for kind, params in self.calls if kind == method][-1]


def row(view, title):
    return next(item["props"] for item in view["root"]["children"] if item["props"]["title"] == title)


def action(view, title, item=None):
    ids = row(view, item)["actionIds"] if item else None
    return next(a["id"] for a in view["actions"] if a["title"] == title and (ids is None or a["id"] in ids))


@contextmanager
def fixtures():
    hits = Counter()
    recorded = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, data, status=200):
            body = data if isinstance(data, bytes) else json.dumps(data).encode()
            self.send_response(status)
            self.send_header("Content-Type", "image/png" if isinstance(data, bytes) else "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            url = urlsplit(self.path)
            fields = parse_qs(url.query)
            path = url.path
            auth = self.headers.get("Authorization")
            hits[path] += 1
            if path == "/search":
                assert auth is None
                if fields["query"] == ["oversized"]:
                    self.send_response(200)
                    self.send_header("Content-Length", str(3 * 1024 * 1024))
                    self.end_headers()
                    return
                assert fields == {"query": ["test & icon"], "limit": ["100"]}
                self.reply({"icons": ["mdi:test-icon", "mdi:unsafe", "bad:../escape"], "collections": {"mdi": {"name": "Fixture Icons"}}})
            elif path in ("/mdi.json", "/gh/iconify/icon-sets/json/mdi.json"):
                assert auth is None
                self.reply({"width": 24, "height": 24, "icons": {
                    "test-icon": {"width": 20, "body": '<path fill="currentColor" d="M0 0h20v20z"/>'},
                    "unsafe": {"body": '<image href="https://external.test/bad"/>'},
                }})
            elif path == "/gh/iconify/icon-sets/collections.json":
                self.reply({"mdi": {"name": "Fixture Icons"}, "hidden": {"name": "Hidden", "hidden": True}})
            elif path == "/output/compressed":
                assert auth == "Basic " + base64.b64encode(b"api:fixture-tinypng-key").decode()
                self.reply(OUTPUT)
            elif path == "/fixture.png":
                assert auth is None
                self.reply(INPUT)
            elif path == "/me":
                assert auth == "Bearer fixture-unsplash-user"
                self.reply({"username": "fixture-user"})
            elif path == "/users/fixture-user/likes":
                assert auth == "Bearer fixture-unsplash-user"
                self.reply([photo()])
            elif path in ("/search/photos", "/search/collections", "/collections/bundle/photos",
                          "/photos/random", "/photos/fake-photo/download"):
                assert auth == "Client-ID fixture-unsplash-access"
                assert self.headers["Accept-Version"] == "v1"
                if path == "/search/photos":
                    assert fields["query"] == ["ice & sky"]
                    recorded["orientation"] = fields.get("orientation")
                    self.reply({"results": [photo()], "total_pages": 2})
                elif path == "/search/collections":
                    assert fields["query"] == ["bundles"]
                    self.reply({"results": [{"id": "bundle", "title": "Synthetic Collection",
                                            "total_photos": 1, "cover_photo": photo()}], "total_pages": 1})
                elif path == "/collections/bundle/photos":
                    self.reply([photo()])
                elif path == "/photos/random":
                    assert fields["orientation"] == ["landscape"]
                    recorded["collections"] = fields["collections"]
                    self.reply(photo())
                else:
                    self.reply({"url": origin + "/fixture.png"})
            else:
                self.reply({}, 404)

        def do_POST(self):
            hits[self.path] += 1
            if self.headers["Authorization"] == "Basic " + base64.b64encode(b"api:fixture-refused-key").decode():
                self.rfile.read(int(self.headers["Content-Length"]))
                self.reply({"error": "Unauthorized"}, 401)
                return
            assert self.headers["Authorization"] == "Basic " + base64.b64encode(b"api:fixture-tinypng-key").decode()
            data = self.rfile.read(int(self.headers["Content-Length"]))
            if self.path == "/shrink":
                assert data in (INPUT, OUTPUT)
                output = "http://127.0.0.1:1/output/untrusted" if recorded.get("untrusted") else origin + "/output/compressed"
                self.reply({"output": {"url": output}})
            elif self.path == "/output/compressed":
                assert json.loads(data) == {"resize": {"method": "scale", "width": 1}}
                self.reply(RESIZED)
            else:
                self.reply({}, 404)

    def photo():
        return {"id": "fake-photo", "description": "Synthetic Sky", "user": {
            "name": "Fixture Author", "links": {"html": origin + "/author"}},
            "urls": {"full": origin + "/fixture.png", "small": origin + "/fixture.png"},
            "links": {"html": origin + "/photos/fake-photo", "download_location": origin + "/photos/fake-photo/download"}}

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        origin = f"http://127.0.0.1:{server.server_port}"
        server_thread = Thread(target=server.serve_forever, daemon=True)
        server_thread.start()
        try:
            yield origin, hits, recorded
        finally:
            server.shutdown()
            server_thread.join(timeout=5)


def google(child):
    session, view = child.run("search-fonts")
    options = view["root"]["props"]["searchBarAccessory"]["children"]
    assert options[0]["props"]["title"] == "All Categories (1428)"
    child.act(session, "category", value="sans-serif")
    view = child.search(session, "aBeEzEe")
    assert row(view, "ABeeZee")["content"]["source"].endswith("/google-fonts/ABeeZee.png")
    old = action(view, "Font Variants", "ABeeZee")
    child.act(session, "category", value="serif")
    child.act(session, old, error="older view")
    view = child.act(session, "category", value="sans-serif")
    view = child.act(session, action(view, "Font Variants", "ABeeZee"))
    view = child.act(session, action(view, "Select Variant", "Regular Italic (400)"))
    assert row(view, "Regular Italic (400)")["subtitle"] == "Selected"
    child.act(session, action(view, "Copy CSS @import", "Regular Italic (400)"))
    assert "ABeeZee:ital,wght@1,400&display=swap" in child.effect("host.clipboard.write")["text"]
    view = child.search(session, "IBM Plex Sans")
    view = child.act(session, action(view, "Font Variants", "IBM Plex Sans"))
    view = child.act(session, action(view, "Select Variant", "Bold Italic (700)"))
    view = child.act(session, action(view, "Select Variant", "Regular (400)"))
    child.act(session, action(view, "Copy HTML Link", "Regular (400)"))
    assert "IBM+Plex+Sans:ital,wght@0,400;1,700&amp;display=swap" in child.effect("host.clipboard.write")["text"]


def iconify(child):
    preferences = {"primaryAction": "copyName", "iconNameFormat": "<SetNameIconName />",
                   "iconColor": "customColor", "customColor": "#a0b"}
    session, _ = child.run("search-icons", preferences)
    view = child.search(session, "test & icon")
    assert row(view, "test-icon")["actionIds"][0].endswith(":copyName")
    assert all(not i.endswith(":copyFile") for i in row(view, "unsafe")["actionIds"])
    child.act(session, action(view, "Copy Name", "test-icon"))
    assert child.effect("host.clipboard.write")["text"] == "<MdiTestIcon />"
    child.act(session, action(view, "Copy SVG String", "test-icon"))
    assert 'fill="#a0b"' in child.effect("host.clipboard.write")["text"]
    assert 'viewBox="0 0 20 24"' in child.effect("host.clipboard.write")["text"]
    child.act(session, action(view, "Copy Data URI", "test-icon"))
    uri = child.effect("host.clipboard.write")["text"]
    assert unquote(uri.split(",", 1)[1]).startswith("<svg ")
    child.act(session, action(view, "Copy SVG File", "test-icon"))
    assert Path(child.effect("host.clipboard.writeFiles")["paths"][0]).read_text().startswith("<svg ")
    child.search(session, "oversized", error="size limit")
    session, view = child.run("view-icons")
    choices = view["root"]["props"]["searchBarAccessory"]["children"]
    assert [x["props"]["value"] for x in choices] == ["", "mdi"]
    child.act(session, "collection", value="mdi")
    view = child.search(session, "test")
    assert row(view, "test-icon")
    assert len(view["root"]["children"]) == 1


def tiny(child, hits, recorded):
    source = child.data / "synthetic image.png"
    source.write_bytes(INPUT)
    child.selection = [{"path": str(source)}]
    child.run("compressImages")
    output = child.data / "synthetic image-compressed.png"
    assert output.read_bytes() == OUTPUT and source.read_bytes() == INPUT
    child.run("compressImages", error="already exists")
    child.run("compressImagesMultipleTimes", arguments={"count": "3 times"})
    assert (child.data / "synthetic image-compressed-3x.png").read_bytes() == OUTPUT
    child.run("resizingImages", arguments={"method": "scale", "width": "1"})
    assert (child.data / "synthetic image-resized.png").read_bytes() == RESIZED
    child.run("resizingImages", arguments={"method": "fit", "width": "1"}, error="both width and height")
    assert hits["/shrink"] == 5 and hits["/output/compressed"] == 5
    recorded["untrusted"] = True
    child.run("compressImages", preferences={"overwrite": True}, error="untrusted output URL")
    assert source.read_bytes() == INPUT
    recorded["untrusted"] = False
    child.run("compressImages", preferences={"overwrite": True})
    assert source.read_bytes() == OUTPUT


def unsplash(child, hits, recorded):
    session, _ = child.run("images", preferences={"showImageTitle": True})
    view = child.search(session, "ice & sky")
    assert row(view, "Synthetic Sky")["subtitle"] == "Fixture Author"
    view = child.act(session, "orientation", value="landscape")
    assert recorded["orientation"] == ["landscape"]
    child.act(session, action(view, "Copy Photo URL", "Synthetic Sky"))
    assert "utm_source=tezbar" in child.effect("host.clipboard.write")["text"]
    child.act(session, action(view, "Copy Image", "Synthetic Sky"))
    assert Path(child.effect("host.clipboard.writeImage")["file"]).read_bytes() == INPUT
    child.act(session, action(view, "Download Image", "Synthetic Sky"))
    assert Path(child.effect("host.shell.reveal")["path"]).read_bytes() == INPUT
    detail = child.act(session, action(view, "Show Details", "Synthetic Sky"))
    assert "Fixture Author" in detail["root"]["props"]["markdown"]
    child.act(session, "back")
    session, _ = child.run("collections")
    view = child.search(session, "bundles")
    view = child.act(session, action(view, "Browse Photos", "Synthetic Collection"))
    assert row(view, "Fixture Author")
    session, view = child.run("likes")
    assert row(view, "Fixture Author") and hits["/me"] == 1 and hits["/users/fixture-user/likes"] == 1
    child.run("random", preferences={"collections": "123, 456", "includeDefaults": "yes"})
    assert recorded["collections"][0].startswith("123,456,4324303")
    assert (child.data / "wallpapers" / "fake-photo-full.png").read_bytes() == INPUT
    assert hits["/photos/fake-photo/download"] == 3


def keys(bins, data, origin, hits):
    """The setting comes first, then an older entry; without either the message names the setting."""
    def tinypng(error=None, **options):
        with Child("tinypng", bins, data, origin, **options) as child:
            source = child.data / "picture.png"
            source.write_bytes(INPUT)
            child.selection = [{"path": str(source)}]
            child.run("compressImages", error=error)
            assert (child.data / "picture-compressed.png").exists() == (error is None)

    missing = "Add your TinyPNG API key in this extension's settings."
    before = hits["/shrink"]
    tinypng(error=missing, keys={})
    tinypng(error=missing, keys={"apiKey": "  "})
    tinypng(error="is not valid. Copy it again.", keys={"apiKey": "two words"})
    assert hits["/shrink"] == before, "an image was sent without a key"
    tinypng(keys={}, stored=STORED["tinypng"])
    tinypng(stored={"TEZBAR_TINYPNG_API_KEY_FIXTURE": "fixture-refused-key"})
    tinypng(error="did not accept your key", keys={"apiKey": "fixture-refused-key"}, stored=STORED["tinypng"])

    with Child("unsplash", bins, data, origin, keys={}) as child:
        for command in ("images", "collections", "random"):
            child.run(command, error="Add your Unsplash access key in this extension's settings.")
        child.run("likes", error="Add your Unsplash user token in this extension's settings.")
    with Child("unsplash", bins, data, origin, keys={}, stored=STORED["unsplash"]) as child:
        session, _ = child.run("images")
        assert row(child.search(session, "ice & sky"), "Fixture Author")
        assert row(child.run("likes")[1], "Fixture Author")
    for slug, names in KEYS.items():
        settings = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))["preferences"]
        found = {p["name"]: p for p in settings if p["type"] == "password"}
        assert set(found) == set(names) and not any(p["required"] or "default" in p for p in found.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bins", required=True, type=Path)
    parser.add_argument("--production-smoke", action="store_true")
    args = parser.parse_args()
    bins = args.bins.resolve()
    with TemporaryDirectory(prefix="tezbar-font-image-test-") as directory:
        data = Path(directory)
        if args.production_smoke:
            for slug in SLUGS:
                # Shipping builds ignore the fixture override, even when invalid.
                with Child(slug, bins, data, "http://example.invalid") as child:
                    if slug == "google-fonts":
                        google(child)
                    elif slug == "iconify":
                        child.run("search-icons")
                    elif slug == "unsplash":
                        child.run("images")
                    else:
                        child.run("resizingImages", error="Choose fit")
            print("Production smoke passed for all four Windows executables.")
            return
        with fixtures() as (origin, hits, recorded):
            for slug, check in (("google-fonts", google), ("iconify", iconify),
                               ("tinypng", lambda child: tiny(child, hits, recorded)),
                               ("unsplash", lambda child: unsplash(child, hits, recorded))):
                with Child(slug, bins, data, origin) as child:
                    check(child)
                print(f"{slug}: process protocol checks passed")
            keys(bins, data, origin, hits)
            print("keys: settings, older entries and messages passed")


if __name__ == "__main__":
    main()
