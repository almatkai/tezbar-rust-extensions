"""Protocol tests for the system-01 lane. Run through tools/verify.py.

Everything happens in temporary folders. The test build takes its home folder from
TEZBAR_W17_HOME, has a trash of its own in there, and talks only to the local server given to it.
"""
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import sys
from urllib.parse import parse_qs
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
ASK, APPS = "host.dialog.confirm", "host.apps.list"
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.openWithApp", "host.shell.reveal", "host.clipboard.write",
    "host.settings.open", "host.window.launchCommand")}


def home_of(data):
    home = Path(data).resolve() / "home"
    home.mkdir(parents=True, exist_ok=True)
    return home


@contextmanager
def start(slug, data, effects=None, origin=None):
    home = home_of(data)
    port = Port(BINS, LANE, slug, Path(data).resolve() / "store", {**WORKING, **(effects or {})})
    # Finder's part of moving to the trash, which only macOS uses.
    trash = f"import os, shutil\nos.makedirs({str(home / 'Trash')!r}, exist_ok=True)\nshutil.move(sys.argv[-1], {str(home / 'Trash')!r})"
    tools = FakeTools(Path(data).resolve(), osascript=trash)
    port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
    port.env |= {"TEZBAR_W17_HOME": str(home), **tools.env}
    if origin:
        port.env["TEZBAR_PORT_FIXTURE_ORIGIN"] = origin
    port.sent, frame = [], port._frame

    def record(timeout):
        value = frame(timeout)
        port.sent.append(json.dumps(value, ensure_ascii=False))
        return value

    port._frame = record
    with port:
        yield port


def nowhere(port, *secrets):
    """Checks that no answer, notice, question or copied text has one of these in it."""
    for secret in secrets:
        assert not [text for text in port.sent if secret in text], secret


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def asked(port):
    question = called(port, ASK)[-1]
    return question["title"], question["detail"]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def do(port, session, view, title, row=None, **values):
    """Runs the action called `title`, of the row called `row` if there is one."""
    return port.act(session, action(view, title, item(view, row) if row else None), **values)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def message(view):
    empty = items(view, "List.EmptyView")[0]
    return empty["title"], empty["description"]


def markdown(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def said(reply):
    return reply["effects"][0]["title"] if reply.get("effects") else reply.get("message") or ""


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def texts(props):
    return [a["text"] for a in props["accessories"]]


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id") == name)


def offers(view, row):
    return [a["title"] for a in view["actions"] if a["id"] in item(view, row)["actionIds"]]


def write(path, text=""):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode())
    return path


def read(path):
    return path.read_bytes().decode()


def refuses(port, session, view, title, reason, row=None, **values):
    """The action called `title` fails with this reason."""
    port.act(session, action(view, title, item(view, row) if row else None), error=reason, **values)


# ---- folder-cleaner ----

def inbox(data):
    home = home_of(data)
    folder = home / "Входящие"
    for name in ("закат.PNG", "taken.png", "notes.txt", "song.mp3"):
        write(folder / name, name)
    (folder / "sub").mkdir()
    write(home / "Images" / "taken.png", "older")
    return folder


def add_folder(port, session, view, name, path, extensions):
    form = do(port, session, view, "Add Folder")
    return port.act(session, action(form, "Add Folder"), folderId=name, folderPath=path, extensions=extensions)


def test_folder_cleaner_shows_the_plan_and_asks(data):
    folder = inbox(data)
    with start("folder-cleaner", data, {ASK: NO}) as port:
        session, view = port.open("cleanFolder", preferences={"folderToClean": str(folder)})
        assert titles(view) == ["notes.txt", "song.mp3", "taken.png", "закат.PNG"]
        assert "Clean All" not in [a["title"] for a in view["actions"]]
        rules = do(port, session, view, "List Folders", "notes.txt")
        assert message(rules)[0] == "Folders not Setup"
        rules = add_folder(port, session, rules, "Images", "~/Images", "png, .JPG")
        assert said(rules).startswith("Folder Created") and titles(rules) == ["Images"]
        view = back(port, session, rules)
        assert texts(item(view, "закат.PNG")) == ["→ Images"]
        assert texts(item(view, "taken.png")) == ["The name is taken in Images"]
        assert texts(item(view, "notes.txt")) == ["No folder for it"]

        do(port, session, view, "Clean All", "закат.PNG")
        title, detail = asked(port)
        assert title == "Move 1 file?" and "закат.PNG → " in detail and "1 file cannot be moved" in detail, detail
        assert (folder / "закат.PNG").exists()
        port.effects[ASK] = YES
        view = do(port, session, view, "Clean", "закат.PNG")
        assert said(view) == "File Cleaned" and titles(view) == ["notes.txt", "song.mp3", "taken.png"]
        assert read(home_of(data) / "Images" / "закат.PNG") == "закат.PNG"
        # The file with a taken name stays, and the older one is as it was.
        assert read(folder / "taken.png") == "taken.png" and read(home_of(data) / "Images" / "taken.png") == "older"
        assert "Clean All" not in [a["title"] for a in view["actions"]]


def test_folder_cleaner_cleans_everything_at_once(data):
    folder = inbox(data)
    (home_of(data) / "Rest").mkdir()
    with start("folder-cleaner", data, {ASK: YES}) as port:
        session, view = port.open("cleanFolder", preferences={"folderToClean": str(folder)})
        view = do(port, session, view, "List Folders", "notes.txt")
        view = add_folder(port, session, view, "Images", "~/Images", "png")
        view = back(port, session, add_folder(port, session, view, "Rest", "~/Rest", "txt, mp3"))
        view = do(port, session, view, "Clean All", "notes.txt")
        assert said(view) == "3 files moved" and titles(view) == ["taken.png"]
        assert sorted(f.name for f in (home_of(data) / "Rest").iterdir()) == ["notes.txt", "song.mp3"]
        (folder / "taken.png").unlink()
        assert message(do(port, session, view, "Refresh"))[0] == "No Files Found"


