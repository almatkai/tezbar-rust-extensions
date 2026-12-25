"""Protocol tests for the security-01 lane. Run through tools/remote.py.

Services are local servers, programs are stand-ins from these tests, and the home folder is a
temporary one, so no real account, password store, VPN, cluster or microphone is ever used.
"""
import base64
import hashlib
import hmac
import json
import os
from pathlib import Path
import plistlib
import re
import secrets
import shutil
import struct
import sys
import time
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import MAC, FakeTools, action, items, mac_only, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
DEAD = "http://127.0.0.1:9"  # Nothing listens there.
OPEN, COPY, ASK, SETTINGS = "host.shell.open", "host.clipboard.write", "host.dialog.confirm", "host.settings.open"
READ, PASTE, REVEAL, HIDE = "host.clipboard.read", "host.clipboard.pasteText", "host.shell.reveal", "host.window.visibility"
SELECTION, LAUNCH, APPS, WITH = "host.selection.read", "host.window.launchCommand", "host.apps.list", "host.shell.openWithApp"
TEXT = "Привет 🙂 & <b>"


class Port(harness.Port):
    """Refuses actions of a view that is gone, because the extension only draws again for those."""

    def __init__(self, *args, **options):
        super().__init__(*args, **options)
        self.views = {}

    def request(self, method, *, error=None, **params):
        reply = super().request(method, error=error, **params)
        if isinstance(reply, dict) and reply.get("mode") == "view":
            self.views[params["sessionId"]] = shown(reply)
        return reply

    def act(self, session, action_id, /, *, error=None, **values):
        assert json.dumps(action_id) in self.views[session], f"{action_id} belongs to an older view"
        return self.request("session.call", sessionId=session, operation="extension:invoke-action",
                            payload={"actionId": action_id, "formValues": values}, error=error)


def port_of(slug, data, *, tools=None, origin=DEAD, answers=None, **effects):
    """`answers` are the answers to the questions in turn; the default is yes. The extension's own
    files are in `data/app`, its home folder is `data/home`."""
    home, none = data / "home", data / "no-tools"
    home.mkdir(exist_ok=True)
    none.mkdir(exist_ok=True)
    ask = (lambda _: answers.pop(0)) if answers is not None else YES
    host = {OPEN: True, COPY: True, ASK: ask, SETTINGS: True, HIDE: True, PASTE: True, REVEAL: True, LAUNCH: True, SELECTION: "", WITH: True}
    env = {"TEZBAR_PORT_FIXTURE_HOME": str(home), "TEZBAR_PORT_FIXTURE_TOOLS": str(none), **(tools.env if tools else {})}
    return Port(BINS, LANE, slug, data / "app", {**host, **effects}, origin=origin, env=env)


