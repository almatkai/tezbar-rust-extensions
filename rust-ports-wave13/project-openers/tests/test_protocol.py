"""Protocol tests for the project-openers lane. Run through tools/verify.py.

Everything happens in temporary folders. The extensions get the short environment they have in
Tezbar, with a temporary home folder. Terminals and npm are small fake programs that record how
they were started; Git is the real one, working on repositories made here.
"""
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, Port, action, items, mac_only, nodes, run, titles, windows_only  # noqa: E402

BINS = sys.argv[1]
GIT = shutil.which("git")
YES, NO = {"host.dialog.confirm": {"response": 1}}, {"host.dialog.confirm": {"response": 0}}
AWKWARD = "Проект; один %TEMP% & co"
SYSTEM = "macOS" if MAC else "Windows"
SHOW = "Show in Finder" if MAC else "Show in File Explorer"
TERMINAL = "/System/Applications/Utilities/Terminal.app"
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.openWithApp", "host.shell.reveal", "host.clipboard.write",
    "host.clipboard.pasteText", "host.window.visibility", "host.settings.open", "host.tray.set",
    "host.tray.remove", "host.notifications.show")}
WORKING["host.apps.list"] = [
    {"name": "Visual Studio Code", "path": r"C:\Apps\Code.lnk"},
    {"name": "Блокнот", "path": r"shell:AppsFolder\Notepad"},
    {"name": "Google Chrome" if MAC else "Microsoft Edge", "path": r"C:\Apps\Edge.lnk"},
]
WORKING["host.background.retain"] = lambda p: {"retained": True, "key": p["key"]}
WORKING["host.background.release"] = lambda p: {"retained": False, "key": p["key"]}


def folders(data):
    """The temporary home, local data and program folders of a test."""
    found = data / "home", data / ("home/Library/Application Support" if MAC else "home/AppData/Local"), data / "bin"
    for folder in found:
        folder.mkdir(parents=True, exist_ok=True)
    return found


@contextmanager
def start(slug, data, effects=None, git=True):
    home, local, programs = folders(data)
    port = Port(BINS, LANE, slug, data / "store", {**WORKING, **(effects or {})})
    path = [str(programs)] + ([str(Path(GIT).parent)] if git else [])
    port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP") if name in os.environ}
    port.env |= {"PATH": os.pathsep.join(path), "HOME": str(home), "USERPROFILE": str(home), "LOCALAPPDATA": str(local)}
    for spec in [*port.manifest["preferences"], *(p for c in port.manifest["commands"] for p in c.get("preferences", []))]:
        if isinstance(spec.get("default"), dict):  # Tezbar picks the value for this system
            spec["default"] = spec["default"][SYSTEM]
    with port:
        yield port


def fake(path, log, extra="", console=False):
    """A program that writes its arguments and folder to `log`; a real .exe on Windows."""
    code = ("import json, os, sys\n"
            f"with open({str(log)!r}, 'a', encoding='utf-8') as log:\n"
            "    log.write(json.dumps({'args': sys.argv[1:], 'folder': os.getcwd()}) + '\\n')\n" + extra)
    path.parent.mkdir(parents=True, exist_ok=True)
    if MAC:
        path = path.with_suffix("")
        path.write_text(f"#!{sys.executable} -I\n{code}", encoding="utf-8")
        path.chmod(0o755)
        return path
    from pip._vendor import distlib
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr("__main__.py", code)
    stub = Path(distlib.__file__).with_name("t64.exe" if console else "w64.exe").read_bytes()
    python = Path(sys.executable).with_name("python.exe" if console else "pythonw.exe")
    path.write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())
    return path


def started(log, count=1):
    """The recorded starts, once there are `count` of them."""
    for _ in range(150):
        lines = log.read_text(encoding="utf-8").splitlines() if log.exists() else []
        if len(lines) >= count:
            time.sleep(0.2)
            lines = log.read_text(encoding="utf-8").splitlines()
            assert len(lines) == count, lines
            return [json.loads(line) for line in lines]
        time.sleep(0.1)
    raise AssertionError(f"Only {len(lines)} of {count} programs started")


def until(work, wanted, seconds=20):
    """Repeats `work` until its result satisfies `wanted`."""
    end = time.time() + seconds
    while True:
        result = work()
        if wanted(result):
            return result
        assert time.time() < end, json.dumps(result, ensure_ascii=False)[:1500]
        time.sleep(0.2)


def called(port, method):
    return [params for name, params in port.calls if name == method]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def message(view):
    """The title and explanation of an empty list."""
    empty = items(view, "List.EmptyView")[0]
    return empty["title"], empty["description"]


def markdown(view):
    return view["root"]["props"]["markdown"]


def effect(reply):
    shown = reply["effects"][0]
    # The app shows one line, "title: message"; see common/src/reply.rs.
    title, _, message = shown["title"].partition(": ")
    return {**shown, "title": title, "message": message}


def labels(props):
    return [accessory["text"] for accessory in props["accessories"]]