def test_folder_cleaner_folders_can_be_changed(data):
    folder = inbox(data)
    with start("folder-cleaner", data, {ASK: NO}) as port:
        session, view = port.open("cleanFolder", preferences={"folderToClean": str(folder)})
        rules = do(port, session, view, "List Folders", "notes.txt")
        rules = add_folder(port, session, rules, "Images", "~/Images", "png")
        form = do(port, session, rules, "Add Folder", "Images")
        good = dict(folderId="Other", folderPath="~/Images", extensions="gif")
        for wrong, reason in (({"folderId": "Images"}, "same ID"), ({"folderPath": "Images"}, "full path"),
                              ({"folderPath": "~/none"}, "exists"), ({"extensions": " , "}, "extension")):
            refuses(port, session, form, "Add Folder", reason, **{**good, **wrong})
        rules = back(port, session, form)
        form = do(port, session, rules, "Edit Folder", "Images")
        assert field(form, "extensions")["defaultValue"] == "png"
        rules = do(port, session, form, "Edit Folder", folderId="Картинки", folderPath="~/Images", extensions="png, gif")
        assert said(rules) == "Folder Edited" and titles(rules) == ["Картинки"]
        do(port, session, rules, "Delete Folder", "Картинки")
        assert "Картинки" in asked(port)[0]
        port.effects[ASK] = YES
        assert message(do(port, session, rules, "Delete Folder", "Картинки"))[0] == "Folders not Setup"
        assert (home_of(data) / "Images" / "taken.png").exists()
        # It is kept for the next time the command is opened.
        _, view = port.open("cleanFolder", preferences={"folderToClean": str(folder)})
        assert texts(item(view, "notes.txt")) == []


def test_folder_cleaner_without_a_folder(data):
    with start("folder-cleaner", data) as port:
        session, view = port.open("cleanFolder")
        assert message(view)[0] == "No Folder to Clean"
        do(port, session, view, "Open Settings")
        assert len(called(port, "host.settings.open")) == 1
        _, view = port.open("cleanFolder", preferences={"folderToClean": str(home_of(data) / "none")})
        assert "could not be read" in message(view)[1]


@mac_only
def test_folder_cleaner_ignores_links(data):
    folder = inbox(data)
    (folder / "link.png").symlink_to(home_of(data) / "Images" / "taken.png")
    (folder / "out").symlink_to(home_of(data) / "Images")
    with start("folder-cleaner", data) as port:
        session, view = port.open("cleanFolder", preferences={"folderToClean": str(folder)})
        assert "link.png" not in titles(view)
        rules = add_folder(port, session, do(port, session, view, "List Folders", "notes.txt"), "Out", str(folder / "out"), "png")
        view = back(port, session, rules)
        assert "link" in texts(item(view, "taken.png"))[0] and "Clean" not in offers(view, "taken.png")


# ---- gemini-cli ----

def gemini(data):
    base = home_of(data) / ".gemini"
    site = home_of(data) / "сайт"
    site.mkdir()
    write(base / "projects.json", json.dumps({"projects": {str(site): "site", "/work/gone": "gone"}}))
    old = {"sessionId": "id-old", "lastUpdated": "2026-01-01T00:00:00Z",
           "messages": [{"type": "user", "content": "Почини тесты"}, {"type": "gemini", "content": "ok"}]}
    write(base / "tmp" / "site" / "chats" / "session-old.json", json.dumps(old))
    lines = [{"sessionId": "id-new", "startTime": "2026-02-01T00:00:00Z", "kind": "main"},
             {"id": "1", "type": "user", "timestamp": "2026-02-01T00:01:00Z", "content": [{"text": "Second session"}]}]
    write(base / "tmp" / "gone" / "chats" / "session-new.jsonl", "\n".join(map(json.dumps, lines)))
    write(base / "oauth_creds.json", "never-read-this")
    return site


def test_gemini_cli_lists_sessions(data):
    site = gemini(data)
    code = [{"name": "Visual Studio Code", "path": "/apps/code"}]
    with start("gemini-cli", data, {APPS: code}) as port:
        session, view = port.open("sessions")
        assert titles(view) == ["Second session", "Почини тесты"]
        assert texts(item(view, "Почини тесты"))[0] == "2 messages" and item(view, "Почини тесты")["subtitle"] == "сайт"
        do(port, session, view, "Copy Session ID", "Почини тесты")
        assert copied(port) == "id-old"
        do(port, session, view, "Copy Resume Command", "Почини тесты")
        assert str(site) in copied(port) and "gemini --resume 'id-old'" in copied(port)
        do(port, session, view, "Copy Project Directory", "Почини тесты")
        assert copied(port) == str(site)
        do(port, session, view, "Open Project Directory", "Почини тесты")
        assert called(port, "host.shell.openWithApp") == [{"path": str(site), "appPath": "/apps/code"}]
        refuses(port, session, view, "Open Project Directory", "Directory not found", "Second session")
        assert titles(port.search(session, "почини")) == ["Почини тесты"]
        view = port.search(session, "")
        menu = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        assert titles(port.act(session, menu, value="site")) == ["Почини тесты"]
        # The project is remembered.
        assert titles(port.open("sessions")[1]) == ["Почини тесты"]
        nowhere(port, "never-read-this")


def test_gemini_cli_deletes_only_after_a_question(data):
    gemini(data)
    file = home_of(data) / ".gemini" / "tmp" / "site" / "chats" / "session-old.json"
    with start("gemini-cli", data, {ASK: NO, APPS: []}) as port:
        session, view = port.open("sessions")
        do(port, session, view, "Delete Session File", "Почини тесты")
        assert file.exists() and "Почини тесты" in asked(port)[0]
        refuses(port, session, view, "Open Project Directory", "VS Code not found", "Почини тесты")
        port.effects[ASK] = YES
        view = do(port, session, view, "Delete Session File", "Почини тесты")
        assert titles(view) == ["Second session"] and not file.exists()
        assert (home_of(data) / "Trash" / file.name).exists()


def test_gemini_cli_without_gemini(data):
    with start("gemini-cli", data) as port:
        assert message(port.open("sessions")[1])[0] == "No Sessions Found"


# ---- figma-variables ----

FIGMA = {"status": 200, "error": False, "meta": {
    "variableCollections": {
        "C:1": {"id": "C:1", "name": "Цвета", "remote": False, "variableIds": ["V:1", "V:2"],
                "modes": [{"modeId": "1:0", "name": "Light"}, {"modeId": "1:1", "name": "Dark"}]},
        "C:2": {"id": "C:2", "name": "From elsewhere", "remote": True, "variableIds": [], "modes": []}},
    "variables": {
        "V:1": {"id": "V:1", "name": "brand/main", "variableCollectionId": "C:1", "resolvedType": "COLOR", "description": "Главный цвет",
                "valuesByMode": {"1:0": {"r": 1, "g": 0, "b": 0, "a": 1}, "1:1": {"type": "VARIABLE_ALIAS", "id": "V:2"}},
                "codeSyntax": {"WEB": "var(--main)", "ANDROID": "R.color.main"}},
        "V:2": {"id": "V:2", "name": "space", "variableCollectionId": "C:1", "resolvedType": "FLOAT",
                "valuesByMode": {"1:0": 8}, "codeSyntax": {}}}}}
FIGMA_SETUP = {"accessToken": "figma-test-token", "fileKey": "abcFILE123"}


