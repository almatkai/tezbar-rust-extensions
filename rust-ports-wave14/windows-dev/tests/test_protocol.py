"""Protocol tests for the windows-dev lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder and a short PATH. adb, Scoop,
WSL, PowerShell and the terminals are small fake programs that keep their state in a JSON file and
record how they were started. The test build finds programs only on that PATH, and keeps
"registry" values in a file. Git is the real one, working on repositories made here.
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
from harness import Port, action, items, mac_only, nodes, run, titles  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
GIT = shutil.which("git")
# The folder with Git alone. The one that `which` finds may hold the real adb or Scoop as well.
GIT_ALONE = Path(subprocess.run([GIT, "--exec-path"], capture_output=True, text=True, check=True).stdout.strip())
REAL = ("adb", "scoop", "scoop-search", "wsl", "powershell", "pwsh", "wt", "cmd", "rundll32", "reg", "net")
YES, NO = {"host.dialog.confirm": {"response": 1}}, {"host.dialog.confirm": {"response": 0}}
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.openWithApp", "host.shell.reveal", "host.clipboard.write",
    "host.clipboard.pasteText", "host.clipboard.writeFiles", "host.settings.open")}
WORKING["host.background.retain"] = lambda p: {"retained": True, "key": p["key"]}
WORKING["host.background.release"] = lambda p: {"retained": False, "key": p["key"]}


def folders(data):
    found = data / "home", data / "bin"
    for folder in found:
        folder.mkdir(parents=True, exist_ok=True)
    return found


@contextmanager
def start(slug, data, effects=None, git=False):
    home, programs = folders(data)
    port = Port(BINS, LANE, slug, data / "store", {**WORKING, **(effects or {})})
    assert not any(shutil.which(name, path=str(GIT_ALONE)) for name in REAL), "A test could start a real program"
    path = [str(programs)] + ([str(GIT_ALONE)] if git else [])
    port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
    port.env |= {"PATH": os.pathsep.join(path), "HOME": str(home), "USERPROFILE": str(home)}
    with port:
        yield port


def fake(path, code, state=None):
    """A real program that records its start in `<name>.log` and then runs `code`.

    `code` sees `args`, `state` (kept in `<name>.json`), `save()` and `say(text)`."""
    log, store = path.with_suffix(".log"), path.with_suffix(".json")
    path.parent.mkdir(parents=True, exist_ok=True)
    store.write_text(json.dumps(state or {}), encoding="utf-8")
    code = f"""import json, os, sys, time
args = sys.argv[1:]
given = sys.stdin.read() if sys.stdin and not sys.stdin.isatty() else ""
with open({str(log)!r}, "a", encoding="utf-8") as log:
    log.write(json.dumps(dict(args=args, folder=os.getcwd(), given=given, filter=os.environ.get("TEZBAR_DOMAIN_FILTER"))) + "\\n")
with open({str(store)!r}, encoding="utf-8") as file:
    state = json.load(file)
def save():
    with open({str(store)!r}, "w", encoding="utf-8") as file:
        json.dump(state, file)
