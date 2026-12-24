"""Exercise the production extension binaries with a synthetic beta.24 host."""
import base64
from contextlib import closing
import csv
import json
import os
import plistlib
from pathlib import Path
from queue import Queue
import sqlite3
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import uuid4
import zlib

ROOT = Path(__file__).resolve().parents[1]
BINS = ROOT / "target/debug"
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"


def binary(slug):
    return BINS / (slug + (".exe" if os.name == "nt" else ""))


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))


class Process:
    def __init__(self, slug, data, effects=None, package=None, **environment):
        self.slug = slug
        self.data = data
        self.data.mkdir(parents=True, exist_ok=True)
        self.manifest = manifest(slug)
        self.effects = effects or {}
        self.calls = []
        self.frames = Queue()
        self.executable = binary(slug)
        self.env = dict(os.environ)
        self.package = package or ROOT / slug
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
                                packageDir=str(self.package), dataDir=str(self.data),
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
        value = self.frames.get(timeout=150)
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


def act(process, session, view, title, row_title=None):
    actions = view["actions"]
    if row_title is not None:
        row = next(item for item in rows(view) if item["title"] == row_title)
        actions = [action for action in actions if action["id"] in row["actionIds"]]
    return process.act(session, next(action["id"] for action in actions if action["title"] == title))


def notice(result, style="success"):
    effect, = result["effects"]
    assert effect["kind"] == "toast" and effect["style"] == style, result
    return effect


def pins():
    sources = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    assert sources["hostCommit"] == "03cc540"
    with (ROOT.parents[1] / "rust-ports-wave1/queue.csv").open(encoding="utf-8") as stream:
        queue = {row["storeId"]: row for row in csv.DictReader(stream)}
    count = 0
    for slug, source in sources["sources"].items():
        package = manifest(slug)
        row = queue[source["storeId"]]
        for key in ("title", "storeUrl", "sourceCommit"):
            assert row[key] == source[key], source
        assert package["id"] == source["nativeId"] and package["name"] == source["title"]
        assert {item["name"]: item["mode"] for item in package["commands"]} == source["commands"]
        exe = (ROOT / slug / "target/debug" / binary("tezbar-convert-3d-models").name
               if slug == "convert-3d-models" else binary(slug))
        info = json.loads(subprocess.check_output([str(exe), "--protocol-info"], timeout=10))
        assert info["id"] == package["id"] and info["version"] == package["version"], info
        assert set(info["commands"]) == set(source["commands"]), info
        count += len(info["commands"])
    assert count == 36, count


def chunk(kind, data):
    return (struct.pack(">I", len(data)) + kind + data
            + struct.pack(">I", zlib.crc32(kind + data)))


def png(width, height, pixel, padding=0):
    scanlines = b"".join(b"\0" + b"".join(bytes(pixel(x, y)) for x in range(width))
                         for y in range(height))
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + (chunk(b"tEXt", b"Comment\0" + b"x" * padding) if padding else b"")
            + chunk(b"IDAT", zlib.compress(scanlines))
            + chunk(b"IEND", b""))


def dimensions(path):
    return struct.unpack(">II", path.read_bytes()[16:24])


