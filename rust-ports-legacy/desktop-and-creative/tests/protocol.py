"""Drive the four real JSONL executables with a disposable beta.24-style host."""
import argparse
from collections import Counter
from contextlib import contextmanager
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
from threading import Thread
from urllib.parse import parse_qs
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
PIN = {p["slug"]: p for p in json.loads((ROOT / "source-pins.json").read_text(encoding="utf8"))}
PNG = bytes.fromhex(
    "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489"
    "0000000d49444154789c6360000000020001e221bc330000000049454e44ae426082"
)
ADDRESS = "0xde709f2102306220921060314715629080e2fb77"
LEGACY = "0xb9974404ccd8a8f62ea19e92dbe78a0d74a62600"


def write(path, value):
    path.write_text(json.dumps(value), encoding="utf8")


class Server(BaseHTTPRequestHandler):
    paths = Counter()

    def log_message(self, *_):
        pass

    def do_GET(self):
        self.paths[self.path] += 1
        if self.path == "/imgflip/get_memes":
            data = {"success": True, "data": {"memes": [{
                "id": "1", "name": "Drake", "url": "https://i.imgflip.com/template.png", "box_count": 2,
            }, {"id": "2", "name": "Invalid host", "url": "https://evil.invalid/a.png", "box_count": 1}]}}
        elif self.path == "/memegen/templates/":
            data = [{"id": "fine", "name": "This Is Fine", "lines": 2,
                     "example": {"url": "https://api.memegen.link/images/fine/example.png"}}]
        elif self.path.startswith(("/imgflip-image/generated.png", "/memegen/images/fine/")):
            self.reply(PNG, "image/png")
            return
        elif self.path == "/coingecko/api/v3/simple/price?ids=ethereum&vs_currencies=usd":
            data = {"ethereum": {"usd": 2401.5}}
        else:
            self.send_error(404)
            return
        self.reply(json.dumps(data).encode(), "application/json")

    def do_POST(self):
        self.paths[self.path] += 1
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/imgflip/caption_image":
            parsed = parse_qs(data.decode(), keep_blank_values=True)
            assert parsed == {"template_id":["1"],"username":["fixture-user"],
                "password":["fixture-password"],"boxes[0][text]":["FAKE & DATA"],"boxes[1][text]":["second"]}
            result = {"success": True, "data": {"url": "https://i.imgflip.com/generated.png"}}
        elif self.path in ("/publicnode/", "/llamarpc/"):
            assert json.loads(data) == {
                "jsonrpc":"2.0","id":1,"method":"eth_getBalance","params":[ADDRESS,"latest"],
            }
            if self.path == "/publicnode/":
                self.send_error(503)
                return
            result = {"jsonrpc":"2.0","id":1,"result":"0xde0b6b3a7640000"}
        else:
            self.send_error(404)
            return
        self.reply(json.dumps(result).encode(), "application/json")

    def reply(self, body, kind):
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def executable(bin_dir, slug):
    suffix = ".exe" if os.name == "nt" else ""
    return bin_dir / (slug + suffix)