def say(text, encoding="utf-8"):
    if sys.stdout:
        sys.stdout.buffer.write(text if isinstance(text, bytes) else text.encode(encoding))
        sys.stdout.buffer.flush()
{code}"""
    if not WINDOWS:
        path.write_text(f"#!{sys.executable}\n{code}", encoding="utf-8")
        path.chmod(0o755)
        return path
    from pip._vendor import distlib
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as bundle:
        bundle.writestr("__main__.py", code)
    # The windowless kind: no console flashes up, and pipes still work.
    stub = Path(distlib.__file__).with_name("w64.exe").read_bytes()
    python = Path(sys.executable).with_name("pythonw.exe")
    path = path.with_name(path.name + ".exe")
    path.write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())
    return path


def runs(path):
    log = path.with_suffix(".log")
    return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []


def edit(path, **changes):
    """Changes what a fake program will answer."""
    store = path.with_suffix(".json")
    store.write_text(json.dumps({**json.loads(store.read_text(encoding="utf-8")), **changes}), encoding="utf-8")


def until(work, wanted, seconds=30):
    end = time.time() + seconds
    while True:
        result = work()
        if wanted(result):
            return result
        assert time.time() < end, json.dumps(result, ensure_ascii=False)[:1500]
        time.sleep(0.15)


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def message(view):
    empty = items(view, "List.EmptyView")[0]
    return empty["title"], empty["description"]


def markdown(view):
    return view["root"]["props"]["markdown"]


def notice(reply):
    return reply["effects"][0]["title"] if reply.get("effects") else None


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def texts(props):
    return [a.get("text") or a.get("tag") or a.get("date") for a in props["accessories"]]


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]


def loading(view):
    return view["root"]["props"].get("isLoading")


def link(target, place):
    """A link to a folder that needs no special rights."""
    if WINDOWS:
        import _winapi
        _winapi.CreateJunction(str(target), str(place))
    else:
        place.symlink_to(target, target_is_directory=True)


# ---------------------------------------------------------------- chmod-lookup

def test_chmod_converts_both_ways(data):
    with start("chmod-lookup", data) as port:
        session, view = port.open("chmod")
        assert item(view, "644")["subtitle"] == "→ rw-r--r--", view
        view = port.act(session, action(view, "Use Example", item(view, "2775")))
        assert titles(view) == ["2775 → rwxrwsr-x"], view
        view = port.search(session, "drwxr-x--T")
        assert titles(view) == ["drwxr-x--T → 1750"], view
        facts = {p["title"]: p["text"] for p in items(view, "List.Item.Detail.Metadata.Label")}
        assert facts["Full file mode"] == "041750" and facts["Command"] == "chmod 1750", facts
        port.act(session, action(view, "Copy Command"))
        assert copied(port) == "chmod 1750"
        for wrong in ("899", "привет 🔑", "7" * 3000):
            assert items(port.search(session, wrong))[0]["subtitle"] == "Not a permission mode"
        assert len(titles(port.search(session, "  "))) == 7
        _, view = port.open("chmod", arguments={"input": "chmod 640"})
        assert titles(view) == ["640 → rw-r-----"] and view["root"]["props"]["searchText"] == "chmod 640", view


# ---------------------------------------------------------------- port-from-project-name

def test_ports_are_stable_and_editable(data):
    with start("port-from-project-name", data, YES) as port:
        session, view = port.open("generate-port", arguments={"projectName": "my-app"})
        assert markdown(view).startswith("# 6865\n"), view
        port.act(session, action(view, "Copy Project:Port"))
        assert copied(port) == "my-app:6865"
        port.open("generate-port", arguments={"projectName": "Проект 🚀"})
        port.open("generate-port", arguments={"projectName": "  "}, error="project name")

        session, view = port.open("view-port-history")
        assert titles(view) == ["Проект 🚀", "my-app"] and texts(item(view, "my-app"))[0] == "6865", view
        form = port.act(session, action(view, "Edit Port", item(view, "Проект 🚀")))
        save = action(form, "Save Port")
        port.act(session, save, port="999", error="1000 to 9999")
        port.act(session, save, port="6865", error="already belongs to my-app")
        view = port.act(session, save, port="7837")
        assert notice(view) == "Port 7837 saved" and "Your choice" in texts(item(view, "Проект 🚀")), view
        _, view = port.open("generate-port", arguments={"projectName": "Проект 🚀"})
        assert markdown(view).startswith("# 7837\n"), view
        # "new" would get 7837 too.
        _, view = port.open("generate-port", arguments={"projectName": "new"})
        assert markdown(view).startswith("# 7838\n"), view

        session, view = port.open("view-port-history")
        assert titles(port.search(session, "7838")) == ["new"]
        view = port.search(session, "")
        port.effects.update(NO)
        port.act(session, action(view, "Delete Entry", item(view, "new")))
        port.effects.update(YES)
        view = port.act(session, action(view, "Delete Entry", item(view, "my-app")))
        assert sorted(titles(view)) == ["new", "Проект 🚀"], view
        view = port.act(session, action(view, "Clear All History"))
        assert message(view)[0] == "No ports yet", view


# ---------------------------------------------------------------- git-co-authors

def git(folder, *args, name="Dana Scully", mail="dana@example.com"):
    env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
    who = ["-c", f"user.name={name}", "-c", f"user.email={mail}", "-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"]
    done = subprocess.run([GIT, *who, "-C", str(folder), *args], env=env, capture_output=True, text=True, encoding="utf-8")
    assert done.returncode == 0, done.stderr
    return done.stdout.strip()


def repository(folder, text="one", **who):
    folder.mkdir(parents=True, exist_ok=True)
    git(folder, "init", "-q")
    commit(folder, text, **who)
    return folder


def commit(folder, text, trailer="", **who):
    (folder / "file.txt").write_text(text, encoding="utf-8")
    git(folder, "add", ".", **who)
    git(folder, "commit", "-q", "-m", f"{text}\n\n{trailer}", **who)


def test_co_authors_are_kept_and_copied(data):
    with start("git-co-authors", data, NO) as port:
        session, view = port.open("add-or-edit-author")
        save = action(view, "Save Author")
        port.act(session, save, name="Fox", email="no address", error="email address")
        port.act(session, save, name="Fox\nCo-authored-by: x", email="fox@x.org", error="line breaks")
        view = port.act(session, save, name="Фокс 🛸", email="fox@x.org")
        field = items(view, "Form.TextField")[0]
        assert notice(view) == "Фокс 🛸 saved" and (field["value"], field["replacementBase"]) == ("", "Фокс 🛸"), view
        port.act(session, action(view, "Save Author"), name="Dana", email="dana@x.org")

        session, view = port.open("choose-coauthor")
        assert titles(view) == ["Dana", "Фокс 🛸"], view
        assert titles(port.search(session, "FOX@")) == ["Фокс 🛸"]
        view = port.search(session, "")
        view = port.act(session, action(view, "Select", item(view, "Фокс 🛸")))
        view = port.act(session, action(view, "Select", item(view, "Dana")))
        port.act(session, action(view, "Copy Co-Author Lines"))
        lines = "Co-authored-by: Фокс 🛸 <fox@x.org>\nCo-authored-by: Dana <dana@x.org>"
        assert copied(port) == lines, port.calls
        view = port.act(session, action(view, "Unselect", item(view, "Dana")))
        port.act(session, action(view, "Paste Co-Author Lines"))
        assert called(port, "host.clipboard.pasteText") == [{"text": "Co-authored-by: Фокс 🛸 <fox@x.org>"}]

        # The one used most comes first from now on.
        session, view = port.open("choose-coauthor")
        assert titles(view) == ["Фокс 🛸", "Dana"], view
        form = port.act(session, action(view, "Edit Author", item(view, "Dana")))
        view = port.act(session, action(form, "Save Author"), name="Dana Scully", email="scully@x.org")
        assert item(view, "Dana Scully")["subtitle"] == "scully@x.org" and len(titles(view)) == 2, view
        port.act(session, action(view, "Remove Author", item(view, "Dana Scully")))
        port.open("clear-authors")
        assert len(titles(port.open("choose-coauthor")[1])) == 2
        port.effects.update(YES)
        view = port.act(session, action(view, "Remove Author", item(view, "Dana Scully")))
        assert titles(view) == ["Фокс 🛸"], view
        assert port.open("clear-authors")[1]["message"] == "1 co-author removed"
        assert "no co-authors" in port.open("clear-authors")[1]["message"]
        assert message(port.open("choose-coauthor")[1])[0] == "No co-authors yet"


def test_co_authors_are_found_in_repositories(data):
    code = data / "home/code"
    one = repository(code / "a")
    commit(one, "two", "Co-authored-by: Мульдер <fox@x.org>")
    repository(code / "deep/b", name="Skinner", mail="skinner@x.org")
    repository(code / "node_modules/p", name="Hidden", mail="hidden@x.org")
    (code / "empty/.git").mkdir(parents=True)
    with start("git-co-authors", data, git=True) as port:
        session, view = port.open("load-co-authors")
        form = action(view, "Load Authors")
        port.act(session, form, folder="~/nothing", error="does not exist")
        port.act(session, form, folder="code", error="full path")
        port.act(session, form, folder="~/code")
        view = until(lambda: port.refresh(session), lambda v: v["mode"] == "view" and items(v))
        assert titles(view) == ["Dana Scully", "Skinner", "Мульдер"], view
        assert sections(view) == ["3 of 3 selected · 3 repositories · 1 could not be read"], view
        view = port.act(session, action(view, "Unselect", item(view, "Skinner")))
        view = port.act(session, action(view, "Save Selected Authors"))
        assert notice(view) == "2 co-authors saved", view
        assert titles(port.open("choose-coauthor")[1]) == ["Dana Scully", "Мульдер"]

        # A folder without repositories, then another try.
        (data / "home/plain").mkdir()
        port.act(session, action(view, "Load Authors"), folder="~/plain")
        view = until(lambda: port.refresh(session), lambda v: items(v, "List.EmptyView"))
        assert message(view)[0] == "No Git repositories found"
        assert items(port.act(session, action(view, "Choose Another Folder")), "Form.TextField")[0]["defaultValue"] == "~/plain"


# ---------------------------------------------------------------- git-batch-tools

def group(data):
    """Clones in every state a pull can meet, and the shared remote behind them."""
    code, source = data / "home/dev", repository(data / "source")
    remote = data / "remote.git"
    git(data, "clone", "-q", "--bare", str(source), str(remote))
    for name in ("behind", "current", "dirty", "diverged", "проект"):
        git(data, "clone", "-q", str(remote), str(code / name))
    git(source, "remote", "add", "origin", str(remote))
    commit(source, "two")
    git(source, "push", "-q", "origin", "HEAD:main")
    git(code / "current", "pull", "-q")
    git(code / "проект", "checkout", "-q", "-b", "тема")
    (code / "dirty/new.txt").write_text("x")
    commit(code / "diverged", "mine")
    (code / "not a repository").mkdir()
    return code


def pulled(port, session):
    return until(lambda: port.refresh(session), lambda v: v["mode"] == "view" and not loading(v))


def test_every_repository_is_pulled(data):
    code = group(data)
    before = git(code / "dirty", "rev-parse", "HEAD")
    with start("git-batch-tools", data, git=True) as port:
        settings = {"projectPaths": "~/dev, ~/missing", "maxParallelProcesses": "2"}
        session, view = port.open("batch-pull", preferences=settings)
        assert [texts(p) for p in items(view)] == [["5 repositories"], ["Folder not found"]], view
        port.act(session, action(view, "Show in File Manager", item(view, "dev")))
        assert Path(called(port, "host.shell.reveal")[0]["path"]) == code
        view = port.act(session, action(view, "Pull All", item(view, "dev")))
        port.act(session, action(view, "Pull All Again"), error="Wait until")
        view = pulled(port, session)
        assert sections(view) == ["Failed · 2", "Uncommitted Changes · 1", "Updated · 1", "Up to Date · 1"], view
        assert item(view, "проект")["subtitle"].startswith("fatal: ") or "tracking" in item(view, "проект")["subtitle"], view
        assert git(code / "behind", "log", "-1", "--format=%s") == "two"
        assert git(code / "dirty", "rev-parse", "HEAD") == before
        assert git(code / "diverged", "log", "-1", "--format=%s") == "mine"
        assert called(port, "host.background.retain") and called(port, "host.background.release"), port.calls

        # One repository is repaired and pulled again.
        (code / "dirty/new.txt").unlink()
        port.act(session, action(view, "Pull", item(view, "dirty")))
        view = pulled(port, session)
        assert "Updated · 2" in sections(view) and git(code / "dirty", "log", "-1", "--format=%s") == "two", view


def test_status_and_opening(data):
    code = group(data)
    for name in ("behind", "diverged"):
        git(code / name, "fetch", "-q")
    editor = data / "Editor"
    editor.write_text("")
    apps = {"host.apps.list": [{"name": "Zed", "path": str(editor)}, {"name": "Блокнот", "path": "notes"}]}
    with start("git-batch-tools", data, apps, git=True) as port:
        settings = {"projectPaths": str(code), "editorApp": {"name": "Zed", "path": "/moved/Zed.app"}}
        session, view = port.open("batch-status", preferences=settings)
        port.act(session, action(view, "View Status"))
        view = pulled(port, session)
        assert sections(view) == ["Uncommitted Changes · 1", "Diverged · 1", "Behind · 1", "No Upstream · 1", "Clean · 1"], view
        assert texts(item(view, "diverged")) == ["↑1", "↓1"] and item(view, "проект")["subtitle"] == "тема", view
        port.act(session, action(view, "Copy Branch Name", item(view, "проект")))
        assert copied(port) == "тема"
        port.act(session, action(view, "Open in Zed", item(view, "проект")))
        assert called(port, "host.shell.openWithApp") == [{"path": str(code / "проект"), "appPath": str(editor)}], port.calls

        picker = port.act(session, action(view, "Open With…", item(view, "current")))
        assert titles(picker) == ["Zed", "Блокнот"], picker
        port.act(session, action(picker, "Open", item(picker, "Блокнот")))
        assert called(port, "host.shell.openWithApp")[-1] == {"path": str(code / "current"), "appPath": "notes"}
        view = port.act(session, picker["root"]["props"]["backActionId"])
        assert titles(port.search(session, "тема")) == ["проект"]
        view = port.search(session, "")
        port.act(session, action(view, "Pull", item(view, "behind")))
        view = pulled(port, session)
        assert "Clean · 2" in sections(view), view
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert titles(view) == ["dev"], view


def test_batch_tools_say_what_is_missing(data):
    with start("git-batch-tools", data) as port:
        session, view = port.open("batch-pull", preferences={"projectPaths": " , "})
        assert message(view)[0] == "No project folders set"
        port.act(session, action(view, "Open Settings"))
        assert called(port, "host.settings.open")
        (data / "home/dev/a/.git").mkdir(parents=True)
        session, view = port.open("batch-status", preferences={"projectPaths": "~/dev"})
        port.act(session, action(view, "View Status"), error="Git was not found")


# ---------------------------------------------------------------- kill-node-modules

def modules(folder, size, age=0):
    package = folder / "node_modules/package"
    package.mkdir(parents=True)
    (package / "index.js").write_bytes(b"x" * size)
    then = time.time() - age
    os.utime(folder / "node_modules", (then, then))


def scanned(port, session, view, folder="code"):
    port.act(session, action(view, "View Node Modules", item(view, folder)))
    return until(lambda: port.refresh(session), lambda v: v["mode"] == "view" and not loading(v))


def test_node_modules_are_found_and_deleted(data):
    code, outside = data / "home/code", data / "outside"
    modules(code / "old", 5000, age=5000)
    modules(code / "проект один", 300, age=10)
    modules(code / "a/b/c", 10)
    modules(outside, 20)
    modules(code / ".hidden", 20)
    (code / "linked").mkdir()
    link(outside / "node_modules", code / "linked/node_modules")
    link(outside / "node_modules", code / "old/node_modules/loop")
    os.utime(code / "old/node_modules", (time.time() - 5000,) * 2)
    with start("kill-node-modules", data, NO) as port:
        session, view = port.open("kill-node-modules")
        assert message(view)[0] == "No folders yet"
        form = port.act(session, action(view, "Add Folder"))
        save = action(form, "Save Folder")
        port.act(session, save, folder="~/none", scanDepth="3", error="does not exist")
        port.act(session, save, folder="~/code/old/node_modules", scanDepth="3", error="contains node_modules")
        view = port.act(session, save, folder="~/code", scanDepth="3")
        assert titles(view) == ["code"] and texts(items(view)[0]) == ["Depth: 3"], view
        view = scanned(port, session, view)
        names = lambda v: [Path(t).parent.name for t in titles(v)]
        assert names(view) == ["проект один", "old"], view
        view = port.act(session, dropdown(view)["actionId"], value="size")
        assert names(view) == ["old", "проект один"] and items(view)[0]["subtitle"] == "4.9 KB", view
        port.act(session, action(view, "Go to Parent Folder", items(view)[0]))
        assert Path(called(port, "host.shell.reveal")[0]["path"]) == code / "old"

        # Saying no deletes nothing.
        port.act(session, action(view, "Delete Node Modules", items(view)[0]))
        port.act(session, action(view, "Delete All Node Modules"))
        asked = called(port, "host.dialog.confirm")
        assert len(asked) == 2 and "old" in asked[0]["detail"] and "2 node_modules folders" in asked[1]["title"], asked
        assert (code / "old/node_modules/package/index.js").exists() and not called(port, "host.background.retain")

        port.effects.update(YES)
        port.act(session, action(view, "Delete Node Modules", items(view)[0]))
        view = until(lambda: port.refresh(session), lambda v: v["mode"] == "view" and not loading(v))
        assert names(view) == ["проект один"] and not (code / "old/node_modules").exists(), view
        assert (code / "old").is_dir() and (outside / "node_modules/package/index.js").exists()

        # A folder that became a link after the scan is refused.
        shutil.rmtree(code / "проект один/node_modules")
        link(outside / "node_modules", code / "проект один/node_modules")
        port.act(session, action(view, "Delete All Node Modules"))
        view = until(lambda: port.refresh(session), lambda v: v["mode"] == "view" and not loading(v))
        assert "link" in items(view)[0]["subtitle"] and (outside / "node_modules/package/index.js").exists(), view

        view = port.act(session, view["root"]["props"]["backActionId"])
        form = port.act(session, action(view, "Edit Folder"))
        view = port.act(session, action(form, "Save Folder"), folder="~/code", scanDepth="unlimited")
        assert texts(items(view)[0]) == ["Unlimited"], view
        view = scanned(port, session, view)
        assert names(view) == ["c"], view
        view = port.act(session, view["root"]["props"]["backActionId"])
        view = port.act(session, action(view, "Remove Folder"))
        assert message(view)[0] == "No folders yet" and code.is_dir(), view


# ---------------------------------------------------------------- adb

ADB = """
if args == ["devices"]:
    say("* daemon started successfully\\nList of devices attached\\n" + state["devices"])
