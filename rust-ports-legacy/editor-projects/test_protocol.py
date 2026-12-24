"""Use Tezbar protocol 1 with synthetic editor metadata and a simulated desktop host."""
import hashlib
import json
import os
from contextlib import closing, contextmanager
from pathlib import Path
from queue import Queue
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import uuid4


ROOT = Path(__file__).resolve().parent
WINDOWS = sys.platform == "win32"
PLATFORM = "x86_64-pc-windows-msvc" if WINDOWS else "aarch64-apple-darwin"
SELECTION = {"kind": "files", "includeDirectories": True, "fallbackToCurrentDirectory": True}


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value), encoding="utf-8")


def make_executable_fixture(app):
    # No executable code is written. Native host opens are intercepted by the mock.
    if WINDOWS:
        app.parent.mkdir(parents=True, exist_ok=True)
        app.touch()
    else:
        app.mkdir(parents=True, exist_ok=True)


@contextmanager
def host(bindir, directory, slug, expected_commands):
    manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
    source = (ROOT / slug / "upstream-package.json").read_bytes()
    pin = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))["ports"][slug]
    assert hashlib.sha256(source).hexdigest() == pin["manifestSha256"]
    assert {item["name"]: item["mode"] for item in manifest["commands"]} == expected_commands
    binary = bindir / (slug + (".exe" if WINDOWS else ""))
    env = dict(os.environ, HOME=str(directory), USERPROFILE=str(directory),
               APPDATA=str(directory / "Roaming"), LOCALAPPDATA=str(directory / "Local"),
               ProgramFiles=str(directory / "Program Files"))
    with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=env) as process:
        received = Queue()
        def receiver():
            for line in process.stdout:
                received.put(json.loads(line))
            received.put(None)
        thread = Thread(target=receiver, daemon=True)
        thread.start()

        def read():
            item = received.get(timeout=20)
            assert item is not None, f"{slug} process closed early with code {process.poll()}"
            return item

        def send(item):
            process.stdin.write((json.dumps(item) + "\n").encode())
            process.stdin.flush()

        def rpc(method, params, effects=(), expected_error=None):
            request_id = f"h:{uuid4()}"
            send(dict(type="request", id=request_id, method=method, params=params))
            for host_method, expected, reply in effects:
                result = read()
                assert result["type"] == "request" and result["method"] == host_method, result
                if callable(expected):
                    expected(result["params"])
                else:
                    assert result["params"] == expected, result
                send(dict(type="response", id=result["id"], result=reply))
            result = read()
            assert result["id"] == request_id, result
            if expected_error:
                assert expected_error in result["error"]["message"], result
                return None
            assert "error" not in result, result
            return result["result"]

        def start(command, preferences=None, effects=(), expected_error=None):
            return rpc("session.open", {"sessionId":command,"commandName":command,
                "preferences":preferences or {}}, effects, expected_error)

        def action(command, action_id, effects=(), expected_error=None, **payload):
            return rpc("session.call", {"sessionId":command,"operation":"extension:invoke-action",
                "payload":{"actionId":action_id, **payload}}, effects, expected_error)

        try:
            hello = read()
            assert hello["id"] == manifest["id"] and hello["protocol"] == 1, hello
            info = json.loads(subprocess.check_output([binary, "--protocol-info"], env=env, timeout=10))
            assert set(info["commands"]) == set(expected_commands), info
            assert rpc("initialize", {"protocol":1,"extensionId":manifest["id"],"platform":PLATFORM,
                "packageDir":str(ROOT/slug),"dataDir":str(directory/slug),"tempDir":str(directory),
                "grantedCapabilities":manifest["capabilities"]})["ready"]
            yield start, action, rpc
            rpc("shutdown", {})
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
            thread.join(timeout=1)


def rows(result):
    children = result["root"]["children"]
    return [item for child in children
            for item in (child["children"] if child["type"].endswith(".Section") else [child])
            if item["type"].endswith(".Item")]


def row(result, title):
    return next((item["props"] for item in rows(result) if item["props"]["title"] == title), None) or missing_row(result, title)

def missing_row(result,title):
    raise AssertionError((title, [item["props"]["title"] for item in rows(result)], result["root"]))


def action_id(result, title):
    return next(action["id"] for action in result["actions"] if action["title"] == title)


def catalog(app, name, bundle):
    return ("host.apps.list", {}, [{"path":str(app),"name":name,"bundleId":bundle}])


def open_with(path, app, success=True):
    return ("host.shell.openWithApp", {"path":str(path),"appPath":str(app)}, {"ok":success})