def fake(folder, **sources):
    """Stand-ins that Windows can start too."""
    tools = FakeTools(folder, **sources)
    if not MAC:
        for name in sources:
            (tools.folder / f"{name}.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0{name}" %*\n', encoding="utf-8")
    return tools


def program(tools, name):
    return str(tools.folder / (name if MAC else f"{name}.cmd"))


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return [c["text"] for c in calls(port, COPY)]


def opened(port):
    return [c["target"] for c in calls(port, OPEN)]


def launched(port):
    return [c["commandName"] for c in calls(port, LAUNCH)]


def shown(view):
    return json.dumps(view, ensure_ascii=False)


def said(reply):
    """Every notice of a reply, and the message of a command without a view."""
    lines = [f"{e.get('title') or ''} {e.get('message') or ''}" for e in reply.get("effects") or []]
    return " ".join([*lines, reply.get("message") or ""])


def names(view):
    return [a["title"] for a in view["actions"]]


def first(view, row):
    """What Enter does on a row."""
    chosen = item(view, row)["actionIds"][0]
    return next(a["title"] for a in view["actions"] if a["id"] == chosen)


def markdown(view):
    return view["root"]["props"]["markdown"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def item(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def sections(view):
    return [props["title"] for props in items(view, "List.Section")]


def facts(view, title):
    """The labels in the panel beside a row."""
    row = next(n for n in harness.nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return {n["props"]["title"]: n["props"].get("text") for n in harness.nodes(row) if n["type"].endswith("Metadata.Label")}


def notes(row):
    return [a["text"] for a in row["accessories"]]


def do(port, session, view, title, row=None, /, **values):
    """Chooses an action by its title, of one row when `row` is the title of one."""
    return port.act(session, action(view, title, item(view, row) if row else None), **values)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def choose(port, session, view, value):
    """Picks a value in the menu of the search field."""
    root = view["root"]["props"]
    return port.act(session, root["searchBarAccessory"]["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def until(port, session, view, ready, limit=30):
    """Refreshes as the app does until `ready(view)`."""
    end = time.monotonic() + limit
    while not ready(view):
        assert time.monotonic() < end, f"It did not get there: {shown(view)[:900]}"
        time.sleep(0.05)
        reply = port.refresh(session)
        view = reply if reply["mode"] == "view" else view
    return view


def files_hide(folder, *private):
    for file in Path(folder).rglob("*"):
        if file.is_file():
            content = file.read_bytes()
            for secret in private:
                assert secret.encode() not in content, f"{secret} is readable in {file.name}"


class Service:
    """Answers through `handler(method, path, query, headers, body)` for one host, and first with
    whatever a test puts in `fail`. `log` has the method and the path of every request."""

    def __init__(self, host, handler):
        self.host, self.handler, self.fail, self.log = host, handler, [], []

    def __call__(self, method, host, path, query, headers, body):
        assert host == self.host, host
        headers = {name.lower(): value for name, value in headers.items()}
        self.log.append((method, path))
        if self.fail:
            return self.fail.pop(0)
        kind = headers.get("content-type", "")
        if kind.startswith("application/json"):
            body = json.loads(body)
        elif kind.startswith("application/x-www-form-urlencoded"):
            body = {name: values[0] for name, values in parse_qs(body.decode(), keep_blank_values=True).items()}
        return self.handler(method, path, {k: v[0] for k, v in parse_qs(query, keep_blank_values=True).items()}, headers, body)


def several(*services):
    """One server for more than one host."""
    def route(method, host, *rest):
        service = next((s for s in services if s.host == host), None)
        return service(method, host, *rest) if service else (404, "")
    return route


BAD = [((500, "x"), "HTTP 500"), ((429, {}), "rate limiting"), ((404, {}), "could not find"), ((200, "<html>"), "invalid JSON")]


# ---- One-time codes ----

KEY = b"12345678901234567890"
BASE32 = base64.b32encode(KEY).decode()


def totp(at, digits=6, period=30):
    digest = hmac.new(KEY, struct.pack(">Q", int(at) // period), "sha1").digest()
    start = digest[-1] & 15
    return str((struct.unpack(">I", digest[start:start + 4])[0] & 0x7FFFFFFF) % 10**digits).zfill(digits)


def around(shift=0, **kind):
    """The codes that were right in the last seconds."""
    now = time.time() + shift
    return {totp(at, **kind) for at in (now - 8, now - 4, now)}


# ---- ente-auth ----

ENTE = json.loads((LANE / "tests" / "ente.json").read_text(encoding="utf-8"))
PROOF, PASSWORD, EMAIL = ENTE["srp"], ENTE["password"], "me@example.com"
PRIME = int(re.sub(r"[^0-9A-F]", "", re.search(r'PRIME: &str = "(.*?)"', (LANE / "src/ente_auth/crypto.rs").read_text(encoding="utf-8"), re.S)[1]), 16)


def sha(*parts):
    return hashlib.sha256(b"".join(parts)).digest()


def big(number):
    return number.to_bytes(512, "big")


def b64(data):
    return base64.b64encode(data).decode()


class Ente(Service):
    """The parts of Ente's server that Tezbar uses, with the server's half of SRP-6a."""

    def __init__(self):
        super().__init__("api.ente.com", self.answer)
        self.by_email, self.second, self.passkey, self.liar = False, False, False, False
        self.valid, self.logouts, self.sent, self.records = True, 0, [], ENTE["diff"]

    def permit(self):
        return {"id": 42, "keyAttributes": ENTE["keyAttributes"], "encryptedToken": ENTE["encryptedToken"]}

    def first(self):
        if self.second:
            return {"id": 42, "twoFactorSessionID": "second-step"}
        return {"id": 42, "passkeySessionID": "key-step"} if self.passkey else self.permit()

    def answer(self, method, path, query, headers, body):
        assert headers["x-client-package"] == "io.ente.auth"
        self.sent.append(shown(body) if isinstance(body, dict) else "")
        if path == "/users/srp/attributes":
            assert query == {"email": EMAIL}
            recipe = {name: ENTE["keyAttributes"][name] for name in ("kekSalt", "memLimit", "opsLimit")}
            return 200, {"attributes": {"srpUserID": PROOF["userID"], "srpSalt": PROOF["salt"], "isEmailMFAEnabled": self.by_email, **recipe}}
        if path == "/users/srp/create-session":
            assert body["srpUserID"] == PROOF["userID"]
            theirs, known = base64.b64decode(body["srpA"]), int.from_bytes(base64.b64decode(PROOF["verifier"]), "big")
            own = secrets.randbits(512) | 1
            factor = int.from_bytes(sha(big(PRIME), big(5)), "big")
            public = big((factor * known + pow(5, own, PRIME)) % PRIME)
            mix = int.from_bytes(sha(theirs, public), "big")
            shared = big(pow(int.from_bytes(theirs, "big") * pow(known, mix, PRIME) % PRIME, own, PRIME))
            self.wanted = sha(theirs, public, shared)
            self.reply = sha(theirs, self.wanted, sha(shared))
            return 200, {"sessionID": "one", "srpB": b64(public)}
        if path == "/users/srp/verify-session":
            if base64.b64decode(body["srpM1"]) != self.wanted:
                return 401, {}
            return 200, {"srpM2": b64(bytes(32) if self.liar else self.reply), **self.first()}
        if path == "/users/ott":
            assert body == {"email": EMAIL, "purpose": "login"}
            return 200, ""
        if path == "/users/verify-email":
            return (200, self.first()) if body == {"email": EMAIL, "ott": "123456"} else (401, {})
        if path == "/users/two-factor/verify":
            return (200, self.permit()) if body == {"sessionID": "second-step", "code": "654321"} else (401, {})
        if not self.valid or headers.get("x-auth-token") != ENTE["token"]:
            return 401, {}
        if path == "/users/logout":
            self.logouts += 1
            return 200, ""
        if path == "/authenticator/key":
            return 200, ENTE["authKey"]
        assert path == "/authenticator/entity/diff", path
        return 200, {"diff": [one for one in self.records if one["updatedAt"] > int(query["sinceTime"])]}


def synced(view):
    return any(title.startswith("Up to date") for title in sections(view))


def signed_in(port):
    session, view = port.open("sign-in")
    return session, do(port, session, view, "Sign In", email=EMAIL, password=PASSWORD, server="")


def test_ente_password_is_proven_and_codes_are_shown(data):
    ente, answers = Ente(), [NO, YES]
    with web(ente) as (origin, _), port_of("ente-auth", data, origin=origin, answers=answers) as port:
        session, view = port.open("index")
        assert "No codes yet" in shown(view)
        do(port, session, view, "Sign In to Ente")
        assert launched(port) == ["sign-in"] and ente.log == []
        session, view = port.open("sign-in")
        do(port, session, view, "Sign In", email="me", password="x", error="Enter your email")
        do(port, session, view, "Sign In", email=EMAIL, password="", error="Enter the password")
        do(port, session, view, "Sign In", email=EMAIL, password="x", server="http://example.com", error="https://")
        do(port, session, view, "Sign In", email=EMAIL, password="wrong", error="did not accept this email address and password")
        ente.liar = True
        do(port, session, view, "Sign In", email=EMAIL, password=PASSWORD, error="could not prove")
        ente.liar = False
        view = do(port, session, view, "Sign In", email=" Me@Example.com ", password=PASSWORD, server="")
        assert "You are signed in" in markdown(view) and said(view).strip() == "Signed in" and launched(port)[-1] == "index"
        assert not any(PASSWORD in body or ENTE["kek"] in body for body in ente.sent), "The password left the computer"

        session, view = port.open("index")
        view = until(port, session, view, synced)
        assert titles(view) == ["GitHub", "Почта"]
        first, second = facts(view, "GitHub"), facts(view, "Почта")
        assert first["Current"] in around() and first["Next"] in around(30) and first["Username"] == "octo", first
        assert second["Current"] in around(digits=8, period=60) and second["Period"] == "60 s" and second["Username"] == "Имя"
        assert BASE32 not in shown(view) and "work" in shown(view) and "https://github.com" in shown(view)
        do(port, session, view, "Paste Current", "Почта")
        assert calls(port, PASTE)[-1]["text"] in around(digits=8, period=60)
        do(port, session, view, "Copy Next", "GitHub")
        assert copied(port)[-1] in around(30)
        do(port, session, view, "Copy Current", "Почта")
        assert copied(port)[-1] in around(digits=8, period=60)
        port.dispose(session)

        session, view = port.open("index", preferences={"primaryAction": "copy"})
        assert titles(view)[0] == "Почта", "The entry used most is first"
        assert action(view, "Copy Current") == item(view, "Почта")["actionIds"][0]
        view = until(port, session, view, synced)
        assert "Ranking reset" in said(do(port, session, view, "Reset Ranking", "Почта"))
        port.dispose(session)
        session, view = port.open("index")
        assert titles(view)[0] == "GitHub"
        files_hide(port.data, PASSWORD, BASE32, ENTE["token"], ENTE["masterKey"], ENTE["kek"], "octo")

        view = until(port, session, view, synced)
        assert do(port, session, view, "Sign Out of Ente")["mode"] == "unchanged" and ente.logouts == 0
        view = do(port, session, view, "Sign Out of Ente")
        assert "Sign in to Ente" in shown(view) and ente.logouts == 1 and answers == [] and len(calls(port, ASK)) == 2
        assert not (port.data / "ente-entries.json").exists()


def test_ente_saved_codes_survive_a_failure_but_not_the_end_of_the_session(data):
    ente = Ente()
    with web(ente) as (origin, _), port_of("ente-auth", data, origin=origin) as port:
        signed_in(port)
        ente.fail = [(500, "")]
        session, view = port.open("index")
        view = until(port, session, view, lambda view: "Ente has problems" in shown(view))
        assert titles(view) == []
        view = until(port, session, do(port, session, view, "Sync Now"), synced)
        for bad, status in [((500, ""), "Offline"), ((200, "<html>"), "Sync failed"), ((200, {"userID": 7}), "Sync failed")]:
            ente.fail = [bad]
            view = do(port, session, view, "Sync Now")
            view = until(port, session, view, lambda view: sections(view)[0].startswith(status))
            assert titles(view) == ["GitHub", "Почта"] and facts(view, "GitHub")["Problem"], view
            view = until(port, session, do(port, session, view, "Sync Now"), synced)
        do(port, session, view, "Copy Current", "GitHub")
        ente.valid = False
        view = until(port, session, do(port, session, view, "Sync Now"), lambda view: "session has ended" in shown(view))
        assert titles(view) == [] and "Sign In to Ente" in names(view) and not (port.data / "ente-entries.json").exists()
    with port_of("ente-auth", data) as port:
        session, view = port.open("sign-in")
        assert "email" in fields(view)
        do(port, session, view, "Sign In", email=EMAIL, password="x", error="Could not reach")


def test_ente_codes_by_email_second_step_and_passkeys(data):
    ente = Ente()
    ente.by_email = ente.second = True
    with web(ente) as (origin, _), port_of("ente-auth", data, origin=origin) as port:
        session, view = signed_in(port)
        assert list(fields(view)) == ["code"] and "email address" in shown(view)
        do(port, session, view, "Continue", code="12", error="six digits")
        do(port, session, view, "Continue", code="111111", error="did not accept")
        view = do(port, session, view, "Continue", code="123 456")
        assert "authenticator app" in shown(view)
        do(port, session, view, "Continue", code="000000", error="did not accept")
        view = do(port, session, view, "Continue", code="654321")
        assert "You are signed in" in markdown(view)
        view = do(port, session, view, "Sign Out of Ente")
        assert "email" in fields(view) and ente.logouts == 1
        # With a code by email, a wrong password shows only when the keys are opened.
        ente.second = False
        view = do(port, session, view, "Sign In", email=EMAIL, password="wrong")
        view = do(port, session, view, "Continue", code="123456")
        assert list(fields(view)) == ["password"] and "does not open the account" in shown(view)
        view = do(port, session, view, "Sign In", password=PASSWORD)
        assert "You are signed in" in markdown(view)
        view = do(port, session, view, "Sign Out of Ente")
        ente.passkey, ente.by_email = True, False
        view = do(port, session, view, "Sign In", email=EMAIL, password=PASSWORD)
        assert "needs a passkey" in markdown(view)
        view = do(port, session, view, "Use Another Account")
        assert fields(view)["email"]["defaultValue"] == EMAIL
        files_hide(port.data, PASSWORD, ENTE["token"], ENTE["masterKey"])


LINKS = f"""otpauth://totp/GitHub:octo?secret={BASE32}&issuer=GitHub
otpauth://totp/%D0%9F%D0%BE%D1%87%D1%82%D0%B0:%D0%98%D0%BC%D1%8F?secret={BASE32}&digits=8&period=60
otpauth://totp/Broken?secret=!!!
"""
ENTE_NEW = f"""args = sys.argv[1:]
if args == ['--version']:
    print('ente version 0.4.2')
elif args == ['account', 'list', '--json']:
    print(json.dumps([{{'email': 'p@example.com', 'apps': ['photos']}}, {{'email': 'me@example.com', 'apps': ['auth']}}]))
elif args[:2] == ['auth', 'export'] and args[-2:] == ['--account', 'me@example.com']:
    with open(args[args.index('--output') + 1], 'x', encoding='utf-8') as file:
        file.write({LINKS!r})
else:
    sys.exit('unknown command')
"""
ENTE_OLD = f"""import pathlib
args, folder = sys.argv[1:], pathlib.Path(__file__).with_name('folder')
if args == ['version']:
    print('Version 0.2.3')
elif args == ['account', 'list']:
    now = folder.read_text(encoding='utf-8') if folder.exists() else '/old'
    sys.stdout.buffer.write(('====\\nEmail:    me@example.com\\nApp:      auth\\nExportDir:  ' + now + '\\n====\\n').encode())
elif args[:-1] == ['account', 'update', '--app', 'auth', '--email', 'me@example.com', '--dir']:
    folder.write_text(args[-1], encoding='utf-8')
elif args == ['export']:
    pathlib.Path(folder.read_text(encoding='utf-8'), 'ente_auth.txt').write_text({LINKS!r}, encoding='utf-8')
else:
    sys.exit('unknown command')
"""


def test_ente_exports_are_imported_and_deleted(data):
    tools, answers = fake(data, ente=ENTE_NEW), [NO, YES, YES, NO, YES]
    file = data / "home" / "Documents" / "ente" / "ente_auth.txt"
    pictures = Service("raw.githubusercontent.com", lambda method, path, *_: (200, {"icons": [{"title": "GitHub"}, {"title": "X", "slug": "ex"}]}))
    with web(pictures) as (origin, _), port_of("ente-auth", data, tools=tools, origin=origin, answers=answers) as port:
        session, view = port.open("export")
        assert "2 entries exported" in markdown(view) and "octo" in markdown(view) and "1 entry could not be read" in markdown(view)
        assert BASE32 not in shown(view) and file.is_file()
        do(port, session, view, "Show in Folder")
        assert calls(port, REVEAL) == [{"path": str(file)}]
        do(port, session, view, "Import These Entries")
        assert launched(port) == ["import"]
        do(port, session, view, "Export Again")
        assert not list(file.parent.glob("*.tmp"))
        assert "2 entries imported" in said(port.open("import")[1]) and file.exists()

        session, view = port.open("index")
        assert titles(view) == ["GitHub", "Почта"] and sections(view) == ["Imported entries"]
        assert facts(view, "GitHub")["Current"] in around() and item(view, "GitHub")["icon"] == "🔑"
        assert pictures.log == [], "Nobody asked for pictures"
        pictures.fail = [(500, "")]
        do(port, session, view, "Show Service Icons", error="HTTP 500")
        view = do(port, session, view, "Show Service Icons")
        assert item(view, "GitHub")["icon"].endswith("/icons/github.svg") and item(view, "Почта")["icon"] == "🔑"
        view = do(port, session, view, "Hide Service Icons")
        assert item(view, "GitHub")["icon"] == "🔑"
        do(port, session, view, "Copy Current", "GitHub")
        files_hide(port.data, BASE32, "octo")

        _, reply = port.open("delete")
        assert file.exists() and said(reply).strip() == ""
        assert "Export deleted" in said(port.open("delete")[1]) and not file.exists()
        assert "There is no export" in said(port.open("delete")[1])
        assert "imported" in said(port.open("import", preferences={"deleteExport": True})[1]) and not file.exists()
        assert do(port, session, view, "Remove Imported Entries")["mode"] == "unchanged"
        view = do(port, session, view, "Remove Imported Entries")
        assert "No codes yet" in shown(view) and answers == []


def test_ente_old_program_other_folders_and_missing_program(data):
    tools = fake(data, ente=ENTE_OLD)
    folder = data / "Мои коды"
    preferences = {"cliPath": f'"{tools.folder}"', "exportPath": f'"{folder}"'}
    with port_of("ente-auth", data) as port:
        _, view = port.open("export", preferences=preferences)
        assert "2 entries exported" in markdown(view) and (folder / "ente_auth.txt").is_file()
        session, view = port.open("export")
        assert "missing" in shown(view)
        do(port, session, view, "How to Install It")
        do(port, session, view, "Open Settings")
        assert "ente-io" in opened(port)[0] and calls(port, SETTINGS)
        assert "missing" in shown(do(port, session, view, "Try Again"))
        port.open("import", error="was not found")
        # The last export is good enough when the program is gone.
        assert "already there" in said(port.open("import", preferences={**preferences, "cliPath": str(data / "gone")})[1])
        port.open("export", preferences={"exportPath": "relative"}, error="not a full path")
    assert ["ente", "account", "update", "--app", "auth", "--email", EMAIL, "--dir", str(folder)] in tools.calls("ente")
    tools = fake(data, ente="sys.exit('no auth' if 'list' in sys.argv else 0) if 'export' not in sys.argv else None")
    with port_of("ente-auth", data, tools=tools) as port:
        _, view = port.open("export")
        assert "The export did not work" in shown(view) and "no auth" in shown(view) and "Refresh" in names(view)


# ---- pass and password-store ----

GPG = """import base64, pathlib
if '--passphrase-fd' in sys.argv and sys.stdin.readline() != 'open sesame\\n':
    sys.exit('gpg: public key decryption failed: Bad passphrase')
data = pathlib.Path(sys.argv[-1]).read_bytes()
if data == b'locked':
    sys.exit('gpg: decryption failed: No secret key')
sys.stdout.buffer.write(base64.b64decode(data))
"""
PASS = """import base64, os, pathlib
root = pathlib.Path(os.environ['PASSWORD_STORE_DIR'])
command, rest = sys.argv[1], sys.argv[sys.argv.index('--') + 1:]
file = lambda name: root / (name + '.gpg')
def write(name, data):
    file(name).parent.mkdir(parents=True, exist_ok=True)
    file(name).write_bytes(base64.b64encode(data))
if command == 'generate':
    write(rest[0], b'made-by-pass\\n')
    print('The generated password is made-by-pass')
elif command == 'insert':
    write(rest[0], sys.stdin.buffer.read())
elif command == 'mv':
    file(rest[1]).parent.mkdir(parents=True, exist_ok=True)
    file(rest[0]).rename(file(rest[1]))
elif command == 'rm':
    file(rest[0]).unlink()
"""
HIDDEN = "s3cret: pass"


def put(root, name, text):
    file = root / f"{name}.gpg"
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_bytes(base64.b64encode(text.encode()))


def content(root, name):
    return base64.b64decode((root / f"{name}.gpg").read_bytes()).decode()


def test_pass_opens_entries_without_showing_them(data):
    tools, root = fake(data, gpg=GPG), data / "home" / ".password-store"
    with port_of("pass", data, tools=tools) as port:
        session, view = port.open("index")
        assert "No password store" in shown(view)
        root.mkdir()
        view = do(port, session, view, "Refresh")
        assert "is empty" in shown(view)
        put(root, "Work/Почта 🙂", f"{HIDDEN}\nlogin: me@example.com\n\notpauth://totp/x?secret={BASE32}\nсвободный текст\n")
        put(root, "bank", "1234\n")
        put(root, "empty", "")
        put(root, ".git/hidden", "x")
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["bank", "empty", "Почта 🙂"] and sections(view) == ["3 entries"]
        assert titles(port.search(session, "work ПОЧТА")) == ["Почта 🙂"]
        assert "No entry fits" in shown(port.search(session, "zzz"))
        view = port.search(session, "")
        do(port, session, view, "Copy Name", "Почта 🙂")
        assert copied(port) == ["Work/Почта 🙂"]
        assert "is empty" in shown(do(port, session, view, "Open Entry", "empty"))
        session, view = port.open("index")
        view = back(port, session, do(port, session, view, "Open Entry", "bank"))
        view = do(port, session, view, "Open Entry", "Почта 🙂")
        assert titles(view) == ["Password", "login", "One-Time Code", "Note"] and HIDDEN not in shown(view)
        do(port, session, view, "Paste", "Password")
        assert calls(port, PASTE) == [{"text": HIDDEN}] and first(view, "Password") == "Paste"
        do(port, session, view, "Copy", "One-Time Code")
        assert copied(port)[-1] in around() and calls(port, HIDE)
        view = do(port, session, view, "Show Value", "Password")
        assert item(view, "Password")["subtitle"] == HIDDEN and "me@example.com" not in shown(view)
        view = do(port, session, view, "Hide Value", "Password")
        assert HIDDEN not in shown(view)
        assert titles(back(port, session, view)) == ["bank", "empty", "Почта 🙂"]

        session, view = port.open("index", preferences={"defaultAction": "copy"})
        (root / "bank.gpg").write_bytes(b"locked")
        view = do(port, session, view, "Open Entry", "bank")
        assert "could not be opened" in shown(view) and "No secret key" in shown(view)
        put(root, "bank", "1234\n")
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["Password"] and first(view, "Password") == "Copy"
        files_hide(port.data, HIDDEN, "1234", BASE32)
    with port_of("pass", data) as port:
        session, view = port.open("index")
        do(port, session, view, "Open Entry", "bank", error="GnuPG is missing")
        # The folder of Homebrew, or a program in it, can be in the settings.
        for path in (tools.folder, program(tools, "gpg")):
            session, view = port.open("index", preferences={"customBrewPath": str(path)})
            assert titles(do(port, session, view, "Open Entry", "bank")) == ["Password"]


def test_password_store_reads_and_changes_entries(data):
    tools, root, answers = fake(data, **{"gpg": GPG, "pass": PASS}), data / "Хранилище", [NO, YES, NO, YES]
    preferences = {"PASSWORDS_PATH": str(root), "GPG_KEY": "open sesame", "ADDITIONAL_PATH": ""}
    with port_of("password-store", data, tools=tools, answers=answers) as port:
        session, view = port.open("pass", preferences=preferences)
        assert "No password store" in shown(view) and "Open Settings" in names(view)
        put(root, "Work/mail", f"{HIDDEN}\notpauth://totp/x?secret={BASE32}\n")
        put(root, "bank", "1234\n")
        session, view = port.open("pass", preferences={**preferences, "GPG_KEY": "wrong"})
        assert "Bad passphrase" in shown(do(port, session, view, "Open Entry", "mail"))
        session, view = port.open("pass", preferences=preferences)
        assert titles(view) == ["bank", "mail"]
        entry = do(port, session, view, "Open Entry", "mail")
        assert titles(entry) == ["Password", "One-Time Code"] and first(entry, "Password") == "Copy" and HIDDEN not in shown(entry)
        do(port, session, entry, "Copy", "Password")
        assert copied(port) == [HIDDEN]
        view = back(port, session, entry)
        assert titles(view) == ["mail", "bank"], "The entry of the last minutes is on top"
        entry = do(port, session, view, "Open Entry", "mail")
        assert titles(entry) == ["One-Time Code", "Password"], "The code is needed after the password"
        view = back(port, session, entry)

        form = do(port, session, view, "Generate Password", "mail")
        assert fields(form)["path"]["defaultValue"] == "Work/"
        do(port, session, form, "Generate Password", path="../outside", error="inside the password store")
        view = do(port, session, form, "Generate Password", path="Work/новый")
        assert "Password created" in said(view) and "made-by-pass" not in shown(view) and content(root, "Work/новый") == "made-by-pass\n"

        form = do(port, session, view, "Insert Password", "bank")
        do(port, session, form, "Save Password", path="bank", password="", metadata="", error="one line")
        assert do(port, session, form, "Save Password", path="bank", password="n3w pass", metadata="")["mode"] == "unchanged"
        assert content(root, "bank") == "1234\n"
        view = do(port, session, form, "Save Password", path="bank", password="n3w pass", metadata="login: я\nnote")
        assert "Password saved" in said(view) and content(root, "bank").replace("\r", "") == "n3w pass\nlogin: я\nnote\n"

        form = do(port, session, view, "Rename Entry", "bank")
        do(port, session, form, "Rename Entry", path="bank", error="different path")
        do(port, session, form, "Rename Entry", path="Work/mail", error="already an entry")
        view = do(port, session, form, "Rename Entry", path="Money/bank")
        assert "Entry renamed" in said(view) and content(root, "Money/bank").startswith("n3w")
        assert do(port, session, view, "Delete Entry", "bank")["mode"] == "unchanged" and (root / "Money/bank.gpg").exists()
        view = do(port, session, view, "Delete Entry", "bank")
        assert "Entry deleted" in said(view) and "bank" not in titles(view) and answers == []
        files_hide(port.data, HIDDEN, "n3w pass", "open sesame", BASE32)
    assert not any("n3w" in shown(call) or "sesame" in shown(call) for call in tools.calls()), "A secret was an argument"
    (tools.folder / Path(program(tools, "pass")).name).unlink()
    with port_of("password-store", data, tools=tools) as port:
        session, view = port.open("pass", preferences=preferences)
        form = do(port, session, view, "Generate Password", "mail")
        do(port, session, form, "Generate Password", path="x", error="pass program is missing")
        assert titles(do(port, session, back(port, session, form), "Open Entry", "mail"))


# ---- mullvad ----

RELAYS = """Albania (al)
\tTirana (tia) @ 41.32795°N, 19.81902°W
\t\tal-tia-wg-003 (31.171.153.66) - WireGuard, hosted by iRegister (rented)
\t\tal-tia-wg-004 (31.171.154.50) - WireGuard, hosted by iRegister (rented)
Sweden (se)
\tMalmö (mma) @ 55°N, 13°W
\t\tse-mma-wg-001 (193.138.218.220) - WireGuard, hosted by 31173 (owned)
"""
MULLVAD = f"""import pathlib
state, args = pathlib.Path(__file__).with_name('state'), sys.argv[1:]
now = state.read_text() if state.exists() else 'Disconnected'
if args == ['status']:
    print(now)
elif args in (['connect'], ['reconnect']):
    state.write_text('Connected\\n  Relay: se-mma-wg-001')
elif args == ['disconnect']:
    state.write_text('Disconnected')
elif args == ['relay', 'list']:
    sys.stdout.buffer.write({RELAYS!r}.encode())
elif args[:3] != ['relay', 'set', 'location'] or 'se' in args:
    sys.exit('Error: the daemon is not running')
"""


def test_mullvad_connection_is_checked(data):
    about = {"ip": "193.138.218.220", "country": "Sweden", "city": "Malmö", "latitude": 55.6, "longitude": 13, "mullvad_exit_ip": True,
             "mullvad_exit_ip_hostname": "se-mma-wg-001", "mullvad_server_type": "WireGuard", "organization": "31173",
             "blacklisted": {"blacklisted": True, "results": [{"name": "List A", "blacklisted": True}, {"name": "List B", "blacklisted": False}]}}
    service = Service("am.i.mullvad.net", lambda *_: (200, about))
    with web(service) as (origin, _), port_of("mullvad", data, origin=origin) as port:
        for answer, words in [*BAD, ((200, []), "cannot read")]:
            service.fail = [answer]
            session, view = port.open("mullvad")
            assert words in shown(view), view
            view = do(port, session, view, "Refresh")
            assert "You are connected to Mullvad" in titles(view)
        assert titles(view)[1:] == ["193.138.218.220", "Malmö, Sweden", "Your IP address is on a blocklist"]
        assert "List A" in shown(view) and "List B" not in items(view)[3]["subtitle"]
        do(port, session, view, "Copy IP Address")
        do(port, session, view, "Open in OpenStreetMap")
        assert copied(port) == ["193.138.218.220"] and "mlat=55.6" in opened(port)[0]
        about.update(mullvad_exit_ip=False, blacklisted={"blacklisted": False, "results": []}, city=None, country=None)
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["You are not connected to Mullvad", "193.138.218.220", "Your IP address is on no blocklist"]
    with port_of("mullvad", data) as port:
        assert "Could not reach" in shown(port.open("mullvad")[1])


def test_mullvad_locations_and_switches(data):
    tools = fake(data, mullvad=MULLVAD)
    with port_of("mullvad", data, tools=tools) as port:
        session, view = port.open("selectLocation")
        assert titles(view) == ["Tirana", "Malmö"] and notes(item(view, "Tirana")) == ["2 servers"]
        do(port, session, view, "Use This Location", "Malmö", error="daemon is not running")
        view = do(port, session, view, "Use This Location", "Tirana")
        assert "Location changed" in said(view) and tools.calls()[-2] == ["mullvad", "relay", "set", "location", "al", "tia"]
        servers = do(port, session, view, "Choose a Server", "Tirana")
        assert titles(servers) == ["al-tia-wg-003", "al-tia-wg-004"]
        servers = do(port, session, servers, "Use This Server", "al-tia-wg-004")
        assert titles(servers)[0] == "al-tia-wg-004", "Used servers come first"
        view = back(port, session, servers)
        assert "al-tia-wg-004" in said(do(port, session, view, "Use This Location", "Tirana")), "The server used most is taken again"
        session, view = port.open("selectLocation", preferences={"selectByRanking": False})
        view = do(port, session, view, "Use This Location", "Tirana")
        assert tools.calls()[-2][-2:] == ["al", "tia"]
        view = do(port, session, view, "Reset Ranking", "Tirana")
        assert "Reset Ranking" not in names(view)
        for command, words in [("disconnect", "already disconnected"), ("reconnect", "not connected"), ("connect", "is connecting"),
                               ("connect", "already connected"), ("reconnect", "is reconnecting"), ("disconnect", "is disconnected")]:
            assert words in said(port.open(command)[1]), command
    with port_of("mullvad", data) as port:
        session, view = port.open("selectLocation")
        assert "Mullvad is missing" in shown(view)
        do(port, session, view, "Open Download Page")
        assert opened(port) == ["https://mullvad.net/download/vpn"]
        for command in ("connect", "disconnect", "reconnect"):
            port.open(command, error="not installed")


# ---- kubens ----

KUBE = """import pathlib
state, args = pathlib.Path(__file__).with_name('state'), sys.argv[1:]
now = state.read_text(encoding='utf-8') if state.exists() else ''
if pathlib.Path(__file__).with_name('down').exists():
    sys.exit('Unable to connect to the server')
"""
KUBENS = KUBE + """if args == ['-c']:
    print(now or 'default')
elif args:
    state.write_text(args[0], encoding='utf-8')
else:
    print('default\\n\\x1b[33mkube-system\\x1b[0m\\nshop')
"""
KUBECTL = KUBE + """if args[:2] == ['get', 'namespaces']:
    print('default\\nshop')
elif args[:2] == ['config', 'view']:
    print(now)
elif args[:3] == ['config', 'set-context', '--current']:
    state.write_text(args[3].split('=')[1], encoding='utf-8')
"""


def test_kubens_switches_namespaces(data):
    for name, source, namespaces in [("kubens", KUBENS, ["default", "kube-system", "shop"]), ("kubectl", KUBECTL, ["default", "shop"])]:
        place = data / name
        place.mkdir()
        tools = fake(place, **{name: source})
        with port_of("kubens", data, tools=tools) as port:
            (tools.folder / "down").touch()
            session, view = port.open("kubens")
            assert "No connection to the cluster" in shown(view) and "Unable to connect" in shown(view)
            (tools.folder / "down").unlink()
            view = do(port, session, view, "Refresh")
            assert titles(view) == namespaces and notes(item(view, "default")) == ["Current"], view
            do(port, session, view, "Copy Name", "shop")
            view = do(port, session, view, "Switch to This Namespace", "shop")
            assert "Switched to shop" in said(view) and notes(item(view, "shop")) == ["Current"] and calls(port, HIDE)
            assert copied(port) == ["shop"]
    with port_of("kubens", data) as port:
        session, view = port.open("kubens")
        assert "kubens is missing" in shown(view)
        do(port, session, view, "Open the kubectx Page")
        assert opened(port) == ["https://github.com/ahmetb/kubectx"]


# ---- sourcetree ----

STREE = "sys.exit('no display' if 'broken' in sys.argv[-1] else 0)"
GIT = """if 'broken' in sys.argv[2]:
    sys.exit('fatal: not a git repository')
print('main' if 'rev-parse' in sys.argv else '1\\t2')
"""


def bookmarks(*repositories):
    """The file of Sourcetree for Windows; each repository is (folder, name, path)."""
    rows = "".join(f"<TreeViewNode><Name>{folder}</Name><Children><TreeViewNode><Name>{name}</Name><Path>{path}</Path></TreeViewNode></Children></TreeViewNode>"
                   for folder, name, path in repositories)
    return f'<?xml version="1.0"?><ArrayOfTreeViewNode>{rows}</ArrayOfTreeViewNode>'


def test_sourcetree_opens_repositories(data):
    tools = fake(data, stree=STREE, git=GIT)
    shop, broken = data / "code" / "магазин", data / "code" / "broken"
    shop.mkdir(parents=True)
    broken.mkdir()
    listing = data / "bookmarks.xml"
    preferences = {"bin": program(tools, "stree"), "plist": str(listing)}
    apps = [{"name": "Editor", "path": "/apps/editor"}, {"name": "Terminal", "path": "/apps/terminal"}]
    with port_of("sourcetree", data, tools=tools, **{APPS: apps}) as port:
        session, view = port.open("index", preferences=preferences)
        assert "Is Sourcetree installed?" in shown(view) and "Open Settings" in names(view)
        listing.write_text("nonsense", encoding="utf-8")
        view = do(port, session, view, "Refresh")
        assert "could not be read" in shown(view)
        listing.write_text(bookmarks(("Work", "shop", shop), ("Work", "bad", broken), ("Old", "gone", data / "gone")), encoding="utf-8")
        view = do(port, session, view, "Refresh")
        view = until(port, session, view, lambda view: notes(item(view, "shop")) == ["main ↑2 ↓1"])
        assert titles(view) == ["shop", "bad", "gone"] and sections(view) == ["Work", "Old"]
        assert notes(item(view, "gone")) == ["Folder is missing"] and len(item(view, "gone")["actionIds"]) == 2
        do(port, session, view, "Open in Sourcetree", "shop")
        assert tools.calls("stree")[-1] == (["stree", str(shop)] if MAC else ["stree", "-f", str(shop)]) and calls(port, HIDE)
        do(port, session, view, "Open in Sourcetree", "bad", error="no display")
        do(port, session, view, "Show in Folder", "shop")
        do(port, session, view, "Copy Path", "shop")
        assert calls(port, REVEAL) == [{"path": str(shop)}] and copied(port) == [str(shop)]
        view = do(port, session, view, "Open With…", "shop")
        assert titles(view) == ["Editor", "Terminal"] and titles(port.search(session, "term")) == ["Terminal"]
        view = port.search(session, "edit")
        do(port, session, view, "Open Repository")
        assert calls(port, WITH) == [{"path": str(shop), "appPath": "/apps/editor"}]
        view = back(port, session, view)
        assert titles(port.search(session, "МАГАЗИН")) == ["shop"]
        assert "No repository fits" in shown(port.search(session, "zzz"))
        _, view = port.open("index", preferences={**preferences, "bin": str(data / "gone.exe")})
        assert "program is missing" in shown(view) and "Open Settings" in names(view)


@mac_only
def test_sourcetree_reads_the_archive_of_the_mac(data):
    tools, home = fake(data, stree=STREE), data / "home"
    code = data / "code"
    code.mkdir()
    uid = plistlib.UID
    objects = ["$null", {"name": uid(2), "path": uid(3), "isLeaf": True, "parent": uid(4)}, "проект", str(code), {"name": uid(5), "isLeaf": False}, "Work"]
    file = home / "Library" / "Application Support" / "SourceTree" / "browser.plist"
    file.parent.mkdir(parents=True)
    file.write_bytes(plistlib.dumps({"$objects": objects}, fmt=plistlib.FMT_BINARY))
    with port_of("sourcetree", data, tools=tools) as port:
        session, view = port.open("index")
        assert titles(view) == ["проект"] and sections(view) == ["Work"]
        do(port, session, view, "Open in Sourcetree")
    assert tools.calls("stree") == [["stree", str(code)]]


@windows_only
def test_sourcetree_finds_the_bookmarks_of_windows(data):
    tools = fake(data, stree=STREE)
    file = data / "home" / "Atlassian" / "SourceTree" / "bookmarks.xml"
    file.parent.mkdir(parents=True)
    file.write_text(bookmarks(("Work", "shop", data)), encoding="utf-8-sig")
    with port_of("sourcetree", data, tools=tools) as port:
        assert titles(port.open("index", preferences={"bin": program(tools, "stree")})[1]) == ["shop"]


# ---- speech-to-text ----

SOX = """import struct, time
sound = struct.pack('<1600h', *([9000, -9000] * 800))
for _ in range(3000):
    sys.stdout.buffer.write(sound)
    sys.stdout.buffer.flush()
    time.sleep(0.02)
"""
GROQ = "gsk_private"


def test_speech_is_recorded_transcribed_and_kept(data):
    tools, sent, texts, answers = fake(data, sox=SOX), [], [], [NO, YES]

    def answer(method, path, query, headers, body):
        assert (method, path) == ("POST", "/openai/v1/audio/transcriptions") and headers["authorization"] == f"Bearer {GROQ}"
        sent.append(body)
        return 200, {"text": texts.pop(0)}

    groq = Service("api.groq.com", answer)
    preferences = {"apiKey": GROQ, "userTerms": "Тезбар, GPUI", "model": "distil-whisper-large-v3-en"}
    with web(groq) as (origin, _), port_of("speech-to-text", data, tools=tools, origin=origin, answers=answers, **{SELECTION: "Mr. Kowalski"}) as port:
        session, view = port.open("record-transcription", preferences=preferences)
        assert fields(view)["terms"]["defaultValue"] == "Тезбар, GPUI" and "Mr. Kowalski" in shown(view)
        assert fields(view)["model"]["defaultValue"] == "whisper-large-v3-turbo"
        texts.append(" Привет, мир. ")
        typed = {"prompt": "Short.", "terms": "Тезбар, GPUI", "language": "ru", "model": "whisper-large-v3-turbo", "context": True}
        view = do(port, session, view, "Start Recording", **typed)
        view = until(port, session, view, lambda view: "Recording" in markdown(view) and "Recording 0:00" not in markdown(view) and "▮" in markdown(view))
        assert do(port, session, view, "Stop and Transcribe")["mode"] == "unchanged"
        view = until(port, session, view, lambda view: view["root"]["type"] == "Form")
        assert fields(view)["text"]["defaultValue"] == "Привет, мир." and copied(port) == ["Привет, мир."]
        assert port.refresh(session)["mode"] == "unchanged", "A new drawing could disturb what is typed"
        body = sent[0]
        for part in (b"whisper-large-v3-turbo", b'name="language"\r\n\r\nru', 'Short. Names and terms: Тезбар, GPUI. Context: Mr. Kowalski'.encode(), b'filename="audio.wav"', b"RIFF"):
            assert part in body, part
        do(port, session, view, "Copy Text", text="Changed")
        assert copied(port)[-1] == "Changed"

        # Every failure keeps the recording, and it can be tried again.
        for bad, words in [((500, "x"), "HTTP 500"), ((429, {}), "rate limiting"), ((401, {}), "did not accept your API key"),
                           ((400, {"error": {"message": f"bad {GROQ}"}}), "could not use this recording"), ((200, {"text": " "}), "heard no speech")]:
            view = do(port, session, view, "New Recording")
            assert fields(view)["prompt"]["defaultValue"] == "Short."
            view = do(port, session, view, "Start Recording", **typed)
            view = until(port, session, view, lambda view: "▮" in markdown(view) and "0:00" not in markdown(view))
            groq.fail = [bad]
            do(port, session, view, "Stop and Transcribe")
            view = until(port, session, view, lambda view: "did not work" in markdown(view))
            assert words.split()[0] in markdown(view) and GROQ not in shown(view), view
            assert ("Open Settings" in names(view)) == (bad[0] == 401)
            texts.append("Second")
            view = do(port, session, view, "Try Again")
            view = until(port, session, view, lambda view: view["root"]["type"] == "Form")
            assert fields(view)["text"]["defaultValue"] == "Second"

        view = do(port, session, view, "New Recording")
        view = do(port, session, view, "Start Recording", **typed)
        view = do(port, session, view, "Discard Recording")
        assert "prompt" in fields(view)
        do(port, session, view, "Open History")
        assert launched(port) == ["transcription-history"]
        port.dispose(session)

        session, view = port.open("transcription-history", preferences=preferences)
        assert len(titles(view)) == 6 and sections(view) == ["6 recordings"]
        assert [props["markdown"] for props in items(view, "List.Item.Detail")] == ["Second"] * 5 + ["Привет, мир\\."]
        view = port.search(session, "привет")
        assert len(titles(view)) == 1
        do(port, session, view, "Copy Text")
        do(port, session, view, "Show in Folder")
        assert copied(port)[-1] == "Привет, мир." and calls(port, REVEAL)[0]["path"].endswith(".wav")
        texts.append("Again")
        view = do(port, session, port.search(session, ""), "Transcribe Again")
        assert "Transcribed and copied" in said(view) and copied(port)[-1] == "Again"
        form = do(port, session, view, "Transcribe With Other Settings")
        assert fields(form)["language"]["defaultValue"] == "ru"
        texts.append("Hola")
        view = do(port, session, form, "Transcribe", prompt="", language="es", model="whisper-large-v3")
        assert items(view, "List.Item.Detail")[0]["markdown"] == "Hola" and b'name="language"\r\n\r\nes' in sent[-1] and b'name="prompt"' not in sent[-1]
        assert titles(view) == titles(do(port, session, view, "Hide Details"))
        view = do(port, session, port.search(session, ""), "Show Details")
        assert do(port, session, view, "Delete Recording")["mode"] == "unchanged"
        assert len(titles(do(port, session, view, "Delete Recording"))) == 5 and answers == []
        assert len(list((port.data / "recordings").iterdir())) == 10
        files_hide(port.data, GROQ)
    sox = tools.calls("sox")[0]
    assert sox[-1] == "-" and sox[sox.index("-r") + 1] == "16000"


def test_speech_problems_are_explained(data):
    tools = fake(data, sox="sys.exit('sox FAIL formats: no default audio device')")
    preferences = {"apiKey": GROQ, "enableContext": False}
    typed = {"prompt": "", "terms": "", "language": "auto", "model": "whisper-large-v3"}
    groq = Service("api.groq.com", lambda *_: (200, {"text": "From a file"}))
    with web(groq) as (origin, _), port_of("speech-to-text", data, tools=tools, origin=origin) as port:
        session, view = port.open("record-transcription")
        assert "A Groq API key is needed" in shown(view)
        do(port, session, view, "Open Settings")
        assert calls(port, SETTINGS) and calls(port, SELECTION) == []
        session, view = port.open("record-transcription", preferences=preferences)
        assert "context" not in fields(view) and calls(port, SELECTION) == []
        failed = do(port, session, view, "Start Recording", **typed)
        failed = until(port, session, failed, lambda view: "did not work" in markdown(view))
        assert "no default audio device" in markdown(failed) and "Try Again" not in names(failed)
        view = do(port, session, failed, "New Recording")
        do(port, session, view, "Transcribe Chosen File", **typed, error="Choose a sound file")
        text, song = data / "a.txt", data / "Моя запись.mp3"
        text.write_text("x")
        song.write_bytes(b"ID3 sound")
        failed = do(port, session, view, "Transcribe Chosen File", **typed, file=[str(text)])
        failed = until(port, session, failed, lambda view: "did not work" in markdown(view))
        assert groq.log == []
        view = do(port, session, failed, "New Recording")
        view = do(port, session, view, "Transcribe Chosen File", **typed, file=[str(song)])
        view = until(port, session, view, lambda view: view["root"]["type"] == "Form")
        assert fields(view)["text"]["defaultValue"] == "From a file"
        session, view = port.open("transcription-history", preferences=preferences)
        assert "No recordings" in shown(view), "The user's own files are not in the history"
        do(port, session, view, "New Recording")
        assert launched(port) == ["record-transcription"]
        # A recording without a text, as after closing the window.
        folder = port.data / "recordings"
        folder.mkdir()
        (folder / "recording-2026-01-02-03-04-05-006.wav").write_bytes(b"RIFF" + bytes(64040))
        (folder / "other.wav").write_bytes(b"x")
        view = do(port, session, view, "Refresh")
        assert len(titles(view)) == 1 and "no text yet" in shown(view) and facts(view, titles(view)[0])["Length"] == "0:02"
        groq.fail = [(500, "")]
        do(port, session, view, "Transcribe", error="HTTP 500")
        assert items(do(port, session, view, "Transcribe"), "List.Item.Detail")[0]["markdown"] == "From a file"
    with port_of("speech-to-text", data) as port:
        session, view = port.open("record-transcription", preferences=preferences)
        do(port, session, view, "Start Recording", **typed, error="SoX, which is missing")


# ---- substack ----

COOKIE, OTHER = "s%3Aprivate-session", "s%3Asecond-cookie"


def found_post(number, **changes):
    return {"id": number, "title": f"Post {number}", "slug": f"post-{number}", "subtitle": "About tea", "post_date": "2026-01-02T03:04:05.000Z",
            "canonical_url": f"https://tea.substack.com/p/post-{number}", "truncated_body_text": TEXT, "reactions": {"❤": 5},
            "publishedBylines": [{"name": "Anna", "handle": "anna"}], **changes}


def test_substack_search(data):
    log = []

    def answer(method, path, query, headers, body):
        assert "cookie" not in headers
        log.append((path, query))
        if path == "/api/v1/post/search":
            return 200, {"results": [found_post(1), found_post(1), found_post(2, canonical_url="javascript:x", publishedBylines=None), {"title": None}, 7]}
        if path == "/api/v1/profile/search":
            return 200, {"results": [{"id": 5, "name": "Анна", "handle": "anna", "bio": "Tea", "subscriberCount": 12}, {"id": 6, "handle": "nobody", "hasPosts": False}]}
        assert path == "/api/v1/profile/posts" and query["profile_user_id"] == "5"
        return 200, {"posts": [found_post(3)]}

    service, publication = Service("substack.com", answer), Service("anna.substack.com", lambda *_: (404, ""))
    with web(several(service, publication)) as (origin, _), port_of("substack", data, origin=origin) as port:
        session, view = port.open("search-substack-posts")
        assert "Search Substack" in shown(view) and log == []
        for number, (bad, words) in enumerate(BAD):
            service.fail = [bad]
            view = port.search(session, f"чай & tea {number}")
            assert words in shown(view) and view["root"]["props"]["searchText"] == f"чай & tea {number}" and view["root"]["props"]["__hasServerSearch"]
            view = do(port, session, view, "Refresh")
            assert titles(view) == ["Post 1", "Post 2"] and log[-1][1]["query"] == f"чай & tea {number}"
        view = port.search(session, "tea")
        view = choose(port, session, view, "ru")
        assert log[-1][1]["language"] == "ru"
        count = len(log)
        view = do(port, session, view, "Show Details")
        assert facts(view, "Post 1")["Author"] == "Anna @anna" and facts(view, "Post 1")["Likes"] == "5" and len(log) == count
        do(port, session, view, "Copy Link", "Post 1")
        do(port, session, view, "Open Author on Substack", "Post 1")
        assert copied(port) == ["https://tea.substack.com/p/post-1"] and opened(port) == ["https://substack.com/@anna"]
        assert "javascript" not in shown(view)

        session, view = port.open("search-substack-profiles")
        view = port.search(session, "анна")
        assert titles(view) == ["Анна", "nobody"] and notes(item(view, "Анна")) == ["12 subscribers"]
        view = do(port, session, view, "Show Posts", "Анна")
        assert titles(view) == ["Post 3"], "A person without a publication of the same name"
        view = back(port, session, view)
        publication.handler = lambda *_: (200, {"posts": [found_post(8, canonical_url=None), found_post(9)]})
        view = do(port, session, view, "Show Posts", "Анна")
        do(port, session, view, "Copy Link", "Post 8")
        assert titles(view) == ["Post 8", "Post 9"] and copied(port)[-1] == "https://anna.substack.com/p/post-8"
    with port_of("substack", data) as port:
        session, _ = port.open("search-substack-profiles")
        assert "Could not reach" in shown(port.search(session, "tea"))


class Publication(Service):
    """The drafts of one publication."""

    def __init__(self, name):
        super().__init__(f"{name}.substack.com", self.answer)
        self.drafts, self.spoil, self.cookie = {}, False, f"substack.sid={COOKIE}"

    def answer(self, method, path, query, headers, body):
        if headers.get("cookie") != self.cookie:
            return 401, {}
        path = path.removeprefix("/api/v1/")
        if path == "publication_user":
            return 200, {"pub_users": [{"user_id": 77}]}
        if path == "post_management/drafts":
            start, all_drafts = int(query["offset"]), [self.drafts[key] for key in sorted(self.drafts, reverse=True)]
            return 200, {"posts": all_drafts[start:start + 25], "limit": 25, "total": len(all_drafts)}
        if (method, path) == ("POST", "drafts"):
            assert body["draft_bylines"] == [{"id": 77, "is_guest": False}]
            number = 100 + len(self.drafts)
            self.drafts[number] = {"id": number, "is_published": False, "draft_body": "", **body}
            return 200, {"id": number}
        number = int(path.removeprefix("drafts/"))
        if number not in self.drafts:
            return 404, {}
        if method == "PUT":
            self.drafts[number].update(body, draft_updated_at=f"2026-01-02T03:04:{len(self.log) % 60:02}.000Z")
            if self.spoil:
                self.drafts[number]["draft_body"] = json.dumps({"type": "doc", "content": []})
        return 200, self.drafts[number]


MARKDOWN = "# Чай\n\nHello **bold** and [link](https://example.com).\n\n- one\n- two"


def test_substack_accounts_and_drafts(data):
    tea, coffee, answers = Publication("tea"), Publication("coffee"), [NO, YES]
    with web(several(tea, coffee)) as (origin, _), port_of("substack", data, origin=origin, answers=answers) as port:
        session, view = port.open("create-substack-draft")
        assert "account is needed" in shown(view)
        do(port, session, view, "Manage Accounts")
        assert launched(port) == ["manage-accounts"]
        assert "account is needed" in shown(port.open("list-my-drafts")[1])

        session, view = port.open("manage-accounts")
        form = do(port, session, view, "Add Account")
        do(port, session, form, "Save Account", publication="https://example.com/x", session=COOKIE, error="name.substack.com")
        do(port, session, form, "Save Account", publication="tea", session="", error="substack.sid")
        do(port, session, form, "Save Account", publication="tea", session="substack.sid=abc", error="only the value")
        view = do(port, session, form, "Save Account", publication="https://Tea.substack.com/", session=COOKIE, connect="", label="Чай")
        assert titles(view) == ["Чай"] and "Account saved" in said(view) and COOKIE not in shown(view)
        form = do(port, session, view, "Add Account")
        view = do(port, session, form, "Save Account", publication="coffee", session=COOKIE, connect=OTHER, label="")
        assert titles(view) == ["Чай", "coffee"] and "Default" not in shown(items(view))
        view = do(port, session, view, "Set as Default", "Чай")
        assert notes(item(view, "Чай")) == ["Default"]
        form = do(port, session, view, "Edit Account", "Чай")
        assert COOKIE not in shown(form)
        view = do(port, session, form, "Save Account", publication="tea", session="", connect="", label="Tea")
        assert titles(view) == ["Tea", "coffee"]

        session, view = port.open("create-substack-draft")
        account = fields(view)["account"]["defaultValue"]
        assert account and tea.log == []
        do(port, session, view, "Create Draft", account=account, title="", markdown="x", error="Enter a title")
        do(port, session, view, "Create Draft", account=account, title="T", markdown=" ", error="Enter some text")
        file = data / "черновик.md"
        file.write_text(MARKDOWN, encoding="utf-8")
        do(port, session, view, "Create Draft", account=account, title="T", markdown="x", file=[str(file)], error="not both")
        assert tea.drafts == {}
        for bad, words in [((401, {}), "fresh session cookies"), ((429, {}), "wants a pause"), ((500, ""), "HTTP 500")]:
            tea.fail = [bad]
            do(port, session, view, "Create Draft", account=account, title="T", markdown="x", error=words)
        view = do(port, session, view, "Create Draft", account=account, title="Письмо", subtitle="Sub", markdown="", file=[str(file)])
        assert "Draft saved" in markdown(view) and opened(port) == ["https://tea.substack.com/publish/post/100"]
        body = json.loads(tea.drafts[100]["draft_body"])
        assert [part["type"] for part in body["content"]] == ["heading", "paragraph", "bullet_list"] and tea.drafts[100]["draft_title"] == "Письмо"

        # A draft that exists but was not kept whole is shown and not made again.
        session, view = port.open("create-substack-draft")
        tea.spoil = True
        view = do(port, session, view, "Create Draft", account=account, title="Second", markdown="text")
        assert "Look at this draft" in markdown(view) and "Open Draft in Substack" in names(view)
        tea.spoil = False
        assert len(tea.drafts) == 2

        tea.fail = [(500, "")]
        session, view = port.open("list-my-drafts")
        assert notes(item(view, "Second")) == ["Needs review"] and "HTTP 500" in said(view), "What Tezbar made stays reachable"
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["Second", "Письмо"] and notes(item(view, "Second"))[0] == "Needs review"
        form = do(port, session, view, "Edit Draft", "Письмо")
        assert fields(form)["markdown"]["defaultValue"].strip() == MARKDOWN and fields(form)["subtitle"]["defaultValue"] == "Sub"
        tea.drafts[100]["draft_title"] = "Changed elsewhere"
        do(port, session, form, "Save Changes", title="Mine", subtitle="", markdown="mine", error="changed in Substack in the meantime")
        session, view = port.open("list-my-drafts")
        form = do(port, session, view, "Edit Draft", "Changed elsewhere")
        view = do(port, session, form, "Save Changes", title="Mine", subtitle="", markdown="Мой текст")
        assert "Draft saved in Substack" in said(view) and tea.drafts[100]["draft_title"] == "Mine" and "Мой текст" in tea.drafts[100]["draft_body"]
        # Parts that Markdown does not have stay as they are.
        strange = json.dumps({"type": "doc", "content": [{"type": "paywall"}]})
        tea.drafts[100]["draft_body"] = strange
        form = do(port, session, view, "Edit Draft", "Mine")
        assert "markdown" not in fields(form)
        do(port, session, form, "Save Changes", title="New title", subtitle="")
        assert tea.drafts[100]["draft_body"] == strange and tea.drafts[100]["draft_title"] == "New title"

        for number in range(200, 230):
            tea.drafts[number] = {"id": number, "type": "newsletter", "is_published": False, "draft_title": f"D{number}", "draft_updated_at": "2026-01-01T00:00:00Z"}
        session, view = port.open("list-my-drafts")
        assert view["root"]["props"]["pagination"]["hasMore"] and "D229" in titles(view) and "D200" not in titles(view)
        view = more(port, session)
        assert not view["root"]["props"]["pagination"]["hasMore"] and len(titles(view)) == 32
        coffee.cookie = f"substack.sid={COOKIE}; connect.sid={OTHER}"
        other = next(child["props"]["value"] for child in view["root"]["props"]["searchBarAccessory"]["children"] if child["props"]["title"] == "coffee")
        view = choose(port, session, view, other)
        assert "No drafts" in shown(view) and coffee.log[-1] == ("GET", "/api/v1/post_management/drafts")

        session, view = port.open("manage-accounts")
        assert do(port, session, view, "Remove Account", "Tea")["mode"] == "unchanged"
        view = do(port, session, view, "Remove Account", "Tea")
        assert titles(view) == ["coffee"] and answers == []
        files_hide(port.data, COOKIE, OTHER, "private-session")


def test_substack_connection_from_the_settings_is_taken_once(data):
    tea = Publication("tea")
    preferences = {"publication": "tea.substack.com", "sessionCookie": COOKIE}
    with web(tea) as (origin, _), port_of("substack", data, origin=origin) as port:
        port.open("create-substack-draft", preferences={**preferences, "sessionCookie": "a; b"}, error="extension settings")
        _, view = port.open("create-substack-draft", preferences=preferences)
        assert fields(view)["account"]["defaultValue"]
        session, view = port.open("manage-accounts")
        assert titles(view) == ["tea"]
        do(port, session, view, "Remove Account")
        assert "account is needed" in shown(port.open("create-substack-draft", preferences=preferences)[1])


# ---- baidu-ocr, dot-new and nanoid ----

def test_baidu_reads_the_picture_on_the_clipboard(data):
    picture, keys = b64(b"\x89PNG picture"), {"baiduOCRAPIKey": "key-1", "baiduOCRSecretKey": "secret-1"}
    results = []

    def answer(method, path, query, headers, body):
        if path == "/oauth/2.0/token":
            assert body["grant_type"] == "client_credentials"
            good = (body["client_id"], body["client_secret"]) == ("key-1", "secret-1")
            return (200, {"access_token": "token-1"}) if good else (401, {"error": "invalid_client"})
        assert (method, path, query) == ("POST", "/rest/2.0/ocr/v1/general_basic", {"access_token": "token-1"}) and body == {"image": picture}
        return 200, results.pop(0)

    baidu, clipboard = Service("aip.baidubce.com", answer), [{"data": picture}]
    with web(baidu) as (origin, _), port_of("baidu-ocr", data, origin=origin, **{READ: lambda _: clipboard[0]}) as port:
        port.open("clipboard-ocr", error="Enter your Baidu API key")
        assert port.calls == [] and baidu.log == []
        port.open("clipboard-ocr", preferences={**keys, "baiduOCRSecretKey": "wrong"}, error="did not accept the keys")
        for bad, words in [((500, ""), "HTTP 500"), ((429, {}), "rate limiting")]:
            baidu.fail = [bad]
            port.open("clipboard-ocr", preferences=keys, error=words)
        for reply, words in [({"error_code": 17}, "quota"), ({"error_code": 110}, "settings"), ({"error_code": 5}, "error 5"), ({"words_result": []}, "no text")]:
            results.append(reply)
            port.open("clipboard-ocr", preferences=keys, error=words)
        assert copied(port) == []
        results.append({"words_result": [{"words": "Привет"}, {"words": "世界 🙂"}]})
        assert "2 lines" in said(port.open("clipboard-ocr", preferences=keys)[1]) and copied(port) == ["Привет\n世界 🙂"]
        count = len(baidu.log)
        for nothing in [None, {}, {"data": "?"}, RuntimeError("empty")]:
            clipboard[0] = nothing
            port.open("clipboard-ocr", preferences=keys, error="no picture")
        assert len(baidu.log) == count
        files_hide(port.data, "secret-1", "token-1")
    with port_of("baidu-ocr", data, **{READ: {"data": picture}}) as port:
        port.open("clipboard-ocr", preferences=keys, error="Could not reach")


PAGE = """<html><nav><a href="https://menu.new">Menu</a><p>No</p><p>No</p></nav><main>
<div><a href="https://docs.new/">docs.new</a><a href="https://doc.new/">doc.new</a><h3>Google &amp; Co</h3><p>Start a document</p><p>More</p></div>
<div><a href="https://repo.new">repo.new</a><h3>GitHub</h3><p>Создать репозиторий</p></div>
<div><a href="http://evil.new">evil.new</a><a href="https://example.com">x</a></div></main></html>"""


def test_dot_new_lists_and_opens_addresses(data):
    service = Service("whats.new", lambda *_: (200, PAGE))
    with web(service) as (origin, _), port_of("dot-new", data, origin=origin) as port:
        for bad, words in [*BAD[:3], ((200, "<html>"), "has changed")]:
            service.fail = [bad]
            session, view = port.open("index")
            assert words in shown(view)
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["docs.new", "doc.new", "repo.new"] and notes(item(view, "docs.new")) == ["Google & Co"]
        count = len(service.log)
        assert titles(port.search(session, "репозиторий")) == ["repo.new"]
        view = port.search(session, "docs")
        do(port, session, view, "Open in Browser", "docs.new")
        do(port, session, view, "Copy Address", "docs.new")
        assert [link.rstrip("/") for link in opened(port)] == copied(port) == ["https://docs.new"]
        view = port.search(session, "my-Thing")
        assert titles(view) == ["my-thing.new"] and "may not exist" in shown(view)
        assert "Nothing found" in shown(port.search(session, "нет такого"))
        port.open("index")
        assert len(service.log) == count, "The list is kept for a day"
        service.fail = [(500, "")]
        view = do(port, session, port.search(session, ""), "Refresh List")
        assert len(titles(view)) == 3 and "could not be renewed" in said(view)
    shutil.rmtree(data / "app")
    with port_of("dot-new", data) as port:
        assert "Could not reach" in shown(port.open("index")[1])


def test_nanoid_copies_an_identifier(data):
    with port_of("nanoid", data) as port:
        for typed, length in [(None, 21), ("", 21), (" 7 ", 7), ("10000", 10000)]:
            port.open("nanoid", arguments={"len": typed} if typed is not None else {})
            assert re.fullmatch(f"[A-Za-z0-9_-]{{{length}}}", copied(port)[-1]), length
        for bad in ("0", "-1", "10001", "1.5", "семь", "9" * 40):
            port.open("nanoid", arguments={"len": bad}, error="from 1 to 10000")
        port.open("nanoid")
        assert len(set(copied(port))) == 5


if __name__ == "__main__":
    run(globals())