elif args[:2] == ["-s", "emu-1"]:
    if args[2] == "exec-out":
        say(b"[Warning] two displays\\n" + bytes.fromhex(state["png"]))
    else:
        text, code = state["replies"].get(args[-1], ["", 0])
        say(text)
        sys.exit(code)
"""
PNG = b"\x89PNG\r\n\x1a\n" + bytes(range(256)) * 50


@contextmanager
def device(data, effects=None, **replies):
    home, _ = folders(data)
    path = home / "sdk/platform-tools/adb"
    state = {"devices": "old\toffline\nemu-1\tdevice\n", "png": PNG.hex(), "replies": replies}
    fake(path, ADB, state)
    with start("adb", data, effects) as port:
        port.adb = path
        yield port


def lines(port):
    """What the device's shell was told."""
    return [r["args"][-1] for r in runs(port.adb) if "shell" in r["args"]]


def press(port, command, error=None, **arguments):
    port.adb.with_suffix(".log").unlink(missing_ok=True)
    _, reply = port.open(command, preferences={"androidSDK": "~/sdk"}, arguments=arguments, error=error)
    return reply and reply.get("message")


def test_adb_changes_settings(data):
    settings = "settings put system font_scale "
    with device(data) as port:
        for command, arguments, replies, last, said in [
            ("adb-open-locale-settings", {}, {}, ["am start -a android.settings.LOCALE_SETTINGS"], "Language settings"),
            ("adb-open-developer-settings", {}, {}, ["am start -a android.settings.APPLICATION_DEVELOPMENT_SETTINGS"], "Developer"),
            ("adb-toggle-layout-bounds", {}, {"getprop debug.layout": "true\r\n"},
             ["setprop debug.layout false", "service call activity 1599295570"], "hidden"),
            ("adb-wifi", {}, {"settings get global wifi_on": "2\n"}, ["svc wifi disable"], "turned off"),
            ("adb-wifi", {}, {"settings get global wifi_on": "0\n"}, ["svc wifi enable"], "turned on"),
            ("adb-airplane", {}, {"settings get global airplane_mode_on": "0"}, ["cmd connectivity airplane-mode enable"], "turned on"),
            ("adb-dark-mode", {}, {"settings get secure ui_night_mode": "2"}, ["cmd uimode night no"], "turned off"),
            ("adb-dark-mode", {}, {"settings get secure ui_night_mode": "null"}, ["cmd uimode night yes"], "turned on"),
            ("adb-font-size", {"factor": "1,3"}, {}, [settings + "1.3"], "1.3"),
            ("adb-display-size", {"factor": "0.5"}, {"wm density": "Physical density: 420\nOverride density: 500\n"},
             ["wm density", "wm density 374"], "374"),
            ("adb-large-font-display", {}, {"wm density": "Physical density: 420\n"}, [settings + "1.3", "wm density", "wm density 520"], "520"),
            ("adb-reset-font-display", {}, {"wm density": "Physical density: 420\n"}, [settings + "1", "wm density", "wm density reset"], "normal"),
            ("adb-animation-scale", {"factor": "0"}, {}, ["settings put global window_animation_scale 0"], "0"),
            ("adb-open-url", {"url": "app://x?a='1'&b=$(id)"}, {},
             ["am start -a android.intent.action.VIEW -d 'app://x?a='\\''1'\\''&b=$(id)'"], "opened"),
            ("adb-write", {"text": "it's 5%s ok"}, {}, ["input text 'it'\\''s%s5%'", "input text 's%sok'"], "typed"),
        ]:
            edit(port.adb, replies={line: [text, 0] for line, text in replies.items()})
            said_now = press(port, command, **arguments)
            assert said in said_now, (command, said_now)
            assert lines(port)[-len(last):] == last, (command, lines(port))