def verify_vscode(bindir, root, project):
    slug = "vscode-project-manager"
    command = "search-project-manager-projects"
    remote = "vscode-remote://ssh-remote+fixture/Dev"
    metadata = root / "project-manager"
    write_json(metadata / "projects.json", [
        {"rootPath":str(project),"name":"Local Fixture","tags":["Work"],"enabled":True},
        {"rootPath":remote,"name":"Remote Fixture","tags":["Remote"],"enabled":True},
        {"rootPath":str(root/"Disabled"),"name":"Disabled","enabled":False}])
    write_json(metadata / "projects_cache_git.json", [{"fullPath":str(project),"name":"Duplicate"}])
    app = root / ("Code.exe" if WINDOWS else "Code.app")
    with host(bindir,root,slug,{command:"view"}) as (start, invoke, rpc):
        result = start(command,{"projectManagerDataPath":str(metadata),"hideProjectsNotEnabled":True})
        assert result["root"]["type"] == "List"
        assert {section["props"]["title"] for section in result["root"]["children"]} >= {"Work","Remote"}
        old = row(result,"Local Fixture")["actionIds"][0]
        invoke(command,old,[catalog(app,"Visual Studio Code","com.microsoft.VSCode"),open_with(project,app)])
        filter_id = result["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        filtered = invoke(command,filter_id,formValues={"value":"Remote"})
        assert [item["props"]["title"] for item in rows(filtered)] == ["Remote Fixture","Reload Projects"]
        invoke(command,old,expected_error="no longer available")
        effect = ("host.shell.open",{"target":"vscode://vscode-remote/ssh-remote+fixture/Dev"},True)
        invoke(command,row(filtered,"Remote Fixture")["actionIds"][0],[effect])
        query = rpc("session.call",{"sessionId":command,"operation":"extension:search-text-changed",
                                    "payload":{"searchText":"zzz"}})
        assert [item["props"]["title"] for item in rows(query)] == ["Reload Projects"]


def verify_cursor(bindir, root, project):
    slug = "cursor-recent-projects"
    base = root / ("Roaming" if WINDOWS else "Library/Application Support")
    db = base / "Cursor/User/globalStorage/state.vscdb"
    db.parent.mkdir(parents=True)
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.execute("CREATE TABLE ItemTable(key TEXT PRIMARY KEY,value TEXT)")
        conn.execute("INSERT INTO ItemTable VALUES(?,?)",("fixture.unrelated","invalid JSON"))
        conn.execute("INSERT INTO ItemTable VALUES(?,?)",("history.recentlyOpenedPathsList",
            json.dumps({"entries":[{"folderUri":project.as_uri()}]})))
    installed = root/".cursor/extensions"
    write_json(installed/"extensions.json",[{"identifier":{"id":"fixture.example"},"version":"1.0",
        "location":"fixture.example","metadata":{"publisherDisplayName":"Fixture"}}])
    write_json(installed/"fixture.example/package.json",{"displayName":"Example Fixture"})
    commands = {k:"view" for k in ("index","extensions","install-extension","active-workspaces")}
    commands.update({k:"no-view" for k in ("open-with-cursor","open-new-window")})
    app = root / ("Cursor.exe" if WINDOWS else "Cursor.app")
    app_list = catalog(app,"Cursor","com.todesktop.230313mzl4w4u92")
    with host(bindir,root,slug,commands) as (start,invoke,_):
        result = start("index",{"layout":"grid"})
        assert result["root"]["type"] == "Grid"
        result = invoke("index",action_id(result,"Pin Project"))
        assert result["root"]["children"][0]["props"]["title"] == "Pinned Projects"
        invoke("index",row(result,project.name)["actionIds"][0],[app_list,open_with(project,app)])
        result = start("open-with-cursor",effects=[app_list,
            ("host.selection.read",SELECTION,[str(project),str(project),"relative.txt"]),
            open_with(project,app)])
        assert result["mode"] == "no-view"
        start("open-new-window", effects=[app_list], expected_error="command-line launcher")
        result = start("extensions")
        assert row(result,"Example Fixture")["subtitle"] == "Fixture - 1.0"
        invoke("extensions",action_id(result,"Uninstall from Cursor"),[("host.dialog.confirm",
            {"title":"Uninstall fixture.example?","message":"This changes the extensions installed in Cursor."},
            {"response":0})])
        result = start("install-extension")
        assert result["root"]["children"][0]["props"]["title"] == "Enter a search term or extension ID"
        result = start("active-workspaces")
        invoke("active-workspaces",action_id(result,"Open Cursor"),
               [app_list,("host.shell.open",{"target":str(app)},True)])


def verify_zed(bindir, root, project):
    slug = "zed-recent-projects"
    base = root / ("Local" if WINDOWS else "Library/Application Support")
    db = base / "Zed/db/0-preview/db.sqlite"
    db.parent.mkdir(parents=True,exist_ok=True)
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.executescript("""CREATE TABLE migrations(domain,step);
            INSERT INTO migrations VALUES('WorkspaceDb',34);
            CREATE TABLE workspaces(paths,paths_order,remote_connection_id,timestamp);
            CREATE TABLE remote_connections(id,host,user,port,kind,distro);""")
        conn.execute("INSERT INTO workspaces VALUES(?,NULL,NULL,2)",(str(project),))
    app = root / ("Zed.exe" if WINDOWS else "Zed Preview.app")
    app_list = catalog(app,"Zed Preview","dev.zed.Zed-Preview")
    prefs = {"build":"Zed Preview","projectIconStyle":"colored-dot"}
    with host(bindir,root,slug,{"search":"view","open":"no-view","open-new-window":"no-view"}) as (start,invoke,_):
        result = start("search",prefs)
        assert row(result,project.name)["icon"]["source"] == "CircleFilled"
        invoke("search",row(result,project.name)["actionIds"][0],[app_list,open_with(project,app)])
        result = invoke("search",action_id(result,"Hide from Tezbar Projects"))
        assert project.name not in [item["props"]["title"] for item in rows(result)]
        result = invoke("search",action_id(result,"Restore Hidden Projects"))
        assert row(result,project.name)
        result = start("open",prefs,effects=[app_list,("host.selection.read",SELECTION,[str(project)]),open_with(project,app)])
        assert result["mode"] == "no-view"
        start("open-new-window", prefs, effects=[app_list], expected_error="command-line launcher")


def verify_jetbrains(bindir, root, project):
    slug = "jetbrains"
    base = root / ("Local" if WINDOWS else "Library/Application Support")
    toolbox = base / "JetBrains/Toolbox"
    install = root / "IDE.app"
    launcher = install / "bin/idea64.exe" if WINDOWS else install
    make_executable_fixture(launcher)
    config = root / "idea-config"
    (config/"options").mkdir(parents=True)
    from xml.sax.saxutils import quoteattr
    (config/"options/recentProjects.xml").write_text(
        f'<application><component><option><map><entry key={quoteattr(str(project))}><value>'
        '<RecentProjectMetaInfo><option name="projectOpenTimestamp" value="17"/>'
        '</RecentProjectMetaInfo></value></entry></map></option></component></application>',encoding="utf-8")
    write_json(toolbox/"channels/idea.json",{"channel":{"installationDirectory":str(install)},"tool":{
        "toolId":"idea","toolName":"IntelliJ IDEA","versionName":"2026.1","extensions":[
            {"type":"shell","name":"idea"},{"defaultConfigDirectories":{"idea.config.path":str(config)}}
        ]}})
    with host(bindir,root,slug,{"recent":"view","recentMenu":"menu-bar"}) as (start,invoke,rpc):
        result = start("recent",{"frecencySorting":False,"bin":str(root / "fixture-scripts")})
        invoke("recent",row(result,project.name)["actionIds"][0],[open_with(project,launcher)])
        result = invoke("recent",action_id(result,"Favorite in Tezbar"))
        assert result["root"]["children"][0]["props"]["title"] == "Favorites"
        target = []
        def inspect(menu):
            assert menu["resourceId"] == "recent-projects" and menu["icon"] == "resources/jb.png", menu
            assert any(item.get("commandName") == "recent" for item in menu["items"])
            target.append(next(item["id"] for item in menu["items"] if item["title"] == f"Open {project.name}"))
        start("recentMenu", {"frecencySorting":False,"bin":str(root / "fixture-scripts")},[("host.tray.set",inspect,True)])
        rpc("background.event",{"resourceId":"recent-projects","actionId":target[0]},[open_with(project,launcher)])
        rpc("background.event",{"resourceId":"recent-projects","actionId":"remove"},
            [("host.tray.remove",{"resourceId":"recent-projects"},True)])
        rpc("background.event",{"resourceId":"recent-projects","actionId":target[0]},expected_error="no longer available")


if __name__ == "__main__":
    binaries = Path(sys.argv[1]).resolve()
    for verify in (verify_vscode,verify_cursor,verify_zed,verify_jetbrains):
        with TemporaryDirectory() as directory:
            root = Path(directory)
            project = root / "Fixture #Project"
            project.mkdir()
            verify(binaries,root,project)
        print(f"{verify.__name__}: passed")


