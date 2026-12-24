"""Exercise installed candidate executables against the beta.24 JSONL contract."""
import base64
import csv
from contextlib import contextmanager
import hashlib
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
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = ROOT / "target/packages"
PINS = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
TARGET = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"


def sha(value):
    return hashlib.sha256(value).hexdigest()


def install(slug, root):
    ref = json.loads((PACKAGES / f"{slug}-{TARGET}.json").read_text(encoding="utf-8"))
    artifact = ref["artifacts"][TARGET]
    package = PACKAGES / f"{slug}-{TARGET}.zip"
    assert sha(package.read_bytes()) == artifact["sha256"]
    root.mkdir()
    with zipfile.ZipFile(package) as archive:
        manifest = json.loads(archive.read("extension.json"))
        assert {name for name in archive.namelist()} == {"extension.json", *ref["files"]}
        assert {k: v for k, v in ref.items() if k != "artifacts"} == {
            k: v for k, v in manifest.items() if k != "artifacts"}
        assert manifest["schemaVersion"] == 3 and manifest["execution"] == "process"
        for entry in archive.infolist():
            content = archive.read(entry)
            if entry.filename in manifest["files"]:
                assert sha(content) == manifest["files"][entry.filename]
            path = root / entry.filename
            assert path.resolve().is_relative_to(root.resolve())
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
            if os.name != "nt":
                path.chmod((entry.external_attr >> 16) & 0o777)
    exe = root / artifact["executable"]
    assert sha(exe.read_bytes()) == artifact["executableSha256"]
    return manifest, exe


class Host:
    def __init__(self, installed, scratch, origin):
        self.manifest, self.executable = installed
        self.data = scratch
        scratch.mkdir()
        self.calls = []
        self.clipboard = []
        self.selection = ""
        self.origin = origin
        self.frames = Queue()
        self.completed = 0

    def __enter__(self):
        env = dict(os.environ, TEZBAR_DESIGN_FIXTURE_ORIGIN=self.origin, TEZBAR_RULER_FIXTURE="1")
        self.process = subprocess.Popen([str(self.executable)], stdin=subprocess.PIPE,
                                        stdout=subprocess.PIPE, env=env)

        def read():
            try:
                for line in self.process.stdout:
                    self.frames.put(json.loads(line))
            except Exception as error:
                self.frames.put(error)
            finally:
                self.frames.put(EOFError(self.executable.name))

        Thread(target=read, daemon=True).start()
        try:
            hello = self.frame()
            assert (hello["type"], hello["protocol"], hello["id"], hello["version"]) == (
                "hello", 1, self.manifest["id"], self.manifest["version"]), hello
            features = ["launcher.v1", "audio.local.v1", "navigation.session.v1"]
            if os.name == "nt":
                features.insert(1, "screen.capture.targets.v1")
            reply = self.request("initialize", protocol=1, reason="command", hostFeatures=features,
                                 packageDir=str(self.executable.parent.parent),
                                 dataDir=str(self.data), tempDir=str(self.data),
                                 platform=TARGET, extensionId=hello["id"],
                                 grantedCapabilities=self.manifest["capabilities"])
            assert reply["ready"], reply
            return self
        except BaseException:
            self.__exit__(*sys.exc_info())
            raise

    def __exit__(self, exc_type, *_):
        try:
            if exc_type is None:
                self.request("shutdown")
                assert self.process.wait(timeout=10) == 0
        finally:
            if self.process.poll() is None:
                self.process.kill()
                self.process.wait(timeout=5)
            self.process.stdin.close()
            self.process.stdout.close()

    def frame(self):
        frame = self.frames.get(timeout=20)
        if isinstance(frame, Exception):
            raise frame
        return frame

    def send(self, value):
        self.process.stdin.write((json.dumps(value) + "\n").encode())
        self.process.stdin.flush()

    def host_effect(self, method, params):
        assert method in self.manifest["capabilities"] or method.removeprefix("host.") in self.manifest["capabilities"]
        self.calls.append((method, params))
        if method == "host.selection.read":
            assert params == {"kind": "text"}
            return {"text": self.selection}
        if method == "host.clipboard.write":
            self.clipboard.append(params["text"])
        elif method == "host.clipboard.writeFiles":
            (path,) = map(Path, params["paths"])
            assert path.parent == self.data and path.suffix == ".svg"
            self.clipboard.append(path.read_text(encoding="utf-8"))
        elif method == "host.navigation.popToRoot":
            assert params["sessionId"] and params["clearSearch"] is False
        else:
            assert method in ("host.shell.open", "host.window.visibility", "host.settings.open"), method
        return True

    def request(self, method, *, error=None, **params):
        request_id = f"h:{uuid4()}"
        self.send(dict(type="request", id=request_id, method=method, params=params))
        while True:
            reply = self.frame()
            if reply["type"] == "request":
                result = self.host_effect(reply["method"], reply["params"])
                self.send(dict(type="response", id=reply["id"], result=result))
            elif reply["type"] == "response":
                assert reply["id"] == request_id, reply
                if error:
                    assert error in reply["error"]["message"], reply
                    return
                assert "error" not in reply, reply
                self.completed += 1
                return reply["result"]
            else:
                assert reply["type"] in ("event", "cancel"), reply

    def launch(self, command, session=None, prefs=None, **kwargs):
        return self.request("session.open", sessionId=session or command, commandName=command,
                            preferences=prefs or {}, argumentValues={}, launchContext={}, **kwargs)

    def call(self, session, op, *, error=None, **params):
        return self.request("session.call", sessionId=session, operation="extension:" + op, payload=params, error=error)

    def act(self, session, view, label, row=None, *, error=None, **fields):
        return self.call(session, "invoke-action", actionId=action(view, label, row),
                         formValues=fields, error=error)

    def filter(self, session, view, value):
        action_id = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        return self.call(session, "invoke-action", actionId=action_id, formValues={"value": value})

    def search(self, session, query):
        return self.call(session, "search-text-changed", searchText=query)