def test_adb_checks_what_was_typed(data):
    with device(data) as port:
        press(port, "adb-font-size", factor="1; reboot", error="number from")
        press(port, "adb-animation-scale", factor="11", error="number from")
        press(port, "adb-write", text="привет", error="plain Latin")
        press(port, "adb-open-url", url="example.com", error="Type a link")
        press(port, "adb-uninstall", appId="com.x;reboot", error="not an app id")
        assert not lines(port), runs(port.adb)


def test_adb_app_commands_ask_first(data):
    app = "com.vendor.app"
    replies = {f"pm path {app}": ["package:/data/app/base.apk", 0], f"pm clear {app}": ["Success", 0], app: ["Success\n", 0]}
    with device(data, NO, **replies) as port:
        press(port, "adb-force-stop", error="Type an app id")
        press(port, "adb-force-stop", appId="com.other.app", error="not installed")
        press(port, "adb-uninstall", appId=app)
        assert not any("uninstall" in r["args"] for r in runs(port.adb)), runs(port.adb)
        port.effects.update(YES)
        # The app id is remembered from here on.
        assert "Stopped" in press(port, "adb-force-stop") and lines(port)[-1] == f"am force-stop {app}"
        assert "Cleared" in press(port, "adb-clear-app-data") and lines(port)[-1] == f"pm clear {app}"
        assert "Killed" in press(port, "adb-soft-kill") and lines(port)[-2:] == ["input keyevent 3", f"am kill {app}"]
        assert "Uninstalled" in press(port, "adb-uninstall")
        assert runs(port.adb)[-1]["args"] == ["-s", "emu-1", "uninstall", app]
        edit(port.adb, replies={**replies, app: ["Failure [DELETE_FAILED_INTERNAL_ERROR]\n", 0]})
        press(port, "adb-uninstall", error="DELETE_FAILED")