def same_path(left, right):
    return os.path.normcase(os.path.realpath(left)) == os.path.normcase(os.path.realpath(right))


# ---------------------------------------------------------------- conventional-comments

def test_comment_is_pasted(data):
    with start("conventional-comments", data) as port:
        session, view = port.open("comment")
        choices = titles(view, "Form.Dropdown.Item")
        assert choices == ["Suggestion", "Question", "Praise", "Nitpick", "Issue", "Thought", "Chore"], choices
        paste = action(view, "Paste Comment")
        reply = port.act(session, paste, label="issue", subject="  ", content="x")
        assert effect(reply)["style"] == "failure" and not port.calls, reply
        port.act(session, paste, label="issue", subject="Утечка 🐛", content="строка 1\nстрока 2")
        port.act(session, paste, label="praise", subject="Nice", content="")
        assert called(port, "host.clipboard.pasteText") == [
            {"text": "**issue**: Утечка 🐛\nстрока 1\nстрока 2"}, {"text": "**praise**: Nice"}], port.calls
        port.act(session, action(view, "Open Reference Website"))
        assert called(port, "host.shell.open")[0]["target"] == "https://conventionalcomments.org/", port.calls


def test_commit_is_pasted_and_the_format_remembered(data):
    values = dict(ccType="refactor", ccScope="ядро", ccDescription="Split it", ccBody="Why", ccBreakingChange=False,
                  ccFormat="{emoji}{scope}: {description}")
    with start("conventional-comments", data) as port:
        session, view = port.open("commit")
        assert "ccBreakingChangeInfo" not in [f["id"] for f in items(view, "Form.TextField")]
        port.act(session, action(view, "Paste Commit Message"), **values)
        box = items(view, "Form.Checkbox")[0]
        view = port.act(session, box["actionId"], value=True)
        assert "ccBreakingChangeInfo" in [f["id"] for f in items(view, "Form.TextField")], view
        paste = action(view, "Paste Commit Message")
        values |= dict(ccBreakingChange=True, ccScope="", ccBody="", ccFormat="{type}{scope}: {description}")
        reply = port.act(session, paste, **values)
        assert effect(reply)["title"] == "Breaking change info is required", reply
        port.act(session, paste, **values, ccBreakingChangeInfo="Old API")
        assert [call["text"] for call in called(port, "host.clipboard.pasteText")] == [
            "♻️ (ядро): Split it\n\nWhy", "refactor: Split it\n\nBREAKING CHANGE: Old API"], port.calls
        _, view = port.open("commit")
        chosen = next(f for f in items(view, "Form.Dropdown") if f["id"] == "ccFormat")
        assert chosen["defaultValue"] == "{type}{scope}: {description}", chosen


def test_a_failed_paste_is_reported(data):
    with start("conventional-comments", data, {"host.clipboard.pasteText": RuntimeError("no window")}) as port:
        session, view = port.open("comment")
        port.act(session, action(view, "Paste Comment"), label="issue", subject="x", error="no window")


# ---------------------------------------------------------------- quick-open-project

def projects(data):
    code = data / "code; мой"
    for name in ("alpha", "beta", AWKWARD, "org-x/inner"):
        (code / name).mkdir(parents=True)
    (code / "alpha/.git").mkdir()
    (code / "alpha/.git/config").write_text(
        '[remote "origin"]\n\turl = git@github.com:me/alpha.git\n[remote "local"]\n\turl = /srv/alpha\n', encoding="utf-8")
    (code / "all.code-workspace").write_text("{}")
    return code


def test_projects_are_found_opened_and_remembered(data):
    code = projects(data)
    with start("quick-open-project", data) as port:
        wanted = {"paths": f"{code}, {code / 'org-*'}, {data / 'gone'}", "includeWorkspaces": True}
        session, view = port.open("index", preferences=wanted)
        assert titles(view) == ["all.code-workspace", "alpha", "beta", "inner", "org-x", AWKWARD], titles(view)
        assert "gone" in effect(view)["message"], view
        row = item(view, "alpha")
        assert view["actions"] and row["actionIds"][0] == action(view, "Open in Visual Studio Code", row)
        port.act(session, action(view, "Open on GitHub (origin)", row))
        assert called(port, "host.shell.open") == [{"target": "https://github.com/me/alpha"}], port.calls

        view = port.search(session, "прк один")
        assert titles(view) == [AWKWARD], titles(view)
        port.act(session, action(view, "Open in Visual Studio Code"))
        assert called(port, "host.shell.openWithApp") == [
            {"path": str(code / AWKWARD), "appPath": r"C:\Apps\Code.lnk"}], port.calls
        assert titles(port.search(session, "zzz")) == [] and titles(port.search(session, ""))[0] == AWKWARD
        _, view = port.open("index", preferences=wanted)
        assert titles(view)[:2] == [AWKWARD, "alpha"], titles(view)