def rows(view):
    def walk(node):
        if node["type"] in ("List.Item", "Grid.Item"):
            yield node["props"]
        for child in node.get("children", []):
            yield from walk(child)
    return list(walk(view["root"]))


def action(view, title, row=None):
    candidates = view["actions"]
    if row is not None:
        ids = next(item["actionIds"] for item in rows(view) if item["title"] == row)
        candidates = [a for a in candidates if a["id"] in ids]
    return next(a["id"] for a in candidates if a["title"] == title)


def primary(view, title):
    row = next(item for item in rows(view) if item["title"] == title)
    return next(a["title"] for a in view["actions"] if a["id"] == row["actionIds"][0])


@contextmanager
def fixtures():
    calls = []
    logo = "https://svgl.app/library/"
    catalog = [
        {"id": 1, "title": "Fixture & Co", "category": ["Tools", "Design"],
         "route": {"light": logo + "fixture-light.svg", "dark": logo + "fixture-dark.svg"},
         "wordmark": logo + "fixture-wordmark.svg", "url": "https://product.example.invalid",
         "brandUrl": "https://brand.example.invalid"},
        {"id": 2, "title": "Plain", "category": "Tools", "route": logo + "plain.svg"},
        {"id": 3, "title": "Untrusted asset", "category": "Design", "route": "https://elsewhere.invalid/library/unsafe.svg"},
    ]
    catalog.extend({"id": i, "title": f"More {i}", "category": "Zed", "route": logo + "plain.svg"}
                   for i in range(5, 70))
    svg = '<svg width="20" height="10"><style>.fixture { fill: red }</style><defs><linearGradient id="paint"/></defs><path fill="url(#paint)"/></svg>'

    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def respond(self, body, status=200):
            if not isinstance(body, str):
                body = json.dumps(body)
            self.send_response(status)
            self.end_headers()
            self.wfile.write(body.encode("utf-8"))

        def do_GET(self):
            calls.append(("GET", self.path))
            if self.path == "/":
                self.respond(catalog)
            elif self.path == "/api/config":
                self.respond({"themes": [{"id": "candy", "name": "Candy"}, {"id": "ice", "name": "Ice"}],
                              "languages": [{"id": "rust", "name": "Rust"}], "padding": [16, 64, 128]})
            elif self.path.startswith("/library/"):
                self.respond(svg)
            else:
                self.respond("Missing fixture", 404)

        def do_POST(self):
            data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            calls.append(("POST", self.path, data))
            if self.path == "/api/svgs/svgr":
                self.respond({"data": "export default function Fixture() { return <svg/>; }"})
            else:
                self.respond("Missing fixture", 404)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{server.server_port}", calls
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)