def test_adb_screenshot_and_activity(data):
    grep = "dumpsys window | grep -E 'mCurrentFocus|mFocusedApp'"
    with device(data, **{grep: ["  mCurrentFocus=Window{1 u0 com.a/com.a.Main}\n", 0]}) as port:
        assert "Copied com.a.Main" == press(port, "adb-current-activity") and copied(port) == "com.a.Main"
        assert "Saved and copied" in press(port, "adb-screenshots")
        saved = Path(called(port, "host.clipboard.writeFiles")[0]["paths"][0])
        assert saved.parent == data / "home/Pictures/adb-screenshots" and saved.read_bytes() == PNG, saved


def test_adb_problems_are_explained(data):
    with device(data) as port:
        edit(port.adb, devices="")
        press(port, "adb-wifi", error="No Android device")
        edit(port.adb, devices="emu-1\tunauthorized\n")
        press(port, "adb-wifi", error="Allow USB debugging")
        edit(port.adb, devices="emu-1\tdevice\n", replies={"svc wifi enable": ["java.lang.SecurityException: no", 255]})
        press(port, "adb-wifi", error="SecurityException")
        edit(port.adb, replies={})
        assert "turned on" in press(port, "adb-wifi")
        assert press(port, "adb-restart") == "ADB restarted"
        assert [r["args"] for r in runs(port.adb)] == [["kill-server"], ["start-server"]]
        port.open("adb-wifi", preferences={"androidSDK": "~/nowhere"}, error="adb was not found")


# ---------------------------------------------------------------- Windows only

SCOOP = """
def find(kind, name):
    return next((e for e in state[kind] if e["Name"] == name.split("/")[-1]), None)
time.sleep(state.get("slow", 0))
if state.get("broken"):
    say("ERROR the disk is on fire\\n"); sys.exit(1)
if args == ["export"]:
    say(json.dumps({"apps": state["apps"], "buckets": state["buckets"]}))
elif args == ["status"]:
    say("Name Installed Version Latest Version Missing Dependencies Info\\n---- ----------------- -------------- -------------------- ----\\n")
    for e in state["apps"]:
        if e.get("Latest"): say(f"{e['Name']:<4} {e['Version']:<17} {e['Latest']}\\n")
elif args[0] == "cat":
    say(json.dumps({"version": "2.0", "description": "A *fast* tool", "homepage": "https://example.com/", "license": {"identifier": "MIT"}, "bin": [["a", "b"], "c"]}))
elif args[0] in ("install", "uninstall", "update", "bucket"):
    say("Working on it...\\n")
    if state.get("silent_failure"): say("ERROR hash check failed\\n"); sys.exit(0)
    if args[0] == "install": state["apps"].append({"Name": args[1].split("/")[-1], "Version": "2.0", "Source": "main"})
    if args[0] == "uninstall": state["apps"].remove(find("apps", args[1]))
    if args[0] == "update":
        for e in state["apps"]:
            if args[1:] in ([], ["*"], [e["Name"]]): e["Version"] = e.pop("Latest", e["Version"])
    if args[:2] == ["bucket", "add"]: state["buckets"].append({"Name": args[2], "Source": "https://example.com/b"})
    if args[:2] == ["bucket", "rm"]: state["buckets"].remove(find("buckets", args[2]))
    save()
"""


def scoop(data, **more):
    state = {"apps": [{"Name": "git", "Version": "2.43", "Latest": "2.44", "Source": "main", "Updated": "2024-05-01T10:00:00"},
                      {"Name": "bat", "Version": "0.2", "Latest": "0.3", "Source": "main"}],
             "buckets": [{"Name": "main", "Source": "https://github.com/ScoopInstaller/Main", "Manifests": 1300}]}
    path = data / "bin/scoop"
    fake(path, SCOOP, {**state, **more})
    return path


def finished(port, session):
    return until(lambda: port.refresh(session), lambda v: v["mode"] == "view" and not loading(v))


def changes(path):
    return [r["args"] for r in runs(path) if r["args"][0] in ("install", "uninstall", "update", "bucket")]