@mac_only
def test_a_mac_terminal_opens_in_an_awkward_folder(data):
    code = projects(data)
    with start("quick-open-project", data) as port:
        session, view = port.open("index", preferences={"paths": str(code)})
        port.act(session, action(view, "Open in Terminal", item(view, AWKWARD)))
        port.act(session, action(view, "Open in Visual Studio Code and Terminal", item(view, "beta")))
        assert called(port, "host.shell.openWithApp") == [
            {"path": str(code / AWKWARD), "appPath": TERMINAL}, {"path": str(code / "beta"), "appPath": TERMINAL},
            {"path": str(code / "beta"), "appPath": r"C:\Apps\Code.lnk"}], port.calls


@windows_only
def test_a_terminal_opens_in_an_awkward_folder(data):
    code, log = projects(data), data / "log"
    fake(data / "bin/wt.exe", log)
    with start("quick-open-project", data) as port:
        session, view = port.open("index", preferences={"paths": str(code), "terminalApp": "Windows Terminal"})
        port.act(session, action(view, "Open in Windows Terminal", item(view, AWKWARD)))
        call = started(log)[0]
        folder = str(code / AWKWARD)
        # Windows Terminal turns "\;" back into ";".
        assert call["args"] == ["new-tab", "-d", folder.replace(";", "\\;")], call
        assert same_path(call["folder"], folder), call
        port.act(session, action(view, "Open in Visual Studio Code and Windows Terminal", item(view, "beta")))
        assert started(log, 2)[1]["args"][-1].endswith("beta") and len(called(port, "host.shell.openWithApp")) == 1


def test_open_with_reveal_and_copy(data):
    code = projects(data)
    with start("quick-open-project", data) as port:
        session, view = port.open("index", preferences={"paths": str(code)})
        beta = item(view, "beta")
        port.act(session, action(view, SHOW, beta))
        port.act(session, action(view, "Copy Path", beta))
        assert called(port, "host.shell.reveal") == [{"path": str(code / "beta")}], port.calls
        assert str(code / "beta") in json.dumps(called(port, "host.clipboard.write"), ensure_ascii=False).replace("\\\\", "\\")
        view = port.act(session, action(view, "Open With…", beta))
        assert len(titles(view)) == 3, titles(view)
        view = port.search(session, "блок")
        port.act(session, action(view, "Open"))
        assert called(port, "host.shell.openWithApp")[-1]["appPath"] == r"shell:AppsFolder\Notepad", port.calls
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert "beta" in titles(view)


def test_missing_paths_and_programs_recover(data):
    with start("quick-open-project", data, {"host.apps.list": []}) as port:
        session, view = port.open("index", preferences={"paths": ""})
        assert message(view)[0] == "Choose your project folders", view
        port.act(session, action(view, "Open Settings"))
        assert called(port, "host.settings.open") == [{"section": "extensions"}]
        session, view = port.open("index", preferences={"paths": str(data / "later")})
        assert message(view)[0] == "No projects found", view
        (data / "later/one").mkdir(parents=True)
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["one"], view
        port.act(session, action(view, "Open in Visual Studio Code"), error="Visual Studio Code was not found")
        port.effects["host.apps.list"] = WORKING["host.apps.list"]
        port.act(session, action(view, "Open in Visual Studio Code"))
        assert len(called(port, "host.shell.openWithApp")) == 1


# ---------------------------------------------------------------- fork-repositories

FORK_DATA = "com.DanPristupov.Fork" if MAC else "ForkData"
# Fork for macOS drops the first request when it was not running, so it is asked twice.
FORK_CALLS = 2 if MAC else 1


def fork_data(data, count=2):
    """Repositories in two folders, and the file in which Fork lists them."""
    _, local, _ = folders(data)
    paths = [data / "work" / AWKWARD, data / "home/dev/site"][:count]
    for path in paths:
        path.mkdir(parents=True, exist_ok=True)
    text = "".join(f"[[repository]]\nname = '{p.name.upper()}'\npath = '{p}'\nopened = 1\n" for p in [*paths, data / "gone"])
    (local / FORK_DATA).mkdir(exist_ok=True)
    (local / FORK_DATA / "repositories.toml").write_text(text, encoding="utf-8")
    return local, paths


def install_fork(local):
    program = local.parents[1] / "Applications/Fork.app" if MAC else local / "Fork/Fork.exe"
    program.parent.mkdir(exist_ok=True)
    program.write_bytes(b"")
    return str(program)


def test_fork_repositories_open_in_fork(data):
    local, paths = fork_data(data)
    with start("fork-repositories", data, {"host.apps.list": []}) as port:
        session, view = port.open("fork-repositories")
        assert ("brew install --cask fork" if MAC else "winget install Fork.Fork") in markdown(view), view
        port.act(session, action(view, "Download Fork"))
        assert called(port, "host.shell.open") == [{"target": "https://fork.dev/"}]
        program = install_fork(local)
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["SITE", AWKWARD.upper()], titles(view)
        assert titles(view, "List.Section")[0] == f"~{os.sep}dev (1 repository)", titles(view, "List.Section")
        port.act(session, action(view, "Open in Fork", item(view, AWKWARD.upper())))
        assert called(port, "host.shell.openWithApp") == [
            {"path": str(paths[0]), "appPath": program}] * FORK_CALLS, port.calls
        assert titles(port.search(session, "site")) == ["SITE"]