def check_ray(host):
    view = host.launch("create-a-snippet", prefs={"theme": "ice", "darkMode": False})
    fields = {node["props"]["id"]: node for node in view["root"]["children"]}
    assert view["root"]["type"] == "Form" and fields["snippet"]["type"] == "Form.TextArea"
    assert fields["color"]["props"]["defaultValue"] == "ice"
    assert fields["language"]["children"][-1]["props"]["value"] == "rust"
    host.act("create-a-snippet", view, "Configure Default Settings")
    host.act("create-a-snippet", view, "Create Snippet", snippet="", error="Code cannot be empty")
    code = "fn main() { /* 👋 & ? */ }\n"
    host.act("create-a-snippet", view, "Create Snippet", snippet=code, title="A & B", padding="128",
             darkMode="false", background="false", color="candy", language="rust")
    method, payload = host.calls[-2]
    url = urlsplit(payload["target"])
    assert method == "host.shell.open" and url.netloc == "ray.so"
    params = parse_qs(url.fragment)
    assert params["title"] == ["A & B"] and params["language"] == ["rust"]
    assert params["background"] == ["false"] and params["darkMode"] == ["false"]
    assert params["theme"] == ["candy"] and params["padding"] == ["128"]
    assert params["code"] == [base64.urlsafe_b64encode(code.encode()).decode().rstrip("=")]
    assert host.calls[-1] == ("host.window.visibility", {"visible": False})
    host.selection = code
    assert host.launch("generate-image", prefs={"padding": "16"})["mode"] == "no-view"
    params = parse_qs(urlsplit(host.calls[-1][1]["target"]).fragment)
    assert params["theme"] == ["candy"] and params["padding"] == ["16"] and "title" not in params
    host.selection = ""
    assert "Select" in host.launch("generate-image", session="empty")["message"]
    assert host.calls[-1][0] == "host.selection.read"


def check_tailwind(host):
    doc = host.launch("search-documentation")
    assert doc["root"]["type"] == "List"
    for version in ("v0", "v1", "v2", "v3", "v4"):
        doc = host.filter("search-documentation", doc, version)
        assert rows(doc), version
        assert doc["root"]["props"]["searchBarAccessory"]["props"]["value"] == version
        title = rows(doc)[0]["title"]
        host.act("search-documentation", doc, "Open in Browser", title)
        assert host.calls[-1][1]["target"].startswith("https://")
        host.act("search-documentation", doc, "Copy URL", title)
        assert host.clipboard[-1] == host.calls[-2][1]["target"]
    host.filter("search-documentation", doc, "v3")
    again = host.launch("search-documentation", session="docs-again")
    assert again["root"]["props"]["searchBarAccessory"]["props"]["value"] == "v3"
    host.launch("search-classes", prefs={"measuringUnit": "px", "defaultAction": "css"})
    classes = host.search("search-classes", ".p-4")
    assert primary(classes, ".p-4") == "Copy CSS"
    for label, expected in (("Copy CSS", "padding: 16px;"), ("Copy Selector", ".p-4"), ("Copy Class Name", "p-4")):
        host.act("search-classes", classes, label, ".p-4")
        assert host.clipboard[-1] == expected, host.clipboard[-1]
    host.launch("search-colors", prefs={"defaultAction": "value-oklch"})
    colors = host.search("search-colors", "red-500")
    assert colors["root"]["type"] == "Grid" and len(rows(colors)) == 1
    assert primary(colors, "500") == "Copy OKLCH Value"
    for title, expected in (("Copy OKLCH Value", "oklch(63.7% 0.237 25.33)"),
                            ("Copy Hex Value", "#fb2c36"), ("Copy RGB Value", "rgb(251,44,54)"),
                            ("Copy HSL Value", "hsl(357,96%,58%)"), ("Copy Background Class", "bg-red-500")):
        host.act("search-colors", colors, title, "500")
        assert host.clipboard[-1] == expected, host.clipboard[-1]
    host.launch("search-components")
    components = host.search("search-components", "application ui forms")
    first = rows(components)[0]["title"]
    host.act("search-components", components, "Copy URL", first)
    assert host.clipboard[-1].startswith("https://tailwindui.com/components/application-ui/forms/")


