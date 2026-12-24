"""Protocol tests for the windows-tools lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder and a PATH of its own. The
test build takes the folder `machine` in that home for the system drive and reads "registry" values
from a file there, so the real PuTTY, HeidiSQL, WinSCP, Remote Desktop, terminals, uninstallers and
saved sessions stay out of reach. The programs are small fakes that write down how they were
started. "Administrator rights" are only a mark in the environment of a fake.
"""
import base64
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
YES, NO = {"host.dialog.confirm": {"response": 1}}, {"host.dialog.confirm": {"response": 0}}
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.openWithApp", "host.clipboard.write", "host.settings.open", "host.window.visibility")}
WORKING["host.background.retain"] = lambda p: {"retained": True, "key": p["key"]}
WORKING["host.background.release"] = lambda p: {"retained": False, "key": p["key"]}


def home(data):
    return data / "home"


def machine(data, *parts):
    return home(data).joinpath("machine", *parts)


@contextmanager
def start(slug, data, effects=None, origin=None):
    (data / "bin").mkdir(exist_ok=True)
    home(data).mkdir(exist_ok=True)
    port = Port(BINS, LANE, slug, data / "store", {**WORKING, **(effects or {})})
    # Nothing else, so no real program can be found.
    port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
    port.env |= {"PATH": str(data / "bin"), "HOME": str(home(data)), "USERPROFILE": str(home(data))}
    if origin:
        port.env["TEZBAR_PORT_FIXTURE_ORIGIN"] = origin
    with port:
        yield port


def fake(path, work="", /, **state):
    """A real program that records its start in `<name>.log` and then runs `work`.

    `work` sees `args`, `administrator`, `state` (kept in `<name>.json`) and `save()`."""
    log, store = path.with_suffix(".log"), path.with_suffix(".json")
    path.parent.mkdir(parents=True, exist_ok=True)
    store.write_text(json.dumps(state), encoding="utf-8")
    code = f"""import json, os, sys, time
args = sys.argv[1:]
administrator = os.environ.get("TEZBAR_FIXTURE_ADMINISTRATOR") == "yes"
line = ""
if os.name == "nt":
    import ctypes
    ctypes.windll.kernel32.GetCommandLineW.restype = ctypes.c_wchar_p
    line = ctypes.windll.kernel32.GetCommandLineW()
with open({str(log)!r}, "a", encoding="utf-8") as log:
    log.write(json.dumps(dict(args=args, line=line, folder=os.getcwd(), administrator=administrator)) + "\\n")
with open({str(store)!r}, encoding="utf-8") as file:
    state = json.load(file)
def save():
    with open({str(store)!r}, "w", encoding="utf-8") as file:
        json.dump(state, file)
{work}"""
    if not WINDOWS:
        path.write_text(f"#!{sys.executable}\n{code}", encoding="utf-8")
        path.chmod(0o755)
        return path
    from pip._vendor import distlib
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr("__main__.py", code)
    # The windowless kind: no console flashes up.
    stub = Path(distlib.__file__).with_name("w64.exe").read_bytes()
    python = Path(sys.executable).with_name("pythonw.exe")
    path.write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())
    return path


def until(work, wanted=bool, seconds=30):
    end = time.time() + seconds
    while True:
        result = work()
        if wanted(result):
            return result
        assert time.time() < end, json.dumps(result, ensure_ascii=False)[:1500]
        time.sleep(0.1)


def runs(path, count=0):
    """How a fake was started. With a count, waits for that many starts."""
    log = path.with_suffix(".log")

    def read():
        text = log.read_text(encoding="utf-8") if log.exists() else ""
        return [json.loads(line) for line in text.splitlines()]
    return until(read, lambda found: len(found) >= count)


def remove(path):
    """Deletes a fake. Windows allows that only once it has ended."""
    def gone():
        try:
            path.unlink()
        except PermissionError:
            return False
        return True
    until(gone)


def edit(path, **changes):
    """Changes what a fake program will do."""
    store = path.with_suffix(".json")
    store.write_text(json.dumps({**json.loads(store.read_text(encoding="utf-8")), **changes}), encoding="utf-8")


def registry(data, user=None, everyone=None, refused=()):
    home(data).mkdir(exist_ok=True)
    text = json.dumps({"HKCU": user or {}, "HKLM": everyone or {}, "refused": list(refused)}, ensure_ascii=False)
    (home(data) / "test-registry.json").write_text(text, encoding="utf-8")


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def hidden(port):
    return [params["visible"] for params in called(port, "host.window.visibility")]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def message(view):
    empty = items(view, "List.EmptyView")[0]
    return empty["title"], empty["description"]


def notice(reply):
    return reply["effects"][0]["title"] if reply.get("effects") else None


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def texts(props):
    return [accessory["text"] for accessory in props["accessories"]]


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def has_more(view):
    return view["root"]["props"]["pagination"]["hasMore"]


# ---------------------------------------------------------------- windows-to-linux-path