def test_a_damaged_fork_list_recovers(data):
    local, _ = fork_data(data)
    install_fork(local)
    file = local / FORK_DATA / "repositories.toml"
    good = file.read_text(encoding="utf-8")
    file.write_text("[[repository", encoding="utf-8")
    with start("fork-repositories", data) as port:
        session, view = port.open("fork-repositories")
        assert message(view)[0] == "Repositories are not available" and "repositories.toml" in message(view)[1], view
        file.write_text(good, encoding="utf-8")
        view = port.act(session, action(view, "Refresh"))
        assert len(titles(view)) == 2, view
        file.unlink()
        (file.with_suffix(".json")).write_text(json.dumps({"repositories": [{"name": "J", "path": str(data)}]}))
        assert titles(port.act(session, action(view, "Refresh"))) == ["J"]


def menu(port):
    return called(port, "host.tray.set")[-1]


def click(port, title):
    def all_items(rows):
        for row in rows:
            yield row
            yield from all_items(row.get("items", []))
    entry = next(row for row in all_items(menu(port)["items"]) if row["title"].startswith(title))
    return port.request("background.event", resourceId=menu(port)["resourceId"], actionId=entry["id"])


def test_the_fork_menu(data):
    local, paths = fork_data(data)
    program = install_fork(local)
    with start("fork-repositories", data) as port:
        port.open("menu-bar")
        top = menu(port)["items"]
        assert [row["kind"] for row in top[:2]] == ["submenu", "submenu"] and len(top[0]["items"]) == 1, top
        assert next(r for r in top if r["id"] == "all")["commandName"] == "fork-repositories"
        lease = called(port, "host.background.retain")[0]
        assert lease == {"key": "menu-bar", "durable": True, "data": {"application": "Fork"}}, lease
        click(port, AWKWARD.upper())
        assert called(port, "host.shell.openWithApp") == [
            {"path": str(paths[0]), "appPath": program}] * FORK_CALLS, port.calls
        shutil.rmtree(paths[0])
        click(port, AWKWARD.upper())
        assert "no longer" in called(port, "host.notifications.show")[0]["body"], port.calls
        click(port, "Refresh")
        assert [row["kind"] for row in menu(port)["items"][:1]] == ["section"], menu(port)
    with start("fork-repositories", data) as port:
        # Tezbar was restarted.
        port.request("background.activate", key=lease["key"], data={"application": "Visual Studio Code"})
        click(port, "SITE")
        assert called(port, "host.shell.openWithApp")[0]["appPath"] == r"C:\Apps\Code.lnk", port.calls
        click(port, "Remove This Menu")
        assert [name for name, _ in port.calls[-2:]] == ["host.background.release", "host.tray.remove"], port.calls
        port.request("background.activate", key="other", data={}, error="Unknown background task")


def test_the_fork_menu_without_fork(data):
    with start("fork-repositories", data, {"host.apps.list": []}) as port:
        port.open("menu-bar")
        assert menu(port)["items"][0]["title"] == "Fork was not found", menu(port)
        click(port, "Download Fork")
        assert called(port, "host.shell.open") == [{"target": "https://fork.dev/"}]
        port.effects["host.background.retain"] = {"retained": False}
        port.open("menu-bar", error="could not keep the menu")
        assert port.calls[-1][0] == "host.tray.remove", port.calls


# ---------------------------------------------------------------- windows-terminal

SETTINGS = r"""// Настройки
{
    "defaultProfile": "{B}", /* the usual one */
    "newTabMenu": [ { "type": "profile", "profile": "{b}" }, { "type": "remainingProfiles" }, ],
    "profiles": { "defaults": {}, "list": [
        { "guid": "{a}", "name": "PowerShell; 7", "commandline": "pwsh.exe // no comment", },
        { "guid": "{b}", "name": "Разработка" },
        { "guid": "{c}", "name": "Hidden", "hidden": true },
        { "name": "без; guid" }, // written by hand
        { "guid": "{d}", "name": "Ubuntu", "source": "Microsoft.WSL" },
    ] },
}
"""


def install_terminal(data, settings=SETTINGS):
    _, local, _ = folders(data)
    package = "Microsoft.WindowsTerminal_8wekyb3d8bbwe"
    file = local / "Packages" / package / "LocalState/settings.json"
    file.parent.mkdir(parents=True)
    file.write_text(settings, encoding="utf-8")
    log = data / "log"
    fake(local / "Microsoft/WindowsApps" / package / "wt.exe", log)
    return file, log