def test_figma_variables(data):
    answers = [(403, {"status": 403, "message": "Invalid token"}), (200, "not json"), (200, FIGMA)]

    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("GET", "api.figma.com", "/v1/files/abcFILE123/variables/local")
        assert {k.lower(): v for k, v in headers.items()}["x-figma-token"] == "figma-test-token"
        return answers.pop(0) if len(answers) > 1 else answers[0]

    with web(routes) as (origin, seen), start("figma-variables", data, origin=origin) as port:
        session, view = port.open("index", preferences=FIGMA_SETUP)
        assert "Invalid token" in message(view)[1] and "Open Settings" in [a["title"] for a in view["actions"]]
        view = do(port, session, view, "Refresh")
        assert message(view)[0] == "Variables Not Available"
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["Цвета"] and texts(item(view, "Цвета")) == ["2 variables"]
        view = do(port, session, view, "View Variables", "Цвета")
        assert titles(view) == ["brand/main", "space"] and texts(item(view, "brand/main")) == ["var(--main)"]
        do(port, session, view, "Copy Code Syntax", "brand/main")
        assert copied(port) == "var(--main)"
        menu = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = port.act(session, menu, value="ANDROID")
        assert texts(item(view, "brand/main")) == ["R.color.main"] and texts(item(view, "space")) == ["N/A"]
        assert titles(port.search(session, "SPA")) == ["space"]
        view = do(port, session, port.search(session, ""), "View Details", "brand/main")
        text = markdown(view)
        assert "Главный цвет" in text and "**Light:** rgba(255, 0, 0, 1)" in text and "**Dark:** space" in text, text
        do(port, session, view, "Copy Code Syntax (Android)")
        assert copied(port) == "R.color.main"
        assert len(seen) == 3
        nowhere(port, "figma-test-token")


def test_figma_variables_setup(data):
    with start("figma-variables", data) as port:
        for preferences in ({}, {"accessToken": "x"}, {"accessToken": "x", "fileKey": "../../me"}):
            session, view = port.open("index", preferences=preferences)
            assert message(view)[0] == "Figma Is Not Set Up"
        do(port, session, view, "Open Settings")
        assert called(port, "host.settings.open")


# ---- namecheap ----

NAMECHEAP = {"ApiUser": "tester", "ApiKey": "namecheap-test-key", "UserName": "tester", "ClientIp": "203.0.113.7"}


def namecheap_answer(inner, status="OK"):
    return f'<?xml version="1.0" encoding="utf-8"?><ApiResponse Status="{status}" xmlns="http://api.namecheap.com/xml.response">{inner}</ApiResponse>'


def test_namecheap(data):
    refused = namecheap_answer('<Errors><Error Number="1011150">Invalid request IP for namecheap-test-key</Error></Errors>', "ERROR")
    failures = [(200, refused), (503, "busy")]
    calls = []

    def routes(method, host, path, query, headers, body):
        asked_for = {k: v[0] for k, v in parse_qs(query).items()}
        assert (method, host, path) == ("GET", "api.namecheap.com", "/xml.response")
        assert {k: asked_for[k] for k in NAMECHEAP} == NAMECHEAP
        calls.append(asked_for)
        if failures:
            return failures.pop(0)
        command = asked_for["Command"]
        if command == "namecheap.domains.getList":
            first = int(asked_for["Page"]) * 100 - 100
            names = [f"site{n}.com" for n in range(150)][first:first + 100]
            names[:1] = ["пример.co.uk"] if first == 0 else names[:1]
            rows = "".join(f'<Domain ID="{n}" Name="{name}" Expires="02/15/2027" IsExpired="false" IsLocked="true" WhoisGuard="ENABLED" IsPremium="false" />' for n, name in enumerate(names))
            return 200, namecheap_answer(f"<CommandResponse><DomainGetListResult>{rows}</DomainGetListResult><Paging><TotalItems>150</TotalItems></Paging></CommandResponse>")
        assert (asked_for["SLD"], asked_for["TLD"]) == ("пример", "co.uk")
        if command == "namecheap.domains.dns.getList":
            return 200, namecheap_answer("<CommandResponse><DomainDNSGetListResult><Nameserver>ns1.example.net</Nameserver></DomainDNSGetListResult></CommandResponse>")
        assert command == "namecheap.domains.dns.getHosts"
        return 200, namecheap_answer('<CommandResponse><DomainDNSGetHostsResult><host HostId="1" Name="@" Type="A" Address="192.0.2.1" TTL="1800" /></DomainDNSGetHostsResult></CommandResponse>')

    with web(routes) as (origin, _), start("namecheap", data, origin=origin) as port:
        session, view = port.open("domains", preferences=NAMECHEAP)
        assert "client IP in the settings" in message(view)[1]
        view = do(port, session, view, "Refresh")
        assert message(view)[0] == "Failed to fetch domains"
        view = do(port, session, view, "Refresh")
        assert "The first 100 of 150 are shown" in titles(view) and texts(item(view, "пример.co.uk")) == ["Privacy on"]
        assert [call["Page"] for call in calls[-2:]] == ["1", "2"]
        assert titles(port.search(session, "site149")) == ["site149.com"]
        view = port.search(session, "")
        servers = do(port, session, view, "View DNS Servers", "пример.co.uk")
        assert "ns1.example.net" in markdown(servers)
        view = back(port, session, servers)
        hosts = do(port, session, view, "View DNS Hosts", "пример.co.uk")
        assert item(hosts, "@")["subtitle"] == "@ - 192.0.2.1" and texts(item(hosts, "@")) == ["A", "TTL: 1800"]
        nowhere(port, "namecheap-test-key")


def test_namecheap_setup(data):
    with start("namecheap", data) as port:
        for missing, reason in (("ApiKey", "API key"), ("ClientIp", "client IP")):
            _, view = port.open("domains", preferences={k: v for k, v in NAMECHEAP.items() if k != missing})
            assert message(view)[0] == "Namecheap Is Not Set Up" and reason in message(view)[1]
        _, view = port.open("domains", preferences={**NAMECHEAP, "ClientIp": "example.com"})
        assert "IPv4" in message(view)[1]


def test_namecheap_sandbox(data):
    def routes(method, host, path, query, headers, body):
        assert host == "api.sandbox.namecheap.com"
        return 200, namecheap_answer("<CommandResponse><DomainGetListResult /></CommandResponse>")

    with web(routes) as (origin, _), start("namecheap", data, origin=origin) as port:
        _, view = port.open("domains", preferences={**NAMECHEAP, "Sandbox": True})
        assert message(view)[0] == "No Domains"


# ---- putio ----

