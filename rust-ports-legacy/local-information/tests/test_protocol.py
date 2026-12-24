"""Drive the four standalone executables over the beta.24 JSONL wire."""
import csv
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import plistlib
import signal
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic, sleep
from uuid import uuid4
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
BINS = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/debug"
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"
PINS = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))["ports"]


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))


class Process:
    def __init__(self, slug, data, effects=None, *, platform=TARGET, fixture_grants=(), **environment):
        self.slug = slug
        self.data = data
        self.data.mkdir(exist_ok=True)
        self.manifest = manifest(slug)
        self.effects = effects or {}
        self.platform = platform
        self.grants = self.manifest["capabilities"] + list(fixture_grants)
        if fixture_grants:
            self.grants.append("apps.list")
        self.calls = []
        self.frames = Queue()
        suffix = ".exe" if os.name == "nt" else ""
        self.executable = BINS / (slug + suffix)
        self.env = dict(os.environ, HOME=str(data), USERPROFILE=str(data), APPDATA=str(data),
                        LOCALAPPDATA=str(data), TEMP=str(data), TMP=str(data))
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
                                tempDir=str(self.data), platform=self.platform, reason="command",
                                grantedCapabilities=self.grants)["ready"]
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
            self.pipe.stdin.close()
            self.pipe.wait(timeout=10)
            self.pipe.stdout.close()

    def frame(self, timeout=25):
        value = self.frames.get(timeout=timeout)
        if isinstance(value, Exception):
            raise value
        return value

    def send(self, value):
        self.pipe.stdin.write((json.dumps(value) + "\n").encode("utf-8"))
        self.pipe.stdin.flush()

    def reply_to_effect(self, frame):
        assert frame["type"] == "request", frame
        host_method = frame["method"]
        payload = frame["params"]
        if host_method == "host.apps.list":
            assert "apps.list" in self.grants, frame
            host_method = payload["fixtureMethod"]
            payload = payload["fixtureParams"]
        assert host_method in self.effects, frame
        assert host_method in self.grants or host_method.removeprefix("host.") in self.grants, frame
        self.calls.append((host_method, payload))
        result = self.effects[host_method](payload)
        self.send(dict(type="response", id=frame["id"], result=result))
        return host_method

    def request(self, method, *, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                self.reply_to_effect(frame)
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


def action(view, title, row=None):
    permitted = None if row is None else row["actionIds"]
    return next(a["id"] for a in view["actions"] if a["title"] == title
                and (permitted is None or a["id"] in permitted))


def items(view):
    return [item["props"] for item in view["root"].get("children", [])
            if item["type"] == "List.Item"]


def entry(view, title):
    return next(row for row in items(view) if row["title"] == title)


def pins():
    with (ROOT.parents[1] / "rust-ports-wave1" / "queue.csv").open(encoding="utf-8-sig", newline="") as file:
        queue = {row[4]: row for row in csv.reader(file) if row[1] == "wave5-local-information"}
    for slug, pin in PINS.items():
        rank, _, _, title, _, store, commit, native, *_ = queue[pin["storeId"]]
        template = manifest(slug)
        assert (int(rank), title, store, commit) == (pin["queueRank"], template["name"], pin["storeUrl"], pin["upstreamCommit"])
        assert template["id"] == pin["nativeId"] == (native or f"com.tezbar.native.{slug}")
        assert {c["name"]: c["mode"] for c in template["commands"]} == pin["commands"]
        assert all(not cap.startswith(("host.processes.", "host.extensions.", "host.network."))
                   for cap in template["capabilities"])


def hash_commands(data):
    original = b"GIF89a" + bytes(range(1, 32))
    image = data / "synthetic image.gif"
    image.parent.mkdir()
    image.write_bytes(original)
    selection = []

    def selected(params):
        assert params == {"kind": "files", "includeDirectories": True}
        return selection or [str(image)]

    def values(view, paths=None):
        resolved = {}
        for item in view["root"]["children"]:
            field = item["props"]
            if "id" in field:
                resolved[field["id"]] = json.dumps(paths) if paths is not None and item["type"] == "Form.TextArea" else field["value"]
        return resolved

    with Process("modify-hash", data, {"host.selection.read": selected}) as host:
        form = host.open("modify", "modifyHash", preferences={"enableImage": True})
        assert image.read_bytes() == original and host.calls == []
        chosen = host.act("modify", action(form, "Use Finder or Explorer Selection"), **values(form))
        assert image.read_bytes() == original
        host.act("modify", action(form, "Modify Hash"), error="no longer available", **values(form, [str(image)]))
        completed = host.act("modify", action(chosen, "Modify Hash"), **values(chosen))
        report = json.loads(completed["root"]["props"]["markdown"])
        assert report["committed"] == 1, report
        assert image.read_bytes() == original + b"#$1024$#", report
        host.act("modify", action(chosen, "Modify Hash"), error="no longer available", **values(chosen))
        restore = host.open("restore", "restoreHash", preferences={"enableImage": True})
        host.act("restore", action(restore, "Restore Hash"), **values(restore, [str(image)]))
        assert image.read_bytes() == original
        compression = host.open("zip", "zipCompress")
        host.act("zip", action(compression, "Zip Compress"), **values(compression, [str(image)]))
        archive = image.with_name(image.name + ".zip")
        with ZipFile(archive) as zip_file:
            assert zip_file.read(image.name) == original
        previous_archive = archive.read_bytes()
        collision = data / "synthetic image.gif 2.zip"
        compression = host.open("zip-collision", "zipCompress")
        host.act("zip-collision", action(compression, "Zip Compress"), **values(compression, [str(image)]))
        assert archive.read_bytes() == previous_archive and collision.is_file()
        extraction = host.open("extract", "zipExtract")
        host.act("extract", action(extraction, "Zip Extract"), **values(extraction, [str(archive)]))
        assert (data / "synthetic image" / image.name).read_bytes() == original
        unsafe = data / "unsafe.zip"
        with ZipFile(unsafe, "w") as zip_file:
            zip_file.writestr("../escaped", "synthetic payload")
        extraction = host.open("unsafe", "zipExtract")
        rejection = host.act("unsafe", action(extraction, "Zip Extract"), **values(extraction, [str(unsafe)]))
        assert json.loads(rejection["root"]["props"]["markdown"])["results"][0]["state"] == "failed", rejection
        assert not (data / "escaped").exists() and not (data.parent / "escaped").exists()
        encrypted = host.open("encrypted", "zipCompress", preferences={"enableZipPassword": True, "zipPassword": "synthetic"})
        host.act("encrypted", action(encrypted, "Zip Compress"), error="Encrypted zip archives", **values(encrypted, [str(image)]))
        assert set(data.glob("synthetic image.gif*.zip")) == {archive, collision}


def installed(data):
    profile = data / "profile"
    private = profile / "external-extensions" / manifest("installed-extensions")["id"]
    private.mkdir(parents=True)
    index = profile / "extensions" / "installed.json"
    index.parent.mkdir()
    entries = [
        dict(id="raycast.alpha", name="Alpha", author="fixture-author", owner="fixture-owner",
             commands=[{}, {}], installedAt=10),
        dict(id="com.tezbar.native.zulu", name="Zulu", author="Tezbar",
             nativeV2={"author": "fixture"}, commands=[{}] * 6, installedAt=20),
        dict(id="COM.TEZBAR.NATIVE.ZULU", name="Duplicate"),
    ]
    clipboard = []
    link = "https://www.raycast.com/fixture-owner/alpha"
    effects = {
        "host.clipboard.write": lambda params: clipboard.append(params["text"]) or True,
        "host.settings.open": lambda params: params == {"section": "settings-extensions"},
        "host.shell.open": lambda params: params["target"] == link,
    }
    with Process("installed-extensions", private, effects) as host:
        empty = host.open("inventory", "index")
        assert [r["title"] for r in items(empty)] == ["No installed extensions in this Tezbar profile"]
        encoded = json.dumps({"installed": entries}).encode()
        index.write_bytes(encoded)
        shown = host.act("inventory", action(empty, "Refresh"))
        assert [r["title"] for r in items(shown)] == ["Alpha", "Zulu"]
        assert "2 commands" in entry(shown, "Alpha")["subtitle"]
        host.act("inventory", action(shown, "Open Tezbar Extensions Settings"))
        host.act("inventory", action(shown, "Open Store Page", entry(shown, "Alpha")))
        assert not any(a["title"] == "Open Store Page" and a["id"] in entry(shown, "Zulu")["actionIds"]
                       for a in shown["actions"])
        host.act("inventory", action(shown, "Copy Item", entry(shown, "Alpha")))
        assert clipboard[-1] == f"Alpha ({link})"
        host.act("inventory", action(shown, "Copy Item", entry(shown, "Zulu")))
        assert clipboard[-1] == "Zulu"

        sorted_view = host.open("sorted", "index", preferences={
            "sortBy": "updated", "separator": "comma", "prepend": "Total {count}",
            "format": "{title} by {author}",
        })
        assert [r["title"] for r in items(sorted_view)] == ["Zulu", "Alpha"]
        assert entry(sorted_view, "Zulu")["accessories"] == [{"date": "0.020"}]
        filtered = host.search("sorted", "alpha")
        assert [r["title"] for r in items(filtered)] == ["Alpha"]
        host.act("sorted", action(filtered, "Copy Extension List", entry(filtered, "Alpha")))
        assert clipboard[-1] == "Total 2\nZulu by fixture, Alpha by fixture-author"
        host.act("sorted", action(sorted_view, "Copy Item", entry(sorted_view, "Zulu")),
                 error="no longer available")
        assert index.read_bytes() == encoded

        # A filesystem alias must never redirect this fixed metadata read.
        other_metadata = data / "unrelated.json"
        index.rename(other_metadata)
        os.link(other_metadata, index)
        refused = host.act("sorted", action(filtered, "Refresh"))
        assert [r["title"] for r in items(refused)] == ["Could not read the Tezbar installed extension index"]
        index.unlink()
        other_metadata.rename(index)
        index.write_text("{", encoding="utf-8")
        malformed = host.act("sorted", action(refused, "Refresh"))
        assert [r["title"] for r in items(malformed)] == ["Could not read the Tezbar installed extension index"]
        index.write_bytes(encoded)
        recovered = host.act("sorted", action(malformed, "Refresh"))
        assert [r["title"] for r in items(recovered)] == ["Alpha"]


def wait_for_launch(marker, previous=None):
    deadline = monotonic() + 8
    while monotonic() < deadline:
        if marker.exists():
            pid = int(marker.read_text())
            if pid != previous:
                return pid
        sleep(0.1)
    raise AssertionError("Synthetic GUI application did not launch")


def quit_apps(data):
    data.mkdir()
    if sys.platform != "darwin":
        with Process("quit-applications", data, platform="aarch64-apple-darwin") as host:
            view = host.open("unsupported", "index", launch={"action": "quit", "appName": "Synthetic"})
            assert "available on macOS" in view["root"]["props"]["markdown"]
            assert not view["actions"] and not host.calls
        return

    name = f"Tezbar Lifecycle Fixture {uuid4().hex[:12]}"
    bundle = data / f"{name}.app"
    executable = bundle / "Contents/MacOS/lifecycle-fixture"
    executable.parent.mkdir(parents=True)
    marker = data / "last-launched-pid"
    (bundle / "Contents/Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": "com.tezbar.lifecycle-test." + uuid4().hex,
        "CFBundleName": name,
        "CFBundleDisplayName": name,
        "CFBundleExecutable": executable.name,
        "CFBundlePackageType": "APPL",
    }))
    subprocess.run(["/usr/bin/clang", "-fobjc-arc", "-framework", "Cocoa", "-x", "objective-c",
                    "-", "-o", str(executable)], check=True, timeout=40, input=b"""
#import <Cocoa/Cocoa.h>

@interface FixtureDelegate : NSObject <NSApplicationDelegate>
@end
@implementation FixtureDelegate
- (void)applicationDidFinishLaunching:(NSNotification *)notification {
    NSURL *parent = [NSBundle.mainBundle.bundleURL URLByDeletingLastPathComponent];
    NSURL *marker = [parent URLByAppendingPathComponent:@"last-launched-pid"];
    NSString *pid = [NSString stringWithFormat:@"%d", NSProcessInfo.processInfo.processIdentifier];
    [pid writeToURL:marker atomically:YES encoding:NSUTF8StringEncoding error:NULL];
}
@end

int main(void) {
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        app.activationPolicy = NSApplicationActivationPolicyRegular;
        FixtureDelegate *delegate = [FixtureDelegate new];
        app.delegate = delegate;
        [app run];
    }
    return 0;
}
""")
    def confirm(params):
        assert params["title"] in {f"Restart {name}", f"Quit {name}"}, params
        assert Path(params["detail"]).resolve() == bundle.resolve(), params
        return {"response": int(next(confirmed))}
    confirmed = iter([False, True, True])
    subprocess.run(["/usr/bin/open", "-g", "-n", str(bundle)], check=True, timeout=10)
    try:
        first_pid = wait_for_launch(marker)
        with Process("quit-applications", data, {"host.dialog.confirm": confirm}) as host:
            view = host.open("excluded", "index", preferences={"excludeApplications": name.upper()})
            assert all(r["title"] != name for r in items(view))
            host.open("apps", "index", launch={"action": "quit", "appName": name})
            view = host.search("apps", name)
            original = entry(view, name)
            assert original["id"] == f"app:{first_pid}"
            restart = action(view, "Restart", original)
            host.act("apps", restart)
            assert wait_for_launch(marker) == first_pid
            os.kill(first_pid, 0)
            restarted = host.act("apps", restart, pid=1, path="/unrelated.app")
            assert any(r["title"].startswith("Restart succeeded for 1 of 1") for r in items(restarted)), restarted
            second_pid = wait_for_launch(marker, previous=first_pid)
            host.act("apps", restart, error="no longer available")
            refreshed = host.call("apps", "refresh-session")
            replacement = entry(refreshed, name)
            assert replacement["id"] == f"app:{second_pid}"
            ended = host.act("apps", action(refreshed, "Quit", replacement))
            assert any(r["title"].startswith("Quit succeeded for 1 of 1") for r in items(ended)), ended
            assert all(r["title"] != name for r in items(ended))
    finally:
        if marker.exists():
            pid = int(marker.read_text())
            command = subprocess.run(["/bin/ps", "-ww", "-p", str(pid), "-o", "comm="],
                                     capture_output=True, text=True, timeout=5).stdout.strip()
            if command and Path(command).resolve() == executable.resolve():
                os.kill(pid, signal.SIGTERM)