@windows_only
def test_profiles_open_in_windows_terminal(data):
    file, log = install_terminal(data)
    with start("windows-terminal", data) as port:
        session, view = port.open("open-profile")
        assert titles(view) == ["PowerShell; 7", "Разработка", "без; guid", "Ubuntu"], titles(view)
        assert titles(view, "List.Section") == ["Profiles", "Windows Subsystem for Linux"]
        assert labels(item(view, "Разработка")) == ["Default"]
        port.act(session, action(view, "Open in New Tab", item(view, "Разработка")))
        assert started(log)[0]["args"] == ["-w", "0", "new-tab", "-p", "{b}"], started(log)
        assert same_path(started(log)[0]["folder"], data / "home"), started(log)
        port.act(session, action(view, "Open in New Window", item(view, "без; guid")))
        assert started(log, 2)[1]["args"] == ["-w", "-1", "new-tab", "-p", "без\\; guid"], started(log, 2)
        # Starting as administrator asks Windows for permission, so it is only looked up here.
        action(view, "Open as Administrator", item(view, "Разработка"))
        port.act(session, action(view, "Open settings.json", item(view, "Разработка")))
        assert called(port, "host.shell.open") == [{"target": str(file)}], port.calls
        assert titles(port.search(session, "разр")) == ["Разработка"]
        session, view = port.open("open-profile", preferences={"openProfilesInQuakeWindow": True, "useNewTabMenu": True})
        assert titles(view) == ["Разработка", "PowerShell; 7", "без; guid", "Ubuntu"], titles(view)
        port.act(session, action(view, "Open in Quake Window", item(view, "Ubuntu")))
        assert started(log, 3)[2]["args"] == ["-w", "_quake", "new-tab", "-p", "{d}"], started(log, 3)


@windows_only
def test_terminal_problems_recover(data):
    with start("windows-terminal", data) as port:
        session, view = port.open("open-profile")
        assert "Windows Terminal was not found" in message(view)[1], view
        port.act(session, action(view, "Open Settings"))
        file, _ = install_terminal(data, "{ broken")
        view = port.act(session, action(view, "Refresh"))
        assert "is not valid" in message(view)[1], view
        file.write_text(SETTINGS, encoding="utf-8")
        assert len(titles(port.act(session, action(view, "Refresh")))) == 4
        port.open("open-with-terminal", preferences={"windowsTerminalPath": str(data)}, error="There is no wt.exe in")


@windows_only
def test_the_selected_folder_opens_in_terminal(data):
    folder, log = data / AWKWARD, data / "log"
    folder.mkdir()
    (folder / "a.txt").write_text("")
    fake(data / "portable/wt.exe", log)
    chosen = {"windowsTerminalPath": str(data / "portable")}
    selection = [str(folder / "a.txt"), str(folder)]
    with start("windows-terminal", data, {"host.selection.read": lambda _: selection}) as port:
        _, reply = port.open("open-with-terminal", preferences=chosen)
        assert reply["mode"] == "no-view", reply
        call = started(log)[0]
        assert call["args"] == ["new-tab", "-d", str(folder).replace(";", "\\;")] and same_path(call["folder"], folder), call
        port.open("open-with-terminal", preferences={**chosen, "openProfilesInQuakeWindow": True})
        assert started(log, 2)[1]["args"][:3] == ["-w", "_quake", "new-tab"], started(log, 2)
        selection.clear()
        port.open("open-with-terminal", preferences=chosen, error="Select a file or folder")
        assert len(started(log, 2)) == 2


# ---------------------------------------------------------------- repository-manager

def git(folder, *args):
    env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0")
    for who in ("AUTHOR", "COMMITTER"):
        env |= {f"GIT_{who}_NAME": "Аня Тест", f"GIT_{who}_EMAIL": "anya@example.com"}
    done = subprocess.run([GIT, *args], cwd=folder, env=env, capture_output=True, text=True, encoding="utf-8",
                          creationflags=0 if MAC else subprocess.CREATE_NO_WINDOW)
    assert done.returncode == 0, (args, done.stderr)
    return done.stdout.strip()


def commit(folder, name, text, subject):
    (folder / name).write_text(text, encoding="utf-8")
    git(folder, "add", "-A")
    git(folder, "commit", "-q", "-m", subject)


def repositories(data):
    """dev/Клиент; А/site follows a remote and is one commit behind; dev/tool has no upstream."""
    home, _, _ = folders(data)
    site, tool, origin = home / "dev/Клиент; А/site", home / "dev/tool", data / "origin"
    for folder in (origin, tool, site.parent):
        folder.mkdir(parents=True)
    for folder in (origin, tool):
        git(folder, "init", "-q", "-b", "main")
    commit(origin, "a.txt", "один\n", "Первый коммит")
    git(site.parent, "clone", "-q", str(origin), "site")
    commit(tool, "x.txt", "x\n", "Start `tool`")
    commit(origin, "b.txt", "two\n", "Second <b>commit</b>")
    git(site, "fetch", "-q")
    return site, tool, origin


def go(port, session, view, title, name):
    return port.act(session, action(view, title, item(view, name)))


