"""Protocol tests for the security-02 lane. Run through tools/verify.py."""
from datetime import datetime, timedelta, timezone
import base64
import hashlib
import hmac
import json
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
OPEN, REVEAL, COPY, PASTE = "host.shell.open", "host.shell.reveal", "host.clipboard.write", "host.clipboard.pasteText"
ASK, SETTINGS, NOTIFY = "host.dialog.confirm", "host.settings.open", "host.notifications.show"
FINE = {name: {"ok": True} for name in (OPEN, REVEAL, COPY, PASTE, SETTINGS, NOTIFY)}
YES, NO = {"response": 1}, {"response": 0}


def port(slug, folder, origin=None, answer=YES, env=None):
    return Port(BINS, LANE, slug, folder / "data", {**FINE, ASK: answer}, origin=origin, env=env)


def called(it, method):
    return [params for name, params in it.calls if name == method]


def copied(it):
    return called(it, COPY)[-1]["text"]


def opened(it):
    return called(it, OPEN)[-1]["target"]


def item(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def words(view):
    """The Markdown of a page."""
    return view["root"]["props"]["markdown"]


def sections(view):
    return titles(view, "List.Section")


def accessories(props):
    return [a.get("text") or a["tag"]["value"] for a in props.get("accessories", [])]


def pick(it, session, view, value, **more):
    """Chooses an entry of the dropdown beside the search field."""
    return it.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value, **more)


def back(it, session, view):
    return it.act(session, view["root"]["props"]["backActionId"])


def until(it, session, view, good, seconds=20):
    """Asks for updates, as the app does when the extension reports one, until the page is right."""
    end = time.monotonic() + seconds
    while not good(view):
        assert time.monotonic() < end, f"It never became right: {json.dumps(view['root'], ensure_ascii=True)[:1500]}"
        time.sleep(0.05)
        newer = it.refresh(session)
        view = newer if isinstance(newer, dict) and "root" in newer else view
    return view


def kept(folder):
    """Everything the extension wrote for itself."""
    files = [path for path in (folder / "data").rglob("*") if path.is_file()]
    return "\n".join(path.read_bytes().decode("utf-8", "replace") for path in files)


# Aegis

SECRET = b"12345678901234567890"