def scoop_installed(data):
    path = scoop(data)
    with start("scoop", data, NO) as port:
        session, view = port.open("installed")
        assert titles(view) == ["bat", "git"] and texts(item(view, "git")) == ["2.43", "main", "Updated 2024-05-01"], view
        info = port.act(session, action(view, "Show Info", item(view, "git")))
        assert "A \\*fast\\* tool" in markdown(info), info
        port.act(session, action(info, "Open Homepage"))
        assert called(port, "host.shell.open")[0]["target"] == "https://example.com/"
        view = port.act(session, info["root"]["props"]["backActionId"])
        port.act(session, action(view, "Uninstall Package", item(view, "git")))
        assert not changes(path), runs(path)
        port.effects.update(YES)
        port.act(session, action(view, "Uninstall Package", item(view, "git")))
        view = finished(port, session)
        assert markdown(view).startswith("# git is uninstalled") and "Working on it" in markdown(view), view
        assert titles(port.act(session, action(view, "Back to List"))) == ["bat"] and changes(path) == [["uninstall", "git"]]
        keys = [[c["key"] for c in called(port, m)] for m in ("host.background.retain", "host.background.release")]
        assert keys[0] == keys[1] and len(keys[0]) == 1, keys

        # A failure that Scoop reports with exit code 0 is still a failure.
        edit(path, silent_failure=True)
        session, view = port.open("installed")
        port.act(session, action(view, "Uninstall Package"))
        view = finished(port, session)
        assert "failed" in markdown(view) and "hash check failed" in markdown(view), view


def scoop_survives_closing(data):
    path = scoop(data, slow=1.5)
    with start("scoop", data, YES) as port:
        session, view = port.open("installed")
        port.act(session, action(view, "Uninstall Package", item(view, "git")))
        port.dispose(session)
        session, view = port.open("installed")
        port.act(session, action(view, "Uninstall Package", item(view, "bat")), error="not finished yet")
        port.act(session, action(view, "Show Running Change"))
        assert markdown(finished(port, session)).startswith("# git is uninstalled")
        assert changes(path) == [["uninstall", "git"]]


def scoop_search(data):
    path = scoop(data)
    results = "'main' bucket:\n    git (2.44)\n    ripgrep (14.1) --> includes 'rg.exe'\n"
    quick = data / "bin/scoop-search"
    fake(quick, "say(state['text']); sys.exit(0 if state['text'] else 1)", {"text": results})
    with start("scoop", data) as port:
        session, view = port.open("search")
        assert message(view)[0] == "Search Scoop packages"
        view = port.search(session, "r g")
        assert texts(item(view, "git"))[-1] == "Installed" and item(view, "ripgrep")["subtitle"] == "rg.exe", view
        assert runs(quick)[-1]["args"] == ["r g"]
        port.act(session, action(view, "Install Package", item(view, "ripgrep")))
        assert markdown(finished(port, session)).startswith("# main/ripgrep is installed")
        assert changes(path) == [["install", "main/ripgrep"]]
        before = len(runs(quick))
        session, _ = port.open("search")
        assert "Search with letters" in message(port.search(session, "a & calc"))[1] and len(runs(quick)) == before


def scoop_updates(data):
    path = scoop(data)
    with start("scoop", data) as port:
        session, view = port.open("outdated")
        assert titles(view) == ["Update All Packages", "git", "bat"] and texts(item(view, "git")) == ["2.43 → 2.44"], view
        port.act(session, action(view, "Update Package", item(view, "git")))
        view = port.act(session, action(finished(port, session), "Back to List"))
        assert titles(view) == ["Update All Packages", "bat"], view
        port.act(session, action(view, "Update All Packages"))
        view = port.act(session, action(finished(port, session), "Back to List"))
        assert message(view)[0] == "Everything is up to date" and changes(path) == [["update", "git"], ["update", "*"]], view
        # A failure, then recovery.
        edit(path, broken=True)
        view = port.act(session, action(view, "Refresh"))
        assert "disk is on fire" in message(view)[1], view
        edit(path, broken=False)
        assert message(port.act(session, action(view, "Refresh")))[0] == "Everything is up to date"


def scoop_buckets(data):
    path = scoop(data)
    with start("scoop", data, YES) as port:
        session, view = port.open("add-bucket")
        add = action(view, "Add Bucket")
        port.act(session, add, bucketName="extras & calc", error="a name and an address")
        port.act(session, add, bucketName="my http://h/x", error="https://")
        port.act(session, add, bucketName="extras")
        assert markdown(finished(port, session)).startswith("# Bucket extras is added")
        session, view = port.open("list-buckets")
        assert titles(view) == ["extras", "main"] and "Manifests: 1300" in texts(item(view, "main")), view
        port.act(session, action(view, "Remove Bucket", item(view, "extras")))
        assert titles(port.act(session, action(finished(port, session), "Back to List"))) == ["main"]
        assert changes(path) == [["bucket", "add", "extras"], ["bucket", "rm", "extras"]]


def scoop_missing(data):
    with start("scoop", data) as port:
        session, view = port.open("installed")
        assert message(view)[0] == "Scoop was not found"
        scoop(data)
        assert titles(port.act(session, action(view, "Try Again"))) == ["bat", "git"]


WSL = """
wide = lambda text: say(text.replace("\\n", "\\r\\n"), "utf-16-le")
names = list(state["distros"])
if state.get("broken"):
    wide("Служба не запущена\\n"); sys.exit(1)
if args == ["--list", "--verbose"]:
    if not names: wide("Нет дистрибутивов\\n"); sys.exit(1)
    wide("  ИМЯ    СОСТОЯНИЕ    ВЕРСИЯ\\n" + "".join(f"{'*' if i == 0 else ' '} {n}    {'Выполняется' if state['distros'][n] else 'Остановлено'}    2\\n" for i, n in enumerate(names)))
elif args == ["--list", "--running", "--quiet"]:
    wide("".join(n + "\\n" for n in names if state["distros"][n]))
elif args == ["--list", "--online"]:
    wide("Список\\n\\nNAME      FRIENDLY NAME\\nDebian    Debian GNU/Linux\\n")
elif args[0] in ("--terminate", "--unregister"):
    if args[0] == "--terminate": state["distros"][args[1]] = False
    else: del state["distros"][args[1]]
    save()
elif args[2:] == ["-e", "sh"]:
    if "sleep infinity" in given: state["distros"][args[1]] = True; save()
    elif "wslpath" in given: say("\\\\\\\\wsl.localhost\\\\Ubuntu\\\\home\\\\me\\\\api\\n")
    else: say("/home/me/api\\n/home/me/Проект один\\n--editors\\nvim\\n")
"""


def wsl(data, **distros):
    path = data / "bin/wsl"
    fake(path, WSL, {"distros": distros})
    return path


def outside(path, start):
    """The start of a program that Explorer carried out."""
    found = until(lambda: [r for r in runs(path) if r["args"][:len(start)] == start], bool)
    assert len(found) == 1, found
    return found[0]