def myip(data):
    hits = []
    fixtures = {
        "/ipv4": b"198.51.100.42\n",
        "/ipv6": b"2001:db8::42\n",
        "/lookup/198.51.100.42": b'{"ip":"198.51.100.42","city":"Fixture City","latitude":0,"in_eu":false}',
    }

    class Api(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            hits.append(self.path)
            body = fixtures.get(self.path, b"")
            self.send_response(200 if body else 404)
            self.end_headers()
            self.wfile.write(body)

    interfaces = "host.network.listInterfaces"
    clipboard = []
    trays = []
    local_ips = ["10.0.0.42", "127.0.0.1", "::1", "10.0.0.42", "fd00::42"]
    effects = {
        interfaces: lambda _: local_ips,
        "host.clipboard.write": lambda p: clipboard.append(p["text"]) or True,
        "host.tray.set": lambda p: trays.append(p) or True,
        "host.tray.remove": lambda p: p == {"resourceId": "myip"},
    }
    with ThreadingHTTPServer(("127.0.0.1", 0), Api) as api:
        thread = Thread(target=api.serve_forever, daemon=True)
        thread.start()
        try:
            with Process("myip", data, effects, fixture_grants=[interfaces], platform="aarch64-apple-darwin",
                         TEZBAR_MYIP_FIXTURE_ORIGIN=f"http://127.0.0.1:{api.server_port}/") as host:
                view = host.open("ip", "index")
                assert [r["title"] for r in items(view)] == ["198.51.100.42", "2001:db8::42", "10.0.0.42", "fd00::42"]
                public = entry(view, "198.51.100.42")
                host.act("ip", action(view, "Copy Address", public))
                assert clipboard[-1] == "198.51.100.42"
                lookup = host.act("ip", action(view, "Look Up IP Location", public))
                assert entry(lookup, "City")["subtitle"] == "Fixture City"
                assert entry(lookup, "European Union")["subtitle"] == "false"
                host.act("ip", action(lookup, "Copy Value", entry(lookup, "Latitude")))
                assert clipboard[-1] == "0"
                fixtures["/ipv6"] = b"invalid-ip"
                view = host.act("ip", action(lookup, "Back to IP Addresses"))
                assert entry(view, "Public IPv6")["subtitle"] == "Unavailable from ipify"
                if os.name == "nt":
                    assert "/lookup/198.51.100.42" in hits
                    return
                assert host.open("tray", "menubar")["mode"] == "no-view"
                host.dispose("tray")
                assert trays[-1]["title"] == "198.51.100.42"
                display = next(item for item in trays[-1]["items"] if item["id"] == "display")
                local = next(item for item in display["items"] if "10.0.0.42" in item["title"])
                host.request("background.event", resourceId="myip", actionId=local["id"])
                assert trays[-1]["title"] == "10.0.0.42"
                host.request("background.event", resourceId="myip", actionId="refresh")
                local_ips[:] = ["10.0.0.43"]
                assert host.reply_to_effect(host.frame(timeout=40)) == interfaces
                assert host.reply_to_effect(host.frame()) == "host.tray.set"
                assert any("10.0.0.43" in item["title"] for item in trays[-1]["items"])
                host.request("background.event", resourceId="myip", actionId="remove")
                host.request("background.event", resourceId="myip", actionId=local["id"], error="no longer available")
            assert "/lookup/198.51.100.42" in hits
        finally:
            api.shutdown()
            thread.join(timeout=5)


if __name__ == "__main__":
    pins()
    (ROOT / ".tmp").mkdir(exist_ok=True)
    with TemporaryDirectory(dir=ROOT / ".tmp") as scratch:
        root = Path(scratch)
        for test in (hash_commands, installed, quit_apps, myip):
            test(root / test.__name__)
            print(f"PASS {test.__name__}")