def png_pixels(path):
    data = path.read_bytes()
    width, height = dimensions(path)
    channels = {2: 3, 6: 4}[data[25]]
    stride = width * channels
    offset, compressed = 8, bytearray()
    while offset < len(data):
        length, kind = struct.unpack(">I4s", data[offset:offset + 8])
        if kind == b"IDAT":
            compressed.extend(data[offset + 8:offset + 8 + length])
        offset += 12 + length
    raw = zlib.decompress(compressed)
    previous, result = bytearray(stride), []
    for y in range(height):
        start = y * (stride + 1)
        mode, line = raw[start], bytearray(raw[start + 1:start + 1 + stride])
        for i in range(stride):
            left = line[i - channels] if i >= channels else 0
            above = previous[i]
            diagonal = previous[i - channels] if i >= channels else 0
            prediction = left + above - diagonal
            distances = tuple(abs(prediction - value) for value in (left, above, diagonal))
            paeth = (left, above, diagonal)[distances.index(min(distances))]
            line[i] = (line[i] + (0, left, above, (left + above) // 2, paeth)[mode]) % 256
        result.append([tuple(line[i:i + channels]) for i in range(0, stride, channels)])
        previous = line
    return result


def image_checks(scratch):
    files = scratch / "Fixture images"
    files.mkdir()
    source = files / "café & panel.PNG"
    original = png(3, 2, lambda x, y: (30 + x * 80, 70 + y * 80, 5, 255))
    red = (190, 70, 5, 255)
    selection = [str(source)]
    effects = {
        "host.selection.read": lambda params: [{"path": path} for path in selection],
        "host.clipboard.read": lambda params: {"data": base64.b64encode(original).decode(), "mimeType": "image/png"},
        "host.clipboard.writeImage": lambda params: Path(params["path"]).is_file(),
        "host.clipboard.writeFiles": lambda params: all(Path(path).is_file() for path in params["paths"]),
        "host.shell.open": lambda params: Path(params["target"]).is_file(),
    }
    with Process("sips", scratch / "image data", effects) as host:
        source.write_bytes(original)
        notice(host.open("flip-h", "flip-horizontally"))
        assert png_pixels(source)[0][0] == red
        source.write_bytes(original)
        notice(host.open("flip-v", "flip-vertically"))
        assert png_pixels(source)[0][0] == (30, 150, 5, 255)
        source.write_bytes(original)
        notice(host.open("rotate", "rotate", arguments={"angle": "1.5707963267948966"},
                         preferences={"rotationUnit": "radians"}))
        assert dimensions(source) == (2, 3)
        assert png_pixels(source)[0][0] == (30, 150, 5, 255)
        notice(host.open("invalid", "rotate", arguments={"angle": "NaN"}), "failure")
        source.write_bytes(original)
        notice(host.open("resize", "resize", arguments={"width": "6"}))
        assert dimensions(source) == (6, 4)
        notice(host.open("scale", "scale", arguments={"scaleFactor": "0.5"}))
        assert dimensions(source) == (3, 2)
        notice(host.open("pad", "pad", arguments={"amount": "2", "hexcolor": "123456"}))
        assert dimensions(source) == (5, 4) and png_pixels(source)[0][0] == (18, 52, 86, 255)
        source.write_bytes(original)
        convert = host.open("convert", "convert", preferences={"jpegExtension": "jpg", "showPNG": False})
        assert "PNG" not in [row["title"] for row in rows(convert)]
        notice(act(host, "convert", convert, "Convert to JPEG"))
        assert source.with_suffix(".jpg").read_bytes().startswith(b"\xff\xd8")
        current = host.search("convert", "jpeg")
        notice(act(host, "convert", current, "Convert to JPEG"))
        assert source.with_name("café & panel (2).jpg").is_file()
        assert source.read_bytes() == original
        for label, suffix, signature in [
            ("BMP", "bmp", b"BM"), ("EXR", "exr", b"\x76\x2f\x31\x01"),
            ("GIF", "gif", b"GIF8"), ("ICO", "ico", b"\x00\x00\x01\x00"),
            ("PBM", "pbm", b"P4"), ("TGA", "tga", b"\x00\x00"),
            ("TIFF", "tiff", b"II"), ("WEBP", "webp", b"RIFF"),
        ]:
            current = host.search("convert", label)
            notice(act(host, "convert", current, f"Convert to {label}"))
            assert source.with_suffix(f".{suffix}").read_bytes().startswith(signature)
        filters = host.open("filter", "apply-filter", preferences={"hiddenFilters": "Sepia"})
        assert "Sepia" not in [row["title"] for row in rows(filters)]
        notice(act(host, "filter", filters, "Apply Filter", "Invert"))
        assert png_pixels(source)[0][0] == (225, 185, 250, 255)
        source.write_bytes(png(3, 2, lambda *_: (200, 50, 0, 255), 4000))
        before = source.stat().st_size
        notice(host.open("optimize", "optimize", arguments={"optimizationFactor": "70"}))
        assert source.stat().st_size < before
        exif = b"II*\x00\x08\x00\x00\x00\x00\x00\x00\x00\x00\x00"
        source.write_bytes(original[:-12] + chunk(b"eXIf", exif) + original[-12:])
        notice(host.open("strip", "strip-exif"))
        assert b"eXIf" not in source.read_bytes() and png_pixels(source)[0][2] == red
        source.write_bytes(png(7, 5, lambda x, y: (255, 0, 0, 255) if 2 <= x <= 4 and y == 2 else (255,) * 4))
        notice(host.open("remove", "remove-bg"))
        assert dimensions(source) == (3, 1) and png_pixels(source)[0] == [(255, 0, 0, 255)] * 3
        created = host.open("generate", "create-image", preferences={"imageResultHandling": "openInPreview"})
        notice(act(host, "generate", created, "Create 32 × 32 Image", "Checkerboard"))
        method, request = host.calls[-1]
        assert method == "host.shell.open" and dimensions(Path(request["target"])) == (32, 32)
        notice(host.open("clipboard", "flip-horizontally", preferences={
            "inputMethod": "Clipboard", "imageResultHandling": "copyToClipboard",
        }))
        assert host.calls[-1][0] == "host.clipboard.writeImage"
        selection.clear()
        notice(host.open("nothing", "strip-exif"), "failure")


def bookmarks_checks(scratch):
    profiles = scratch / "Test Browser Profiles"
    chromium = profiles / "Profile 1"
    gecko = profiles / "example.default"
    webkit = profiles / "Safari Fixture"
    for directory in (chromium, gecko, webkit):
        directory.mkdir(parents=True)
    (chromium / "Bookmarks").write_text(json.dumps({"roots": {"bookmark_bar": {
        "type": "folder", "name": "Bookmarks Bar", "children": [
            {"type": "url", "name": "Tezbar documentation", "url": "https://example.test/a?one=1&two=2"},
            {"type": "url", "name": "Script URL", "url": "javascript:void(0)"},
        ],
    }}}), encoding="utf-8")
    with closing(sqlite3.connect(gecko / "places.sqlite")) as connection:
        connection.executescript("""
            CREATE TABLE moz_places (id INTEGER PRIMARY KEY, title TEXT, url TEXT);
            CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER, parent INTEGER, title TEXT, fk INTEGER, position INTEGER);
            INSERT INTO moz_places VALUES (10, 'Firefox manual', 'https://mozilla.example/guide');
            INSERT INTO moz_bookmarks VALUES (1, 2, 0, 'Other Bookmarks', NULL, 0);
            INSERT INTO moz_bookmarks VALUES (2, 1, 1, NULL, 10, 0);
        """)
    with (webkit / "Bookmarks.plist").open("wb") as stream:
        plistlib.dump({"Children": [{"Title": "Reading", "Children": [
            {"URLString": "https://apple.example/reader", "URIDictionary": {"title": "Safari reading"}},
        ]}]}, stream, fmt=plistlib.FMT_BINARY)
    exported = scratch / "export.html"
    exported.write_text('<!DOCTYPE NETSCAPE-Bookmark-file-1><DL><p><DT><A HREF="https://example.test/export">Export &amp; Import</A></DL>', encoding="utf-8")
    sources = f"{profiles}|{exported}"
    browser = scratch / "Test browser application"
    effects = {method: lambda _: True for method in [
        "host.clipboard.write", "host.shell.open", "host.shell.openWithApp",
        "host.quicklinks.create", "host.settings.open",
    ]}
    with Process("browser-bookmarks", scratch / "bookmark data", effects) as host:
        setup = host.open("setup", "index")
        assert rows(setup)[0]["title"] == "Choose Bookmark Sources"
        act(host, "setup", setup, "Open Extension Preferences")
        prefs = {"bookmarkSources": sources, "copyLinkShortcut": "cmd-opt-c"}
        main = host.open("search", "index", preferences=prefs)
        assert {"Bookmarks Bar", "Other Bookmarks", "Reading", "Export & Import"} <= {row["title"] for row in rows(main)}
        folder = act(host, "search", main, "Browse Folder", "Bookmarks Bar")
        assert [row["title"] for row in rows(folder)] == ["Parent Folder", "Tezbar documentation"]
        act(host, "search", folder, "Copy Link", "Tezbar documentation")
        assert host.calls[-1] == ("host.clipboard.write", {"text": "https://example.test/a?one=1&two=2"})
        assert next(a for a in folder["actions"] if a["title"] == "Copy Link")["shortcut"]["modifiers"] == ["cmd", "opt"]
        act(host, "search", folder, "Open Bookmark", "Tezbar documentation")
        assert host.calls[-1][0] == "host.shell.open"
        act(host, "search", folder, "Create Quick Link", "Tezbar documentation")
        assert host.calls[-1][1]["name"] == "Tezbar documentation"
        act(host, "search", folder, "Go to Parent Folder")
        for query, title in [("mozilla.example", "Firefox manual"), ("safri", "Safari reading"), ("export & import", "Export & Import")]:
            assert title in [row["title"] for row in rows(host.search("search", query))]
        assert "Script URL" not in [row["title"] for row in rows(host.search("search", "Script URL"))]
        host.open("app", "index", preferences={**prefs, "browserPath": str(browser), "showDomain": False})
        view = host.search("app", "Safari reading")
        assert rows(view)[0]["subtitle"] == "Safari Fixture"
        act(host, "app", view, "Open Bookmark")
        assert host.calls[-1] == ("host.shell.openWithApp", {"path": "https://apple.example/reader", "appPath": str(browser)})


POWERSHELL_FIXTURE = r"""
param([string]$Action, [string]$MacAddress)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$path = $env:TEZBAR_TEST_BLUETOOTH
$data = Get-Content -Raw -Encoding UTF8 $path | ConvertFrom-Json
if ($Action -eq "List") {
    ConvertTo-Json -Compress -InputObject @($data)
    exit 0
}
$device = $data | Where-Object macAddress -eq $MacAddress
if ($Action -ne "RefreshAll" -and (!$device -or !$device.controllable)) {
    Write-Output '{"success":false}'
    exit 0
}
if ($Action -eq "Connect") { $device.connected = $true }
if ($Action -eq "Disconnect") { $device.connected = $false }
if ($Action -eq "RefreshAll") { $data | ForEach-Object { $_.connected = $false } }
ConvertTo-Json -Compress -InputObject @($data) | Set-Content -Encoding UTF8 $path
Add-Content -Encoding UTF8 -Path "$path.log" -Value "$Action $MacAddress"
Write-Output '{"success":true}'
"""


BLUEUTIL_FIXTURE = """
import json, os, sys
from pathlib import Path
path = Path(os.environ["TEZBAR_TEST_BLUETOOTH"])
items = json.loads(path.read_text(encoding="utf-8"))
action, *args = sys.argv[1:]
if action == "--paired":
    print(json.dumps([{"address": item["macAddress"], **item} for item in items]))
    raise SystemExit
if action == "-p":
    operation = "RefreshAll"
    if args == ["0"]:
        raise SystemExit
    for item in items:
        item["connected"] = False
else:
    operation = "Connect" if action == "--connect" else "Disconnect"
    item = next(item for item in items if item["macAddress"] == args[0])
    item["connected"] = operation == "Connect"
path.write_text(json.dumps(items), encoding="utf-8")
with path.with_suffix(path.suffix + ".log").open("a", encoding="utf-8") as log:
    log.write(operation + "\\n")
"""


def toothpick_checks(scratch):
    resources = scratch / "Mock Toothpick Package" / "resources"
    resources.mkdir(parents=True)
    state = scratch / "Bluetooth state.json"
    names = ["Headset Café", "Keyboard", "Gamepad"]
    addresses = [f"12:34:56:78:9A:{i:02X}" for i in range(3)]
    state.write_text(json.dumps([
        {"name": name, "macAddress": mac, "type": "Bluetooth", "connected": False, "controllable": True}
        for name, mac in zip(names, addresses)
    ]), encoding="utf-8")
    if os.name == "nt":
        (resources / "bluetooth.ps1").write_text(POWERSHELL_FIXTURE, encoding="utf-8")
        prefs = {}
    else:
        import shlex
        python_fixture = resources / "backend.py"
        python_fixture.write_text(BLUEUTIL_FIXTURE, encoding="utf-8")
        blueutil = resources / "blueutil"
        blueutil.write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} {shlex.quote(str(python_fixture))} "$@"\n', encoding="utf-8")
        blueutil.chmod(0o700)
        prefs = {"bluetoothBackend": "blueutil", "blueutilDirectory": str(resources)}
    prefs.update({f"favoriteDevice{i}": address.lower().replace(":", "-") for i, address in enumerate(addresses, 1)})
    effects = {"host.clipboard.write": lambda _: True, "host.settings.open": lambda _: True}
    with Process("toothpick", scratch / "toothpick data", effects, package=resources.parent,
                 TEZBAR_TEST_BLUETOOTH=str(state)) as host:
        live = host.open("manage", "manage-bluetooth-connections", preferences=prefs)
        assert {row["title"] for row in rows(live)} == set(names)
        result = act(host, "manage", live, "Connect", names[0])
        notice(result)
        assert next(row["subtitle"] for row in rows(result) if row["title"] == names[0]).startswith("Connected")
        keyboard = host.search("manage", "Keyboard")
        act(host, "manage", keyboard, "Copy Bluetooth Address", "Keyboard")
        assert host.calls[-1][1] == {"text": addresses[1]}
        mapped = host.open("mapped", "view-mapped-devices")
        assert len(rows(mapped)) > 20 and rows(mapped)[0]["subtitle"] == "Disconnected preview"
        mapped = act(host, "mapped", mapped, "Toggle Preview Connection", "Toggle Preview Connection")
        assert rows(mapped)[0]["subtitle"] == "Connected preview"
        for index, command in enumerate(["disconnect", "connect", "toggle", "refresh"]):
            notice(host.open(f"device-{index}", f"{command}-device", preferences=prefs,
                             arguments={"nameOrMacAddress": names[0]}))
            host.dispose(f"device-{index}")
        for slot in (1, 2, 3):
            for verb in ("connect", "disconnect", "toggle", "refresh"):
                command = f"{verb}-favorite-device-{slot}"
                notice(host.open(command, command, preferences=prefs))
                host.dispose(command)
        notice(host.open("refresh-all", "refresh-all", preferences=prefs))
        assert all(not item["connected"] for item in json.loads(state.read_text(encoding="utf-8-sig")))
        log = state.with_suffix(".json.log").read_text(encoding="utf-8-sig")
        assert all(operation in log for operation in ["Connect", "Disconnect", "RefreshAll"])
        invalid = host.open("unknown", "connect-device", preferences=prefs, arguments={"nameOrMacAddress": "not paired"})
        assert "not found" in notice(invalid, "failure")["message"]


def main():
    pins()
    with TemporaryDirectory(prefix="tezbar-productivity-") as temporary:
        scratch = Path(temporary)
        image_checks(scratch)
        print("Image Modification passed all 12 commands.", flush=True)
        bookmarks_checks(scratch)
        print("Browser Bookmarks passed Chromium, Firefox, Safari and HTML fixtures.", flush=True)
        toothpick_checks(scratch)
        print("Toothpick passed all 19 commands using a synthetic Bluetooth backend.", flush=True)
    subprocess.run([
        sys.executable,
        str(ROOT / "convert-3d-models/scripts/process-qa.py"),
        str(ROOT / "convert-3d-models/target/debug" / binary("tezbar-convert-3d-models").name),
    ], check=True)


if __name__ == "__main__":
    main()