def wsl_distros(data):
    path = wsl(data, Ubuntu=True, Alpine=False)
    with start("wsl-manager", data, NO) as port:
        session, view = port.open("list-distros")
        assert [(p["title"], p["subtitle"]) for p in items(view)] == [
            ("Ubuntu", "Running"), ("Alpine", "Stopped"), ("Debian GNU/Linux", "Debian")], view
        assert texts(item(view, "Ubuntu")) == ["Default", "WSL 2"], view
        assert item(view, "Alpine")["actionIds"][0] == action(view, "Start Distro")
        port.act(session, action(view, "Terminate Distro", item(view, "Ubuntu")))
        port.act(session, action(view, "Uninstall Distro", item(view, "Ubuntu")))
        assert not [r for r in runs(path) if r["args"][0] != "--list"] and "deleted for good" in called(port, "host.dialog.confirm")[1]["detail"]
        port.effects.update(YES)
        view = port.act(session, action(view, "Start Distro", item(view, "Alpine")))
        assert notice(view) == "Alpine is running" and item(view, "Alpine")["subtitle"] == "Running", view
        view = port.act(session, action(view, "Terminate Distro", item(view, "Ubuntu")))
        assert item(view, "Ubuntu")["subtitle"] == "Stopped", view
        view = port.act(session, action(view, "Uninstall Distro", item(view, "Alpine")))
        assert titles(view) == ["Ubuntu", "Debian GNU/Linux"], view
        port.act(session, action(view, "Open Terminal", item(view, "Ubuntu")))
        assert outside(path, ["-d", "Ubuntu", "--cd"])["args"][3] == "~"
        port.act(session, action(view, "Install Distro"))
        outside(path, ["--install", "-d", "Debian"])
        assert titles(port.search(session, "deb")) == ["Debian GNU/Linux"]


def wsl_problems(data):
    with start("wsl-manager", data) as port:
        session, view = port.open("list-distros")
        assert "was not found" in message(view)[1], view
        path = wsl(data)
        edit(path, broken=True)
        view = port.act(session, action(view, "Try Again"))
        assert "Служба не запущена" in message(view)[1], view
        edit(path, broken=False)
        assert titles(port.act(session, action(view, "Try Again"))) == ["Debian GNU/Linux"]


def wsl_projects(data):
    path = wsl(data, Ubuntu=True, Alpine=False)
    code = data / "home/AppData/Local/Programs/Microsoft VS Code/Code"
    fake(code, "")
    with start("wsl-manager", data) as port:
        session, view = port.open("open-project", preferences={"projectRoots": "~, ~/it's"})
        assert titles(view) == ["api", "Проект один"] and dropdown(view)["value"] == "vscode", view
        script = next(r["given"] for r in runs(path) if r["given"])
        assert "'~' '~/it'\\''s'" in script, script
        port.act(session, action(view, "Open in VS Code", item(view, "Проект один")))
        address = outside(code, ["--folder-uri"])["args"][1]
        assert address == "vscode-remote://wsl%2BUbuntu/home/me/%D0%9F%D1%80%D0%BE%D0%B5%D0%BA%D1%82%20%D0%BE%D0%B4%D0%B8%D0%BD", address
        port.act(session, action(view, "Open in Explorer", item(view, "api")))
        assert called(port, "host.shell.open")[0]["target"] == r"\\wsl.localhost\Ubuntu\home\me\api"
        view = port.act(session, dropdown(view)["actionId"], value="vim")
        port.act(session, action(view, "Open in Vim", item(view, "Проект один")))
        assert outside(path, ["-d", "Ubuntu", "--cd"])["args"][3:] == ["/home/me/Проект один", "-e", "vim", "."]
        edit(path, distros={"Ubuntu": False})
        assert message(port.act(session, action(view, "Refresh")))[0] == "No distribution is running"


@contextmanager
def registry(data, effects=None, **more):
    (data / "store").mkdir(parents=True, exist_ok=True)
    file, value = data / "store/test-registry.json", lambda text, expand=False: {"value": text, "expand": expand}
    system = os.environ["SYSTEMROOT"]
    file.write_text(json.dumps({
        "User": {"Path": value(rf"%SystemRoot%;C:\no such folder;{system}\System32", True), "MY_API_KEY": value("hunter2-secret"), "EDITOR": value("vim")},
        "Machine": {"Path": value(system), "OS": value("Windows_NT")}, **more}), encoding="utf-8")
    with start("windows-environment-variables", data, effects) as port:
        port.values = lambda scope: {n: v["value"] for n, v in json.loads(file.read_text(encoding="utf-8"))[scope].items()}
        port.file = file
        yield port


def variables_listed_and_changed(data):
    with registry(data, NO) as port:
        session, view = port.open("list-envvars")
        assert titles(view) == ["EDITOR", "MY_API_KEY", "Path", "OS", "Path"], view
        assert "hunter2" not in json.dumps(view) and not items(port.search(session, "hunter2")), view
        view = port.search(session, "")
        port.act(session, action(view, "Copy Value", item(view, "MY_API_KEY")))
        assert copied(port) == "hunter2-secret"
        offered = [a["title"] for a in view["actions"] if a["id"] in item(view, "OS")["actionIds"]]
        assert "Delete Variable" not in offered, offered
        form = port.act(session, action(view, "Edit Variable", item(view, "MY_API_KEY")))
        assert "hunter2" not in json.dumps(form) and items(form, "Form.PasswordField"), form
        port.act(session, action(form, "Save Value"), value="", error="Type the new value")
        view = port.act(session, action(form, "Save Value"), value="новый 🔑")
        assert port.values("User")["MY_API_KEY"] == "новый 🔑", view
        port.act(session, action(view, "Delete Variable", item(view, "EDITOR")))
        assert "EDITOR" in port.values("User")
        port.effects.update(YES)
        view = port.act(session, action(view, "Delete Variable", item(view, "EDITOR")))
        assert "EDITOR" not in port.values("User") and "EDITOR" not in titles(view), view
        view = port.act(session, dropdown(view)["actionId"], value="Machine")
        assert titles(view) == ["OS", "Path"], view
        dialog = data / "bin/rundll32"
        fake(dialog, "")
        port.act(session, action(view, "Open Windows Dialog"))
        outside(dialog, ["sysdm.cpl,EditEnvironmentVariables"])