class PutIo:
    """A small put.io account."""

    def __init__(self, trash=True, history=True):
        self.settings = {"trash_enabled": trash, "history_enabled": history}
        self.files = {1: {"id": 1, "name": "Фильмы", "file_type": "FOLDER", "content_type": "application/x-directory", "size": 5},
                      2: {"id": 2, "name": "movie.mkv", "file_type": "VIDEO", "content_type": "video/x-matroska", "size": 1536, "is_mp4_available": True},
                      3: {"id": 3, "name": "theirs.txt", "file_type": "TEXT", "content_type": "text/plain", "size": 1, "is_shared": True, "sender_name": "friend"}}
        self.transfers = [{"id": 7, "name": "linux.iso", "status": "DOWNLOADING", "percent_done": 40, "size": 1024, "file_id": None}]
        self.down, self.posts = [], []

    def __call__(self, method, host, path, query, headers, body):
        assert host == "api.put.io" and {k.lower(): v for k, v in headers.items()}["authorization"] == "token putio-test-token"
        if self.down:
            return self.down.pop(0)
        path = path.removeprefix("/v2")
        asked_for = {k: v[0] for k, v in parse_qs(query).items()}
        if method == "POST":
            body = json.loads(body)
            self.posts.append((path, body))
        if path == "/account/info":
            return 200, {"info": {"settings": self.settings}}
        if path == "/files/list":
            parent = int(asked_for["parent_id"])
            if parent == 0:
                return 200, {"parent": {"id": 0, "name": "Your Files"}, "files": [self.files[k] for k in sorted(self.files)][:2], "cursor": "next"}
            return 200, {"parent": self.files[parent], "files": [], "cursor": None}
        if path == "/files/list/continue":
            assert body == {"cursor": "next"}
            return 200, {"files": [self.files[k] for k in sorted(self.files)][2:], "cursor": None}
        if path == "/files/search":
            found = [f for f in self.files.values() if asked_for["query"].lower() in f["name"].lower()]
            return 200, {"files": found, "total": len(found)}
        if path == "/files/rename":
            self.files[body["file_id"]]["name"] = body["name"]
            return 200, {}
        if path == "/files/delete":
            del self.files[int(body["file_ids"])]
            return 200, {}
        if path == "/transfers/list":
            return 200, {"transfers": self.transfers}
        if path == "/transfers/add-multi":
            links = [link["url"] for link in json.loads(body["urls"])]
            bad = [{"url": link, "error_type": "INVALID_URL"} for link in links if "bad" in link]
            return 200, {"transfers": [{} for link in links if "bad" not in link], "errors": bad}
        if path == "/events/list":
            return 200, {"events": [{"id": 1, "type": "transfer_completed", "transfer_name": "Готово", "transfer_size": 1024, "file_id": 2, "created_at": "2026-01-01T00:00:00"},
                                    {"id": 2, "type": "file_shared", "file_name": "gift.txt", "sharing_user_name": "friend", "created_at": "2026-01-01T00:00:00"},
                                    {"id": 3, "type": "voucher"}]}
        raise AssertionError(path)


TOKEN = {"token": "putio-test-token"}


def test_putio_files(data):
    account = PutIo()
    account.down = [(401, {}), (500, {"error_message": "Down for putio-test-token"})]
    vlc = [{"name": "VLC", "path": "/apps/vlc"}]
    with web(account) as (origin, _), start("putio", data, {ASK: NO, APPS: vlc}, origin) as port:
        session, view = port.open("files", preferences=TOKEN)
        assert "Check the put.io token in the settings" in message(view)[1]
        view = do(port, session, view, "Refresh")
        assert "Down for" in message(view)[1]
        nowhere(port, "putio-test-token")
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["Фильмы", "movie.mkv", "theirs.txt"] and texts(item(view, "movie.mkv")) == ["1.5 KB"]
        assert "Rename" not in offers(view, "theirs.txt") and "Send to Trash" not in offers(view, "theirs.txt")
        inside = do(port, session, view, "Open", "Фильмы")
        assert message(inside)[0] == "This folder is empty"
        view = back(port, session, inside)
        do(port, session, view, "Copy URL", "movie.mkv")
        assert copied(port) == "https://put.io/files/2"
        do(port, session, view, "Copy MP4 Stream URL", "movie.mkv")
        stream = "https://api.put.io/v2/files/2/mp4/stream?oauth_token=putio-test-token"
        assert copied(port) == stream
        do(port, session, view, "Open MP4 in VLC", "movie.mkv")
        assert called(port, "host.shell.openWithApp") == [{"path": stream, "appPath": "/apps/vlc"}]
        do(port, session, view, "Open in Browser", "movie.mkv")
        assert called(port, "host.shell.open")[-1]["target"] == "https://put.io/files/2"

        form = do(port, session, view, "Rename", "movie.mkv")
        assert field(form, "name")["defaultValue"] == "movie.mkv"
        view = do(port, session, form, "Rename", name="Кино.mkv")
        assert said(view) == "File renamed" and "Кино.mkv" in titles(view)

        do(port, session, view, "Send to Trash", "Кино.mkv")
        assert asked(port)[0] == "Send Кино.mkv to the trash?" and 2 in account.files
        port.effects[ASK] = YES
        view = do(port, session, view, "Send to Trash", "Кино.mkv")
        assert "Кино.mkv" not in titles(view)
        assert [path for path, _ in account.posts if path != "/files/list/continue"] == ["/files/rename", "/files/delete"]


def test_putio_delete_without_a_trash_warns(data):
    account = PutIo(trash=False)
    with web(account) as (origin, _), start("putio", data, {ASK: YES, APPS: []}, origin) as port:
        session, view = port.open("files", preferences=TOKEN)
        assert "Open in VLC" not in offers(view, "movie.mkv")
        account.down = [(200, {"info": {"settings": {"trash_enabled": False}}}), (403, {"error_message": "Not yours"})]
        refuses(port, session, view, "Delete", "Not yours", "movie.mkv")
        assert "cannot be undone" in asked(port)[1] and 2 in account.files
        assert said(do(port, session, view, "Delete", "movie.mkv")) == "File deleted"


def test_putio_search(data):
    with web(PutIo()) as (origin, _), start("putio", data, {APPS: []}, origin) as port:
        session, view = port.open("search-files", preferences=TOKEN, arguments={"query": "movie"})
        assert titles(view) == ["movie.mkv"] and sections(view) == ["Results"]
        assert titles(port.search(session, "фильм")) == ["Фильмы"]
        assert message(port.search(session, "nothing"))[0] == "No Results"
        assert message(port.search(session, ""))[0] == "Search Files"


