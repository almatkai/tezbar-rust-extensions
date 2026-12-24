"""Drive the real workers with disposable data and synthetic host replies."""
import csv
import hashlib
import json
from pathlib import Path
import plistlib
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
TARGET = "aarch64-apple-darwin"
PINS = json.loads((ROOT / "source-pins.json").read_bytes())


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_bytes())


def verify_pins():
    with (ROOT.parents[1] / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as stream:
        rows = {int(r["position"]): r for r in csv.DictReader(stream)}
    for slug, pin in PINS.items():
        for key in ("storeId", "storeUrl", "sourceCommit"):
            assert rows[pin["waveRow"]][key] == pin[key]
        saved = ROOT / "upstream" / slug
        source_bytes = (saved / "package.json").read_bytes()
        source, native = json.loads(source_bytes), manifest(slug)
        assert hashlib.sha256(source_bytes).hexdigest() == pin["sourceManifestSha256"]
        assert native["author"] == source["author"] and native["id"] == pin["nativeId"]
        assert native["replaces"] == [f"raycast.{slug}", pin["storeId"]]
        for m in (source, native):
            pairs = {c["name"]: c["mode"] for c in m["commands"]}
            assert len(pairs) == len(m["commands"]) and pairs == pin["ordinaryModes"]
        for original, port in zip(source["commands"], native["commands"], strict=True):
            for field in ("arguments", "preferences"):
                assert original.get(field) == port.get(field)
        icon = (ROOT / slug / native["icon"]).read_bytes()
        assert icon == (saved / "assets" / source["icon"]).read_bytes()
        assert hashlib.sha256(icon).hexdigest() == pin["iconSha256"]
        assert (ROOT / slug / "licenses/RAYCAST-LICENSE").read_bytes() == (saved / "RAYCAST-LICENSE").read_bytes()


class Worker:
    def __init__(self, binary, folder, log):
        self.binary, self.log = binary, log
        self.home, self.data, self.fixtures = (folder / p for p in ("home","data","fixtures"))
        for p in (self.home, self.data, self.fixtures):
            p.mkdir()
        self.manifest = manifest(binary.name)
        self.frames, self.calls = Queue(), []
        self.replies = {
            "host.shell.open":{"ok":True}, "host.shell.openWithApp":{"ok":True},
            "host.shell.reveal":{"ok":True}, "host.clipboard.write":True,
            "host.dialog.confirm":{"response":1},
            "host.quicklinks.create":{"status":"created","quicklink":{"id":"synthetic"}},
        }

    def __enter__(self):
        env = {"PATH":"/usr/bin:/bin", "HOME":str(self.home), "TMPDIR":str(self.data),
               "TEZBAR_APP_WORKFLOWS_FIXTURES":str(self.fixtures)}
        self.pipe = subprocess.Popen([self.binary], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE)

        def collect():
            try:
                for line in self.pipe.stdout:
                    self.frames.put(json.loads(line))
            except Exception as error:
                self.frames.put(error)
            finally:
                self.frames.put(EOFError(self.binary))
        Thread(target=collect, daemon=True).start()

        try:
            hello = self.read()
            assert (hello["type"],hello["id"],hello["protocol"],hello["version"]) == ("hello",self.manifest["id"],1,"0.1.0")
            assert self.request("initialize", protocol=1, extensionId=hello["id"], packageDir=str(ROOT/self.binary.name),
                                dataDir=str(self.data), tempDir=str(self.data), platform=TARGET,
                                reason="command", grantedCapabilities=self.manifest["capabilities"])["ready"]
        except BaseException:
            self.__exit__(*sys.exc_info())
            raise
        return self

    def __exit__(self, exc, *_):
        try:
            if exc is None:
                self.request("shutdown")
                assert self.pipe.wait(timeout=10) == 0
        finally:
            if self.pipe.poll() is None:
                self.pipe.kill()
                self.pipe.wait(timeout=5)
            self.pipe.stdin.close()
            self.pipe.stdout.close()

    def trace(self, direction, frame):
        self.log.write(json.dumps({"direction":direction, "frame":frame}) + "\n")
        self.log.flush()

    def read(self):
        frame = self.frames.get(timeout=30)
        if isinstance(frame, Exception):
            raise frame
        self.trace("worker", frame)
        return frame

    def send(self, frame):
        self.trace("host", frame)
        self.pipe.stdin.write((json.dumps(frame) + "\n").encode())
        self.pipe.stdin.flush()

    def request(self, method, *, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            frame = self.read()
            if frame["type"] == "request":
                called = frame["method"]
                assert called in self.replies, frame
                assert called in self.manifest["capabilities"] or called.removeprefix("host.") in self.manifest["capabilities"]
                self.calls.append((called, frame["params"]))
                reply = self.replies[called]
                self.send(dict(type="response", id=frame["id"], result=reply(frame["params"]) if callable(reply) else reply))
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error:
                    assert error.lower() in frame["error"]["message"].lower(), frame
                    return
                assert "error" not in frame, frame
                return frame["result"]
            else:
                assert frame["type"] in ("event", "cancel"), frame

    def open(self, session, command, *, args=None, prefs=None, error=None):
        return self.request("session.open", sessionId=session, commandName=command, argumentValues=args or {},
                            preferences=prefs or {}, launchContext={}, error=error)

    def xcode(self, command, **kwargs):
        return self.open(command, command + ".command", **kwargs)

    def call(self, session, operation, *, error=None, **payload):
        return self.request("session.call", sessionId=session, operation="extension:" + operation, payload=payload, error=error)

    def search(self, session, query):
        return self.call(session, "search-text-changed", searchText=query)

    def act(self, session, action_id, *, error=None, **values):
        return self.call(session, "invoke-action", actionId=action_id, formValues=values, error=error)


def items(view):
    def walk(node):
        if node["type"] in ("List.Item", "List.EmptyView", "MenuBarExtra.Item"):
            yield node["props"]
        for child in node.get("children", []):
            yield from walk(child)
    return list(walk(view["root"]))


def titles(view):
    return [item["title"] for item in items(view)]


def action(view, title, row=None):
    actions = view["actions"]
    if row:
        ids = next(i["actionIds"] for i in items(view) if i["title"] == row)
        actions = [a for a in actions if a["id"] in ids]
    return next(a["id"] for a in actions if a["title"] == title)


def put(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(value.encode() if isinstance(value, str) else value)


def put_json(path, value):
    put(path, json.dumps(value))


def dash(w, production):
    app = w.home / "Dash.app"
    resources = app / "Contents/Resources"
    tool = resources / "dashAlfredWorkflow"
    put(tool, '#!/bin/sh\n[ "$#" = 1 ] || exit 2\n[ "$1" = rust:Vec ] || exit 3\nexec /bin/cat "$(dirname "$0")/response.xml"\n')
    tool.chmod(0o755)
    original = '<output><items><item uid="vec" arg="4"><title>Vec&lt;T&gt;</title><subtitle>Rust - struct</subtitle></item></items></output>'
    results = resources / "response.xml"
    put(results, original)
    pref = w.home / "Library/Preferences/com.kapeli.dash-test.plist"
    backup = plistlib.dumps({"docsets":[{"effectiveKeyword":"rust:","docsetName":"Rust"}]}, fmt=plistlib.FMT_BINARY)
    put(pref, backup)
    w.replies["host.apps.list"] = [{"bundleId":"com.kapeli.dash-test","path":str(app)}]
    with w:
        home = w.open("main","index")
        assert titles(home) == ["Rust"]
        w.act("main", action(home,"Search Docset","Rust"))
        view = w.search("main","Vec")
        assert titles(view) == ["Vec<T>","Search in Dash"]
        if production:
            w.act("main",action(view,"Search in Dash"))
            assert w.calls[-1] == ("host.shell.open",{"target":"dash://rust%3AVec"})
            return
        hit = action(view,"Open in Dash","Vec<T>")
        put(results, original.replace('uid="vec"', 'uid="different"'))
        w.act("main",hit,error="result changed")
        assert all(method != "host.shell.open" for method,_ in w.calls)
        put(results, original)
        w.act("main",hit)
        assert w.calls[-1] == ("host.shell.open",{"target":"dash-workflow-callback://4"})
        w.act("main",hit,error="already been used")
        assert titles(w.open("docset","docset",args={"docset":"rust:"})) == ["rust"]
        assert "Vec<T>" in titles(w.search("docset","Vec"))
        w.open("quicklink","create-docset-link",args={"docset":"rust"})
        assert w.calls[-1] == ("host.quicklinks.create",{"name":"Dash: rust","link":"dash://rust:"})
        w.replies["host.quicklinks.create"] = {"status":"cancelled"}
        w.open("cancel","create-docset-link",args={"docset":"rust"})
        w.replies["host.quicklinks.create"] = {"ok":True}
        w.open("bad","create-docset-link",args={"docset":"rust"},error="not acknowledged")
        assert pref.read_bytes() == backup


def facetime(w, production):
    contacts = w.fixtures / "contacts.txt"
    put(contacts, "b\x1fZora Fixture\x1fZee\x1fzora+port@example.test\na\x1fAl Fixture\x1f\x1f+1 (555) 010-1000\n")
    w.replies["host.apps.list"] = [] if production else [{"bundleId":"com.apple.FaceTime"}]
    with w:
        view = w.open("call","call")
        if production:
            assert titles(view) == ["FaceTime is unavailable"]
            assert w.calls == [("host.apps.list",{})]
            return
        assert titles(view) == ["Al Fixture","Zee"]
        view = w.search("call","zora")
        audio = action(view,"Set Up FaceTime Audio Call","Zee")
        w.replies["host.dialog.confirm"] = {"response":0}
        w.act("call",audio)
        assert all(method != "host.shell.open" for method,_ in w.calls)
        w.replies["host.dialog.confirm"] = {"response":1}
        w.replies["host.shell.open"] = {"status":"unexpected"}
        w.act("call",audio,error="did not acknowledge")
        assert not (w.data/"facetime-history/storage.json").exists()
        count = sum(method == "host.shell.open" for method,_ in w.calls)
        w.act("call",audio,error="already been used")
        assert sum(method == "host.shell.open" for method,_ in w.calls) == count
        view = w.search("call","zora")
        w.replies["host.shell.open"] = {"ok":True}
        w.act("call",action(view,"Set Up FaceTime Audio Call","Zee"))
        assert w.calls[-1] == ("host.shell.open",{"target":"facetime-audio:zora%2Bport%40example.test"})
        assert json.loads((w.data/"facetime-history/storage.json").read_bytes()) == {"recent":["b"],"audio":True}
        assert titles(w.open("recent","call")) == ["Zee","Al Fixture"]
        address = "+1 555 010 1234"
        manual = w.search("recent",address)
        w.act("recent",action(manual,"Set Up FaceTime Video Call",address))
        assert w.calls[-1] == ("host.shell.open",{"target":"facetime:%2B1%20555%20010%201234"})
        contacts.unlink()
        blocked = w.open("blocked","call")
        assert titles(blocked) == ["Contacts unavailable"]
        w.act("blocked",action(blocked,"Open Contacts Privacy Settings"))
        assert w.calls[-1][1]["target"].endswith("Privacy_Contacts")


def xcode(w, production):
    home, fixtures = w.home, w.fixtures
    app = "/Fixture/Xcode.app"
    w.replies["host.apps.list"] = [{"bundleId":"com.apple.dt.Xcode","path":app},
                                  {"bundleId":"com.apple.Terminal","path":"/Fixture/Terminal.app"}]
    snippets = home/"Library/Developer/Xcode/UserData/CodeSnippets"
    legacy = snippets/"seed.codesnippet"
    original_snippet = plistlib.dumps({"IDECodeSnippetTitle":"Test Snippet","IDECodeSnippetContents":"let n = 3"})
    put(legacy, original_snippet)
    project = home/'Projects/Example "One".xcodeproj'
    lockfile = project/"project.xcworkspace/xcshareddata/swiftpm/Package.resolved"
    pins = {"version":3,"pins":[{"identity":"fixturelib","location":"https://example.test/fixture","state":{"version":"1.2.3"}}]}
    put_json(lockfile,pins)
    exclude = home/"Archive/Ignored.xcodeproj"
    exclude.mkdir(parents=True)
    put(fixtures/"projects.txt",f"{project}\0{project}/project.xcworkspace\0{exclude}\0")
    sim = home/"Library/Developer/CoreSimulator/Devices/A/data"
    demo = sim/"Containers/Bundle/Application/B/Demo.app/Info.plist"
    put(demo,plistlib.dumps({"CFBundleIdentifier":"test.demo","CFBundleDisplayName":"Demo","CFBundleShortVersionString":"1.2","CFBundleVersion":"4"}))
    phone_id = "AAAAAAAA-1111-1111-1111-111111111111"
    old_id = "BBBBBBBB-2222-2222-2222-222222222222"
    new_id = "CCCCCCCC-3333-3333-3333-333333333333"
    devices = [{"name":"Fixture Phone","udid":phone_id,"state":"Booted","isAvailable":True,"dataPath":str(sim)},
               {"name":"Old Phone","udid":old_id,"state":"Shutdown","isAvailable":False}]
    put_json(fixtures/"devices.json",{"devices":{"iOS-18-2":devices}})
    put_json(fixtures/"runtimes.json",{"runtimes":[{"name":"iOS 18.2","version":"18.2","buildversion":"22C150","isAvailable":True},
                                                  {"name":"Old iOS","version":"16","buildversion":"20A001","isAvailable":False}]})
    put_json(fixtures/"apple-devices.json",[{"name":"Test iPhone","identifier":"iPhone01,1"}])
    put_json(fixtures/"xcode-releases.json",[{"name":"Xcode","version":{"number":"26","build":"17A","release":{"beta":2}},
              "links":{"download":{"url":"https://developer.apple.com/download/"},"notes":{"url":"file:///tmp/invalid"}}}])
    derived = home/"Library/Developer/Xcode/DerivedData/source.txt"
    put(derived,"unchanged")
    output = home/"Output"
    output.mkdir()
    with w:
        view = w.xcode("search-code-snippets")
        assert titles(view) == ["Test Snippet"]
        clip = action(view,"Copy Code")
        w.replies["host.clipboard.write"] = {}
        w.act("search-code-snippets",clip,error="did not acknowledge")
        w.replies["host.clipboard.write"] = True
        w.act("search-code-snippets",clip)
        assert w.calls[-1] == ("host.clipboard.write",{"text":"let n = 3"})
        w.xcode("open-developer-documentation")
        assert w.calls[-1] == ("host.shell.open",{"target":"x-xcode-documentation://"})
        if production:
            assert legacy.read_bytes() == original_snippet
            return
        view = w.xcode("search-recent-projects",prefs={"excludedXcodeProjectPaths":"~/Archive"})
        assert titles(view) == ['Example "One"']
        w.act("search-recent-projects",action(view,"Open in Xcode"))
        assert w.calls[-1] == ("host.shell.openWithApp",{"path":str(project),"appPath":app})
        w.act("search-recent-projects",action(view,"Open in Terminal"))
        assert w.calls[-1][1]["path"] == str(project.parent)
        view = w.act("search-recent-projects",action(view,"Add to Favorites"))
        assert action(view,"Remove from Favorites")
        menu = w.xcode("show-recent-projects-in-menu-bar")
        assert menu["root"]["type"] == "MenuBarExtra" and 'Example "One"' in titles(menu)
        view = w.xcode("show-swift-package-dependencies")
        view = w.act("show-swift-package-dependencies",action(view,"Show Swift Package Dependencies",'Example "One"'))
        assert "fixturelib" in titles(view)
        w.act("show-swift-package-dependencies",action(view,"Open Repository","fixturelib"))
        view = w.xcode("add-swift-package")
        view = w.act("add-swift-package",action(view,"Select Project",'Example "One"'))
        form = action(view,"Open Package Picker in Xcode")
        w.act("add-swift-package",form,url="bad",error="repository URL")
        url = "https://example.test/me/repo?quote=%22&value=$(never)"
        w.act("add-swift-package",form,url=url)
        w.act("add-swift-package",form,url=url,error="already been used")
        for cmd,label,values in [
            ("create-swift-package","Create Swift Package",{"name":'New "Package"',"location":str(output),"type":"library"}),
            ("create-swift-playground","Create Swift Playground",{"name":"Playground","location":str(output),"platform":"macos","template":"starter"}),
            ("create-code-snippet","Create Code Snippet",{"name":"New Snippet","content":"let n = 8","language":"Swift"}),
        ]:
            view = w.xcode(cmd)
            assert view["root"]["type"] == "Form"
            w.act(cmd,action(view,label),**values)
        assert (output/'New "Package"/Package.swift').read_text() == "// fixture package\n"
        assert "import Cocoa" in (output/"Playground.playground/Contents.swift").read_text()
        assert len(list(snippets.glob("*.codesnippet"))) == 2
        view = w.xcode("list-apple-devices")
        w.act("list-apple-devices",action(view,"Copy Device Identifier","Test iPhone"))
        assert w.calls[-1][1] == {"text":"iPhone01,1"}
        view = w.xcode("search-xcode-releases")
        assert titles(view) == ["Xcode 26 Beta 2"]
        assert "Open Release Notes" not in [a["title"] for a in view["actions"]]
        w.act("search-xcode-releases",action(view,"Download Xcode"))
        for cmd in ("search-recent-builds","show-recent-builds-in-menu-bar"):
            view = w.xcode(cmd)
            assert titles(view) == ["Demo \u00b7 Fixture Phone"]
            w.act(cmd,action(view,"Launch App in Simulator"))
        view = w.xcode("manage-simulators")
        assert titles(view) == ["Fixture Phone","Old Phone"]
        shutdown = action(view,"Shut Down Simulator","Fixture Phone")
        devices[0]["name"] = "Renamed Phone"
        put_json(fixtures/"devices.json",{"devices":{"iOS-18-2":devices}})
        w.act("manage-simulators",shutdown,error="simulator changed")
        devices[0]["name"] = "Fixture Phone"
        put_json(fixtures/"devices.json",{"devices":{"iOS-18-2":devices}})
        w.act("manage-simulators",shutdown)
        view = w.xcode("manage-runtimes")
        assert titles(view) == ["iOS 18.2","Old iOS"]
        w.act("manage-runtimes",action(view,"Delete Runtime","iOS 18.2"))
        w.xcode("open-url-in-simulator",args={"url":"maps://?q=New%20York"})

        original = derived.parent.with_name("retained-derived-data")
        def replace_cache(prompt):
            assert prompt["message"] == str(derived.parent.resolve())
            derived.parent.rename(original)
            put(derived, "same-path replacement")
            return {"response":1}

        w.replies["host.dialog.confirm"] = replace_cache
        w.xcode("clear-derived-data", error="cache changed")
        assert derived.read_text() == "same-path replacement"
        assert (original/derived.name).read_text() == "unchanged"

        def create_second_cache(prompt):
            assert prompt["message"] == str(swift_cache.parent.resolve())
            put(late_cache, "arrived after selection")
            return {"response":1}

        swift_cache = home/"Library/org.swift.swiftpm/content.txt"
        late_cache = home/"Library/Caches/org.swift.swiftpm/content.txt"
        put(swift_cache, "approved SwiftPM cache")
        w.replies["host.dialog.confirm"] = create_second_cache
        w.xcode("clear-swift-package-manager-cache")
        assert not swift_cache.parent.exists()
        assert late_cache.read_text() == "arrived after selection"
        trashed = list((w.data/"synthetic-trash").glob("*/org.swift.swiftpm/content.txt"))
        assert len(trashed) == 1 and trashed[0].read_text() == "approved SwiftPM cache"
        before = len(w.calls)
        w.xcode("clear-swift-ui-previews-cache")
        assert len(w.calls) == before

        def make_supported(prompt):
            assert old_id in prompt["message"] and phone_id not in prompt["message"]
            updated = [devices[0], dict(devices[1], isAvailable=True)]
            put_json(fixtures/"devices.json", {"devices":{"iOS-18-2":updated}})
            return {"response":1}

        w.replies["host.dialog.confirm"] = make_supported
        w.xcode("delete-unsupported-simulators", error="selection changed")
        put_json(fixtures/"devices.json", {"devices":{"iOS-18-2":devices}})

        def add_unapproved_device(prompt):
            assert old_id in prompt["message"] and new_id not in prompt["message"]
            updated = devices + [{"name":"New unsupported phone","udid":new_id,"isAvailable":False}]
            put_json(fixtures/"devices.json", {"devices":{"iOS-18-2":updated}})
            return {"response":1}

        w.replies["host.dialog.confirm"] = add_unapproved_device
        w.xcode("delete-unsupported-simulators")
        before = len(w.calls)
        runtime = w.xcode("delete-unsupported-runtimes")
        assert "exact disk images" in json.dumps(runtime)
        assert len(w.calls) == before
        effects = [json.loads(line) for line in (w.data/"native-effects.jsonl").read_text().splitlines()]
        assert {"operation":"add-package","argv":[str(project),url]} in effects
        assert {"operation":"simctl","argv":["openurl",phone_id,"maps://?q=New%20York"]} in effects
        assert sum(e["argv"] == ["shutdown",phone_id] for e in effects) == 1
        assert [e["argv"] for e in effects if e["argv"][0] == "delete"] == [["delete",old_id]]
        assert [e["argv"] for e in effects if e["argv"][:2] == ["runtime","delete"]] == [["runtime","delete","22C150"]]
        trash = [Path(e["argv"][0]) for e in effects if e["operation"] == "trash"]
        assert len(trash) == 1 and trash[0].name == "org.swift.swiftpm"
        assert trash[0].parent.parent == w.data.resolve()
        assert trash[0].parent.name.startswith("tezbar-xcode-trash.")
        for effect in effects:
            w.trace("synthetic-native-effect",effect)
        assert legacy.read_bytes() == original_snippet and derived.read_text() == "same-path replacement"
        assert json.loads(lockfile.read_bytes()) == pins


SUITES = {"dash":dash, "xcode":xcode, "facetime":facetime}


def run(binary, log, production):
    with TemporaryDirectory(prefix=f"tezbar-{binary.name}-wire-") as folder, log.open("w",encoding="utf-8") as transcript:
        SUITES[binary.name](Worker(binary,Path(folder),transcript),production)