def variables_added(data):
    with registry(data, NO, decline=True) as port:
        session, view = port.open("add-envvar")
        add = action(view, "Add Variable")
        port.act(session, add, name="A=B", value="x", scope="User", error="no = in it")
        port.act(session, add, name="OS", value="x", scope="Machine", error="Windows needs it")
        port.act(session, add, name="TOOL", value="x", scope="Machine", error="administrator rights")
        view = port.act(session, add, name="TOOL", value=r"%SystemRoot%\tool", scope="User")
        assert notice(view) == "TOOL saved" and items(view, "Form.TextField")[0]["replacementBase"] == "TOOL", view
        assert json.loads(port.file.read_text(encoding="utf-8"))["User"]["TOOL"]["expand"] is True
        port.act(session, action(view, "Add Variable"), name="editor", value="nano", scope="User")
        assert port.values("User")["EDITOR"] == "vim" and called(port, "host.dialog.confirm")[0]["title"] == "Replace EDITOR?"


def path_is_edited(data):
    system = os.environ["SYSTEMROOT"]
    with registry(data, YES) as port:
        first = port.values("User")["Path"]
        session, view = port.open("edit-path")
        rows = items(view)
        assert [p["title"] for p in rows] == ["%SystemRoot%", r"C:\no such folder", rf"{system}\System32", system], view
        assert [texts(p) for p in rows] == [[], ["Folder not found"], [], []], view
        view = port.act(session, action(view, "Move Up", rows[2]))
        assert port.values("User")["Path"] == rf"%SystemRoot%;{system}\System32;C:\no such folder", view
        view = port.act(session, action(view, "Remove Entry", item(view, r"C:\no such folder")))
        form = port.act(session, action(view, "Add to User PATH"))
        save = action(form, "Add Entry")
        port.act(session, save, path=system.lower() + "/system32/", error="already in this PATH")
        port.act(session, save, path=r"C:\a;C:\b", error="one folder at a time")
        view = port.act(session, save, path=str(data / "Мои программы"))
        assert port.values("User")["Path"] == rf"%SystemRoot%;{system}\System32;{data / 'Мои программы'}", view
        for _ in range(3):
            view = port.act(session, action(view, "Undo Last User PATH Change"))
        assert port.values("User")["Path"] == first, port.values("User")
        assert "Undo Last User PATH Change" not in [a["title"] for a in view["actions"]], view

        # Another program changes PATH while this view is open.
        content = json.loads(port.file.read_text(encoding="utf-8"))
        content["User"]["Path"]["value"] = "C:\\other;C:\\more"
        port.file.write_text(json.dumps(content), encoding="utf-8")
        port.act(session, action(view, "Remove Entry"), error="changed somewhere else")
        assert port.values("User")["Path"] == "C:\\other;C:\\more"


PEOPLE = {"people": [{"path": "LDAP://dc/CN=Анна", "displayname": "Анна Ли", "samaccountname": "anna", "mail": "anna@example.com",
                      "telephonenumber": "+49 30 / 12-3", "title": "Engineer", "department": "R&D", "whencreated": "1700000000",
                      "pwdlastset": "133485408000000000", "useraccountcontrol": "512", "expires": "99999999999999999999",
                      "thumbnailphoto": "/9j/4AAQ"}], "maxage": "-9223372036854775808"}


def domain_user(data):
    shell = data / "bin/powershell"
    fake(shell, "say(state['text'])", {"text": json.dumps({"error": "not joined"})})
    with start("windows-domain", data) as port:
        session, view = port.open("my-user")
        assert message(view)[0] == "No Windows domain"
        edit(shell, text=json.dumps(PEOPLE))
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Username", "Name", "Email", "Title", "Department", "Phone", "Account Created", "Password Expires", "Password Last Set"], view
        assert texts(item(view, "Password Expires")) == ["Never"] and texts(item(view, "Password Last Set")) == ["2024-01-01T00:00:00Z"], view
        port.act(session, action(view, "Copy Email"))
        assert copied(port) == "anna@example.com" and runs(shell)[0]["args"][:3] == ["-NoLogo", "-NoProfile", "-NonInteractive"]


def domain_search(data):
    shell = data / "bin/powershell"
    fake(shell, "say(state['text'])", {"text": json.dumps(PEOPLE)})
    with start("windows-domain", data) as port:
        session, view = port.open("search-user")
        assert message(view)[0] == "Search the domain" and not items(port.search(session, "ан")) and not runs(shell)
        view = port.search(session, "анн*)(cn=")
        assert r"(cn=*анн\2a\29\28cn=*)" in runs(shell)[0]["filter"], runs(shell)
        row = item(view, "Анна Ли")
        assert row["subtitle"] == "Engineer · R&D" and row["icon"] == "data:image/jpeg;base64,/9j/4AAQ", row
        port.act(session, action(view, "Send Email"))
        port.act(session, action(view, "Call Phone"))
        assert [c["target"] for c in called(port, "host.shell.open")] == ["mailto:anna@example.com", "tel:+4930123"], port.calls
        edit(shell, text="nonsense")
        view = port.search(session, "анна")
        assert message(view)[0] == "The domain did not answer"
        edit(shell, text='{"people":[],"maxage":""}')
        assert message(port.act(session, action(view, "Refresh")))[0] == "Nobody found"


def batch_terminal(data):
    repository(data / "home/dev/код")
    terminal = data / "bin/cmd"
    fake(terminal, "")
    with start("git-batch-tools", data, git=True) as port:
        session, view = port.open("batch-status", preferences={"projectPaths": "~/dev"})
        port.act(session, action(view, "View Status"))
        port.act(session, action(pulled(port, session), "Open in Command Prompt"))
        assert Path(outside(terminal, [])["folder"]).samefile(data / "home/dev/код")


@mac_only
def test_batch_opens_the_mac_terminal(data):
    repository(data / "home/dev/код")
    with start("git-batch-tools", data, git=True) as port:
        session, view = port.open("batch-status", preferences={"projectPaths": "~/dev"})
        port.act(session, action(view, "View Status"))
        port.act(session, action(pulled(port, session), "Open in Terminal"))
        assert port.calls[-1] == ("host.shell.openWithApp", {
            "path": str(data / "home/dev/код"), "appPath": "/System/Applications/Utilities/Terminal.app"}), port.calls


if WINDOWS:
    for test in (scoop_installed, scoop_survives_closing, scoop_search, scoop_updates, scoop_buckets, scoop_missing,
                 wsl_distros, wsl_problems, wsl_projects, variables_listed_and_changed, variables_added, path_is_edited,
                 domain_user, domain_search, batch_terminal):
        test.__name__ = f"test_{test.__name__}"
        globals()[test.__name__] = test
    del test

run(globals())