class Host:
    def __init__(self, exe, slug, directory, env, migrations):
        self.directory = directory
        self.slug = slug
        self.process = subprocess.Popen(
            [str(exe)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=os.environ | env,
        )
        self.effects = []
        self.confirm = True
        self.seq = 0
        self.migrations = migrations
        self.platform = "x86_64-pc-windows-msvc" if os.name == "nt" else "aarch64-apple-darwin"

    def initialize(self):
        hello = self.read()
        assert hello["type"] == "hello" and hello["protocol"] == 1
        assert hello["id"] == "com.tezbar.native." + self.slug
        capabilities = json.loads((ROOT / self.slug / "extension.json").read_text(encoding="utf8"))["capabilities"]
        ready = self.request("initialize", {"protocol":1,"extensionId":hello["id"],
            "platform":self.platform,"packageDir":str(self.directory),"dataDir":str(self.directory),
            "tempDir":str(self.directory),"migrationPaths":self.migrations,
            "hostFeatures":["navigation.session.v1"],"grantedCapabilities":capabilities})
        assert ready["ready"] is True

    def read(self):
        line = self.process.stdout.readline()
        assert line, self.process.poll()
        return json.loads(line)

    def send(self, data):
        self.process.stdin.write((json.dumps(data) + "\n").encode("utf8"))
        self.process.stdin.flush()

    def request(self, method, params, *, err=None):
        key = f"h:{uuid4()}"
        self.send({"type":"request","id":key,"method":method,"params":params})
        while True:
            frame = self.read()
            if frame["type"] == "event":
                continue
            if frame["type"] == "request":
                result = self.reverse(frame["method"], frame["params"])
                self.send({"type":"response","id":frame["id"],"result":result})
                continue
            assert frame["type"] == "response" and frame["id"] == key, frame
            if err is not None:
                assert err in frame["error"]["message"], frame
                return None
            assert "error" not in frame, frame
            return frame["result"]

    def open(self, command, preferences=None, arguments=None, *, err=None):
        self.seq += 1
        self.session = f"session-{self.seq}"
        view = self.request("session.open", {
            "sessionId":self.session, "commandName":command, "preferences":preferences or {},
            "argumentValues":arguments or {},
        }, err=err)
        return view

    def search(self, query):
        return self.request("session.call", {"sessionId":self.session,
            "operation":"extension:search-text-changed","payload":{"searchText":query}})

    def action(self, view, title, *, nth=0):
        action = [a for a in view["actions"] if a["title"] == title][nth]
        return self.request("session.call", {"sessionId":self.session,
            "operation":"extension:invoke-action","payload":{"actionId":action["id"]}})

    def reverse(self, method, params):
        self.effects.append((method, params))
        if method == "host.clipboard.writeImage":
            path = Path(params["file"])
            assert path.parent == self.directory and path.read_bytes() == PNG
        elif method == "host.dialog.confirm":
            return {"response":int(self.confirm)}
        elif method == "host.quicklinks.create":
            assert Path(params["link"]).is_file()
            return {"status":"created"}
        else:
            assert method in ("host.clipboard.write", "host.clipboard.writeFiles",
                "host.clipboard.paste","host.shell.open","host.shell.reveal","host.navigation.popToRoot"), method
        return True


@contextmanager
def host(bin_dir, slug, directory, env=None, migrations=None):
    directory.mkdir(parents=True, exist_ok=True)
    h = Host(executable(bin_dir, slug), slug, directory, env or {}, migrations or {})
    try:
        h.initialize()
        yield h
    finally:
        h.process.kill()
        h.process.wait()
        h.process.stdin.close()
        h.process.stdout.close()


def verify_pins(bin_dir):
    hashes = {}
    for slug, pin in PIN.items():
        manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf8"))
        upstream = ROOT / "upstream" / slug
        for name in ("package.json", manifest["icon"].replace("resources/", "assets/")):
            assert hashlib.sha256((upstream / name).read_bytes()).hexdigest() == pin["sourceSha256"][name]
        assert (ROOT / slug / manifest["icon"]).read_bytes() == (upstream / manifest["icon"].replace("resources/", "assets/")).read_bytes()
        assert [{"name":c["name"],"mode":c["mode"]} for c in manifest["commands"]] == pin["commands"]
        assert manifest["platforms"] == pin["platforms"]
        path = executable(bin_dir, slug)
        protocol = json.loads(subprocess.check_output([str(path), "--protocol-info"], timeout=15))
        assert (protocol["id"], protocol["version"], protocol["protocol"]) == (manifest["id"], "0.1.0", 1)
        assert set(protocol["commands"]) == {c["name"] for c in pin["commands"]}
        hashes[slug] = hashlib.sha256(path.read_bytes()).hexdigest()
    return hashes


def meme(bin_dir, root, env):
    with host(bin_dir, "meme-generator", root, env) as h:
        view = h.open("generateMeme")
        assert "Drake" in json.dumps(view) and "Invalid host" not in json.dumps(view)
        view = h.search("drake")
        view = h.action(view, "Edit Captions")
        view = h.search("fake & data")
        denied = h.action(view, "Generate and Copy Image")
        assert denied["effects"][0]["style"] == "failure" and "your own Imgflip" in json.dumps(denied)
        assert not Server.paths["/imgflip/caption_image"]
        view = h.open("generateMeme", {"username":"fixture-user","password":"fixture-password"})
        view = h.action(view, "Edit Captions")
        view = h.search("fake & data")
        view = h.action(view, "Next Caption")
        view = h.search("second")
        view = h.action(view, "Use Text As Typed")
        view = h.action(view, "Previous Caption")
        view = h.search("FAKE & DATA")
        view = h.action(view, "Update Preview")
        assert "https://i.imgflip.com/generated.png" in json.dumps(view)
        h.action(view, "Generate and Copy Image")
        h.action(view, "Copy Meme URL")
        assert h.effects[-1] == ("host.clipboard.write", {"text":"https://i.imgflip.com/generated.png"})
        view = h.open("generateMemeMemegen")
        view = h.action(view, "Edit Captions")
        view = h.search("a_b - #?/ café")
        assert "A__B_--_~h~q~s_CAF%C3%89" in json.dumps(view)
        generated = h.action(view, "Generate and Copy Image")
        assert h.effects[-1][0] == "host.clipboard.writeImage", (generated, Server.paths)
        assert not list(root.glob("meme-*"))


def crypto(bin_dir, root, env):
    root.mkdir()
    legacy = root / "legacy.json"
    write(legacy, {"crypto_portfolio":json.dumps({"ethereum":{
        LEGACY:{"address":LEGACY,"name":"Existing Fixture","timestamp":1,"token":"ethereum"}
    }})})
    preserved = legacy.read_bytes()
    with host(bin_dir, "crypto-portfolio-tracker", root, env, {"legacyPackageStorage":str(legacy)}) as h:
        invalid = h.open("add-ethereum-address", arguments={"address":"invalid"})
        assert invalid["mode"] == "no-view" and invalid["effects"][0]["style"] == "failure"
        added = h.open("add-ethereum-address", arguments={"address":ADDRESS,"name":"Fixture Wallet"})
        assert added["mode"] == "no-view" and added["effects"][0]["style"] == "success"
        portfolio = h.open("portfolio")
        assert "Existing Fixture" in json.dumps(portfolio)
        view = h.search("Fixture Wallet")
        assert "Existing Fixture" not in json.dumps(view)
        view = h.action(view, "View Balance")
        assert "$2,401.50" in json.dumps(view) and "1.000 ETH" in json.dumps(view)
        assert Server.paths["/publicnode/"] == 1 and Server.paths["/llamarpc/"] == 1
        h.action(view, "Copy Address")
        assert h.effects[-1] == ("host.clipboard.write",{"text":ADDRESS})
        h.confirm = False
        assert h.action(view,"Remove from Portfolio")["mode"] == "unchanged"
        h.confirm = True
        h.action(view,"Remove from Portfolio")
    assert legacy.read_bytes() == preserved
    with host(bin_dir, "crypto-portfolio-tracker", root, env, {"legacyPackageStorage":str(legacy)}) as h:
        assert "Fixture Wallet" not in json.dumps(h.open("portfolio"))


def recents(bin_dir, root):
    fixture = root / "files"
    entries = [
        ("Applications/Fixture.app","Fixture App","Application","2026-12-01",True),
        ("Documents/sample.txt","Fixture Document","Text","2026-12-02",False),
        ("Downloads/sample.zip","Fixture Download","Archive","2026-12-04",False),
        ("Documents/Fixture Folder","Fixture Folder","Folder","2026-12-03",True),
        ("outside.txt","Fixture Other","Text","2026-12-01",False),
    ]
    for name, _, _, _, directory in entries:
        path = fixture / name
        if directory:
            path.mkdir(parents=True)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("fixture", encoding="utf8")
    write(fixture / "spotlight.json",[dict(path=p,name=n,kind=k,used=u,directory=d) for p,n,k,u,d in entries])
    with host(bin_dir, "recents", root / "process", {"TEZBAR_RECENTS_FIXTURE":str(fixture)}) as h:
        for command, title in [("recentApplications","Fixture App"),("recentDocuments","Fixture Document"),
                               ("recentDownloads","Fixture Download"),("recentFolders","Fixture Folder")]:
            assert title in json.dumps(h.open(command)), command
        view = h.open("recents", {"limit":"2","excludeFolders":True})
        assert "Fixture Download" in json.dumps(view) and "Fixture Other" not in json.dumps(view)
        assert "Fixture Folder" not in json.dumps(view)
        view = h.action(view, "Filter by Kind")
        archive = next(i for i,row in enumerate(view["root"]["children"]) if row["props"]["title"] == "Archive")
        view = h.action(view, "Apply Kind Filter", nth=archive)
        assert "Fixture Document" not in json.dumps(view)
        for action, method in [("Open","host.shell.open"),("Show in Finder","host.shell.reveal"),
            ("Copy File","host.clipboard.writeFiles"),("Copy Path","host.clipboard.write"),
            ("Paste File","host.clipboard.paste"),("Create Quicklink","host.quicklinks.create")]:
            h.action(view,action)
            assert h.effects[-1][0] == method
        h.confirm = False
        h.action(view,"Move to Trash")
        assert (fixture / "Downloads/sample.zip").is_file()
        h.confirm = True
        h.action(view,"Move to Trash")
        assert not (fixture / "Downloads/sample.zip").exists()


def chrome(bin_dir, root):
    fixture = root / "profiles" / "chrome"
    for directory in ["Default","Profile 1","Profile 2"]:
        (fixture / directory).mkdir(parents=True)
    write(fixture/"Local State", {"profile":{"info_cache":{
        "Default":{"name":"Personal","active_time":2},
        "Profile 1":{"name":"Work","gaia_given_name":"Ada","user_name":"ada@example.invalid","active_time":3},
        "Profile 2":{"name":"Travel","active_time":1},
        "../outside":{"name":"Outside"},
    }}})
    write(fixture/"Profile 1/Bookmarks", {"roots":{"bookmark_bar":{"type":"folder","name":"Bar","children":[
        {"type":"folder","name":"Work folder","children":[
            {"type":"url","name":"Synthetic Docs","url":"https://example.invalid/docs"},
            {"type":"url","name":"Unsafe","url":"javascript:alert(1)"},
        ]},
    ]}}})
    source = {"window":1,"tab":2,"url":"https://example.invalid/source","label":"Personal"}
    write(fixture/"active-tab.json", source)
    env = {"TEZBAR_CHROME_FIXTURE":str(fixture.parent)}
    with host(bin_dir,"google-chrome-profiles",root/"process",env) as h:
        view = h.open("index", {"sortProfiles":"lastUsed","directSwitch":True})
        assert view["root"]["children"][0]["props"]["title"] == "Work"
        assert "Outside" not in json.dumps(view)
        view = h.search("ada")
        assert "Personal" not in json.dumps(view)
        h.action(view,"Bring to Front")
        h.action(view,"New Window")
        bookmark = h.action(view,"Show Bookmarks")
        assert "Synthetic Docs" in json.dumps(bookmark) and "Unsafe" not in json.dumps(bookmark)
        h.action(bookmark,"Open Bookmark")
        h.action(bookmark,"Copy Bookmark URL")
        assert h.effects[-1] == ("host.clipboard.write",{"text":"https://example.invalid/docs"})
        search = h.search("synthetic query")
        h.action(search,"Open Search or URL in Profile")
        back = h.action(search,"Back to Profiles")
        back = h.search("travel")
        h.action(back, "Hide Profile")
        assert "Travel" not in json.dumps(h.open("index"))
        hidden = h.action(h.open("index"),"Show Hidden Profiles")
        assert "Travel" in json.dumps(hidden)
        h.action(hidden,"Unhide Profile")
        view = h.open("move-current-tab")
        assert "Work" in json.dumps(view) and "Travel" in json.dumps(view) and "Personal" not in json.dumps(view)
        write(fixture/"active-tab.json", source | {"url":"https://example.invalid/changed"})
        refused = h.action(view,"Move Tab Here")
        assert "changed" in json.dumps(refused)
        write(fixture/"active-tab.json", source)
        assert "Tab moved" in json.dumps(h.action(view,"Move Tab Here"))
        view = h.open("open-profile",arguments={"directory":"Profile 1","action":"newTab"})
        assert view["mode"] == "no-view" and view["effects"][0]["style"] == "success"
        rejected = h.open("open-profile",arguments={"directory":"../outside","action":"focus"})
        assert rejected["effects"][0]["style"] == "failure"
        h.open("move-current-tab")
        earlier_move = h.session
        view = h.open("index")
        view = h.search("travel")
        h.action(view,"Hide Profile")
        refreshed = h.request("session.call",{"sessionId":earlier_move,
            "operation":"extension:refresh-session","payload":{}})
        assert refreshed["mode"] == "unchanged"
        auto = h.open("move-current-tab")
        assert auto["effects"][0]["title"] == "Tab Moved"
    records = [json.loads(line) for line in (fixture/"activation.jsonl").read_text(encoding="utf8").splitlines()]
    assert [r["action"] for r in records] == ["focus","newWindow","openUrl","openUrl","move","newTab","move"]
    assert all(r["source"] == source for r in records if r["action"] == "move")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bin_dir",type=Path)
    parser.add_argument("--package-only",action="store_true")
    args = parser.parse_args()
    bin_dir = args.bin_dir.resolve(strict=True)
    hashes = verify_pins(bin_dir)
    if not args.package_only:
        server = ThreadingHTTPServer(("127.0.0.1",0),Server)
        thread = Thread(target=server.serve_forever,daemon=True)
        thread.start()
        try:
            env = {"TEZBAR_DESKTOP_FIXTURE_HTTP":f"http://127.0.0.1:{server.server_port}/"}
            scratch = ROOT / ".scratch"
            scratch.mkdir(exist_ok=True)
            with tempfile.TemporaryDirectory(prefix="wire-",dir=scratch) as directory:
                path = Path(directory)
                meme(bin_dir,path/"meme",env)
                crypto(bin_dir,path/"crypto",env)
                recents(bin_dir,path/"recents")
                chrome(bin_dir,path/"chrome")
        finally:
            server.shutdown()
            server.server_close()
            thread.join()
    print(json.dumps({"executableSha256":hashes,"commandCount":sum(len(p["commands"]) for p in PIN.values()),
                      "fixtureProtocol":not args.package_only}, indent=2))


if __name__ == "__main__":
    main()