def check_svgl(host, requests):
    view = host.launch("index", prefs={"defaultPackageManager": "npm", "svgDefaultAction": "copySvgWordmark"})
    assert view["root"]["props"]["searchBarAccessory"]["type"] == "List.Dropdown"
    view = host.filter("index", view, "Tools")
    assert [r["title"] for r in rows(view)] == ["Fixture & Co", "Plain"]
    assert primary(view, "Fixture & Co") == "Copy SVG Wordmark"
    assert primary(view, "Plain") == "Copy SVG"
    assert rows(view)[0]["content"]["source"]["dark"].endswith("fixture-dark.svg")
    first_id = action(view, "Copy SVG Wordmark", "Fixture & Co")
    for label, expected in (
        ("Copy SVG Wordmark", 'id="fixture_wordmark-paint"'),
        ("Copy Dark SVG", "url(#fixture_dark-paint)"),
        ("Copy Light SVG File", 'id="fixture_light-paint"'),
        ("Copy Light TSX Component", "export default function"),
        ("Copy Dark JSX Component", "export default function"),
        ("Copy Light Vue TS Component", "<style scoped>"),
        ("Copy Dark Svelte JS Component", "<style>"),
        ("Copy Light Angular Component", 'selector: \'svg-fixture-co\''),
        ("Copy Dark Astro Component", "{...Astro.props}"),
        ("Copy Dark SVG URL", "https://svgl.app/library/fixture-dark.svg"),
        ("Copy Shadcn/ui Registry Install Command", "npx shadcn@latest add @svgl/fixture-co"),
    ):
        view = host.act("index", view, label, "Fixture & Co")
        assert expected in host.clipboard[-1], (label, host.clipboard[-1])
    posts = [r[2] for r in requests if r[0] == "POST"]
    assert [p["typescript"] for p in posts] == [True, False]
    assert 'id="fixture_light-paint"' in posts[0]["code"]
    host.call("index", "invoke-action", actionId=first_id, error="no longer available")
    view = host.act("index", view, "Pin SVG", "Fixture & Co")
    view = host.act("index", view, "Pin SVG", "Plain")
    view = host.filter("index", view, "Pinned")
    view = host.act("index", view, "Move Up in Pinned", "Plain")
    assert [r["title"] for r in rows(view)] == ["Plain", "Fixture & Co"]
    view = host.act("index", view, "Unpin SVG", "Plain")
    assert [r["title"] for r in rows(view)] == ["Fixture & Co"]
    view = host.filter("index", view, "Recently Used")
    assert [r["title"] for r in rows(view)] == ["Fixture & Co"]
    view = host.filter("index", view, "Design")
    assert [r["title"] for r in rows(view)] == ["Fixture & Co"]
    view = host.filter("index", view, "Zed")
    assert rows(view)[-1]["title"] == "Next Page"
    view = host.act("index", view, "Next Page", "Next Page")
    assert rows(view)[0]["title"] == "More 65"
    view = host.search("index", "More 69")
    assert [r["title"] for r in rows(view)] == ["More 69"]
    host.filter("index", view, "Pinned")
    reopened = host.launch("index", session="saved", prefs={"showWordmark": False, "svgDefaultAction": "copySvgWordmark"})
    assert primary(reopened, "Fixture & Co") == "Copy Light SVG"
    assert not any("Wordmark" in a["title"] for a in reopened["actions"])
    form = host.launch("request")
    host.act("request", form, "Request SVG Logo", iconName="Fixture", svgUrl="file:///tmp/fixture", error="valid HTTP")
    host.act("request", form, "Request SVG Logo", iconName="Fixture & Co",
             svgUrl="https://example.invalid/a.svg", svgDarkUrl="https://example.invalid/dark.svg",
             productUrl="https://example.invalid/product?a=b&c=d")
    issue = urlsplit(host.calls[-2][1]["target"])
    query = parse_qs(issue.query)
    assert issue.netloc == "github.com" and issue.path == "/pheralb/svgl/issues/new"
    assert query["svg-name"] == ["Fixture & Co"] and query["svg-product-url"] == ["https://example.invalid/product?a=b&c=d"]
    assert host.calls[-1][0] == "host.navigation.popToRoot"
    registry = host.launch("setup-shadcn-registry")
    host.act("setup-shadcn-registry", registry, "Copy Registry JSON")
    assert json.loads(host.clipboard[-1])["registries"]["@svgl"] == "https://svgl.app/r/{name}.json"