def test_a_windows_path_is_copied_for_linux(data):
    with start("windows-to-linux-path", data) as port:
        _, reply = port.open("windows-linux-path", arguments={"path": "C:\\Проект 🚀\\a b"})
        assert copied(port) == "/c/Проект 🚀/a b" and reply["mode"] == "no-view", reply
        port.open("windows-linux-path-mnt", arguments={"path": "\"d:\\logs\\\""})
        assert copied(port) == "/mnt/d/logs/"
        for wrong in ("", "/usr/bin", "привет", "C:", "\\\\server\\share"):
            port.open("windows-linux-path", arguments={"path": wrong}, error="not a full Windows path")
        port.open("windows-linux-path", arguments={"path": "C:\\" + "ж" * 20_000})
        assert len(copied(port)) == 20_003
        port.effects["host.clipboard.write"] = OSError("busy")
        port.open("windows-linux-path", arguments={"path": "C:\\a"}, error="busy")


# ---------------------------------------------------------------- unify-path-separator

def test_separators_in_the_clipboard_are_unified(data):
    held = {"text": "C:/Проект 🚀\\a\r\nb/c"}
    effects = {"host.clipboard.read": lambda p: held["text"], "host.clipboard.write": lambda p: held.update(p) or True}
    with start("unify-path-separator", data, effects) as port:
        session, view = port.open("unify-path-separators-in-clipboard")
        assert titles(view) == ["Convert to Backslash", "Convert to Slash"], view
        back, forward = (action(view, "Convert Clipboard", row) for row in items(view))
        port.act(session, back)
        assert held["text"] == "C:\\Проект 🚀\\a\r\nb\\c"
        port.act(session, forward)
        assert held["text"] == "C:/Проект 🚀/a\r\nb/c"
        writes = len(called(port, "host.clipboard.write"))
        assert notice(port.act(session, forward)) == "Nothing to change in the clipboard"
        port.effects["host.clipboard.read"] = {"text": "a/b"}  # the other shape of the answer
        port.act(session, back)
        assert held["text"] == "a\\b" and len(called(port, "host.clipboard.write")) == writes + 1
        for empty in ("", None):
            port.effects["host.clipboard.read"] = empty
            port.act(session, back, error="holds no text")


# ---------------------------------------------------------------- next-lens

def test_routes_are_listed_and_opened(data):
    source = data / "route Ж.ts"
    source.write_text("", encoding="utf-8")
    editor = data / "editor"
    editor.write_text("", encoding="utf-8")
    api = [{"path": "/api/users", "file": str(source), "methods": ["POST", "GET"]},
           {"path": "/api/старое 🚀", "file": str(data / "gone.ts"), "methods": ["DELETE"]},
           {"path": 5}, "broken", None]
    pages = [{"path": "/", "file": str(source), "loading": "co-located", "loadingPath": str(source), "error": "missing"}]

    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "localhost"), host
        return 200, {"/api/routes": api, "/api/pages": pages}[path]

    ide = {"ideApp": {"name": "Code", "path": str(editor)}}
    with web(routes) as (origin, seen), start("next-lens", data, origin=origin) as port:
        session, view = port.open("list-api-routes", preferences=ide)
        assert titles(view) == ["/api/users", "/api/старое 🚀"] and texts(items(view)[0]) == ["GET", "POST"], view
        port.act(session, action(view, "Open in IDE", items(view)[0]))
        assert called(port, "host.shell.openWithApp") == [{"path": str(source), "appPath": str(editor)}]
        port.act(session, action(view, "Open in IDE", items(view)[1]), error="no longer exists")
        port.act(session, action(view, "Copy Path", items(view)[1]))
        assert copied(port) == "/api/старое 🚀"
        port.act(session, action(view, "Copy File Path", items(view)[0]))
        assert copied(port) == str(source)
        menu = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        assert titles(port.act(session, menu, value="DELETE")) == ["/api/старое 🚀"]
        view = port.search(session, "users")
        assert message(view)[0] == "No routes found", view

        # An editor known only by its name is looked up.
        port.effects["host.apps.list"] = [{"name": "code", "path": "shell:AppsFolder\\x"}, {"name": "Code", "path": "/apps/code"}]
        session, view = port.open("list-page-routes", preferences={"ideApp": "Code"})
        assert titles(view) == ["/"] and texts(items(view)[0]) == ["loading: co-located", "error: missing"], view
        port.act(session, action(view, "Open Loading UI in IDE"))
        assert called(port, "host.shell.openWithApp")[-1]["appPath"] == "/apps/code"
        session, view = port.open("list-page-routes", preferences={"ideApp": "Other"})
        port.act(session, action(view, "Open Page in IDE"), error="Other was not found")
        session, view = port.open("list-page-routes")
        port.act(session, action(view, "Open Page in IDE"), error="Choose your IDE")
        _, view = port.open("list-page-routes", preferences={"nextLensPort": "порт"})
        assert "9453 is used" in notice(view) and titles(view) == ["/"], view