def test_repositories_are_listed_with_their_state(data):
    site, tool, _ = repositories(data)
    (tool / "новый.txt").write_text("")
    with start("repository-manager", data) as port:
        session, view = port.open("list")
        assert titles(view) == ["tool", "site"], titles(view)
        view = until(lambda: port.refresh(session), lambda v: "1 changed" in labels(item(v, "tool")) and "1 behind" in labels(item(v, "site")))
        assert "no upstream" in labels(item(view, "tool")) and "no upstream" not in labels(item(view, "site"))
        assert any(e.get("event") == "session.invalidated" or "invalidated" in json.dumps(e) for e in port.events), port.events[:3]
        choose = items(view, "List.Dropdown")[0]["actionId"]
        view = port.act(session, choose, value="behind")
        assert titles(view) == ["site"], titles(view)
        view = port.act(session, action(view, "Show All Repositories"))
        assert titles(port.search(session, "клиент")) == ["site"]
        view = port.search(session, "")
        go(port, session, view, "Open in Visual Studio Code", "site")
        assert called(port, "host.shell.openWithApp") == [{"path": str(site), "appPath": r"C:\Apps\Code.lnk"}], port.calls
        view = port.refresh(session)
        assert titles(view, "List.Section")[0] == "Recently Opened (1)" and titles(view)[0] == "site", view


def test_favorites_and_tags(data):
    repositories(data)
    with start("repository-manager", data) as port:
        session, view = port.open("list", preferences={"showGitInfoInList": False})
        view = go(port, session, view, "Add to Favorites", "site")
        assert titles(view, "List.Section")[0] == "Favorites (1)", titles(view, "List.Section")
        form = go(port, session, view, "Manage Tags", "tool")
        view = port.act(session, action(form, "Save Tags"), tags=[], newTags="Клиент, oss,, oss")
        assert labels(item(view, "tool"))[:2] == ["oss", "Клиент"], labels(item(view, "tool"))
        view = port.act(session, items(view, "List.Dropdown")[0]["actionId"], value="tag:Клиент")
        assert titles(view) == ["tool"]
    with start("repository-manager", data) as port:
        # The filter and everything else survives a restart.
        session, view = port.open("list", preferences={"showGitInfoInList": False})
        assert titles(view) == ["tool"], titles(view)
        form = go(port, session, view, "Manage Tags", "tool")
        view = port.act(session, action(form, "Save Tags"), tags=[], newTags="")
        assert sorted(titles(view)) == ["site", "tool"], "a filter for a tag that is gone shows everything"


def test_commits_status_and_statistics(data):
    site, tool, _ = repositories(data)
    git(tool, "branch", "old")
    commit(tool, "y.txt", "```\ny\n", "Третий; коммит")
    with start("repository-manager", data) as port:
        session, listing = port.open("list")
        view = go(port, session, listing, "Git Commits", "tool")
        assert titles(view) == ["Третий; коммит", "Start `tool`"], titles(view)
        assert port.search(session, "третий")["root"] and titles(port.search(session, "start")) == ["Start `tool`"]
        view = port.search(session, "")
        page = port.act(session, action(view, "Show Commit", item(view, "Третий; коммит")))
        head = git(tool, "rev-parse", "HEAD")
        assert head in markdown(page) and "+```" in markdown(page) and "Аня Тест" in markdown(page), markdown(page)
        port.act(session, action(page, "Copy Commit Hash"))
        assert head in json.dumps(called(port, "host.clipboard.write")), port.calls
        view = port.act(session, page["root"]["props"]["backActionId"])
        view = port.act(session, items(view, "List.Dropdown")[0]["actionId"], value="refs/heads/old")
        assert titles(view) == ["Start `tool`"], titles(view)
        listing = port.act(session, view["root"]["props"]["backActionId"])
        page = go(port, session, listing, "Repo Statistics", "tool")
        assert "| Commits | 2 |" in markdown(page) and "| Local branches | 2 |" in markdown(page), markdown(page)
        assert "| Аня Тест | 2 |" in markdown(page) and "tokei" in markdown(page), markdown(page)
        listing = port.act(session, page["root"]["props"]["backActionId"])
        (site / "c.txt").write_text("")
        page = go(port, session, listing, "Git Status", "site")
        assert "**Behind:** 1" in markdown(page) and "?? c.txt" in markdown(page), markdown(page)