def test_putio_transfers(data):
    account = PutIo()
    with web(account) as (origin, _), start("putio", data, {APPS: []}, origin) as port:
        session, form = port.open("new-transfer", preferences=TOKEN, arguments={"links": "magnet:?xt=a"})
        assert field(form, "links")["defaultValue"] == "magnet:?xt=a"
        refuses(port, session, form, "Add Transfers", "at least one link", links="  ")
        refuses(port, session, form, "Add Transfers", "INVALID_URL", links="https://example.com/bad")
        view = do(port, session, form, "Add Transfers", links="magnet:?xt=a\nhttps://example.com/b")
        assert said(view) == "Transfers added" and texts(item(view, "linux.iso")) == ["40%", "downloading", "1 KB"]
        assert json.loads(account.posts[-1][1]["urls"]) == [{"url": "magnet:?xt=a"}, {"url": "https://example.com/b"}]

        session, form = port.open("new-transfer", preferences=TOKEN)
        port.refresh(session)
        links = "https://example.com/bad\nhttps://example.com/b"
        view = port.act(session, action(form, "Add Transfers"), links=links)
        assert said(view) == "Failed to add some transfers" and titles(view) == ["https://example.com/bad"]
        view = do(port, session, view, "View Transfers")
        assert titles(view) == ["linux.iso"]

        session, view = port.open("transfers", preferences=TOKEN)
        account.transfers[0] |= {"status": "COMPLETED", "file_id": 2, "userfile_exists": True, "finished_at": "2026-01-01T00:00:00"}
        view = port.refresh(session)
        assert texts(item(view, "linux.iso"))[0].startswith("completed ")
        file = do(port, session, view, "Show File", "linux.iso")
        assert titles(file) == ["movie.mkv"] and "Copy Stream URL" in offers(file, "movie.mkv")


def test_putio_history(data):
    account = PutIo()
    with web(account) as (origin, _), start("putio", data, {APPS: []}, origin) as port:
        session, view = port.open("history", preferences=TOKEN)
        assert titles(view) == ["Готово", "gift.txt"] and texts(item(view, "gift.txt"))[1] == "friend"
        account.settings["history_enabled"] = False
        assert "disabled" in markdown(do(port, session, view, "Refresh", "Готово"))


def test_putio_setup(data):
    with start("putio", data) as port:
        for command in ("files", "search-files", "new-transfer", "transfers", "history"):
            assert message(port.open(command)[1])[0] == "put.io Is Not Set Up"


# ---- buildkite ----

def edges(*found):
    return {"edges": [{"node": node} for node in found]}


def buildkite(blocked, failures, calls):
    build = {"id": "b1", "uuid": "u1", "branch": "main", "createdAt": "2026-01-01T00:00:00Z", "message": "Выпуск 🚀",
             "number": 12, "state": "BLOCKED", "url": "https://buildkite.com/acme/app/builds/12", "pipeline": {"name": "App", "slug": "app"}}
    other = {**build, "id": "b2", "uuid": "u2", "branch": "feature", "message": "Try", "number": 11, "state": "PASSED"}

    def job(name, kind, state, needs=(), **more):
        return {"__typename": kind, "id": name, "label": name, "state": state,
                "step": {"key": name, "dependencies": edges(*({"key": key} for key in needs))}, **more}

    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("POST", "graphql.buildkite.com", "/v1")
        assert {k.lower(): v for k, v in headers.items()}["authorization"] == "Bearer buildkite-test-token"
        body = json.loads(body)
        calls.append(body)
        if failures:
            return failures.pop(0)
        text, given = body["query"], body["variables"]
        if text.startswith("mutation"):
            blocked.remove(given["id"])
            return 200, {"data": {"jobTypeBlockUnblock": {"jobTypeBlock": {"id": given["id"], "state": "UNBLOCKED"}}}}
        if "viewer" in text:
            return 200, {"data": {"viewer": {"user": {"builds": edges(build, other)}}}}
        if "organization" in text:
            assert given["org"] == "acme"
            all_of_them = [{"slug": "app", "name": "App", "description": "Приложение", "favorite": True, "url": "https://buildkite.com/acme/app", "builds": edges({"state": "PASSED"})},
                           {"slug": "docs", "name": "Docs", "description": None, "favorite": False, "url": "https://buildkite.com/acme/docs", "builds": edges()}]
            return 200, {"data": {"organization": {"pipelines": edges(*(p for p in all_of_them if given["search"].lower() in p["name"].lower()))}}}
        if "build(uuid" in text:
            assert given == {"uuid": "u1"}
            jobs = edges(job("test", "JobTypeCommand", "FINISHED", url="https://buildkite.com/acme/app/builds/12#test"),
                         *(job(name, "JobTypeBlock", "BLOCKED" if name in blocked else "UNBLOCKED", ["test"], isUnblockable=True) for name in ("ship", "announce")))
            return 200, {"data": {"build": {"number": 12, "url": build["url"], "pipeline": {"name": "App"}, "jobs": {**jobs, "count": 3, "pageInfo": {"hasNextPage": False}}}}}
        assert given == {"pipeline": "acme/app"}
        return 200, {"data": {"pipeline": {"builds": edges(other, build)}}}

    return routes


BUILDKITE = {"token": "buildkite-test-token", "org": "acme"}


def test_buildkite_pipelines(data):
    failures = [(401, {"message": "Authentication required"}), (200, {"errors": [{"message": "Bad buildkite-test-token"}]}), (502, "<html>")]
    with web(buildkite([], failures, [])) as (origin, _), start("buildkite", data, origin=origin) as port:
        session, view = port.open("search-pipelines", preferences=BUILDKITE)
        assert "rejected the API token" in message(view)[1]
        view = do(port, session, view, "Refresh")
        assert message(view)[1].startswith("Buildkite says: Bad")
        view = do(port, session, view, "Refresh")
        assert message(view)[0] == "Pipelines Not Available"
        view = do(port, session, view, "Refresh")
        assert sections(view) == ["Favorites", "All pipelines"] and texts(item(view, "App")) == ["passed"]
        assert titles(port.search(session, "doc")) == ["Docs"]
        assert message(port.search(session, "zzz"))[0] == "No Pipelines"
        view = port.search(session, "")
        do(port, session, view, "Open in Browser", "App")
        assert called(port, "host.shell.open")[-1]["target"] == "https://buildkite.com/acme/app"
        view = do(port, session, view, "View Builds", "App")
        # The favorite branch comes first, although its build is older.
        assert sections(view) == ["main", "feature"] and titles(view) == ["Выпуск 🚀", "Try"]
        nowhere(port, "buildkite-test-token")