def test_next_lens_recovers_after_every_failure(data):
    answer = {"now": (500, "{}")}

    def routes(*_):
        return answer["now"]

    with web(routes) as (origin, _), start("next-lens", data, origin=origin) as port:
        for command in ("list-api-routes", "list-page-routes"):
            for failure in ((500, "{}"), (401, "{}"), (404, "gone"), (429, "{}"), (200, "<html>"), (200, ""), (200, {"other": 1})):
                answer["now"] = failure
                session, view = port.open(command)
                title, detail = message(view)
                assert title == "next-lens did not answer" and "npx next-lens" in detail, view
                answer["now"] = (200, [{"path": "/x", "file": "/x"}])
                assert titles(port.act(session, action(view, "Try Again"))) == ["/x"]
            answer["now"] = (200, [])
            session, view = port.open(command)
            assert message(view) == ("No routes found", "next-lens found none in this project."), view
        answer["now"] = (500, "{}")
        session, view = port.open("list-api-routes")
        port.act(session, action(view, "Copy Start Command"))
        assert copied(port) == "npx next-lens@latest raycast"
        port.act(session, action(view, "Open Settings"))
        assert called(port, "host.settings.open") == [{"section": "extensions"}]


def test_many_routes_come_in_pages(data):
    rows = [{"path": f"/api/{n}", "file": "/x", "methods": ["GET"]} for n in range(250)]
    with web(lambda *_: (200, rows)) as (origin, _), start("next-lens", data, origin=origin) as port:
        session, view = port.open("list-api-routes")
        assert len(items(view)) == 100 and has_more(view)
        view = more(port, session)
        view = more(port, session)
        assert len(items(view)) == 250 and not has_more(view)
        assert len(items(port.search(session, "/api/24"))) == 11


# ---------------------------------------------------------------- heidisql-sessions

if not WINDOWS:
    def test_heidisql_on_the_mac(data):
        app = machine(data, "Applications", "heidisql.app")
        with start("heidisql-sessions", data) as port:
            session, view = port.open("search-sessions")
            assert message(view)[0] == "HeidiSQL was not found", view
            app.mkdir(parents=True)
            opener = fake(data / "bin" / "open")
            view = port.act(session, action(view, "Try Again"))
            assert titles(view) == ["Open HeidiSQL", "No sessions found"], view
            settings = home(data) / ".config" / "heidisql" / "settings.json"
            settings.parent.mkdir(parents=True)
            settings.write_text(json.dumps({"Servers": {
                "Работа": {"Прод 🚀": {"Host": "x", "NetType": 8, "Password": "secret"}}, "Local": {"Host": "", "NetType": "0"}}}), encoding="utf-8")
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Open HeidiSQL", "Local", "Прод 🚀"] and "secret" not in json.dumps(view), view
            port.act(session, action(view, "Open Session", item(view, "Прод 🚀")))
            assert runs(opener, 1)[0]["args"] == ["-n", "-a", str(app), "--args", "-d", "Работа/Прод 🚀"]
            settings.write_text("{", encoding="utf-8")
            _, view = port.open("search-sessions")
            assert "damaged" in item(view, "Saved sessions could not be read")["subtitle"], view