def test_pull_asks_first_and_runs_once(data):
    site, _, origin = repositories(data)
    before = git(site, "rev-parse", "HEAD")
    with start("repository-manager", data, NO) as port:
        session, view = port.open("list")
        page = go(port, session, view, "Git Pull…", "site")
        assert "**Upstream:** origin/main" in markdown(page), markdown(page)
        port.act(session, action(page, "Pull Latest Changes"))
        assert git(site, "rev-parse", "HEAD") == before, "refused"
        port.effects |= YES
        page = port.act(session, action(page, "Pull Latest Changes"))
        assert git(site, "rev-parse", "HEAD") == git(origin, "rev-parse", "HEAD") and "Pull finished" in markdown(page), page
        assert len(git(site, "reflog").splitlines()) == 2, "exactly one pull"
        # A pull that cannot work shows Git's reason, and works after the cause is gone.
        commit(origin, "c.txt", "3\n", "Third")
        shutil.move(origin, data / "away")
        page = port.act(session, action(page, "Pull Latest Changes"))
        assert "Pull failed" in markdown(page) and effect(page)["style"] == "failure", page
        shutil.move(data / "away", origin)
        page = port.act(session, action(page, "Pull Latest Changes"))
        assert "Pull finished" in markdown(page) and git(site, "rev-parse", "HEAD") == git(origin, "rev-parse", "HEAD")
        view = port.act(session, page["root"]["props"]["backActionId"])
        page = go(port, session, view, "Git Pull…", "tool")
        assert "no upstream" in markdown(page) and "Pull Latest Changes" not in [a["title"] for a in page["actions"]], page


def test_scripts_run_with_live_output(data):
    _, tool, _ = repositories(data)
    (tool / "package.json").write_text(json.dumps({"scripts": {"build": "x", "serve": "y"}}))
    log = data / "log"
    fake(data / "bin/npm.exe", log, console=True, extra=(
        "import time\nsys.stdout.reconfigure(encoding='utf-8')\nprint('\\x1b[32mготово\\x1b[0m', flush=True)\n"
        "if 'serve' in sys.argv:\n    time.sleep(60)\nsys.exit(3)\n"))
    with start("repository-manager", data) as port:
        session, view = port.open("list")
        view = go(port, session, view, "Project Scripts", "tool")
        assert titles(view) == ["build", "serve"], titles(view)
        port.act(session, action(view, "Run Script", item(view, "build")))
        page = until(lambda: port.refresh(session), lambda v: "Ended with code 3" in markdown(v))
        assert "готово" in markdown(page) and "\x1b" not in markdown(page) and page["refreshMs"] is None, page
        assert started(log)[0]["args"] == ["run", "build"] and same_path(started(log)[0]["folder"], tool), started(log)
        view = port.act(session, page["root"]["props"]["backActionId"])
        page = port.act(session, action(view, "Run Script", item(view, "serve")))
        assert page["refreshMs"] == 700 and "Running" in markdown(page), page
        until(lambda: port.refresh(session), lambda v: "готово" in markdown(v))
        port.act(session, action(page := port.refresh(session), "Stop"))
        page = until(lambda: port.refresh(session), lambda v: "Stopped" in markdown(v), 10)
        assert page["refreshMs"] is None


def test_project_settings(data):
    _, tool, _ = repositories(data)
    (tool / ".gitignore").write_text("target")
    file = tool / ".raycast/repository-manager.json"
    log = data / "log"
    fake(data / "bin/wt.exe", log)
    with start("repository-manager", data, NO) as port:
        session, view = port.open("list")
        page = go(port, session, view, "Project Settings", "tool")
        form = port.act(session, action(page, "Create Settings"))
        save = action(form, "Save Settings")
        values = dict(name="Инструмент", description="Does it", urls="docs=docs.{project}.com\nlocal={env}.test",
                      dynamicUrlElements="env=стенд", openInEditor=True, openInTerminal=True, developmentUrls="{urls.local}\nlocalhost:3000")
        reply = port.act(session, save, **{**values, "urls": "no pair"})
        assert "line 1" in effect(reply)["message"] and not file.exists(), reply
        page = port.act(session, save, **values)
        assert json.loads(file.read_text(encoding="utf-8"))["name"] == "Инструмент", page
        assert ".raycast" in (tool / ".gitignore").read_text() and "The file is valid" in markdown(page)
        view = port.act(session, page["root"]["props"]["backActionId"])
        assert item(view, "Инструмент")["subtitle"] == "Does it", view
        go(port, session, view, "Start Development", "Инструмент")
        if MAC:
            terminal = {"path": str(tool), "appPath": TERMINAL}
            port.calls.remove(("host.shell.openWithApp", terminal))
        else:
            assert started(log)[0]["args"][:2] == ["new-tab", "-d"], started(log)
        opened = [(call["path"], call["appPath"]) for call in called(port, "host.shell.openWithApp")]
        assert opened == [("http://xn--d1abyof.test/", r"C:\Apps\Edge.lnk"), ("http://localhost:3000/", r"C:\Apps\Edge.lnk"),
                          (str(tool), r"C:\Apps\Code.lnk")], opened
        view = port.refresh(session)
        page = go(port, session, view, "Project Settings", "Инструмент")
        port.act(session, action(page, "Delete Settings File…"))
        assert file.exists(), "refused"
        port.effects |= YES
        page = port.act(session, action(page, "Delete Settings File…"))
        assert not file.exists() and "no settings file" in markdown(page), page
        # A damaged file is explained and never overwritten.
        file.write_text("{ oops")
        page = port.act(session, action(page, "Refresh"))
        assert "cannot be used" in markdown(page) and "Edit Settings" not in [a["title"] for a in page["actions"]], page


