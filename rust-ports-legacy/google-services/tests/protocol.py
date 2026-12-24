"""Run both standalone binaries over beta.24 JSONL with a loopback Google fixture."""
import argparse
import base64
from collections import Counter
import hashlib
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
from tempfile import TemporaryDirectory
from threading import Thread
import time
from urllib.parse import parse_qs, urlencode, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
OAUTH_ID = "000000000000-fixture.apps.googleusercontent.com"
OAUTH_SECRET = "fixture-desktop-secret"
LINK = "https://meet.google.com/abc-defg-hij"
MEET_SCOPE = "https://www.googleapis.com/auth/meetings.space.created"
EMAIL_SCOPE = "https://www.googleapis.com/auth/userinfo.email"
COMMANDS = (
    "default-profile", "default-profile-and-refocus",
    "manual-profile", "manual-profile-and-refocus",
)


class Child:
    def __init__(self, slug, bins, data, fixture=None):
        self.slug = slug
        self.bins = bins
        self.data = data
        self.fixture = fixture
        self.frames = Queue()
        self.calls = []
        self.manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))

    def __enter__(self):
        suffix = ".exe" if os.name == "nt" else ""
        exe = self.bins / (self.slug + suffix)
        env = os.environ.copy()
        if self.fixture:
            env["TEZBAR_GOOGLE_FIXTURE"] = self.fixture.url
        self.data.mkdir(exist_ok=True)
        self.process = subprocess.Popen([str(exe)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, env=env)
        thread = Thread(target=self.read, daemon=True)
        thread.start()
        try:
            hello = self.frame()
            assert hello["type"] == "hello"
            assert hello["protocol"] == 1 and hello["id"] == self.manifest["id"]
            assert hello["version"] == self.manifest["version"]
            assert self.request("initialize", protocol=1, extensionId=hello["id"],
                                packageDir=str(ROOT / self.slug), dataDir=str(self.data),
                                tempDir=str(self.data), platform="x86_64-pc-windows-msvc",
                                grantedCapabilities=self.manifest["capabilities"], reason="command")["ready"]
        except BaseException:
            self.stop()
            raise
        return self

    def stop(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait(timeout=5)
        for pipe in (self.process.stdin, self.process.stdout, self.process.stderr):
            pipe.close()

    def __exit__(self, kind, *_):
        try:
            if kind is None:
                self.request("shutdown")
                assert self.process.wait(timeout=5) == 0
                assert self.process.stderr.read() == b""
        finally:
            self.stop()

    def read(self):
        try:
            for line in self.process.stdout:
                self.frames.put(json.loads(line))
        finally:
            self.frames.put(None)

    def frame(self):
        reply = self.frames.get(timeout=25)
        if reply is None:
            raise RuntimeError(f"{self.slug} exited before sending its response")
        return reply

    def send(self, value):
        self.process.stdin.write((json.dumps(value) + "\n").encode())
        self.process.stdin.flush()

    def request(self, method, error=None, **params):
        identifier = f"h:{uuid4()}"
        self.send(dict(type="request", id=identifier, method=method, params=params))
        while True:
            frame = self.frame()
            if frame["type"] == "request":
                claimed = frame["method"].removeprefix("host.")
                assert claimed in self.manifest["capabilities"], claimed
                self.calls.append((frame["method"], frame["params"]))
                self.send(dict(type="response", id=frame["id"], result=True))
            elif frame["type"] == "response":
                assert frame["id"] == identifier
                if error:
                    assert error in frame.get("error", {}).get("message", "")
                    return None
                if "error" in frame:
                    raise AssertionError(frame["error"]["message"])
                assert OAUTH_SECRET not in json.dumps(frame)
                return frame["result"]

    def run(self, command, preferences=None):
        session = uuid4().hex
        reply = self.request("session.open", sessionId=session, commandName=command,
                             preferences=preferences or {}, argumentValues={})
        return session, reply

    def dispose(self, session):
        self.request("session.dispose", sessionId=session)

    def call(self, session, operation, error=None, **payload):
        return self.request("session.call", sessionId=session, operation="extension:" + operation,
                            payload=payload, error=error)

    def act(self, session, action, error=None, **fields):
        return self.call(session, "invoke-action", actionId=action, formValues=fields, error=error)

    def effect(self, method):
        return [params for kind, params in self.calls if kind == method][-1]


class GoogleFixture:
    def __init__(self):
        self.codes = {}
        self.counters = Counter()
        self.access = "fixture-access"
        self.refresh = "fixture-refresh"
        self.revoke_next = False
        self.reject_next_meet = False

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def data(self, status, data):
                body = json.dumps(data).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                if self.path == "/userinfo":
                    assert self.headers.get("Authorization") == f"Bearer {fixture.access}"
                    fixture.counters["userinfo"] += 1
                    self.data(200, {"email":"person@example.test","email_verified":True})
                else:
                    self.data(404, {})

            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                if self.path == "/token":
                    fields = {key: values[0] for key, values in parse_qs(body.decode()).items()}
                    assert fields["client_id"] == OAUTH_ID
                    assert fields["client_secret"] == OAUTH_SECRET
                    if fields["grant_type"] == "authorization_code":
                        auth = fixture.codes.pop(fields["code"])
                        verifier = fields["code_verifier"].encode()
                        digest = base64.urlsafe_b64encode(hashlib.sha256(verifier).digest()).rstrip(b"=").decode()
                        assert digest == auth["code_challenge"] and len(verifier) >= 43
                        assert fields["redirect_uri"] == auth["redirect_uri"]
                        fixture.counters["redeem"] += 1
                        self.data(200, {"access_token":fixture.access,"refresh_token":fixture.refresh,
                                        "expires_in":30,"token_type":"Bearer","scope":auth["scope"]})
                    else:
                        assert fields["grant_type"] == "refresh_token"
                        assert fields["refresh_token"] == fixture.refresh
                        fixture.counters["refresh"] += 1
                        if fixture.revoke_next:
                            fixture.revoke_next = False
                            self.data(400, {"error":"invalid_grant"})
                        else:
                            self.data(200, {"access_token":fixture.access,"expires_in":3600,"token_type":"Bearer"})
                elif self.path == "/v2/spaces":
                    assert self.headers.get("Authorization") == f"Bearer {fixture.access}"
                    assert json.loads(body) == {}
                    fixture.counters["create"] += 1
                    if fixture.reject_next_meet:
                        fixture.reject_next_meet = False
                        self.data(401,{})
                    else:
                        self.data(200, {"meetingUri":LINK})
                else:
                    self.data(404, {})

        fixture = self
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}/"

    def __enter__(self):
        Thread(target=self.server.serve_forever, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.server.shutdown()
        self.server.server_close()

    def authorization(self, child, profile=False):
        address = urlsplit(child.effect("host.shell.open")["target"])
        assert address.geturl().startswith(self.url) and address.path == "/authorize"
        auth = {key: values[0] for key, values in parse_qs(address.query).items()}
        assert auth["client_id"] == OAUTH_ID and "client_secret" not in auth
        assert set(auth["scope"].split()) == ({MEET_SCOPE,"openid",EMAIL_SCOPE} if profile else {MEET_SCOPE})
        assert auth["code_challenge_method"] == "S256"
        assert auth["access_type"] == "offline"
        assert set(auth["prompt"].split()) == {"select_account","consent"}
        redirect = urlsplit(auth["redirect_uri"])
        assert redirect.hostname == "127.0.0.1" and redirect.path == "/callback"
        return auth

    def callback(self, auth, *, denial=False, wrong_state=False):
        query = {"state":"invalid" if wrong_state else auth["state"]}
        if denial:
            query["error"] = "access_denied"
        else:
            code = uuid4().hex
            query["code"] = code
            if not wrong_state:
                self.codes[code] = auth
        redirect = urlsplit(auth["redirect_uri"])
        with Connection(redirect.hostname, redirect.port, timeout=2) as conn:
            conn.request("GET", redirect.path + "?" + urlencode(query))
            response = conn.getresponse()
            assert response.status == (400 if wrong_state else 200)
            response.read()


class Connection(HTTPConnection):
    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()


def titles(view):
    return [row["props"]["title"] for row in view["root"]["children"]]


def find_action(view, title):
    return next(a["id"] for a in view["actions"] if a["title"] == title)


def finish(child, session):
    for _ in range(30):
        view = child.act(session,"finish-login")
        if view["title"] != "Google Meet Sign-In":
            return view
        time.sleep(0.015)
    raise AssertionError("OAuth callback did not settle")


def verify_meet(bins, source):
    with GoogleFixture() as google, Child("google-meet", bins, source, google) as child:
        assert tuple(c["name"] for c in child.manifest["commands"]) == COMMANDS
        for command in COMMANDS:
            session, view = child.run(command)
            assert view["title"] == "Set Up Google Meet"
            child.dispose(session)
        assert not child.calls and sum(google.counters.values()) == 0

        session, _ = child.run(COMMANDS[0])
        form = child.act(session,"setup")
        assert form["root"]["type"] == "Form"
        rejected = child.act(session,"save-client",clientId="an-api-key")
        assert rejected["effects"][0]["style"] == "failure" and not child.calls
        child.act(session,"save-client",clientId=OAUTH_ID,secret=OAUTH_SECRET)
        assert not child.calls

        child.act(session,"sign-in-default")
        auth = google.authorization(child)
        assert child.effect("host.window.suppressBlur") == {"suppress":True}
        google.callback(auth, denial=True)
        denied = finish(child,session)
        assert "declined" in denied["effects"][0]["message"]
        assert child.effect("host.window.suppressBlur") == {"suppress":False}
        assert google.counters["redeem"] == 0

        child.act(session,"sign-in-default")
        auth = google.authorization(child)
        google.callback(auth, wrong_state=True)
        assert child.act(session,"finish-login")["title"] == "Google Meet Sign-In"
        canceled = child.act(session,"cancel-login")
        assert canceled["effects"][0]["title"] == "Sign-in canceled"
        redirect = urlsplit(auth["redirect_uri"])
        try:
            with Connection(redirect.hostname, redirect.port, timeout=1) as conn:
                conn.request("GET", "/callback")
        except OSError:
            pass
        else:
            raise AssertionError("Canceled sign-in left a live callback listener")

        child.act(session,"sign-in-default")
        auth = google.authorization(child)
        google.callback(auth, wrong_state=True)
        google.callback(auth)
        assert finish(child,session)["effects"][0]["title"] == "Signed in"
        assert google.counters["create"] == 0
        child.dispose(session)

        session, view = child.run(COMMANDS[0])
        assert view["mode"] == "no-view" and google.counters["refresh"] == 1
        assert child.effect("host.clipboard.write")["text"] == LINK
        assert child.effect("host.shell.open")["target"] == LINK
        child.dispose(session)

        google.reject_next_meet = True
        opened_before = sum(method == "host.shell.open" for method,_ in child.calls)
        session, view = child.run(COMMANDS[1])
        assert view["mode"] == "no-view" and google.counters["refresh"] == 2
        assert child.effect("host.window.visibility")["visible"] is False
        assert opened_before == sum(method == "host.shell.open" for method,_ in child.calls)
        child.dispose(session)

        session, _ = child.run(COMMANDS[2])
        child.act(session,"sign-in-profile")
        google.callback(google.authorization(child,profile=True))
        accounts = finish(child,session)
        assert "person@example.test" in titles(accounts) and google.counters["userinfo"] == 1
        assert child.act(session,find_action(accounts,"Create Meet"))["mode"] == "no-view"
        assert child.effect("host.shell.open")["target"] == LINK + "?authuser=person%40example.test"
        child.dispose(session)

        session, accounts = child.run(COMMANDS[3])
        assert child.act(session,find_action(accounts,"Create Meet"))["mode"] == "no-view"
        assert child.effect("host.window.visibility")["visible"] is False
        child.dispose(session)

        google.reject_next_meet = True
        google.revoke_next = True
        session, view = child.run(COMMANDS[0])
        assert "Sign in again" in view["effects"][0]["message"]
        assert "Sign In to Google" in titles(view)
        child.dispose(session)
        session, accounts = child.run(COMMANDS[2])
        child.act(session,find_action(accounts,"Sign Out of This Account"))
        new_session, after = child.run(COMMANDS[2])
        assert "person@example.test" not in titles(after)
        child.dispose(new_session)
        child.dispose(session)

    with GoogleFixture() as google, Child("google-meet", bins, source, google) as child:
        session, view = child.run(COMMANDS[0])
        assert "Sign In to Google" in titles(view) and sum(google.counters.values()) == 0
        child.dispose(session)

    ciphertext = (source / "google-meet.dpapi").read_bytes()
    for secret in (OAUTH_SECRET, OAUTH_ID, "fixture-access", "fixture-refresh"):
        assert secret.encode() not in ciphertext and secret.encode("utf-16-le") not in ciphertext
    print("Meet fixture passed: four pinned commands, setup, signed state and PKCE, denial, cancellation, "
          "default and named account grants, refresh/401/revocation, sign-out, Windows DPAPI")


def verify_drive(bins, source, mount):
    mount.mkdir()
    (mount / "Visible Folder").mkdir()
    (mount / "Excluded").mkdir()
    files = {
        "Visible Folder/Quarterly Report.txt": "report",
        "Excluded/Quarterly Excluded.txt": "excluded",
        ".Quarterly Private.txt": "hidden"
    }
    for path, data in files.items():
        (mount / path).write_text(data, encoding="utf-8")
    with Child("google-drive", bins, source) as child:
        assert [c["name"] for c in child.manifest["commands"]] == ["index"]
        session, missing = child.run("index",{"googleDriveRootPath":str(mount / "unmounted")})
        assert missing["title"] == "Google Drive Folder"
        child.act(session,"settings")
        child.dispose(session)

        prefs = {"googleDriveRootPath":str(mount), "excludePaths":str(mount / "Excluded"),
                 "shouldShowDirectories":True}
        session, initial = child.run("index",prefs)
        assert "Visible Folder" in titles(initial)
        result = child.call(session,"search-text-changed",searchText="qtrl rpt")
        assert titles(result) == ["Quarterly Report.txt"]
        report = mount / "Visible Folder" / "Quarterly Report.txt"
        child.act(session,find_action(result,"Open File"))
        assert Path(child.effect("host.shell.open")["target"]) == report
        child.act(session,find_action(result,"Reveal in File Manager"))
        assert Path(child.effect("host.shell.reveal")["path"]) == report
        child.act(session,find_action(result,"Copy Path"))
        assert Path(child.effect("host.clipboard.write")["text"]) == report
        child.act(session,find_action(result,"Copy Parent Folder Path"))
        assert Path(child.effect("host.clipboard.write")["text"]) == report.parent
        assert child.act(session,find_action(result,"Show Details"))["root"]["type"] == "Detail"
        favorite = child.act(session,find_action(result,"Add to Favorites"))
        assert find_action(favorite,"Remove from Favorites")
        child.act(session,find_action(result,"Open File"),error="expired")
        (mount / "Brand New.txt").write_text("new",encoding="utf-8")
        child.act(session,"reindex")
        assert "Brand New.txt" in titles(child.call(session,"search-text-changed",searchText="new"))
        assert "Quarterly Report.txt" == titles(child.call(session,"search-text-changed",searchText=""))[0]
        child.dispose(session)

        prefs["shouldShowHiddenFiles"] = True
        session, _ = child.run("index",prefs)
        assert ".Quarterly Private.txt" in titles(child.call(session,"search-text-changed",searchText="quarter"))
        child.dispose(session)
    print("Drive fixture passed: pinned index command, mount setup, fuzzy search, folders, exclusions, "
          "hidden files, open/reveal/copy, details, favorites, reindex and stale-action protection")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--bins",type=Path,required=True)
    parser.add_argument("--production-smoke",action="store_true")
    args = parser.parse_args()
    assert os.name == "nt", "Run this validation on Windows"
    with TemporaryDirectory(prefix="fixture-",dir=ROOT) as folder:
        data = Path(folder)
        if args.production_smoke:
            with Child("google-meet",args.bins,data / "meet") as child:
                session, view = child.run(COMMANDS[0])
                assert view["title"] == "Set Up Google Meet" and not child.calls
                child.dispose(session)
            print("Production Meet binary negotiation and credential-free launch passed")
        else:
            verify_meet(args.bins,data / "meet")
        verify_drive(args.bins,data / "drive",data / "mount")


if __name__ == "__main__":
    main()