if WINDOWS:
    def test_heidisql_sessions_from_the_registry(data):
        servers = "Software\\HeidiSQL\\Servers"
        with start("heidisql-sessions", data) as port:
            session, view = port.open("search-sessions")
            assert message(view)[0] == "HeidiSQL was not found", view
            port.act(session, action(view, "Open Settings"))
            heidi = fake(machine(data, "Program Files", "HeidiSQL", "heidisql.exe"))
            view = port.act(session, action(view, "Try Again"))
            assert titles(view) == ["Open HeidiSQL", "No sessions found"], view
            registry(data, {
                f"{servers}\\Работа": {"Folder": 1},
                f"{servers}\\Работа\\Прод 🚀": {"Host": "db", "NetType": 8, "Password": "secret-1"},
                f"{servers}\\local": {"Host": "", "NetType": 0}})
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Open HeidiSQL", "local", "Прод 🚀"] and "secret-1" not in json.dumps(view), view
            row = item(view, "Прод 🚀")
            assert (row["subtitle"], texts(row)) == ("Работа", ["PostgreSQL"])
            port.act(session, action(view, "Copy Session Name", row))
            assert copied(port) == "Работа\\Прод 🚀"
            port.act(session, action(view, "Open Session", row))
            assert runs(heidi, 1)[0]["args"] == ["-d", "Работа\\Прод 🚀"] and hidden(port) == [False]
            view = port.search(session, "postgres")
            assert titles(view) == ["Прод 🚀"], view
            assert message(port.search(session, "ы" * 3000))[0] == "No sessions found"
            view = port.search(session, "")
            port.act(session, action(view, "Open HeidiSQL"))
            assert runs(heidi, 2)[1]["args"] == []

            registry(data, refused=[servers])
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Open HeidiSQL", "Saved sessions could not be read"], view
            remove(heidi)
            port.act(session, action(view, "Open HeidiSQL"), error="heidisql.exe could not start")
            assert hidden(port)[-2:] == [False, True]  # the window is back to show the reason

    def test_heidisql_sessions_from_a_portable_file(data):
        # Scoop's starter on the PATH leads to the real program, and the settings lie next to that one.
        real = fake(home(data) / "scoop" / "apps" / "heidisql" / "current" / "heidisql.exe")
        starter = data / "bin" / "heidisql.exe"
        starter.parent.mkdir()
        starter.write_bytes(b"")
        starter.with_suffix(".shim").write_text(f"path = \"{real}\"", encoding="utf-8")
        with start("heidisql-sessions", data) as port:
            _, view = port.open("search-sessions", preferences={"portableMode": True, "showOpenEntry": False})
            assert "no portable_settings.txt" in item(view, "Saved sessions could not be read")["subtitle"], view
            real.with_name("portable_settings.txt").write_text(
                "Servers\\Дом\\Host<|||>1<|||>h\nServers\\Дом\\NetType<|||>3<|||>10\nServers\\Дом\\Password<|||>1<|||>secret-2\n", encoding="utf-8")
            session, view = port.open("search-sessions", preferences={"showOpenEntry": False})
            assert titles(view) == ["Дом"] and texts(items(view)[0]) == ["SQLite"] and "secret-2" not in json.dumps(view), view
            port.act(session, action(view, "Open Session"))
            assert runs(real, 1)[0]["args"] == ["-d", "Дом"]

    # ------------------------------------------------------------ putty-sessions

    PUTTY = "Software\\SimonTatham\\PuTTY\\Sessions"

    def test_putty_sessions_are_opened(data):
        with start("putty-sessions", data) as port:
            session, view = port.open("search-sessions")
            assert message(view)[0] == "PuTTY was not found", view
            putty = fake(data / "chosen" / "putty.exe")
            registry(data, {
                f"{PUTTY}\\Default%20Settings": {"Protocol": "ssh", "HostName": ""},
                f"{PUTTY}\\%D0%96%20prod": {"Protocol": "ssh", "HostName": "prod.example", "UserName": "me", "ProxyPassword": "secret-3"},
                f"{PUTTY}\\cable": {"Protocol": "serial", "SerialLine": "COM3", "SerialSpeed": 9600}})
            view = port.act(session, action(view, "Try Again"))
            assert message(view)[0] == "PuTTY was not found", view
            session, view = port.open("search-sessions", preferences={"puttyExePath": [str(putty)], "startMaximized": True})
            assert titles(view) == ["Open PuTTY", "cable", "Default Settings", "Ж prod"], view
            assert sections(view) == ["3 Sessions"] and "secret-3" not in json.dumps(view)
            assert item(view, "cable")["subtitle"] == "COM3 at 9600 baud"
            row = item(view, "Ж prod")
            assert (row["subtitle"], texts(row)) == ("me@prod.example", ["ssh"])
            port.act(session, action(view, "Load Session", row))
            assert runs(putty, 1)[0]["args"] == ["-load", "Ж prod"] and hidden(port) == [False]
            port.act(session, action(view, "Copy Session Name", row))
            assert copied(port) == "Ж prod"
            port.act(session, action(view, "Open PuTTY"))
            assert runs(putty, 2)[1]["args"] == []

            view = port.search(session, " root@10.0.0.1 ")
            assert titles(view) == ["Open PuTTY", "Connect to root@10.0.0.1"], view
            port.act(session, action(view, "Connect With SSH"))
            assert runs(putty, 3)[2]["args"] == ["-ssh", "root@10.0.0.1"]
            for no_address in ("-pw x", "-pwfile", "two words", "🚀 " * 500):
                assert titles(port.search(session, no_address)) == ["Open PuTTY"]

    def test_putty_is_found_in_the_registry_and_pages_work(data):
        putty = fake(machine(data, "Tools", "putty.exe"))
        sessions = {f"{PUTTY}\\s{n:03}": {"Protocol": "ssh"} for n in range(230)}
        paths = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\putty.exe"
        registry(data, sessions, {paths: {"": "\"%SystemDrive%\\Tools\\putty.exe\""}})
        with start("putty-sessions", data) as port:
            session, view = port.open("search-sessions", preferences={"showOpenEntry": False})
            assert len(items(view)) == 100 and has_more(view) and sections(view) == ["230 Sessions"], view
            view = more(port, session)
            view = more(port, session)
            assert len(items(view)) == 230 and not has_more(view)
            port.act(session, action(view, "Load Session", item(view, "s229")))
            assert runs(putty, 1)[0]["args"] == ["-load", "s229"]
            registry(data, {}, {paths: {"": str(putty)}}, refused=[PUTTY])
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Saved sessions could not be read"], view
            registry(data, {}, {paths: {"": str(putty)}})
            view = port.act(session, action(view, "Try Again"))
            assert message(view)[0] == "No sessions found", view

    # ------------------------------------------------------------ winscp

    def test_winscp_sites_are_opened(data):
        with start("winscp", data) as port:
            session, view = port.open("scp")
            assert message(view)[0] == "WinSCP was not found", view
            port.act(session, action(view, "Download WinSCP"))
            assert called(port, "host.shell.open")[0]["target"] == "https://winscp.net/eng/download.php", port.calls
            winscp = fake(machine(data, "Program Files (x86)", "WinSCP", "WinSCP.exe"))
            view = port.act(session, action(view, "Try Again"))
            assert message(view)[0] == "No sites found", view
            stored = "Software\\Martin Prikryl\\WinSCP 2\\Sessions"
            registry(data, {
                f"{stored}\\Default%20Settings": {"HostName": "x"},
                f"{stored}\\Дом/My%20Site": {"HostName": "h.example", "UserName": "me", "FSProtocol": 5, "Password": "secret-4"},
                f"{stored}\\Desk/0000": {"HostName": "a", "IsWorkspace": 1},
                f"{stored}\\Desk/0001": {"HostName": "b", "IsWorkspace": 1}})
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Desk", "Дом/My Site"] and "secret-4" not in json.dumps(view), view
            row = item(view, "Дом/My Site")
            assert row["subtitle"] == "ftp://me@h.example" and item(view, "Desk")["subtitle"] == "Workspace with 2 sessions"
            port.act(session, action(view, "Launch Session", row))
            assert runs(winscp, 1)[0]["args"] == ["Дом/My%20Site"] and hidden(port) == [False]
            port.act(session, action(view, "Launch in New Instance", row))
            assert runs(winscp, 2)[1]["args"] == ["Дом/My%20Site", "/newinstance"]
            port.act(session, action(view, "Copy Address", row))
            assert copied(port) == "ftp://me@h.example"
            assert message(port.search(session, "🚀"))[1] == "No site fits this search."
            port.search(session, "")

            registry(data, refused=[stored])
            view = port.act(session, action(port.search(session, ""), "Refresh Sessions"))
            assert message(view)[0] == "Your sites could not be read", view
            port.act(session, action(view, "Open WinSCP"))
            assert runs(winscp, 3)[2]["args"] == []
            # A settings file goes before the registry, and the one next to WinSCP goes first.
            roaming = home(data) / "AppData" / "Roaming"
            roaming.mkdir(parents=True)
            (roaming / "WinSCP.ini").write_text("[Sessions\\two]\nHostName=h\nPassword=secret-5\n", encoding="utf-8")
            view = port.act(session, action(view, "Try Again"))
            assert titles(view) == ["two"] and "secret-5" not in json.dumps(view), view
            winscp.with_name("WinSCP.ini").write_text("[Sessions\\one]\nHostName=h\n", encoding="utf-8-sig")
            assert titles(port.act(session, action(view, "Refresh Sessions"))) == ["one"]

    # ------------------------------------------------------------ remote-desktop

    def test_recent_computers_are_connected(data):
        client = "SOFTWARE\\Microsoft\\Terminal Server Client"
        registry(data, {
            f"{client}\\Default": {"MRU1": "attic", "MRU0": "офис:3390", "other": "x"},
            f"{client}\\Servers\\attic": {"UsernameHint": "WORK\\me", "CertHash": "secret-6"},
            f"{client}\\Servers\\old": {}})
        with start("remote-desktop", data) as port:
            session, view = port.open("recent-connections")
            assert titles(view) == ["офис:3390", "attic", "old"] and "secret-6" not in json.dumps(view), view
            assert texts(item(view, "attic")) == ["WORK\\me"]
            port.act(session, action(view, "Copy Hostname", item(view, "attic")))
            assert copied(port) == "attic"
            port.act(session, action(view, "Connect", item(view, "attic")), error="no Remote Desktop client")
            mstsc = fake(machine(data, "Windows", "System32", "mstsc.exe"))
            port.act(session, action(view, "Connect", item(view, "офис:3390")))
            assert runs(mstsc, 1)[0]["args"] == ["/v:офис:3390", "/prompt"] and hidden(port) == [False]
            assert titles(port.search(session, "work")) == ["attic"]
            view = port.search(session, "🚀" * 1000)
            assert message(view) == ("No connections found", "No computer fits this search."), view
            registry(data, refused=[f"{client}\\Servers"])
            view = port.act(session, action(view, "Refresh"))
            assert message(view)[0] == "The connections could not be read", view
            registry(data)
            port.search(session, "")
            _, view = port.open("recent-connections")
            assert message(view)[1].startswith("Connect once"), view

    # ------------------------------------------------------------ shell-apps

    def windows_programs(data):
        system = machine(data, "Windows", "System32")
        return fake(system / "WindowsPowerShell" / "v1.0" / "powershell.exe"), fake(system / "cmd.exe")

    def script(argument):
        return base64.b64decode(argument).decode("utf-16-le")

    def fill(**changes):
        return {"name": "Сборка", "command": "echo \"a & b\"; dir", "terminal": "powershell", "icon": "Rocket",
                "workingDirectory": "", "keepOpen": True, "runAsAdmin": False, **changes}

    def test_shell_apps_are_kept(data):
        with start("shell-apps", data, NO) as port:
            session, view = port.open("shell-apps")
            assert message(view)[0] == "No shell apps yet", view
            view = port.act(session, action(view, "Create Shell App"))
            assert view["root"]["type"] == "Form", view
            save = action(view, "Create Shell App")
            for wrong, reason in ((fill(name=" "), "Enter a name"), (fill(command=""), "Enter a command"),
                                  (fill(workingDirectory=str(data / "none")), "does not exist"), (fill(terminal="sh"), "Choose a terminal"),
                                  (fill(command="ж" * 9000), "too long")):
                port.act(session, save, error=reason, **wrong)
            view = port.act(session, save, **fill())
            assert notice(view) == "Shell app created" and titles(view) == ["Сборка"], view
            assert texts(items(view)[0]) == ["PowerShell"] and items(view)[0]["icon"] == "Rocket"
            port.act(session, action(view, "Copy Command"))
            assert copied(port) == "echo \"a & b\"; dir"
            view = port.act(session, action(view, "Duplicate"))
            view = port.act(session, action(view, "Duplicate", item(view, "Сборка")))
            assert titles(view) == ["Сборка", "Сборка Copy", "Сборка Copy 2"], view

            form = port.act(session, action(view, "Edit", item(view, "Сборка Copy")))
            assert next(p for p in items(form, "Form.TextField") if p["id"] == "name")["defaultValue"] == "Сборка Copy"
            save = action(form, "Save Changes")
            port.act(session, save, error="already exists", **fill(name="СБОРКА"))
            view = port.act(session, save, **fill(name="🚀 app", terminal="cmd", runAsAdmin=True, icon="nonsense"))
            assert titles(view) == ["Сборка", "🚀 app", "Сборка Copy 2"], view
            assert texts(item(view, "🚀 app")) == ["Administrator", "Command Prompt"] and item(view, "🚀 app")["icon"] == "Terminal"

            assert titles(port.search(session, "command prompt")) == ["🚀 app"]
            view = port.search(session, "")
            port.act(session, action(view, "Delete", item(view, "🚀 app")))
            assert len(called(port, "host.dialog.confirm")) == 1
            assert len(titles(port.search(session, ""))) == 3  # the answer was no
            port.effects.update(YES)
            view = port.search(session, "")
            view = port.act(session, action(view, "Delete", item(view, "🚀 app")))
            assert notice(view) == "Shell app deleted" and titles(view) == ["Сборка", "Сборка Copy 2"], view

            # The command that opens the form at once, with the defaults from the settings.
            session, view = port.open("create-app", preferences={"defaultTerminal": "wt", "defaultKeepOpen": False})
            shown = {p["id"]: p["defaultValue"] for kind in ("Form.Dropdown", "Form.Checkbox") for p in items(view, kind)}
            assert (shown["terminal"], shown["keepOpen"]) == ("wt", False), shown
            view = port.act(session, action(view, "Create Shell App"), **fill(name="Third"))
            assert titles(view)[-1] == "Third", view
        with start("shell-apps", data) as port:
            assert titles(port.open("shell-apps")[1]) == ["Сборка", "Сборка Copy 2", "Third"]

    def add(port, **changes):
        session, view = port.open("create-app")
        view = port.act(session, action(view, "Create Shell App"), **fill(**changes))
        name = changes["name"]
        return lambda error=None: port.act(session, action(view, "Launch", item(view, name)), error=error)

    def test_shell_apps_start_in_every_terminal(data):
        powershell, cmd = windows_programs(data)
        folder = data / "It's a Папка"
        folder.mkdir()
        command = "echo \"a & b\"; dir"
        with start("shell-apps", data) as port:
            add(port, name="ps", workingDirectory=str(folder))()
            args = runs(powershell, 1)[0]["args"]
            assert args[:-1] == ["-NoLogo", "-NoExit", "-EncodedCommand"] and hidden(port) == [False], args
            quoted = str(folder).replace("'", "''")
            assert script(args[-1]) == f"Set-Location -LiteralPath '{quoted}'; {command}"

            add(port, name="cmd", terminal="cmd", workingDirectory=str(folder), keepOpen=False)()
            started = runs(cmd, 1)[0]
            assert started["line"].endswith(f"/s /c \"{command}\"") and Path(started["folder"]) == folder, started

            launch = add(port, name="seven", terminal="powershell7")
            launch(error="PowerShell 7 is not installed")
            pwsh = fake(machine(data, "Program Files", "PowerShell", "7", "pwsh.exe"))
            launch()
            assert script(runs(pwsh, 1)[0]["args"][-1]) == command

            launch = add(port, name="Окно; 1", terminal="wt", workingDirectory=str(folder))
            launch()  # without Windows Terminal, PowerShell takes its place
            assert len(runs(powershell, 2)) == 2
            terminal = fake(home(data) / "AppData" / "Local" / "Microsoft" / "WindowsApps" / "wt.exe")
            launch()
            args = runs(terminal, 1)[0]["args"]
            assert args[:7] == ["new-tab", "--title", "Окно\\; 1", "-d", str(folder), str(powershell), "-NoLogo"], args
            folder.rmdir()
            launch(error="does not exist")
            assert hidden(port)[-2:] == [False, True]

    def test_shell_apps_with_rights_and_by_name(data):
        powershell, cmd = windows_programs(data)
        with start("shell-apps", data) as port:
            launch = add(port, name="Админ", terminal="cmd", runAsAdmin=True, workingDirectory=str(data))
            launch()
            started = runs(cmd, 1)[0]
            assert started["administrator"] and started["line"].endswith(f"/s /k \"pushd \"{data}\" && echo \"a & b\"; dir\""), started
            (home(data) / "decline-administrator").write_text("")
            launch(error="administrator rights were not granted")
            add(port, name="plain")
            _, view = port.open("shell-apps", arguments={"app": " PLAIN "})
            assert notice(view) == "Launched plain" and not runs(powershell, 1)[0]["administrator"], view
            _, view = port.open("shell-apps", arguments={"app": "админ"})
            assert "were not granted" in notice(view) and len(titles(view)) == 2, view
            _, view = port.open("shell-apps", arguments={"app": "нет 🚀"})
            assert notice(view) == "There is no shell app named нет 🚀", view
            assert len(runs(cmd)) == 1

    # ------------------------------------------------------------ winutils

    def test_winutil_starts_only_after_a_yes(data):
        powershell, _ = windows_programs(data)
        with start("winutils", data, NO) as port:
            _, reply = port.open("winutils")
            assert reply["message"] == "WinUtil was not started", reply
            asked = called(port, "host.dialog.confirm")[0]
            assert "christitus.com" in asked["detail"] and asked["buttons"][0] == "Cancel", asked
            port.effects["host.dialog.confirm"] = OSError("no window")
            port.open("winutils", error="no window")
            port.effects.update(YES)
            (home(data) / "decline-administrator").write_text("")
            port.open("winutils", error="administrator rights were not granted")
            assert runs(powershell) == []
            (home(data) / "decline-administrator").unlink()
            port.open("winutils")
            started = runs(powershell, 1)
            assert started[0]["administrator"] and len(started) == 1, started
            assert started[0]["args"] == ["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", "irm 'https://christitus.com/win' | iex"]
            remove(powershell)
            port.open("winutils", error="powershell.exe could not start")

    # ------------------------------------------------------------ bcuninstaller

    # Reads and removes entries of its own list only, by the rules of the real program.
    CONSOLE = '''
from xml.etree import ElementTree
time.sleep(state.get("pause", 0))
if state.get("rights") and not administrator:
    sys.exit(5)
if args[0] == "export":
    if "raw" in state:
        text = state["raw"]
    else:
        root = ElementTree.Element("ApplicationEntrySerializer")
        for app in state["apps"]:
            entry = ElementTree.SubElement(ElementTree.SubElement(root, "Items") if root.find("Items") is None else root.find("Items"), "ApplicationUninstallerEntry")
            for name, value in app.items():
                ElementTree.SubElement(entry, name).text = value
        text = ElementTree.tostring(root, encoding="unicode")
    with open(args[1], "w", encoding="utf-8-sig") as file:
        file.write(text)
else:
    time.sleep(state.get("work", 0))
    with open(args[1], encoding="utf-16") as file:
        filters = ElementTree.fromstring(file.read().split("?>", 1)[1])
    state["filters"] = [[(c.findtext("TargetPropertyId"), c.findtext("FilterText")) for c in f.iter("FilterCondition")] for f in filters.iter("Filter")]
    def hit(app):
        for wanted in state["filters"]:
            known = [(app[k], v) for k, v in wanted if app.get(k)]
            if known and all(a.lower() == b.lower() for a, b in known):
                return True
        return False
    state["apps"] = [a for a in state["apps"] if not hit(a) or a["DisplayName"] in state.get("stubborn", [])]
    save()
sys.exit(state.get("code", 0))
'''

    def app(name, **fields):
        return {"DisplayName": name, "RegistryKeyName": f"key-{name}", "UninstallString": "none.exe", **fields}

    def console(data, *apps, **state):
        return fake(machine(data, "BCU", "win-x64", "BCU-console.exe"), CONSOLE, apps=list(apps), **state)

    def settled(port, session, view=None):
        if view and not view["root"]["props"].get("isLoading"):
            return view
        return until(lambda: port.refresh(session), lambda v: v["mode"] == "view" and not v["root"]["props"].get("isLoading"), 60)

    def listed(port, data, **preferences):
        session, view = port.open("list-applications", preferences={"bcuPath": str(machine(data, "BCU")), **preferences})
        return session, settled(port, session, view)

    def queue(port, session, view, *names):
        for name in names:
            view = port.act(session, action(view, "Add to Queue", item(view, name)))
        return view

    def test_queued_applications_are_uninstalled(data):
        place = machine(data, "Program Files", "Ж App")
        bcu = console(
            data, app("Ж App 🚀", Publisher="Me & Co", DisplayVersion="1.2", InstallLocation=str(place), QuietUninstallString="q"),
            app("Loud"), app("Kept"), app("Part", SystemComponent="true"))
        program = fake(place / "running.exe", "time.sleep(120)")
        bystander = fake(machine(data, "Program Files", "Ж App 2") / "other.exe", "time.sleep(120)")
        started = [subprocess.Popen([str(path)], creationflags=subprocess.CREATE_NO_WINDOW) for path in (program, bystander)]
        try:
            runs(program, 1), runs(bystander, 1)
            with start("bcuninstaller", data, NO) as port:
                session, view = listed(port, data, autoRemoveHighConfidenceJunk=True)
                assert titles(view) == ["Kept", "Loud", "Ж App 🚀"], view
                assert runs(bcu)[0]["args"][0] == "export" and not runs(bcu)[0]["administrator"]
                row = item(view, "Ж App 🚀")
                assert (row["subtitle"], texts(row)) == ("Me & Co", ["1.2"])
                port.act(session, action(view, "Uninstall Queued Apps", row), error="Add applications to the queue first")
                view = queue(port, session, view, "Ж App 🚀", "Loud", "Kept")
                assert titles(view)[0] == "3 applications in the queue", view
                view = port.act(session, action(view, "Remove From Queue", item(view, "Kept")))
                assert titles(view)[0] == "2 applications in the queue" and texts(item(view, "Loud")) == ["Queued"], view

                port.act(session, action(view, "Uninstall Queued Apps"))
                asked = called(port, "host.dialog.confirm")[0]
                assert asked["title"] == "Uninstall 2 applications?" and asked["buttons"][0] == "Cancel", asked
                for part in ("Ж App 🚀", "Loud", "1 uninstaller may ask", "running.exe", "left over"):
                    assert part in asked["detail"], asked
                assert "other.exe" not in asked["detail"] and "Kept" not in asked["detail"], asked
                time.sleep(0.5)
                assert len(runs(bcu)) == 1 and started[0].poll() is None  # the answer was no

                port.effects.update(YES)
                view = port.act(session, action(view, "Uninstall Queued Apps"))
                assert "Uninstalling 2 applications" in view["root"]["props"]["markdown"], view
                view = settled(port, session)
                assert notice(view) == "2 applications uninstalled" and titles(view) == ["Kept"], view
                assert started[0].wait(10) is not None and started[1].poll() is None
                work = runs(bcu)[1]
                assert work["administrator"] and work["args"][0] == "uninstall" and work["args"][2:] == ["/Q", "/U", "/J=VeryGood"], work
                filters = json.loads(bcu.with_suffix(".json").read_text(encoding="utf-8"))["filters"]
                assert filters[0] == [["RegistryKeyName", "key-Loud"], ["DisplayName", "Loud"]] and len(filters) == 2, filters
                assert list((data / "store" / "work").iterdir()) == []
                assert len(called(port, "host.background.retain")) == len(called(port, "host.background.release")) == 2
        finally:
            for process in started:
                if process.poll() is None:
                    process.kill()
                process.wait(10)

    def test_an_uninstall_goes_on_without_its_view(data):
        bcu = console(data, app("One"), app("Two"), work=1.5, stubborn=["Two"])
        with start("bcuninstaller", data, YES) as port:
            session, view = listed(port, data)
            view = queue(port, session, view, "One", "Two")
            port.act(session, action(view, "Uninstall Queued Apps"))
            port.dispose(session)
            session, view = port.open("list-applications", preferences={"bcuPath": str(machine(data, "BCU"))})
            assert "Uninstalling 2" in view["root"]["props"]["markdown"], view
            view = settled(port, session)
            assert notice(view) == "1 of 2 still installed: Two" and titles(view) == ["Two"], view
            assert [r["args"][0] for r in runs(bcu)] == ["export", "uninstall", "export"]

            # Declined rights and a failure leave the list and the queue as they are.
            view = queue(port, session, view, "Two")
            (home(data) / "decline-administrator").write_text("")
            port.act(session, action(view, "Uninstall Queued Apps"))
            view = settled(port, session)
            assert "administrator rights were not granted" in notice(view) and texts(item(view, "Two")) == ["Queued"], view
            (home(data) / "decline-administrator").unlink()
            edit(bcu, code=13)
            port.act(session, action(view, "Uninstall Queued Apps"))
            view = settled(port, session)
            assert notice(view) == "BC Uninstaller ended with code 13" and len(titles(view)) == 2, view
            view = port.act(session, action(view, "Clear Queue"))
            assert titles(view) == ["Two"] and texts(items(view)[0]) == [], view

    def test_an_unclear_entry_is_never_queued(data):
        console(data, app("Twin", RegistryKeyName="x"), app("Twin", RegistryKeyName="x"), app("Fine"))
        with start("bcuninstaller", data, YES) as port:
            session, view = listed(port, data)
            assert titles(view) == ["Fine", "Twin", "Twin"], view
            offered = {a["title"] for a in view["actions"] if a["id"] in item(view, "Twin")["actionIds"]}
            assert "Add to Queue" not in offered and "Cannot be told apart" in texts(item(view, "Twin"))[0], offered

    def test_the_list_of_applications_recovers(data):
        with start("bcuninstaller", data) as port:
            session, view = port.open("list-applications")
            assert message(view)[0] == "BC Uninstaller was not found", view
            port.act(session, action(view, "Download BC Uninstaller"))
            port.act(session, action(view, "Open Settings"))
            bcu = console(data, app("Приложение"), code=1)
            session, view = listed(port, data)
            assert message(view) == ("The applications could not be read", "BC Uninstaller ended with code 1"), view
            for problem in ({"raw": "<a"}, {"raw": ""}, {"raw": "<a/>"}, {"rights": True}):
                console(data, app("Приложение"), **problem)
                view = settled(port, session, port.act(session, action(view, "Refresh Applications")))
                assert message(view)[0] == "The applications could not be read", (problem, view)
            view = settled(port, session, port.act(session, action(view, "Refresh as Administrator")))
            assert titles(view) == ["Приложение"] and runs(bcu)[-1]["administrator"], view

            # Text typed while the list loads counts, and a second view joins the same work.
            console(data, app("Приложение"), app("Other"), pause=1)
            before = len(runs(bcu))
            view = port.act(session, action(view, "Refresh Applications"))
            assert view["root"]["props"]["isLoading"], view
            port.search(session, "oth")
            other, view = port.open("list-applications", preferences={"bcuPath": str(bcu)})
            assert titles(settled(port, session)) == ["Other"]
            assert titles(settled(port, other, view)) == ["Other", "Приложение"] and len(runs(bcu)) == before + 1
            assert message(port.search(other, "🚀" * 900))[1] == "No application fits this search."


if __name__ == "__main__":
    run(globals())