def check_ruler(host):
    fixture = host.data / "ruler-fixture.json"
    fixture.write_text(json.dumps({"mode": "click", "a": [-3, 0], "b": [0, 4]}), encoding="utf-8")
    reply = host.launch("ruler")
    assert reply["mode"] == "no-view" and reply["message"] == "Distance: 5 pixels"
    assert reply["effects"][0]["title"] == reply["message"]
    assert host.calls == [("host.window.visibility", {"visible": False})]
    fixture.write_text(json.dumps({"mode": "drag", "a": [0, 0], "b": [5, 5]}), encoding="utf-8")
    reply = host.launch("ruler", session="drag", prefs={"dragMode": True, "copyToClipboard": True})
    assert reply["message"] == "Copied distance of 7 pixels" and host.clipboard == ["7"]
    fixture.write_text(json.dumps({"mode": "click", "cancelled": True}), encoding="utf-8")
    reply = host.launch("ruler", session="cancel", prefs={"copyToClipboard": True})
    assert reply["message"] == "" and host.clipboard == ["7"]


def validate_pins():
    with (ROOT.parent.parent / "rust-ports-wave1/queue.csv").open(encoding="utf-8-sig", newline="") as f:
        queue = list(csv.reader(f))
    for slug, pin in PINS.items():
        assert any(row[1] == "wave4-design-tools" and
                   row[4:7] == [pin["storeId"], pin["storeUrl"], pin["commit"]] for row in queue[1:]), slug
        upstream = json.loads((ROOT / f"reference/{slug}/package.json").read_text(encoding="utf-8"))
        candidate = json.loads((ROOT / f"{slug}/extension.json").read_text(encoding="utf-8"))
        assert [(c["name"], c["mode"]) for c in candidate["commands"]] == [
            (c["name"], c["mode"]) for c in upstream["commands"]], slug


if __name__ == "__main__":
    validate_pins()
    proof = {"hostTarget": "beta.24 03cc540", "platform": TARGET, "packages": []}
    tests = {"ray-so": check_ray, "svgl": check_svgl, "tailwindcss": check_tailwind, "ruler": check_ruler}
    temp_options = {"ignore_cleanup_errors": True} if os.name == "nt" else {}
    with TemporaryDirectory(dir=ROOT / "target", **temp_options) as temp, fixtures() as (origin, requests):
        directory = Path(temp).resolve()
        for slug, check in tests.items():
            installed = install(slug, directory / slug)
            with Host(installed, directory / f"{slug}-data", origin) as host:
                check(host, requests) if slug == "svgl" else check(host)
                result = {"slug": slug, "commands": [c["name"] for c in host.manifest["commands"]],
                          "executableSha256": sha(host.executable.read_bytes()),
                          "successfulReplies": host.completed, "hostCalls": len(host.calls)}
            proof["packages"].append(result)
            print(f"{slug}: PASS", flush=True)
    report = ROOT / "validation" / f"{TARGET}-jsonl.json"
    report.parent.mkdir(exist_ok=True)
    report.write_text(json.dumps(proof, indent=2) + "\n", encoding="utf-8")