def test_the_ai_brief_is_sent_only_after_consent(data):
    _, tool, _ = repositories(data)
    (tool / "x.txt").write_text("изменено\n", encoding="utf-8")
    (tool / "secret.env").write_text("TOKEN=hunter2")
    with start("repository-manager", data, {**NO, "host.ai.ask": "# Обзор\n\nВсё хорошо"}) as port:
        session, view = port.open("list")
        go(port, session, view, "Write AI Brief…", "tool")
        assert not called(port, "host.ai.ask"), "refused"
        port.effects |= YES
        page = go(port, session, view, "Write AI Brief…", "tool")
        assert "Всё хорошо" in markdown(page), page
        sent = called(port, "host.ai.ask")
        assert len(sent) == 1 and "+изменено" in sent[0]["prompt"] and "secret.env" in sent[0]["prompt"], sent
        assert "hunter2" not in json.dumps(port.calls), "the content of new files stays here"


def test_other_screens_and_the_primary_action(data):
    site, tool, _ = repositories(data)
    git(tool, "remote", "add", "origin", "https://user:pw@gitlab.com/group/tool.git")
    with start("repository-manager", data) as port:
        session, view = port.open("list", preferences={"primaryAction": "open-git-remotes"})
        assert item(view, "tool")["actionIds"][0] == action(view, "Open on GitLab", item(view, "tool"))
        go(port, session, view, "Open on GitLab", "tool")
        assert called(port, "host.shell.openWithApp") == [{"path": "https://gitlab.com/group/tool", "appPath": r"C:\Apps\Edge.lnk"}], port.calls
        view = port.refresh(session)
        page = go(port, session, view, "Open Remote Page…", "tool")
        assert "Merge Requests" in titles(page), titles(page)
        # Without the chosen browser the usual one is used.
        port.effects["host.apps.list"] = []
        port.act(session, action(page, "Open in Browser", item(page, "Pipelines")))
        assert called(port, "host.shell.open") == [{"target": "https://gitlab.com/group/tool/-/pipelines"}], port.calls
        view = port.act(session, page["root"]["props"]["backActionId"])
        page = go(port, session, view, "Details", "tool")
        assert "gitlab" in markdown(page) and "pw" not in json.dumps(page), markdown(page)
        view = port.act(session, page["root"]["props"]["backActionId"])
        go(port, session, view, SHOW, "site")
        port.act(session, action(view, "Reveal Projects Folder"))
        assert called(port, "host.shell.reveal") == [{"path": str(site)}, {"path": str(data / "home/dev")}], port.calls


def test_closing_the_list_does_not_wait_for_git(data):
    repositories(data)
    for number in range(12):
        shutil.copytree(data / "home/dev/tool", data / f"home/dev/copy{number}")
    with start("repository-manager", data) as port:
        for _ in range(5):
            session, view = port.open("list")
            assert len(titles(view)) == 14, titles(view)
            began = time.time()
            port.dispose(session)
            assert time.time() - began < 3, "Git was still checking repositories"


def test_the_stored_list_and_missing_folders(data):
    home, _, _ = folders(data)
    # Git must not be busy in a folder that is deleted here.
    quiet = {"showGitInfoInList": False}
    with start("repository-manager", data) as port:
        session, view = port.open("list", preferences=quiet)
        assert message(view)[0] == "Projects folder not found", view
        _, tool, _ = repositories(data)
        view = port.act(session, action(view, "Refresh Repositories"))
        assert titles(view) == ["tool", "site"]
        (home / "dev/late/.git").mkdir(parents=True)
        # Windows does not delete the read-only files of Git.
        shutil.rmtree(home / "dev/Клиент; А", **({} if MAC else {"onexc": lambda f, p, _: (os.chmod(p, 0o700), f(p))}))
        session, view = port.open("list", preferences=quiet)
        assert titles(view) == ["tool"], "the stored list, without what is gone"
        view = port.act(session, action(view, "Clear Cache"))
        assert titles(view) == ["late", "tool"], titles(view)
        (home / "dev/newer/.git").mkdir(parents=True)
        _, view = port.open("list", preferences={**quiet, "enableProjectsCaching": False})
        assert titles(view) == ["late", "newer", "tool"], titles(view)


@windows_only  # macOS always has /usr/bin/git, which offers to install the tools
def test_repositories_without_git(data):
    repositories(data)
    with start("repository-manager", data, git=False) as port:
        session, view = port.open("list")
        assert effect(view)["title"] == "Git was not found" and len(titles(view)) == 2, view
        page = go(port, session, view, "Git Status", "tool")
        assert "Install Git" in markdown(page), page
        view = port.act(session, page["root"]["props"]["backActionId"])
        go(port, session, view, "Open in Visual Studio Code", "tool")
        assert len(called(port, "host.shell.openWithApp")) == 1


if __name__ == "__main__":
    run(globals())