def test_buildkite_unblocks_after_a_question(data):
    blocked, failures, calls = ["ship", "announce"], [], []
    with web(buildkite(blocked, failures, calls)) as (origin, _), start("buildkite", data, {ASK: NO}, origin) as port:
        session, view = port.open("my-builds", preferences=BUILDKITE)
        assert titles(view) == ["Выпуск 🚀", "Try"] and texts(item(view, "Try"))[0] == "passed"
        view = do(port, session, view, "Show Build Graph", "Выпуск 🚀")
        assert sections(view) == ["Stage 1", "Stage 2"] and texts(item(view, "ship")) == ["block", "← test"]
        assert "Unblock Step" not in offers(view, "test")
        do(port, session, view, "Open Job in Browser", "test")
        do(port, session, view, "Unblock All Steps (2)", "test")
        assert asked(port)[0] == "Unblock 2 steps on App #12?" and len(blocked) == 2
        do(port, session, view, "Unblock Step", "ship")
        assert asked(port) == ("Unblock step?", "ship") and len(blocked) == 2
        port.effects[ASK] = YES
        view = do(port, session, view, "Unblock Step", "ship")
        assert said(view) == "Unblocked 1 step" and blocked == ["announce"]
        failures.append((200, {"errors": [{"message": "Not allowed"}]}))
        port.act(session, action(view, "Unblock Step", item(view, "announce")), error="Not allowed")
        assert blocked == ["announce"]
        assert len([c for c in calls if c["query"].startswith("mutation")]) == 2


def test_buildkite_setup(data):
    with start("buildkite", data) as port:
        for command in ("search-pipelines", "my-builds"):
            assert message(port.open(command)[1])[0] == "Buildkite Is Not Set Up"
        assert "slug" in message(port.open("search-pipelines", preferences={"token": "x"})[1])[1]


# ---- codex-manager ----

CONFIG = """# мои настройки
model = "gpt-test"

[mcp_servers.playwright]
command = "npx" # runner
args = ["-y", "@playwright/mcp", "--token", "secret-one"]
startup_timeout_sec = 20

[mcp_servers.playwright.env]
SERVICE = "secret-two"

[mcp_servers.docs]
url = "https://example.com/mcp"
enabled = false
"""


def codex(data, text=CONFIG):
    return write(home_of(data) / ".codex" / "config.toml", text)


def backups(data):
    return [f for f in (home_of(data) / ".codex").iterdir() if ".bak." in f.name]