def totp(moment, digits=6):
    mac = hmac.new(SECRET, (int(moment) // 30).to_bytes(8, "big"), hashlib.sha1).digest()
    at = mac[-1] & 15
    return str((int.from_bytes(mac[at:at + 4], "big") & 0x7FFFFFFF) % 10**digits).zfill(digits)


def plain_vault(*names):
    secret = base64.b32encode(SECRET).decode()
    entry = lambda number, name: {"type": "totp", "uuid": f"id-{number}", "name": name, "issuer": "Firma", "info": {"secret": secret, "algo": "SHA1", "digits": 6, "period": 30}}
    return json.dumps({"version": 1, "header": {"slots": None, "params": None}, "db": {"version": 2, "entries": [entry(*pair) for pair in enumerate(names)]}})


def test_aegis_opens_the_published_vault(folder):
    use = {"aegisDbPath": str(LANE / "tests/aegis_encrypted.json"), "aegisPassword": "test"}
    with port("aegis", folder) as it:
        session, view = it.open("search-aegis-otp", preferences={**use, "aegisPassword": "hunter2"})
        assert words(view).startswith("# Wrong Password") and "hunter2" not in json.dumps(view)
        it.act(session, action(view, "Open Settings"))
        assert called(it, SETTINGS)
        session, view = it.open("search-aegis-otp", preferences={**use, "excludeNames": "mason, james"})
        assert titles(view) == ["Benjamin", "Elijah", "Sophia"], titles(view)
        assert re.fullmatch(r"\d{6,8}|\w{5}", accessories(items(view)[0])[0])
    assert "test" not in kept(folder)


def test_aegis_codes(folder):
    file = folder / "export.json"
    file.write_text("{}", encoding="utf-8")
    use = {"aegisDbPath": str(file), "aegisPassword": "x", "recentlyUsedOrder": True}
    with port("aegis", folder) as it:
        session, view = it.open("search-aegis-otp", preferences=use)
        assert words(view).startswith("# Not an Aegis Export")
        file.write_text(plain_vault("Анна", "Борис"), encoding="utf-8")
        view = it.act(session, action(view, "Refresh"))
        assert titles(view) == ["Анна", "Борис"]
        assert accessories(items(view)[0])[0] in {totp(time.time() + d) for d in (-2, 0)}
        chosen = item(view, "Борис")
        assert it.refresh(session)["root"]["type"] == "List"
        # The page was redrawn in between, and the key press still counts.
        reply = it.act(session, action(view, "Copy OTP", chosen))
        assert copied(it) in {totp(time.time() + d) for d in (-2, 0)} and copied(it) not in json.dumps(reply)
        it.act(session, action(view, "Output OTP", chosen))
        assert called(it, PASTE)[-1]["text"] in {totp(time.time() + d) for d in (-2, 0)}
        assert SECRET.decode() not in json.dumps(view) and base64.b32encode(SECRET).decode() not in json.dumps(view)
        it.dispose(session)
        _, view = it.open("search-aegis-otp", preferences={**use, "primaryActionIsCopy": False})
        assert titles(view) == ["Борис", "Анна"]
        assert items(view)[0]["actionIds"][0] == action(view, "Output OTP", items(view)[0])
    assert "Борис" not in kept(folder) and base64.b32encode(SECRET).decode() not in kept(folder)


# Links with a key

STATUS = {"version": "2.9.3", "max_size": 1000, "max_views": 100, "max_expiration": 360, "allow_advanced": True, "allow_files": True}


class Notes:
    def __init__(self):
        self.status, self.code = dict(STATUS), 200

    def __call__(self, method, host, path, query, headers, body):
        assert host == "cryptgeon.org", host
        if path == "/api/status/":
            return 200, self.status
        assert (method, path) == ("POST", "/api/notes/")
        return (self.code, {"id": "aB3dE"}) if self.code == 200 else (self.code, "<html>key</html>")


def posts(seen):
    return [json.loads(call[5]) for call in seen if call[0] == "POST"]


def test_cryptgeon_asks_once_and_sends_once(folder):
    notes = Notes()
    with web(notes) as (origin, seen), port("cryptgeon", folder, origin, NO) as it:
        session, view = it.open("create-note")
        form = {"content": "тайна", "views": "3"}
        it.act(session, action(view, "Create Note"), **form)
        assert len(called(it, ASK)) == 1 and not posts(seen) and not called(it, COPY)
        assert "cryptgeon.org" in called(it, ASK)[0]["message"] and "тайна" not in json.dumps(called(it, ASK))
        it.effects[ASK] = YES
        view = it.act(session, action(view, "Create Note"), error="Check the Form", content="", views="101")
        assert "error" in next(props for props in items(view, "Form.TextField") if props["id"] == "views")
        notes.code = 500
        view = it.act(session, action(view, "Create Note"), error="Service Trouble", **form)
        assert len(posts(seen)) == 1 and not called(it, COPY)
        notes.code = 200
        view = it.act(session, action(view, "Create Note"), **form)
        assert view["title"] == "Link Created" and len(posts(seen)) == 2 and len(called(it, ASK)) == 3
        link = copied(it)
        assert re.fullmatch(r"https://cryptgeon\.org/note/aB3dE#[0-9a-f]{64}", link), link
        note, key = posts(seen)[-1], link.split("#")[1]
        mode, nonce, sealed = (base64.b64decode(part) for part in note["contents"].split("--"))
        assert (mode, len(nonce), len(sealed)) == (b"AES-GCM", 12, len("тайна".encode()) + 16)
        assert note["views"] == 3 and "expiration" not in note and json.loads(note["meta"]) == {"type": "text"}
        assert key not in json.dumps([view, *map(str, seen)]) and "тайна" not in str(seen)
        view = it.act(session, action(view, "Copy Link Again"))
        assert copied(it) == link and len(posts(seen)) == 2
        view = it.act(session, action(view, "Create Another"))
        assert view["title"] == "Create Note" and "тайна" not in json.dumps(view)
        it.dispose(session)
    assert "тайна" not in kept(folder) and key not in kept(folder)


def test_cryptgeon_files_and_time(folder):
    file = folder / "отчёт.pdf"
    file.write_bytes(b"%PDF")
    with web(Notes()) as (origin, seen), port("cryptgeon", folder, origin) as it:
        session, view = it.open("create-note")
        choice = lambda view, name: next(props for props in items(view, "Form.Dropdown") if props["id"] == name)["actionId"]
        view = it.act(session, choice(view, "type"), value="file")
        view = it.act(session, choice(view, "limit"), value="expiration")
        end = (datetime.now() + timedelta(minutes=30)).strftime("%Y-%m-%d %H:%M")
        view = it.act(session, action(view, "Create Note"), files=[str(file)], expiration=end)
        assert view["title"] == "Link Created"
        note = posts(seen)[0]
        inner = json.loads(note["contents"])
        assert 29 <= note["expiration"] <= 31 and "views" not in note and json.loads(note["meta"]) == {"type": "file"}
        assert (inner[0]["name"], inner[0]["size"], inner[0]["type"]) == ("отчёт.pdf", 4, "application/pdf")


def test_cryptgeon_text_command_and_servers(folder):
    notes = Notes()
    with web(notes) as (origin, seen), port("cryptgeon", folder, origin, NO) as it:
        it.open("send-encrypted-text", arguments={"text": "раз"})
        assert not posts(seen)
        it.effects[ASK] = YES
        it.open("send-encrypted-text", arguments={"text": "раз"})
        assert posts(seen)[0]["views"] == 1 and len(posts(seen)) == 1 and copied(it).startswith("https://cryptgeon.org/note/aB3dE#")
        notes.code = 503
        it.open("send-encrypted-text", arguments={"text": "раз"}, error="Service Trouble")
        assert len(posts(seen)) == 2
        notes.status["version"] = "3.0.0"
        _, view = it.open("create-note")
        assert words(view).startswith("# Version Not Supported")
        before = len(seen)
        _, view = it.open("create-note", preferences={"server": "http://notes.example"})
        assert words(view).startswith("# Address Not Valid") and len(seen) == before


def test_yopass_asks_once_and_sends_once(folder):
    code = [500]

    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("POST", "api2.yopass.se", "/create/secret"), (method, host, path)
        return (200, {"message": "id-1"}) if code[0] == 200 else (code[0], {"message": "database is down"})

    with web(routes) as (origin, seen), port("yopass", folder, origin, NO) as it:
        session, view = it.open("encryptmessage")
        form = {"message": "пароль\nдва", "expiration": "86400", "onetime": True}
        it.act(session, action(view, "Encrypt Message"), **form)
        assert not seen and "пароль" not in json.dumps(called(it, ASK))
        it.effects[ASK] = YES
        view = it.act(session, action(view, "Encrypt Message"), error="Check the Form", message=" ")
        view = it.act(session, action(view, "Encrypt Message"), error="Service Trouble", **form)
        assert len(seen) == 1 and not called(it, COPY)
        code[0] = 200
        view = it.act(session, action(view, "Encrypt Message"), **form)
        assert view["title"] == "Link Created" and len(seen) == 2
        link = copied(it)
        assert re.fullmatch(r"https://share\.yopass\.se/#/s/id-1/[A-Za-z0-9]{24}", link), link
        sent = json.loads(seen[-1][5])
        assert (sent["expiration"], sent["one_time"]) == (86400, True) and sent["message"].startswith("-----BEGIN PGP MESSAGE-----")
        secret = link.rsplit("/", 1)[1]
        assert secret not in json.dumps([view, *map(str, seen)])
        it.dispose(session)
        # The choice is remembered, the message is not.
        _, view = it.open("encryptmessage")
        assert next(iter(items(view, "Form.Checkbox")))["defaultValue"] is True
    assert "пароль" not in kept(folder) and secret not in kept(folder)


# Glossary

def test_glossary_never_replaces_unasked(folder):
    with port("glossary", folder, answer=NO) as it:
        session, form = it.open("insert-term")
        view = it.act(session, action(form, "Insert Term"), error="Check the Form", term="", definition="x")
        view = it.act(session, action(view, "Insert Term"), term="Мост", definition="Через реку\nи обратно")
        assert "Мост" in words(view) and not called(it, ASK)
        view = it.act(session, action(view, "Insert Another Term"))
        view = it.act(session, action(view, "Insert Term"), term="мост", definition="Другое")
        assert len(called(it, ASK)) == 1 and "Через реку" in called(it, ASK)[0]["message"]

        found, listed = it.open("search-in-the-glossary", arguments={"term": "рек"})
        assert titles(listed) == ["Мост"]
        listed = it.act(found, action(listed, "Copy Definition"))
        assert copied(it) == "Через реку\nи обратно"
        listed = it.act(found, action(listed, "Paste Term"))
        assert called(it, PASTE)[-1]["text"] == "Мост"
        it.act(found, action(listed, "Delete Term"))
        assert titles(it.search(found, "")) == ["Мост"]

        it.effects[ASK] = YES
        assert "Другое" in words(it.act(session, action(view, "Insert Term"), term="мост", definition="Другое"))
        view = it.search(found, "")
        assert titles(view) == ["Мост"] and "Другое" in json.dumps(view, ensure_ascii=False)
        view = it.act(found, action(view, "Edit Term"))
        view = it.act(found, action(view, "Save Term"), term="Мост", definition="Новое")
        view = it.act(found, action(view, "Copy Definition"))
        assert copied(it) == "Новое"
        view = it.act(found, action(view, "Delete Term"))
        assert not titles(view)


def test_glossary_import_and_export(folder):
    with port("glossary", folder) as it:
        session, view = it.open("import-terms")
        view = it.act(session, action(view, "Check Import"), csvContent='Мост,"Через ""реку"", и\nобратно"\nA,1\n')
        assert "New: 2. Changed: 0." in words(view)
        assert "no terms yet" in json.dumps(it.open("export-terms")[1])
        view = it.act(session, action(view, "Add 2 terms"))
        assert "Added: 2" in words(view)
        view = it.act(session, action(view, "Import More"))
        view = it.act(session, action(view, "Check Import"), csvContent="a,2\nМОСТ,x\nB,3\nC\nB,4\n")
        text = words(view)
        assert "New: 1. Changed: 2. Already the same: 0. Skipped: 2." in text and "becomes" in text, text
        view = it.act(session, action(view, "Only Add 1 term"))
        assert "because you chose to only add: 2" in words(view)
        session, view = it.open("export-terms")
        it.act(session, action(view, "Export Terms"))
        text = copied(it)
        assert '"Через ""реку"", и\nобратно"' in text.replace("\r\n", "\n") and re.search(r'"?A"?,"?1"?', text), text
        # What was exported comes back as the same terms.
        session, view = it.open("import-terms")
        view = it.act(session, action(view, "Check Import"), csvContent=text)
        assert "Already the same: 3." in words(view) and words(view).startswith("# Nothing to Import"), words(view)
    # A second start finds everything again.
    with port("glossary", folder) as it:
        assert titles(it.open("search-in-the-glossary")[1]) == ["A", "B", "Мост"]


# MusicBrainz

MBID = "a74b1b7f-71a5-4011-9441-d0b5e4122711"


class Music:
    def __init__(self):
        self.code, self.at = 200, []

    def __call__(self, method, host, path, query, headers, body):
        agent = headers.get("User-Agent") or headers.get("user-agent")
        assert agent.startswith("Tezbar-MusicBrainz/") and "@" not in agent, agent
        if host == "coverartarchive.org":
            return 404, ""
        if host != "musicbrainz.org":
            return 404, {}
        self.at.append(time.monotonic())
        if self.code != 200:
            return self.code, {"error": "busy"}
        if path == "/ws/2/artist":
            return 200, {"artists": [{"id": MBID, "name": "Radio\u0007head", "score": 100, "type": "Group", "country": "GB"}]}
        if path == f"/ws/2/artist/{MBID}":
            return 200, {"id": MBID, "name": "Radiohead", "type": "Group", "country": "GB", "aliases": [], "relations": []}
        if path == "/ws/2/release-group":
            return 200, {"release-groups": [{"id": MBID.replace("a", "b"), "title": "OK Computer", "first-release-date": "1997-05-21", "primary-type": "Album"}]}
        return 404, {"error": "Not Found"}


def test_musicbrainz(folder):
    music = Music()
    with web(music) as (origin, seen), port("musicbrainz", folder, origin) as it:
        session, view = it.open("search")
        assert not seen
        music.code = 503
        view = it.search(session, "radiohead")
        assert "MusicBrainz Is Busy" in json.dumps(view)
        music.code = 200
        view = it.act(session, action(view, "Refresh"))
        assert titles(view) == ["Radiohead"] and accessories(items(view)[0])[-1] == "100%"
        it.act(session, action(view, "Copy MBID"))
        assert copied(it) == MBID
        it.act(session, action(view, "Open in MusicBrainz"))
        assert opened(it) == f"https://musicbrainz.org/artist/{MBID}"
        view = it.act(session, action(view, "View Details"))
        assert "OK Computer" in words(view)
        view = back(it, session, view)
        view = it.search(session, f"https://musicbrainz.org/artist/{MBID}")
        assert sections(view) == ["Direct Lookup · 1"]
        gaps = [later - earlier for earlier, later in zip(music.at, music.at[1:])]
        assert min(gaps) > 0.1, gaps
        view = it.search(session, "")
        assert sections(view) == ["Recent · 1"]
        view = pick(it, session, view, "label")
        assert "labels" in view["root"]["props"]["searchBarPlaceholder"]
        view = it.act(session, action(view, "Clear Recent Lookups"))
        assert not titles(view)


# Braid

PATH = '<path d="M1 1"/>'


def test_braid_docs(folder):
    code = [500]

    def routes(method, host, path, query, headers, body):
        assert host == "raw.githubusercontent.com" and path.endswith("/docs-map.json")
        return code[0], [{"section": "Layout", "items": [{"name": "Box", "url": "https://seek-oss.github.io/braid-design-system/components/Box"}]}]

    with web(routes) as (origin, seen), port("braid", folder, origin) as it:
        session, view = it.open("search-docs")
        assert words(view).startswith("# Service Trouble")
        code[0] = 200
        view = it.act(session, action(view, "Refresh"))
        assert titles(view) == ["Box"] and sections(view) == ["Layout · 1 page"]
        it.act(session, action(view, "Open in Browser"))
        assert opened(it).endswith("/components/Box")
    with port("braid", folder) as it:
        assert titles(it.open("search-docs")[1]) == ["Box"]


def test_braid_icons(folder):
    broken = [True]

    def routes(method, host, path, query, headers, body):
        if host == "api.github.com":
            return (503, {}) if broken[0] else (200, [{"type": "file", "name": name, "sha": name} for name in ("add.svg", "bulletList.svg", "heart-active.svg")])
        if path.endswith("iconsKeywords.ts"):
            return 200, "export const iconsKeywords = {\n  IconAdd: ['plus'],\n};"
        return 200, f'<svg xmlns="http://www.w3.org/2000/svg">{PATH}</svg>'

    with web(routes) as (origin, seen), port("braid", folder, origin) as it:
        session, view = it.open("search-iconography")
        assert words(view).startswith("# Service Trouble")
        broken[0] = False
        view = it.act(session, action(view, "Refresh"))
        assert titles(view, "Grid.Item") == ["Add", "BulletList"]
        first = items(view, "Grid.Item")[0]
        dark = base64.b64decode(first["content"]["source"]["dark"].split(",")[1]).decode()
        assert "plus" in first["keywords"] and "#ffffff" in dark
        it.act(session, action(view, "Paste Icon JSX", first))
        assert called(it, PASTE) == [{"text": "<IconAdd />"}]
        it.act(session, action(view, "Copy Icon Name", first))
        assert copied(it) == "IconAdd"
        count = len(seen)
        assert titles(it.open("search-iconography")[1], "Grid.Item") == ["Add", "BulletList"] and len(seen) == count


# Small ones

def test_cache_control_header(folder):
    with port("cache-control-builder", folder) as it:
        session, view = it.open("index")
        view = it.act(session, action(view, "Select", item(view, "public")))
        view = it.search(session, "2")
        assert titles(view)[0] == "7200"
        view = it.act(session, action(view, "Select", items(view)[0]))
        view = it.act(session, action(view, "Select", item(view, "immutable")))
        view = it.act(session, action(view, "Select", item(view, "stale-if-error")))
        view = it.act(session, action(view, "Select", items(view)[0]))
        view = it.act(session, action(view, "Finish Header"))
        it.act(session, action(view, "Copy Header Value"))
        assert copied(it) == "public, max-age=7200, stale-if-error=3600, immutable"
        it.act(session, action(view, "Open Reference on MDN"))
        assert opened(it).startswith("https://developer.mozilla.org/")


def test_lichess_opens_the_new_game_dialog(folder):
    with port("lichess-org", folder) as it:
        it.open("index")
        assert opened(it) == "https://lichess.org/?any#hook" and len(it.calls) == 1


BAR = """
sys.stdout.reconfigure(encoding="utf-8")
said = {"stop": "Stop YASB...", "reload": "Reload YASB...", "--version": "YASB Reborn v1.8.7", "update": "YASB Reborn is already up to date (v1.8.7)."}
if sys.argv[1] == "monitor-information":
    print("Monitor 1:\\n  Name: Экран\\n  Resolution: 2560x1440\\n  Primary: Yes")
else:
    print(said.get(sys.argv[1], ""))
"""


@windows_only
def test_yasb_commands(folder):
    tools = FakeTools(folder)
    with port("yasb", folder, env=tools.env) as it:
        it.open("stop", error="YASB Is Not Installed")

        def install(source):
            tools.put("yasbc", source)
            (tools.folder / "yasbc.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0yasbc" %*\n', encoding="utf-8")

        install('print("Failed to connect to YASB. Pipe not found. It may not be running.")')
        it.open("reload", error="YASB Is Not Running")
        install(BAR)
        (tools.folder / "yasb.cmd").write_text("@exit /b 0\n", encoding="utf-8")
        it.open("start")
        assert opened(it).endswith("yasb.cmd")
        before = len(tools.calls())
        for command in ("stop", "reload", "update", "enable-autostart", "disable-autostart", "show-bar", "hide-bar", "toggle-bar"):
            it.open(command)
        it.open("hide-bar", arguments={"screen": "DISPLAY1 & calc"})
        it.open("toggle-widget", arguments={"widget": "clock", "screen": "A B"})
        it.open("show-bar", arguments={"screen": "--stop"}, error="Name Not Valid")
        started = [call[1:] for call in tools.calls()[before:]]
        assert started == [["stop"], ["reload"], ["update"], ["enable-autostart"], ["disable-autostart"], ["show-bar"], ["hide-bar"], ["toggle-bar"],
                           ["hide-bar", "--screen", "DISPLAY1 & calc"], ["toggle-widget", "--screen", "A B", "clock"]], started
        # The dots are escaped, because the page is Markdown.
        assert "1.8.7" in words(it.open("version")[1]).replace("\\", "")
        _, view = it.open("monitor-information", arguments={"display": "table"})
        assert "| Name | Экран |" in words(view), words(view)
        assert "- **Name:** Экран" in words(it.open("monitor-information", arguments={"display": "text"})[1])


# Fathom

KEY = "fathom-key-0123456789"
CDN = "https://cdn.example/rec/1.mp4?sig=SIGNED"


def meeting(number, title, days=0, team="Sales", **more):
    at = datetime.now(timezone.utc) - timedelta(days=days)
    stamp = lambda moment: moment.strftime("%Y-%m-%dT%H:%M:%SZ")
    return {
        "recording_id": number, "title": title, "url": f"https://fathom.video/calls/{number}", "share_url": f"https://fathom.video/share/{number}x",
        "created_at": stamp(at), "recording_start_time": stamp(at), "recording_end_time": stamp(at + timedelta(minutes=65)),
        "calendar_invitees": [{"email": "a@x.example"}, {"email": "b@x.example"}], "recorded_by": {"name": "Ann", "email": "ann@x.example", "team": team},
        "action_items": [], "summary": {"markdown_formatted": f"Summary of {title}"}, "transcript": [], **more,
    }


class Fathom:
    def __init__(self):
        self.code, self.pages, self.jobs, self.media = 200, {"": ([], None)}, [], b"v" * 300_000

    def __call__(self, method, host, path, query, headers, body):
        headers = {name.lower(): value for name, value in headers.items()}
        if host == "cdn.example":
            assert "x-api-key" not in headers and query == "sig=SIGNED"
            return 200, self.media
        assert host == "api.fathom.ai" and headers["x-api-key"] == KEY and KEY not in path + query
        path, asked = path.removeprefix("/external/v1"), dict(parse_qsl(query))
        if self.code != 200:
            return self.code, {"error": KEY}
        if path == "/teams":
            return 200, {"items": [{"name": "Sales"}, {"name": "Dev"}]}
        if path == "/team_members":
            people = [{"name": "Анна Я", "email": "anna@x.example", "created_at": "2025-02-03T00:00:00Z"}, {"name": "=Bob", "email": "bob@y.example"}]
            return 200, {"items": people[:1] if asked.get("team") == "Sales" else people}
        if path == "/meetings":
            assert asked["include_transcript"] == "true"
            if "recorded_by[]" in asked:
                return 200, {"items": [meeting(50, "Recorded one")]}
            if "calendar_invitees[]" in asked:
                return 200, {"items": [meeting(51, "Invited one"), meeting(50, "Recorded one")]}
            found, cursor = self.pages[asked.get("cursor", "")]
            return 200, {"items": found, "next_cursor": cursor}
        if path.endswith("/transcript"):
            return 200, {"transcript": [{"speaker": {"display_name": "Ann"}, "text": "Later text", "timestamp": "00:00:09"}]}
        if path.endswith("/summary"):
            return 200, {"summary": {"markdown_formatted": "Later summary"}}
        if path.endswith("/download"):
            assert method == "POST"
        return self.jobs.pop(0)


def fathom(folder, origin, env=None):
    return port("fathom", folder, origin, env={"TEZBAR_PORT_FIXTURE_TOOLS": str(folder / "tools"), **(env or {})})


def settings(folder, **more):
    return {"fathomApiKey": KEY, "exportDirectory": str(folder / "out"), **more}


def test_fathom_reads_searches_and_exports(folder):
    site = Fathom()
    task = lambda text, done, who: {"description": text, "completed": done, "user_generated": done, "recording_timestamp": "00:01:02",
                                    "recording_playback_url": "https://fathom.video/calls/1?timestamp=62", "assignee": {"name": who, "team": "Sales"}}
    talk = [{"speaker": {"display_name": "Ann"}, "text": "Про бюджет", "timestamp": "00:00:05"}]
    site.pages[""] = ([meeting(1, "Weekly", transcript=talk, action_items=[task("Send it", False, "Ann"), task("Done it", True, "Bob")]), meeting(2, "Old", 400, "Dev")], None)
    with web(site) as (origin, seen), fathom(folder, origin) as it:
        site.code = 401
        session, view = it.open("search-meetings", preferences=settings(folder))
        assert "Not Signed In" in json.dumps(view) and KEY not in json.dumps(view)
        it.act(session, action(view, "Open Settings"))
        site.code = 200
        view = it.act(session, action(view, "Refresh"))
        view = until(it, session, view, lambda view: not view["root"]["props"]["isLoading"])
        assert titles(view) == ["Weekly", "Old"] and sections(view) == ["This Week · 1 meeting", "Older · 1 meeting"], sections(view)
        assert accessories(item(view, "Weekly"))[1:] == ["Sales", "✓ 2", "1h 5m"]
        assert titles(it.search(session, "бюджет ANN")) == ["Weekly"]
        assert "No meetings match" in json.dumps(it.search(session, "nothing"))
        view = it.search(session, "")
        assert titles(pick(it, session, view, "team:Dev")) == ["Old"]
        view = pick(it, session, it.search(session, ""), "all")

        first = item(view, "Weekly")
        it.act(session, action(view, "Copy Calendar Invitees Emails", first))
        assert copied(it) == "a@x.example, b@x.example"
        it.act(session, action(view, "Open in Fathom", first))
        assert opened(it) == "https://fathom.video/calls/1"
        (folder / "tools").mkdir()
        (folder / "tools/fathom-app").write_text("")
        it.act(session, action(view, "Open in Fathom", first))
        assert opened(it).startswith("fathom://open-window/desktop_app/pages/calls/1/details?")
        it.act(session, action(view, "Open Share Link", first))
        assert opened(it) == "https://fathom.video/share/1x"

        page = it.act(session, action(view, "View Summary", first))
        assert words(page) == "# Weekly\n\nSummary of Weekly"
        page = it.act(session, action(page, "Export Summary as Markdown"))
        page = it.act(session, action(page, "Export Summary as Markdown"))
        files = sorted(path.name for path in (folder / "out").iterdir())
        assert len(files) == 2 and all(re.fullmatch(r"fathom-summary-\d{4}-\d\d-\d\d-1( \(2\))?\.md", name) for name in files), files
        it.act(session, action(page, "Show Exported File"))
        assert Path(called(it, REVEAL)[-1]["path"]).name in files
        view = back(it, session, page)
        # The list came without this transcript.
        page = it.act(session, action(view, "View Transcript", item(view, "Old")))
        it.act(session, action(page, "Copy Transcript"))
        assert copied(it) == "**Ann** (00:00:09):\nLater text"
        view = back(it, session, page)

        page = it.act(session, action(view, "View Action Items", item(view, "Weekly")))
        assert sections(page) == ["Pending · 1 item", "Completed · 1 item"]
        it.act(session, action(page, "Copy All Action Items"))
        assert copied(it) == "1. [ ] Send it - Ann (00:01:02)\n2. [x] Done it - Bob (00:01:02)"
        page = pick(it, session, page, "who:Bob")
        assert titles(page) == ["Done it"]
        page = it.act(session, action(page, "View Details"))
        assert words(page) == "# Done it" and "User-generated" in json.dumps(page)
        it.act(session, action(page, "Jump to Timestamp"))
        assert opened(it) == "https://fathom.video/calls/1?timestamp=62"
    assert KEY not in kept(folder)
    # A new start shows the kept meetings; another key does not see them.
    with web(site) as (origin, seen), fathom(folder, origin) as it:
        assert titles(it.open("search-meetings", preferences=settings(folder))[1]) == ["Weekly", "Old"] and not seen
        _, view = it.open("search-meetings", preferences=settings(folder, fathomApiKey=""))
        assert "API Key Missing" in json.dumps(view)


def test_fathom_older_meetings(folder):
    site = Fathom()
    site.pages = {f"c{n}" if n else "": ([meeting(100 - n, f"M{n}", 40 * n)], f"c{n + 1}" if n < 7 else None) for n in range(8)}
    with web(site) as (origin, seen), fathom(folder, origin) as it:
        session, view = it.open("search-meetings", preferences=settings(folder))
        assert titles(view)[0] == "M0"
        view = until(it, session, view, lambda view: not view["root"]["props"]["isLoading"])
        assert titles(view) == [f"M{n}" for n in range(5)], titles(view)
        view = it.search(session, "m6")
        assert "Search Older Meetings" in json.dumps(view["root"])
        view = it.act(session, action(view, "Search Older Meetings"))
        view = until(it, session, view, lambda view: titles(view) == ["M6"] and not view["root"]["props"]["isLoading"])
        assert "Search Older Meetings" not in [a["title"] for a in view["actions"]]
        # One was deleted there; a failed refresh keeps the list and says so.
        site.code = 500
        view = it.search(session, "")
        view = it.act(session, action(view, "Refresh Cache"))
        view = until(it, session, view, lambda view: "Not Up to Date" in sections(view))
        assert "M7" in titles(view)
        site.code, site.pages["c1"] = 200, ([], "c2")
        view = it.act(session, action(view, "Refresh Cache"))
        view = until(it, session, view, lambda view: "M1" not in titles(view) and not view["root"]["props"]["isLoading"])
        assert titles(view) == ["M0", *(f"M{n}" for n in range(2, 8))], titles(view)


def test_fathom_downloads(folder):
    site = Fathom()
    site.pages[""] = ([meeting(1, "A/B: test")], None)
    waiting, ready = {"download_id": "job-1", "status": "processing"}, {"download_id": "job-1", "status": "completed", "video": {"url": CDN, "content_type": "video/mp4", "file_size_bytes": 300_000}}
    with web(site) as (origin, seen), fathom(folder, origin) as it:
        session, view = it.open("search-meetings", preferences=settings(folder))
        view = until(it, session, view, lambda view: not view["root"]["props"]["isLoading"])
        for number in (1, 2):
            site.jobs = [(200, waiting), (200, waiting), (200, ready)]
            page = it.act(session, action(view, "Download Recording"))
            page = until(it, session, page, lambda page: page["title"] == "Recording Saved")
            view = back(it, session, page)
            assert "SIGNED" not in json.dumps(page)
        files = sorted((folder / "out").iterdir(), key=lambda path: len(path.name))
        assert [re.sub(r"\d{4}-\d\d-\d\d", "D", path.name) for path in files] == ["A B test - D.mp4", "A B test - D (2).mp4"], files
        assert all(path.read_bytes() == site.media for path in files)
        until(it, session, view, lambda _: len(called(it, NOTIFY)) == 2)
        assert called(it, NOTIFY)[0]["body"] == files[0].name

        site.jobs = [(200, ready)]
        page = until(it, session, it.act(session, action(view, "Copy Download Link")), lambda page: page["title"] == "Download Link Copied")
        until(it, session, page, lambda _: any(call["text"] == CDN for call in called(it, COPY)))
        assert "SIGNED" not in json.dumps(page)
        view = back(it, session, page)

        site.jobs = [(422, {})]
        page = until(it, session, it.act(session, action(view, "Download Recording")), lambda page: page["title"] == "Nothing to Download")
        site.jobs = [(200, {"download_id": "../x", "status": "processing"})]
        page = until(it, session, it.act(session, action(page, "Try Again")), lambda page: page["title"] == "Unreadable Answer")
        site.jobs = [(200, waiting)] * 500
        page = it.act(session, action(page, "Try Again"))
        page = it.act(session, action(page, "Cancel"))
        assert page["title"] == "Stopped"
        assert len(list((folder / "out").iterdir())) == 2
    assert "SIGNED" not in kept(folder)


def test_fathom_team_members(folder):
    site = Fathom()
    with web(site) as (origin, seen), fathom(folder, origin) as it:
        site.code = 429
        session, view = it.open("search-team-members", preferences=settings(folder))
        assert "Too Many Requests" in json.dumps(view)
        site.code = 200
        view = it.act(session, action(view, "Refresh"))
        assert titles(view) == ["Анна Я", "=Bob"] and sections(view) == ["All Members · 2 members"]
        assert accessories(items(view)[0])[0] == "x.example"
        count = len(seen)
        assert titles(it.search(session, "BOB@")) == ["=Bob"] and len(seen) == count
        view = it.search(session, "")
        it.act(session, action(view, "Send Email", items(view)[0]))
        assert opened(it) == "mailto:anna@x.example"
        view = it.act(session, action(view, "Export All Members as CSV"))
        view = it.act(session, action(view, "Export All Members as vCard"))
        view = it.act(session, action(view, "Export Member as vCard", items(view)[0]))
        view = it.act(session, action(view, "Export Member as JSON", items(view)[0]))
        out = {path.suffix + str(len(path.name.split("_"))): path for path in (folder / "out").iterdir()}
        table = next(path for path in out.values() if path.suffix == ".csv").read_text(encoding="utf-8")
        assert '"\'=Bob","bob@y.example","y.example",""' in table, table
        assert (folder / "out/Team_contacts.vcf").read_text(encoding="utf-8").count("BEGIN:VCARD") == 2
        assert "FN:Анна Я" in (folder / "out/Анна Я.vcf").read_text(encoding="utf-8")
        assert len(out) == 4 and any(path.name.startswith("Анна_Я_details_") for path in out.values()), out
        view = pick(it, session, view, "team:Sales")
        assert titles(view) == ["Анна Я"] and view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "team:Sales"
        page = it.act(session, action(view, "View Member's Meetings"))
        assert sections(page) == ["Recorded by Анна Я · 1 meeting", "Invited To · 2 meetings"]
        assert unquote(seen[-1][3]).count("anna@x.example") == 1
        page = pick(it, session, page, "recorded")
        assert titles(page) == ["Recorded one"]
        page = it.act(session, action(page, "View Summary"))
        assert "Summary of Recorded one" in words(page)


if __name__ == "__main__":
    run(globals())