def form_values(view, **changes):
    names = [n["props"]["id"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")]
    return {**{name: field(view, name)["defaultValue"] for name in names}, **changes}


def test_codex_servers_are_shown_without_keys(data):
    file = codex(data)
    with start("codex-manager", data) as port:
        session, view = port.open("mcp-servers")
        assert titles(view) == ["playwright", "docs"]
        assert item(view, "playwright")["subtitle"] == "npx -y @playwright/mcp --token ‹hidden 1›"
        assert item(view, "docs")["subtitle"] == "https://example.com/mcp" and texts(item(view, "docs")) == ["Disabled"]
        assert said(do(port, session, view, "Copy JSON", "playwright")) == "Copied. Keys were left out."
        server = json.loads(copied(port))["mcpServers"]["playwright"]
        assert server["env"] == {"SERVICE": "‹hidden 2›"} and server["startup_timeout_sec"] == 20
        details = do(port, session, view, "View Details", "playwright")
        assert "@playwright/mcp" in details["root"]["props"]["markdown"]
        view = back(port, session, details)
        assert said(do(port, session, view, "Validate", "docs")) == "No validation issues"
        do(port, session, view, "Open Config.toml", "docs")
        assert called(port, "host.shell.open") == [{"target": str(file)}]
        do(port, session, view, "Open Doctor", "docs")
        assert called(port, "host.window.launchCommand") == [{"commandName": "doctor"}]
        assert titles(port.search(session, "example")) == ["docs"]
        nowhere(port, "secret-one", "secret-two")


def test_codex_servers_are_changed_after_a_question(data):
    file = codex(data)
    with start("codex-manager", data, {ASK: NO}) as port:
        session, view = port.open("mcp-servers")
        form = do(port, session, view, "Edit", "playwright")
        values = form_values(form, args="-y\n@playwright/mcp\n--token\n‹hidden 1›\n--headless", cwd="/work")
        assert values["env"] == "SERVICE=‹hidden 2›"
        do(port, session, form, "Save", **values)
        title, detail = asked(port)
        assert title == "Save playwright?" and "args, cwd" in detail and "copy" in detail and read(file) == CONFIG
        port.effects[ASK] = YES
        refuses(port, session, form, "Save", "Name already exists", **{**values, "name": "Docs"})
        refuses(port, session, form, "Save", "Invalid MCP server name", **{**values, "name": "a b"})
        refuses(port, session, form, "Save", "Command is required", **{**values, "command": " "})
        refuses(port, session, form, "Save", "Line 2 of Env", **{**values, "env": "A=1\nsecret-two"})
        refuses(port, session, form, "Save", "mark of a hidden value", **{**values, "env": "A=‹hidden 9›"})
        view = do(port, session, form, "Save", **values)
        assert said(view) == "MCP server saved" and titles(view) == ["playwright", "docs"]
        text = read(file)
        assert '"--token", "secret-one", "--headless"]' in text and 'cwd = "/work"' in text
        assert '# мои настройки' in text and '"npx" # runner' in text and 'SERVICE = "secret-two"' in text
        assert [read(f) for f in backups(data)] == [CONFIG]

        # A copy keeps the keys and every other setting.
        form = do(port, session, view, "Duplicate", "playwright")
        assert field(form, "name")["defaultValue"] == "playwright-copy"
        view = do(port, session, form, "Save", **form_values(form))
        assert titles(view) == ["playwright", "docs", "playwright-copy"]
        assert read(file).count("secret-one") == 2 and read(file).count("startup_timeout_sec = 20") == 2
        nowhere(port, "secret-one", "secret-two")


def test_codex_servers_are_added_renamed_and_deleted(data):
    file = codex(data)
    with start("codex-manager", data, {ASK: YES}) as port:
        json_args = {"argsFormat": "json", "createBackup": False}
        session, view = port.open("mcp-servers", preferences=json_args)
        form = do(port, session, view, "Add MCP Server", "docs")
        refuses(port, session, form, "Save", "JSON array", **form_values(form, name="new", command="x", args="a b"))
        view = do(port, session, form, "Save", **form_values(form, name="new", command="x", args='["a b", "ф"]', env="K=v"))
        assert titles(view) == ["playwright", "docs", "new"]
        assert 'args = ["a b", "ф"]' in read(file) and "[mcp_servers.new.env]" in read(file)
        form = do(port, session, view, "Edit", "new")
        view = do(port, session, form, "Save", **form_values(form, name="renamed"))
        assert "renamed" in titles(view) and "new" not in titles(view)
        form = do(port, session, view, "Edit", "renamed")
        write(file, read(file).replace('"a b"', '"changed"'))
        refuses(port, session, form, "Save", "meanwhile", **form_values(form, command="y"))
        view = back(port, session, form)
        port.effects[ASK] = NO
        do(port, session, view, "Delete", "renamed")
        assert "[mcp_servers.renamed]" in read(file)
        port.effects[ASK] = YES
        view = do(port, session, view, "Delete", "renamed")
        assert said(view) == "MCP server deleted" and read(file) == CONFIG and backups(data) == []


def test_codex_import(data):
    file = codex(data)
    clip = json.dumps({"mcpServers": {"docs": {"command": "new"}, "more": {"command": "x", "args": ["1"]}}})
    with start("codex-manager", data, {ASK: NO, "host.clipboard.read": clip}) as port:
        session, view = port.open("mcp-servers")
        form = do(port, session, view, "Import from JSON", "docs")
        for wrong, reason in (("", "JSON is required"), ("{", "Invalid JSON"), ('{"command": "x"}', "Name is required"),
                              ('{"a": {"args": []}}', "Command is required"), ('{"a": {"command": "‹hidden 1›"}}', "hidden")):
            refuses(port, session, form, "Import", reason, json=wrong)
        form = do(port, session, form, "Paste from Clipboard", json="old")
        assert field(form, "json")["value"] == clip and field(form, "json")["replacementBase"] == "old"
        do(port, session, form, "Import", json=clip)
        assert asked(port)[0] == "Overwrite docs?" and read(file) == CONFIG
        port.effects[ASK] = YES
        view = do(port, session, form, "Import", json=clip)
        assert said(view) == "Imported 2 MCP servers" and titles(view) == ["playwright", "docs", "more"]
        assert "example.com" not in read(file) and "secret-one" in read(file)
        form = do(port, session, view, "Import from JSON", "docs")
        assert said(do(port, session, form, "Import", json='{"name": "one", "command": "y"}')) == "Imported MCP server"
        port.effects["host.clipboard.read"] = ""
        session, view = port.open("mcp-servers")
        form = do(port, session, view, "Import from JSON", "one")
        refuses(port, session, form, "Paste from Clipboard", "Clipboard is empty", json="")


def test_codex_without_a_config(data):
    file = home_of(data) / ".codex" / "config.toml"
    with start("codex-manager", data, {ASK: NO}) as port:
        session, view = port.open("mcp-servers")
        assert message(view)[0] == "config.toml not found"
        do(port, session, view, "Create Config.toml")
        assert not file.exists()
        port.effects[ASK] = YES
        view = do(port, session, view, "Create Config.toml")
        assert message(view)[0] == "No MCP servers found" and "mcp_servers" in read(file)
        write(file, 'a = 1\nKEY = "secret-one\n')
        view = do(port, session, view, "Refresh")
        assert message(view)[0] == "Invalid TOML" and "line 2" in message(view)[1]
        nowhere(port, "secret-one")
        _, view = port.open("mcp-servers", preferences={"configPath": "config.toml"})
        assert "full path" in message(view)[1]


SKILL = "---\nname: {}\ndescription: Делает дело\n---\n\n# Заголовок\n"


def skills_folder(data):
    folder = home_of(data) / ".codex" / "skills"
    write(folder / "my-skill" / "SKILL.md", SKILL.format("my-skill"))
    write(folder / "my-skill" / "scripts" / "запуск.sh", "echo hi\n")
    write(folder / "empty" / "x.bin", "a\0b")
    return folder


def test_codex_skills_are_created_and_changed(data):
    folder = home_of(data) / ".codex" / "skills"
    with start("codex-manager", data, {ASK: NO}) as port:
        session, view = port.open("skills")
        assert message(view)[0] == "Skills folder not found"
        view = do(port, session, view, "Create Skills Folder")
        assert message(view)[0] == "No skills yet" and folder.is_dir()
        form = do(port, session, view, "Create Skill")
        first = port.act(session, field(form, "name")["actionId"], value="new")
        form = port.act(session, field(first, "name")["actionId"], value="new-skill")
        content = field(form, "content")
        assert "name: new-skill" in content["value"] and content["replacementBase"] == field(first, "content")["value"]
        do(port, session, form, "Copy to Clipboard", name="new-skill", content=content["value"])
        assert copied(port) == content["value"]
        refuses(port, session, form, "Save", "2 to 64", name="Новый", content=content["value"])
        refuses(port, session, form, "Save", "name in SKILL.md", name="new-skill", content=SKILL.format("other"))
        view = do(port, session, form, "Save", name="new-skill", content=content["value"])
        assert said(view) == "Skill created" and titles(view) == ["new-skill"]
        form = do(port, session, view, "Create Skill", "new-skill")
        refuses(port, session, form, "Save", "already exists", name="new-skill", content="")
        view = back(port, session, form)

        form = do(port, session, view, "Edit Metadata", "new-skill")
        assert field(form, "content")["defaultValue"] == content["value"]
        view = do(port, session, form, "Save", name="renamed", content=SKILL.format("renamed"))
        assert said(view) == "Skill updated" and item(view, "renamed")["subtitle"] == "Делает дело"
        do(port, session, view, "Copy Skill.md", "renamed")
        assert copied(port) == SKILL.format("renamed") and not (folder / "new-skill").exists()

        do(port, session, view, "Delete", "renamed")
        assert (folder / "renamed").exists()
        port.effects[ASK] = YES
        assert message(do(port, session, view, "Delete", "renamed"))[0] == "No skills yet"
        assert (home_of(data) / "Trash" / "renamed" / "SKILL.md").exists()


def test_codex_skill_files(data):
    folder = skills_folder(data) / "my-skill"
    with start("codex-manager", data, {ASK: NO, APPS: []}) as port:
        session, view = port.open("skills")
        assert texts(item(view, "empty")) == ["Missing SKILL.md", "Files: 1"] and texts(item(view, "my-skill")) == ["Files: 2"]
        view = do(port, session, view, "Browse Files", "my-skill")
        script = "├─ запуск.sh"
        assert titles(view) == ["scripts", script, "SKILL.md"]
        do(port, session, view, "Copy File", script)
        assert copied(port) == "echo hi\n"
        do(port, session, view, "Open in Editor", "SKILL.md")
        assert called(port, "host.shell.open") == [{"target": str(folder / "SKILL.md")}]
        # A script is opened in a text editor and never started.
        do(port, session, view, "Open in Editor", script)
        assert len(called(port, "host.shell.open")) == 1
        assert called(port, "host.shell.openWithApp")[0]["path"] == str(folder / "scripts" / "запуск.sh")

        form = do(port, session, view, "Add File or Folder", "scripts")
        refuses(port, session, form, "Create", "without", entryType="file", entryPath="../../../x", content="")
        refuses(port, session, form, "Create", "already exists", entryType="file", entryPath="запуск.sh", content="x")
        view = do(port, session, form, "Create", entryType="file", entryPath="lib/a.py", content="print(1)")
        assert said(view) == "File created" and read(folder / "scripts" / "lib" / "a.py") == "print(1)"
        form = do(port, session, view, "Add File or Folder", "SKILL.md")
        view = do(port, session, form, "Create", entryType="folder", entryPath="assets", content="")
        assert (folder / "assets").is_dir() and "assets" in titles(view)

        form = do(port, session, view, "Edit File", script)
        refuses(port, session, form, "Save", "already exists", entryPath="SKILL.md", content="x")
        view = do(port, session, form, "Save", entryPath="scripts/new.sh", content="echo новый")
        assert said(view) == "Updated scripts/new.sh" and read(folder / "scripts" / "new.sh") == "echo новый"
        assert not (folder / "scripts" / "запуск.sh").exists()
        form = do(port, session, view, "Edit File", "SKILL.md")
        write(folder / "SKILL.md", "changed by someone else")
        refuses(port, session, form, "Save", "Another program", entryPath="SKILL.md", content="x")
        view = back(port, session, form)

        do(port, session, view, "Delete", "scripts")
        assert asked(port)[0] == "Delete scripts?" and (folder / "scripts").exists()
        port.effects[ASK] = YES
        view = do(port, session, view, "Delete", "scripts")
        assert titles(view) == ["assets", "SKILL.md"] and (home_of(data) / "Trash" / "scripts" / "new.sh").exists()


def packed(path, files):
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as bundle:
        for name, text in files.items():
            bundle.writestr(name, text)
    path.write_bytes(archive.getvalue())
    return str(path)


def test_codex_skill_import(data):
    folder = skills_folder(data)
    home = home_of(data)
    good = packed(home / "from-zip.zip", {"pack/SKILL.md": SKILL.format("from-zip"), "pack/a/б.txt": "ф", "__MACOSX/x": ""})
    unsafe = packed(home / "unsafe.zip", {"SKILL.md": "x", "../../escaped.txt": "x"})
    with start("codex-manager", data, {ASK: NO}) as port:
        session, view = port.open("skills")
        form = do(port, session, view, "Import Skill from Zip", "empty")
        refuses(port, session, form, "Import", "ZIP file is required", zipFile=[], skillName="")
        chosen = port.act(session, field(form, "zipFile")["actionId"], value=[unsafe])
        assert "not allowed" in field(chosen, "zipFile")["error"]
        refuses(port, session, chosen, "Import", "not allowed", zipFile=[unsafe], skillName="unsafe")
        form = port.act(session, field(chosen, "zipFile")["actionId"], value=[good])
        assert field(form, "skillName")["value"] == "from-zip" and "error" not in field(form, "zipFile")
        assert any("Заголовок" in props["text"] for props in items(form, "Form.Description"))
        view = do(port, session, form, "Import", zipFile=[good], skillName="from-zip")
        assert said(view) == "Imported from-zip" and read(folder / "from-zip" / "a" / "б.txt") == "ф"

        form = do(port, session, view, "Import Skill from Zip", "empty")
        do(port, session, form, "Import", zipFile=[good], skillName="my-skill")
        assert asked(port)[0] == "Overwrite my-skill?" and (folder / "my-skill" / "scripts").exists()
        port.effects[ASK] = YES
        do(port, session, form, "Import", zipFile=[good], skillName="my-skill")
        assert not (folder / "my-skill" / "scripts").exists() and (home / "Trash" / "my-skill" / "scripts").exists()
        assert sorted(f.name for f in folder.iterdir()) == ["empty", "from-zip", "my-skill"]
        assert not list(Path(data).rglob("escaped.txt"))


def test_codex_opens_vs_code_when_chosen(data):
    folder = skills_folder(data)
    apps = [{"name": "Visual Studio Code", "path": "/apps/code"}]
    with start("codex-manager", data, {APPS: apps}) as port:
        session, view = port.open("skills", preferences={"editorPreference": "code"})
        view = do(port, session, view, "Browse Files", "my-skill")
        do(port, session, view, "Open Skill Folder in Editor", "SKILL.md")
        assert called(port, "host.shell.openWithApp") == [{"path": str(folder / "my-skill"), "appPath": "/apps/code"}]


def test_codex_doctor(data):
    with start("codex-manager", data) as port:
        session, view = port.open("doctor")
        assert titles(view) == ["config.toml not found", "Skills folder not found"]
        assert "Open Config.toml" not in offers(view, "config.toml not found")
        file = codex(data, CONFIG + '\n[mcp_servers.broken]\nenv = { PIN = 4711 }\n')
        folder = skills_folder(data)
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["MCP broken", "MCP broken", "Skill issue"] and texts(item(view, "MCP broken")) == ["ERROR"]
        do(port, session, view, "Copy Report", "Skill issue")
        assert "[ERROR] MCP broken - Command is required." in copied(port) and "empty: Missing SKILL.md." in copied(port)
        do(port, session, view, "Open Config.toml", "MCP broken")
        do(port, session, view, "Open Skills Folder", "Skill issue")
        assert called(port, "host.shell.open") == [{"target": str(file)}]
        assert called(port, "host.shell.reveal") == [{"path": str(folder)}]
        nowhere(port, "secret-one", "4711")
        codex(data)
        write(folder / "empty" / "SKILL.md", SKILL.format("empty"))
        assert message(do(port, session, view, "Refresh"))[0] == "No issues found"


@mac_only
def test_codex_does_not_follow_links(data):
    folder = skills_folder(data)
    outside = write(home_of(data) / "outside" / "private.txt", "private-text").parent
    (folder / "my-skill" / "out").symlink_to(outside)
    (folder / "linked").symlink_to(outside)
    file = codex(data)
    real = file.rename(home_of(data) / "real.toml")
    file.symlink_to(real)
    with start("codex-manager", data, {ASK: YES}) as port:
        session, view = port.open("skills")
        assert "linked" not in titles(view)
        files = do(port, session, view, "Browse Files", "my-skill")
        assert "Delete" not in offers(files, "out") and "Edit File" not in offers(files, "out")
        form = do(port, session, files, "Add File or Folder", "SKILL.md")
        refuses(port, session, form, "Create", "link", entryType="file", entryPath="out/new.txt", content="x")
        nowhere(port, "private-text")
        # A configuration that is a link stays one.
        session, view = port.open("mcp-servers")
        do(port, session, view, "Delete", "docs")
        assert file.is_symlink() and "example.com" not in read(real)


if __name__ == "__main__":
    run(globals())
