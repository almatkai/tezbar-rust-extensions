"""Protocol tests for the developer-tools-03 lane. Run through tools/verify.py.

Nothing here sees the real home folder: a test build uses only `TEZBAR_PORT_FIXTURE_HOME`, or none."""
from base64 import b64encode
from contextlib import closing
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, unquote
from uuid import uuid4
from zipfile import ZipFile
import json
import os
import socketserver
import sqlite3
import sys
import tempfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
SECRET = "SECRET-key-1234567890"
LONG = "Очень длинный текст 👋 " * 400
EFFECTS = {"host.clipboard.write": {"written": True}, "host.shell.open": {"opened": True}, "host.settings.open": {"opened": True},
           "host.window.launchCommand": {"launched": True}}
YES = {"host.dialog.confirm": {"response": 1}}
NO = {"host.dialog.confirm": {"response": 0}}
TRAY = {"host.tray.set": {"ok": True}, "host.tray.remove": {"ok": True}, "host.background.release": {"released": True},
        "host.background.retain": lambda params: {"retained": True, "key": params["key"]}}


def home(data):
    folder = Path(data) / "home"
    folder.mkdir(parents=True, exist_ok=True)
    return folder


def port(slug, data, effects=None, origin=None, **env):
    env = {"TEZBAR_PORT_FIXTURE_HOME": str(home(data)), **env}
    # A test without a server must not reach the network either.
    return Port(BINS, LANE, slug, Path(data) / "data", {**EFFECTS, **(effects or {})}, origin or "http://127.0.0.1:9", env)


def text(value):
    return json.dumps(value, ensure_ascii=False)


def sent(p, method):
    return [params for name, params in p.calls if name == method]


def copied(p):
    return sent(p, "host.clipboard.write")[-1]["text"]


def opened(p):
    return sent(p, "host.shell.open")[-1]["target"]


def notice(reply):
    return reply["effects"][0]["title"]


def markdown(view):
    return view["root"]["props"]["markdown"]


def dropdown(view):
    return items(view, "List.Dropdown")[0]


def back(view):
    return view["root"]["props"]["backActionId"]


def do(p, session, view, title, item=None, /, **values):
    return p.act(session, action(view, title, item), **values)


def called(view, title):
    return next(item for item in items(view) if item["title"] == title)


def launch(p, command, context, preferences=None):
    session = str(uuid4())
    return session, p.request("session.open", sessionId=session, commandName=command, argumentValues={}, preferences=preferences or {}, launchContext=context)


def no_secret(data, *replies, secret=SECRET):
    for file in Path(data).rglob("*"):
        if file.is_file() and "home" not in file.parts:
            assert secret.encode() not in file.read_bytes(), f"secret in {file}"
    for reply in replies:
        assert secret not in text(reply), "secret in a view"


# let-me-google-that

def test_google_link(data):
    with port("let-me-google-that", data) as p:
        session, view = p.open("index")
        view = do(p, session, view, "Create Link", searchQuery="  Как завязать 👔 & галстук? ")
        link = copied(p)
        assert link.startswith("https://letmegooglethat.com/?q=") and parse_qs(link.split("?", 1)[1]) == {"q": ["Как завязать 👔 & галстук?"]}, link
        assert notice(view) == "Link copied" and view["root"]["type"] == "Detail"
        do(p, session, view, "Open Link")
        assert opened(p) == link
        view = do(p, session, view, "Create Another Link")
        make, count = action(view, "Create Link"), len(p.calls)
        p.act(session, make, searchQuery="   ", error="Type what")
        p.act(session, make, searchQuery=LONG, error="too long")
        assert len(p.calls) == count
        _, view = p.open("index", arguments={"generate": "what is rust"})
        assert copied(p) == "https://letmegooglethat.com/?q=what+is+rust"
        _, view = p.open("index", arguments={"generate": LONG})
        assert view["root"]["type"] == "Form" and len(p.calls) == count + 1


# raycast-svg64

SVG = "<svg xmlns='http://www.w3.org/2000/svg'><title>Привет 👋</title></svg>"


def address(svg):
    return "data:image/svg+xml;base64," + b64encode(svg.encode()).decode()


def window(selection):
    return {"host.window.visibility": {"ok": True}, "host.selection.read": selection}


def test_svg_text(data):
    with port("raycast-svg64", data, window({"text": SVG})) as p:
        session, view = p.open("encode-svg-from-text")
        assert items(view, "Form.TextArea")[0]["defaultValue"] == SVG
        assert [call["visible"] for call in sent(p, "host.window.visibility")] == [False, True]
        encode = action(view, "Encode and Copy")
        p.act(session, encode, svgText="", format="raw", error="Enter the code")
        p.act(session, encode, svgText="no picture", format="raw", error="no <svg> tag")
        assert not sent(p, "host.clipboard.write")
        view = p.act(session, encode, svgText=SVG, format="css")
        assert copied(p) == f"url({address(SVG)})" and "Copied" in notice(view)
        view = do(p, session, view, "Encode Another Picture")
        assert items(view, "Form.Dropdown")[0]["defaultValue"] == "css"
        do(p, session, view, "Encode and Copy", svgText=SVG, format="raw")
        assert copied(p) == address(SVG)
    with port("raycast-svg64", data, window(Exception("nothing selected"))) as p:
        _, view = p.open("encode-svg-from-text")
        assert items(view, "Form.TextArea")[0]["defaultValue"] == ""


def test_svg_file(data):
    file = data / "картинка.svg"
    file.write_text(SVG, encoding="utf-8")
    large = data / "large.svg"
    large.write_text("<svg>" + "a" * 1_100_000, encoding="utf-8")
    with port("raycast-svg64", data, window({"files": [str(data / "a.png"), str(file)]})) as p:
        session, view = p.open("encode-svg-from-file")
        assert items(view, "Form.FilePicker")[0]["defaultValue"] == [str(file)]
        encode = action(view, "Encode and Copy")
        p.act(session, encode, svgFile=[], format="raw", error="Choose an SVG file")
        p.act(session, encode, svgFile=[str(large)], format="raw", error="1 MB")
        p.act(session, encode, svgFile=[str(file)], format="markdown")
        assert copied(p) == f"![]({address(SVG)})"


# code-stash

def test_code_stash(data):
    files = data / "files"
    (files / "node_modules").mkdir(parents=True)
    (files / "main.py").write_text("import os\n\ndef main():\n    print('Привет')\n", encoding="utf-8")
    (files / "notes.txt").write_text("plain words", encoding="utf-8")
    (files / "photo.png").write_bytes(b"\x89PNG")
    (files / "node_modules" / "x.js").write_text("hidden", encoding="utf-8")
    with port("code-stash", data, YES) as p:
        session, view = p.open("index")
        p.act(session, action(view, "Export All"), error="nothing to export")
        form = do(p, session, view, "New Snippet")
        save = action(form, "Save Snippet")
        p.act(session, save, title="", code="x", language="detect", error="Enter a title")
        p.act(session, save, title="a", code=" ", language="detect", error="Enter the code")
        view = p.act(session, save, title="Главная 👋", code="fn main() {\n    println!(\"```\");\n}", language="Rust")
        assert titles(view) == ["Главная 👋"] and notice(view) == "Snippet saved"
        do(p, session, view, "Copy Code")
        assert copied(p) == "fn main() {\n    println!(\"```\");\n}"
        shown = do(p, session, view, "Show Snippet")
        assert "````rust" in markdown(shown)
        view = p.act(session, back(shown))
        form = do(p, session, view, "Edit Snippet")
        view = do(p, session, form, "Save Changes", title="Main", code="fn main() {}", language="Rust")
        form = do(p, session, view, "Import Files")
        view = do(p, session, form, "Import", files=[str(files)])
        assert sorted(titles(view)) == ["Main", "main.py", "notes"] and notice(view) == "Imported 2 snippets, left out 1", (titles(view), notice(view))
        assert called(view, "main.py")["accessories"][0]["text"] == "Python"
        view = p.act(session, dropdown(view)["actionId"], value="Rust")
        assert titles(view) == ["Main"]
        for number in ("", " (2)"):
            reply = do(p, session, view, "Export All")
            assert f"{number}.zip in Downloads" in notice(reply), reply
        exported = sorted((home(data) / "Downloads").iterdir())
        assert len(exported) == 2
        with ZipFile(exported[0]) as archive:
            assert sorted(archive.namelist()) == ["Main.txt", "main.py.txt", "notes.txt"]
            assert archive.read("Main.txt") == b"fn main() {}"
        view = do(p, session, view, "Delete Snippet")
        assert len(sent(p, "host.dialog.confirm")) == 1 and "Main" not in titles(view)
    with port("code-stash", data, NO) as p:
        session, view = p.open("index")
        assert len(titles(view)) == 2
        do(p, session, view, "Delete Snippet")
        assert len(sent(p, "host.dialog.confirm")) == 1
        assert len(titles(p.open("index")[1])) == 2


# snippetsurfer

def test_snippets(data):
    first, second = home(data) / "snippets", data / "more"
    (first / "git").mkdir(parents=True)
    second.mkdir()
    undo = "Undo the last commit\n```sh\ngit reset --soft HEAD~1\n```\nDone"
    (first / "git" / "undo.md").write_text(f"---\ntitle: Отмена 👋\ntags: [git]\n---\n{undo}", encoding="utf-8")
    (first / "hello.txt").write_text("Hello", encoding="utf-8")
    (second / "all.yaml").write_text("- title: Loop\n  code: |\n    for x in y:\n  language: python\n", encoding="utf-8")
    settings = {"folderPath": "~/snippets", "secondaryFolderPaths": f"{second}, "}
    with port("snippetsurfer", data, {"host.clipboard.pasteText": {"pasted": True}}) as p:
        session, view = p.open("search-snippets", preferences=settings)
        assert titles(view) == ["hello", "Loop", "Отмена 👋"], titles(view)
        view = p.search(session, "ОТМЕНА reset")
        assert titles(view) == ["Отмена 👋"]
        do(p, session, view, "Copy to Clipboard")
        assert copied(p) == undo
        view = p.search(session, "")
        assert titles(view)[0] == "Отмена 👋"
        do(p, session, view, "Paste to Active App", called(view, "Loop"))
        assert sent(p, "host.clipboard.pasteText") == [{"text": "for x in y:"}]
        view = p.act(session, dropdown(view)["actionId"], value="tag:git")
        assert titles(view) == ["Отмена 👋"]
        do(p, session, view, "Open Snippet Folder")
        assert Path(opened(p)) == first
        assert "Nothing found" in text(p.search(session, "нет такого"))
        (first / "bad.md").write_text("---\ntags: {a: 1}\n---\nx", encoding="utf-8")
        view = p.search(session, "")
        view = do(p, session, view, "Reload Snippets")
        assert "bad.md" in notice(view)
        _, view = p.open("search-snippets", preferences={**settings, "pasteContentScope": "pasteScopeFirstCodeBlock", "primaryAction": "pasteToActiveApp"})
        assert view["actions"][0]["title"] != "Copy to Clipboard"


def test_snippets_without_a_folder(data):
    with port("snippetsurfer", data) as p:
        session, view = p.open("search-snippets")
        assert "Choose your snippet folder" in markdown(view)
        do(p, session, view, "Open Settings")
        assert sent(p, "host.settings.open")
        session, view = p.open("search-snippets", preferences={"folderPath": "~/later"})
        assert "not found" in markdown(view)
        (home(data) / "later").mkdir()
        view = do(p, session, view, "Refresh")
        assert "No snippets yet" in text(view)


# claude-code-config-switcher

LIVE = {"model": "claude-opus-5-6", "env": {"ANTHROPIC_BASE_URL": "https://old.example", "ANTHROPIC_AUTH_TOKEN": "old-key", "OWN": "1"},
        "hooks": {"Stop": []}, "permissions": {"allow": ["Read"]}}


def cc_switch(data):
    folder = home(data) / ".cc-switch"
    folder.mkdir()
    (home(data) / ".claude").mkdir()
    (home(data) / ".claude" / "settings.json").write_text(json.dumps(LIVE), encoding="utf-8")
    (folder / "settings.json").write_text('{"language": "ru", "currentProviderClaude": "old"}', encoding="utf-8")
    with closing(sqlite3.connect(folder / "cc-switch.db")) as db:
        db.execute("""CREATE TABLE providers (id TEXT NOT NULL, app_type TEXT NOT NULL, name TEXT NOT NULL, settings_config TEXT NOT NULL,
            website_url TEXT, category TEXT, created_at INTEGER, sort_index INTEGER, notes TEXT, icon TEXT, icon_color TEXT,
            meta TEXT NOT NULL DEFAULT '{}', is_current BOOLEAN NOT NULL DEFAULT 0, PRIMARY KEY (id, app_type))""")
        rows = [("old", "claude", "Старый", {"env": {"ANTHROPIC_BASE_URL": "https://old.example", "ANTHROPIC_AUTH_TOKEN": "old-key"}}, 1),
                ("new", "claude", "Новый 👋", {"model": "claude-sonnet-5-6", "env": {"ANTHROPIC_BASE_URL": "https://new.example", "ANTHROPIC_API_KEY": SECRET}}, 0),
                ("other", "codex", "Codex", {}, 1)]
        db.executemany("INSERT INTO providers (id, app_type, name, settings_config, created_at, is_current) VALUES (?, ?, ?, ?, 1760000000000, ?)",
                       [(a, b, c, json.dumps(d), e) for a, b, c, d, e in rows])
        db.commit()


def profiles(data, query="SELECT name, settings_config, is_current FROM providers WHERE app_type = 'claude' ORDER BY rowid"):
    with closing(sqlite3.connect(home(data) / ".cc-switch" / "cc-switch.db")) as db:
        return db.execute(query).fetchall()


def live(data):
    return json.loads((home(data) / ".claude" / "settings.json").read_text(encoding="utf-8"))


def backups(data):
    return [file for file in (home(data) / ".claude").iterdir() if ".backup-" in file.name]


def test_switch_profile(data):
    with port("claude-code-config-switcher", data) as p:
        session, view = p.open("switch-profile")
        assert "CC Switch was not found" in markdown(view)
        do(p, session, view, "Get CC Switch")
        cc_switch(data)
        view = do(p, session, view, "Refresh")
        assert sorted(titles(view)) == ["Новый 👋", "Старый"] and "Active" in text(called(view, "Старый"))
        assert {a["title"] for a in view["actions"]} == {"Switch to Profile"}
        no_secret(data, view)
    with port("claude-code-config-switcher", data, NO) as p:
        session, view = p.open("switch-profile")
        do(p, session, view, "Switch to Profile")
        assert live(data) == LIVE and not backups(data) and len(sent(p, "host.dialog.confirm")) == 1
    with port("claude-code-config-switcher", data, YES) as p:
        session, view = p.open("switch-profile")
        view = do(p, session, view, "Switch to Profile")
        assert "Новый" in notice(view) and "Active" in text(called(view, "Новый 👋"))
        assert live(data) == {"hooks": LIVE["hooks"], "permissions": LIVE["permissions"], "model": "claude-sonnet-5-6",
                              "env": {"OWN": "1", "ANTHROPIC_BASE_URL": "https://new.example", "ANTHROPIC_API_KEY": SECRET}}, live(data)
        assert [json.loads(file.read_text(encoding="utf-8")) for file in backups(data)] == [LIVE]
        assert [row[2] for row in profiles(data)] == [0, 1]
        assert profiles(data, "SELECT is_current FROM providers WHERE app_type = 'codex'") == [(1,)]
        chosen = json.loads((home(data) / ".cc-switch" / "settings.json").read_text(encoding="utf-8"))
        assert chosen == {"language": "ru", "currentProviderClaude": "new"}
        # A damaged file of Claude Code is left alone.
        (home(data) / ".claude" / "settings.json").write_text("{broken", encoding="utf-8")
        p.act(session, action(view, "Switch to Profile"), error="not valid JSON")
        assert (home(data) / ".claude" / "settings.json").read_text(encoding="utf-8") == "{broken"
        no_secret(data, view)


def test_manage_profiles(data):
    cc_switch(data)
    with port("claude-code-config-switcher", data, YES) as p:
        session, view = p.open("index")
        form = do(p, session, view, "Create Profile")
        make = action(form, "Create Profile")
        values = {"description": "", "apiKey": SECRET, "keyName": "ANTHROPIC_AUTH_TOKEN", "address": "https://api.example/", "model": "claude-opus-5-6", "otherModel": ""}
        p.act(session, make, **{**values, "name": " "}, error="Enter a name")
        p.act(session, make, **{**values, "name": "x", "address": "ftp://x"}, error="https://")
        p.act(session, make, **{**values, "name": "x", "apiKey": "a b"}, error="key contains")
        view = p.act(session, make, **{**values, "name": "Работа"})
        assert json.loads(profiles(data)[2][1]) == {"model": "claude-opus-5-6", "env": {"ANTHROPIC_BASE_URL": "https://api.example", "ANTHROPIC_AUTH_TOKEN": SECRET}}
        form = do(p, session, view, "Edit Profile", called(view, "Работа"))
        no_secret(data, view, form)
        # An empty key field keeps the saved key.
        view = do(p, session, form, "Save Changes", **{**values, "name": "Работа 2", "apiKey": "", "forgetKey": False, "otherModel": "my-model"})
        name, config, _ = profiles(data)[2]
        assert name == "Работа 2" and json.loads(config)["env"]["ANTHROPIC_AUTH_TOKEN"] == SECRET and json.loads(config)["model"] == "my-model"
        view = do(p, session, view, "Duplicate Profile", called(view, "Работа 2"))
        assert "Работа 2 (Copy)" in titles(view)
        view = do(p, session, view, "Delete Profile", called(view, "Работа 2 (Copy)"))
        assert "Работа 2 (Copy)" not in titles(view) and len(profiles(data)) == 3
        p.act(session, action(view, "Delete Profile", called(view, "Старый")), error="in use")
        assert len(profiles(data)) == 3 and live(data) == LIVE
        no_secret(data, view)


def test_mcp_servers(data):
    file = home(data) / ".claude.json"
    file.write_text(json.dumps({"numStartups": 7, "mcpServers": {"web": {"type": "http", "url": "https://mcp.example/x?key=" + SECRET, "headers": {"Authorization": SECRET}}}, "projects": {"a": 1}}), encoding="utf-8")
    saved = lambda: json.loads(file.read_text(encoding="utf-8"))  # noqa: E731
    with port("claude-code-config-switcher", data, YES) as p:
        session, view = p.open("manage-mcp")
        assert titles(view) == ["web"] and items(view)[0]["subtitle"] == "mcp.example"
        form = do(p, session, view, "Add Server")
        add = action(form, "Add Server")
        values = {"transportType": "stdio", "command": "npx", "args": "-y\n@scope/server", "env": f"TOKEN={SECRET}", "url": "", "headers": "", "enabled": True}
        p.act(session, add, **{**values, "name": "два слова"}, error="letters, digits")
        p.act(session, add, **{**values, "name": "web"}, error="already is a server")
        p.act(session, add, **{**values, "name": "x", "command": ""}, error="Enter the program")
        view = p.act(session, add, **{**values, "name": "files"})
        assert saved()["mcpServers"]["files"] == {"type": "stdio", "command": "npx", "args": ["-y", "@scope/server"], "env": {"TOKEN": SECRET}}
        assert saved()["numStartups"] == 7 and saved()["projects"] == {"a": 1}
        no_secret(data, view)
        view = do(p, session, view, "Turn Off Server", called(view, "files"))
        assert "files" not in saved()["mcpServers"] and "Off" in text(called(view, "files"))
        no_secret(data, view)
    with port("claude-code-config-switcher", data, YES) as p:
        session, view = p.open("manage-mcp")
        view = do(p, session, view, "Turn On Server", called(view, "files"))
        assert saved()["mcpServers"]["files"]["env"] == {"TOKEN": SECRET}
        form = do(p, session, view, "Edit Server", called(view, "files"))
        assert SECRET not in text(form) and "TOKEN" in text(form)
        view = do(p, session, form, "Save Changes", **{**values, "name": "files2", "env": "MORE=1"})
        assert "files" not in saved()["mcpServers"] and saved()["mcpServers"]["files2"]["env"] == {"TOKEN": SECRET, "MORE": "1"}
        view = do(p, session, view, "Delete Server", called(view, "files2"))
        assert list(saved()["mcpServers"]) == ["web"] and titles(view) == ["web"]
        file.write_text("[]", encoding="utf-8")
        _, view = p.open("manage-mcp")
        assert "not valid JSON" in markdown(view).replace("\\", "")


# nuxt

UI_LIST = """# Nuxt UI
- [Button](https://ui.nuxt.com/raw/docs/components/button.md): A button element
- [InputMenu](https://ui.nuxt.com/raw/docs/components/input-menu.md): Привет
"""
DOCS_LIST = """- [Introduction](https://nuxt.com/raw/docs/4.x/getting-started/introduction.md): Goal of Nuxt
- [useFetch](https://nuxt.com/raw/docs/4.x/api/composables/use-fetch.md): Fetch data
"""
MODULES = {"modules": [{"name": "a11y", "npm": "@nuxt/a11y", "description": "Hints 👋", "category": "Devtools", "github": "https://github.com/nuxt/a11y"},
                       {"name": "content", "npm": "@nuxt/content", "category": "CMS"}]}


def nuxt_site(mood):
    def routes(method, host, path, query, headers, body):
        if mood.get("status"):
            return mood["status"], mood.get("body", "x")
        return {("ui.nuxt.com", "/llms.txt"): (200, UI_LIST), ("nuxt.com", "/llms.txt"): (200, DOCS_LIST),
                ("api.nuxt.com", "/modules"): (200, MODULES),
                ("ui.nuxt.com", "/raw/docs/components/button.md"): (200, "# Button"),
                ("nuxt.com", "/raw/docs/4.x/getting-started/introduction.md"): (200, "<html>")}.get((host, path), (404, ""))
    return routes


def test_nuxt_lists(data):
    mood = {"status": 503}
    with web(nuxt_site(mood)) as (origin, seen), port("nuxt", data, origin=origin) as p:
        session, view = p.open("search-components")
        assert "having problems" in text(view) and view["root"]["props"]["__hasServerSearch"]
        mood.update(status=200, body="<html>")
        view = do(p, session, view, "Refresh")
        assert "not with the expected list" in text(view)
        mood.clear()
        view = do(p, session, view, "Refresh")
        assert titles(view)[:2] == ["Button", "InputMenu"]
        view = p.search(session, "ubutton")
        assert titles(view) == ["Button"]
        do(p, session, view, "Open Theme Documentation")
        assert opened(p) == "https://ui.nuxt.com/docs/components/button#theme"
        do(p, session, view, "Copy Component Markdown")
        assert copied(p) == "# Button"
        do(p, session, view, "Copy Component Name")
        assert copied(p) == "UButton"
        view = p.search(session, "нет 👋")
        assert titles(view) == [] and "Nothing found" in text(view)
        count = len(seen)
        p.search(session, "input")
        assert len(seen) == count, "typing must not load the list again"

        session, view = p.open("search-nuxt-docs")
        assert titles(view, "List.Section") == ["Getting Started", "API › Composables"]
        do(p, session, view, "Open Page")
        assert opened(p) == "https://nuxt.com/docs/4.x/getting-started/introduction"
        p.act(session, action(view, "Copy Page Markdown"), error="no Markdown version")

        session, view = p.open("search-modules")
        assert titles(view) == ["a11y", "content"]
        do(p, session, view, "Copy Install Command")
        assert copied(p) == "npx nuxt module add a11y"
        do(p, session, view, "Open GitHub")
        assert opened(p) == "https://github.com/nuxt/a11y"
        view = p.act(session, dropdown(view)["actionId"], value="CMS")
        assert titles(view) == ["content"]


def test_nuxt_theme(data):
    with web(nuxt_site({})) as (origin, _):
        with port("nuxt", data, window({"text": "<UInputMenu v-model='x'>"}), origin) as p:
            p.open("search-component-theme", arguments={"componentName": "button"})
            assert opened(p).endswith("/components/button#theme") and not sent(p, "host.selection.read")
            p.open("search-component-theme")
            assert opened(p).endswith("/components/input-menu#theme")
            p.open("search-component-theme", arguments={"componentName": "Кнопка"}, error="no component named")
        with port("nuxt", data, window({"text": ""}), origin) as p:
            p.open("search-component-theme", error="Type the name of a component")
            assert [call["visible"] for call in sent(p, "host.window.visibility")] == [False, True]


def test_nuxt_create(data):
    project, own = data / "проект", data / "templates"
    (project / "app").mkdir(parents=True)
    (own / "components").mkdir(parents=True)
    (own / "components" / "card.vue").write_text("<template>Карта</template>", encoding="utf-8")
    with port("nuxt", data, {"host.shell.reveal": {"revealed": True}}) as p:
        settings = {"customTemplatesPath": str(own)}
        session, view = launch(p, "quick-create", {"type": "page", "projectPath": str(project)}, settings)
        fields = {props["id"]: props for kind in ("Form.Dropdown", "Form.FilePicker") for props in items(view, kind)}
        assert fields["type"]["defaultValue"] == "page" and fields["projectPath"]["defaultValue"] == [str(project)]
        make = action(view, "Create File")
        values = {"type": "component", "template": "default", "name": "user card", "projectPath": [str(project)]}
        p.act(session, make, **values, error="not a Nuxt project")
        (project / "nuxt.config.ts").write_text("export default {}", encoding="utf-8")
        for name in ("../../x", "", "Имя"):
            p.act(session, make, **{**values, "type": "page", "name": name}, error="name")
        view = p.act(session, make, **values)
        made = project / "app" / "components" / "UserCard.vue"
        assert "UserCard" in made.read_text(encoding="utf-8") and notice(view) == "Component created"
        do(p, session, view, "Open File")
        assert Path(opened(p)).samefile(made)
        do(p, session, view, "Show in Folder")
        assert Path(sent(p, "host.shell.reveal")[0]["path"]).samefile(made)
        view = do(p, session, view, "Create Another File")
        made.write_text("mine", encoding="utf-8")
        make = action(view, "Create File")
        p.act(session, make, **values, error="already exists")
        assert made.read_text(encoding="utf-8") == "mine"
        p.act(session, make, **{**values, "template": "component:card", "name": ""})
        assert (project / "app" / "components" / "Card.vue").read_text(encoding="utf-8") == "<template>Карта</template>"
        session, view = p.open("quick-create")
        do(p, session, view, "Create File", **{**values, "type": "api", "name": "users/[id].get"})
        assert (project / "server" / "api" / "users" / "[id].get.ts").is_file()


def menu(p):
    return sent(p, "host.tray.set")[-1]


def entry(p, *path):
    """An entry of the menu by the starts of its titles."""
    rows = menu(p)["items"]
    for depth, title in enumerate(path):
        item = next((item for item in rows if item["title"].startswith(title)), None)
        assert item, f"No {title!r} in {[row['title'] for row in rows]}"
        rows = item.get("items", [])
    return item["id"]


def click(p, key, *path, **more):
    p.request("background.event", resourceId=key, actionId=entry(p, *path), **more)


def test_nuxt_servers(data):
    project = data / "shop"
    project.mkdir()
    (project / "package.json").write_text(json.dumps({"name": "Магазин", "version": "1.2.0", "repository": "github:me/shop"}), encoding="utf-8")
    servers = data / "servers.json"
    server = {"pid": 4242, "port": 3000, "started": 9, "command": ["node", "/x/node_modules/.bin/nuxt", "dev"], "folder": str(project), "memory": 50 * 1024 * 1024}
    foreign = {"pid": 77, "port": 3001, "started": 9, "command": ["python", "server.py"], "folder": str(data), "memory": 1}
    servers.write_text(json.dumps([server, foreign]), encoding="utf-8")
    key, env = "nuxt-dev-server", {"TEZBAR_PORT_FIXTURE_SERVERS": str(servers)}
    with port("nuxt", data, {**TRAY, **NO}, **env) as p:
        p.open(key)
        assert menu(p)["title"] == "1" and "server.py" not in text(menu(p)) and "Memory: 50 MB" in text(menu(p))
        click(p, key, "Магазин", "Open in Browser")
        assert opened(p) == "http://localhost:3000/"
        click(p, key, "Магазин", "Open Repository")
        assert opened(p) == "https://github.com/me/shop"
        click(p, key, "Магазин", "Create Page")
        assert sent(p, "host.window.launchCommand") == [{"commandName": "quick-create", "launchContext": {"type": "page", "projectPath": str(project)}}]
        click(p, key, "Магазин", "Stop Server")
        assert len(json.loads(servers.read_text(encoding="utf-8"))) == 2
    with port("nuxt", data, {**TRAY, **YES}, **env) as p:
        p.request("background.activate", key=key, data={})
        old = entry(p, "Магазин", "Stop Server")
        # Another process got the same id in the meantime.
        servers.write_text(json.dumps([{**server, "started": 10}, foreign]), encoding="utf-8")
        p.request("background.event", resourceId=key, actionId=old, error="no longer running")
        click(p, key, "Refresh")
        click(p, key, "Магазин", "Stop Server")
        assert [row["pid"] for row in json.loads(servers.read_text(encoding="utf-8"))] == [77]
        assert menu(p)["title"] == "" and entry(p, "No Nuxt servers")
        servers.write_text("broken", encoding="utf-8")
        click(p, key, "Refresh")
        assert entry(p, "The running programs cannot be listed")
        click(p, key, "Remove This Item")
        assert sent(p, "host.tray.remove") and sent(p, "host.background.release")


# sourcegraph

SERVER = {"customInstance": "https://code.example/", "customInstanceToken": SECRET}
FILE = "github.com/a/b"


def events(*all_events):
    return "".join(f"event: {name}\ndata: {json.dumps(value)}\n\n" for name, value in all_events)


MATCHES = [
    {"type": "content", "repository": FILE, "path": "src/главный.rs", "branches": [""], "chunkMatches": [{"content": "fn привет() {}", "contentStart": {"line": 4}}]},
    {"type": "path", "repository": FILE, "path": "README.md"},
    {"type": "repo", "repository": FILE, "description": "Tools 👋", "repoStars": 1234},
    {"type": "commit", "repository": FILE, "oid": "abc123", "message": "Fix it\n\nLong story", "authorName": "Ann"},
    {"type": "symbol", "repository": FILE, "path": "a.go", "symbols": [{"url": f"/{FILE}/-/blob/a.go?L3:1", "name": "Main", "kind": "FUNCTION", "containerName": "pkg"}]},
]


def sourcegraph(mood):
    """Answers for both the own server and the public one; `mood` steers and records them."""
    def graphql(query, variables):
        mood.setdefault("asked", []).append((query, variables))
        if "File(" in query:
            return {"repository": {"commit": {"blob": mood.get("blob", {"content": "# Title\n![x](https://track.example/x.png)", "binary": False, "byteSize": 40})}}}
        if "BatchChanges" in query:
            return {"batchChanges": {"nodes": [{"id": "B1", "url": "/users/ann/batch-changes/fix", "name": "fix", "state": "OPEN", "updatedAt": "2026-12-01T00:00:00Z",
                    "namespace": {"id": "N1", "namespaceName": "ann"}, "creator": {"username": "ann", "displayName": "Анна"}, "changesetsStats": {"open": 1, "failed": 1}}]}}
        if "query Changesets" in query:
            external = {"__typename": "ExternalChangeset", "repository": {"name": FILE}, "externalURL": {"url": "https://github.com/a/b/pull/7"}, "externalID": "7"}
            return {"batchChange": {"changesets": {"nodes": [
                {**external, "id": "C1", "state": "OPEN", "title": "Правка", "reviewState": "APPROVED", "checkState": "PASSED"},
                {**external, "id": "C2", "state": "FAILED", "title": "Broken", "externalURL": None},
                {"__typename": "HiddenExternalChangeset", "id": "C3", "state": "UNPUBLISHED"}]}}}
        if "mutation" in query:
            return {"done": {"id": "x"}}
        note = lambda key, at, **more: {"id": key, "severity": "WARNING", "title": f"Note {key}", "message": "Текст 👋", "href": "/x?y=1", "lastOccurredAt": at, **more}  # noqa: E731
        gone = {variables["id"] for asked, variables in mood["asked"] if "mutation Dismiss" in asked}
        if "SiteNotifications" in query:
            return {"site": {"notifications": {"totalCount": 1, "nodes": [note("site", "2026-12-03T00:00:00Z")]}}}
        own = [n for n in (note("one", "2026-12-01T00:00:00Z"), note("two", "2026-12-02T00:00:00Z", href="javascript:alert(1)")) if n["id"] not in gone]
        user = {"permissions": {"nodes": [{"displayName": "NOTIFICATIONS#READ"}] if mood.get("admin") else []}}
        if variables["personal"]:
            user["notifications"] = {"totalCount": len(own), "nodes": own}
        return {"currentUser": user}

    def routes(method, host, path, query, headers, body):
        headers = {name.lower(): value for name, value in headers.items()}
        if mood.get("status"):
            return mood["status"], "no " + SECRET
        if host == "code.example":
            assert headers.get("authorization") == f"token {SECRET}", headers
        else:
            assert "authorization" not in headers and len(headers["x-sourcegraph-actor-anonymous-uid"]) == 36, headers
        if path == "/.api/search/stream":
            mood.setdefault("searches", []).append({name: values[0] for name, values in parse_qs(query).items()})
            return 200, mood.get("stream", ""), {"Content-Type": "text/event-stream"}
        if path == "/.api/graphql":
            wanted = json.loads(body)
            return 200, mood.get("reply") or {"data": graphql(wanted["query"], wanted["variables"])}
        if path == "/__version":
            return 200, mood.get("version", "8.3.0")
        if path.startswith("/.api/deepsearch/v1"):
            return mood["deep"](method, path.removeprefix("/.api/deepsearch/v1"), json.loads(body) if body else None)
        return 404, "?"
    return routes


def test_public_search(data):
    mood = {"stream": events(("matches", MATCHES), ("progress", {"matchCount": 1500, "durationMs": 1234}), ("done", {}))}
    with web(sourcegraph(mood)) as (origin, _), port("sourcegraph", data, YES, origin) as p:
        settings = {"customInstance": "x", "cloudDefaultContext": "global"}
        session, view = p.open("searchDotCom", preferences=settings)
        assert view["root"]["props"]["searchText"] == "context:global " and "searches" not in mood
        view = p.search(session, "context:global привет & мир")
        assert mood["searches"] == [{"q": "context:global привет & мир", "v": "V3", "t": "standard", "display": "1500"}]
        assert titles(view)[:5] == ["src/главный.rs", "README.md", FILE, "Fix it", "a.go"], titles(view)
        assert titles(view, "List.Section")[0] == "1,500 results in 1.2 s"
        rows = items(view)
        do(p, session, view, "Copy Link", rows[3])
        assert copied(p) == f"https://sourcegraph.com/{FILE}/-/commit/abc123"
        # Lines of a file.
        lines = do(p, session, view, "View Result", rows[0])
        assert titles(lines) == ["fn привет() {}"] and items(lines)[0]["accessories"][0]["text"] == "Line 5"
        do(p, session, lines, "Open This Place in Browser")
        assert unquote(opened(p)) == f"https://sourcegraph.com/{FILE}/-/blob/src/главный.rs?L5"
        view = p.act(session, back(lines))
        assert len(mood["searches"]) == 1, "going back must not search again"
        # A README without its pictures.
        shown = do(p, session, view, "View Result", items(view)[2])
        assert "# Title" in markdown(shown) and "![" not in markdown(shown).replace("!\\[", "")
        assert mood["asked"][-1][1] == {"repo": FILE, "rev": "HEAD", "path": "README.md"}
        mood["blob"] = {"content": "", "binary": True, "byteSize": 9}
        view = p.act(session, back(shown))
        assert "binary" in markdown(do(p, session, view, "View Result", items(view)[1]))


def test_search_patterns_and_history(data):
    mood = {"stream": events(("matches", MATCHES), ("progress", {"matchCount": 6, "durationMs": 10}), ("done", {}))}
    with web(sourcegraph(mood)) as (origin, _), port("sourcegraph", data, YES, origin) as p:
        session, view = p.open("searchInstance", preferences=SERVER)
        view = p.search(session, "foo")
        view = p.act(session, dropdown(view)["actionId"], value="regexp")
        assert [search["t"] for search in mood["searches"]] == ["standard", "regexp"]
        view = do(p, session, view, "Search in This File", items(view)[1])
        assert view["root"]["props"]["searchText"] == mood["searches"][-1]["q"] == "r:^github\\.com/a/b$ f:^README\\.md$ "
        do(p, session, view, "Show Recent Searches")
        assert sent(p, "host.window.launchCommand")[-1]["commandName"] == "searchHistoryInstance"
        no_secret(data, view)

        session, view = p.open("searchHistoryInstance", preferences=SERVER)
        assert titles(view) == ["r:^github\\.com/a/b$ f:^README\\.md$", "foo"], titles(view)
        do(p, session, view, "Search Again", items(view)[1])
        asked = sent(p, "host.window.launchCommand")[-1]
        assert asked["commandName"] == "searchInstance" and asked["launchContext"]["search"]["query"] == "foo"
        count = len(mood["searches"])
        launch(p, "searchInstance", asked["launchContext"], SERVER)
        assert mood["searches"][count:] == [{"q": "foo", "v": "V3", "t": "regexp", "display": "1500"}]
        view = do(p, session, view, "Remove from History", items(view)[0])
        assert len(titles(view)) == 2 and notice(view) == "Search removed"
        view = do(p, session, view, "Clear History")
        assert "No searches yet" in text(view)
        assert "No searches yet" in text(p.open("searchHistoryDotCom", preferences=SERVER)[1])


def test_search_suggestions_and_failures(data):
    nothing = events(("progress", {"matchCount": 0, "durationMs": 5, "skipped": [{"title": "3 missing"}]}), ("filters", [{"value": "lang:go", "count": 4}]),
                     ("alert", {"title": "Nothing", "proposedQueries": [{"description": "Without quotes", "query": "bar"}]}), ("done", {}))
    mood = {"stream": nothing}
    with web(sourcegraph(mood)) as (origin, _), port("sourcegraph", data, origin=origin) as p:
        session, _ = p.open("searchInstance", preferences=SERVER)
        view = p.search(session, "foo")
        assert {"bar", "Add lang:go", "3 missing", "Nothing"} <= set(titles(view)), titles(view)
        mood["stream"] = events(("matches", MATCHES[:1]), ("done", {}))
        view = do(p, session, view, "Use This Query", called(view, "Add lang:go"))
        assert mood["searches"][-1]["q"] == "foo lang:go" and titles(view)[0] == "src/главный.rs"
        for broken, said in ((events(("error", {"message": "bad regexp"})), "bad regexp"), (events(("matches", [])), "ended before"), ("<html>", "ended before")):
            mood["stream"] = broken
            view = p.search(session, said)
            assert said in text(view) and view["root"]["props"]["__hasServerSearch"], said
        mood["status"] = 429
        view = p.search(session, "x")
        assert "limiting" in text(view)
        mood["status"] = 401
        view = do(p, session, view, "Refresh")
        assert "did not accept your access token" in markdown(view)
        no_secret(data, view)
        mood.update(status=None, stream=events(("matches", MATCHES[:1]), ("done", {})))
        view = do(p, session, view, "Refresh")
        assert titles(view)[0] == "src/главный.rs"
        p.search(session, LONG[:3000])


def test_sourcegraph_setup(data):
    with port("sourcegraph", data) as p:
        for command in ("deepSearchInstance", "deepSearchConversationsInstance", "searchInstance", "notificationsInstance", "manageBatchChangesInstance"):
            session, view = p.open(command, preferences={"customInstance": "code.example"})
            assert "Add an access token" in markdown(view), command
        do(p, session, view, "Create Token in Browser")
        assert opened(p) == "https://code.example/user/settings/tokens/new"
        do(p, session, view, "Open Settings")
        assert sent(p, "host.settings.open")
        _, view = p.open("searchInstance", preferences={"customInstance": "", "customInstanceToken": SECRET})
        assert "Enter the address" in markdown(view)
        _, view = p.open("searchInstance", preferences={**SERVER, "customInstanceProxy": "http://127.0.0.1:1"})
        assert "Unix socket" in markdown(view)
        session, view = p.open("notificationsInstance", preferences=SERVER)
        assert "Could not reach" in markdown(view)


@windows_only
def test_proxy_needs_a_mac(data):
    with port("sourcegraph", data) as p:
        _, view = p.open("searchInstance", preferences={**SERVER, "customInstanceProxy": "~/a.sock"})
        assert "only on a Mac" in markdown(view)


@mac_only
def test_search_through_a_socket(data):
    # The path of a socket may have about 100 characters, so it gets a folder with a short name.
    with tempfile.TemporaryDirectory(prefix="tz") as folder:
        asked = []

        class Handler(socketserver.StreamRequestHandler):
            def handle(self):
                asked.append(self.rfile.readline())
                while self.rfile.readline().strip():
                    pass
                body = events(("matches", MATCHES[:1]), ("done", {})).encode()
                self.wfile.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: %d\r\n\r\n" % len(body) + body)

        with socketserver.UnixStreamServer(f"{folder}/s", Handler) as server:
            Thread(target=server.serve_forever, daemon=True).start()
            with port("sourcegraph", data) as p:
                session, _ = p.open("searchInstance", preferences={**SERVER, "customInstanceProxy": f"unix://{folder}/s"})
                assert titles(p.search(session, "foo"))[0] == "src/главный.rs" and asked
            server.shutdown()


def test_deep_search(data):
    question = {"id": 1, "question": "Как это работает?", "status": "processing", "created_at": "2026-12-01T00:00:00Z", "turns": [{"role": "assistant", "reasoning": "Reading"}]}
    conversation = {"id": 5, "read_token": "tok", "updated_at": "2026-12-01T00:00:00Z", "questions": [question]}
    other = {"id": 6, "read_token": "tok2", "title": "Two questions", "questions": [{**question, "status": "completed", "answer": "A"}, {**question, "question": "Second", "status": "completed", "answer": "B"}]}
    mood, posted, deleted = {}, [], []

    def deep(method, rest, body):
        if method == "POST":
            posted.append(body)
            return 200, conversation
        if method == "DELETE":
            deleted.append(rest)
            return 204, ""
        if rest:
            return 200, {"/5": conversation, "/6": other}[rest]
        return 200, {"conversations": [c for c in (conversation, other) if f"/{c['id']}" not in deleted]}

    mood["deep"] = deep
    with web(sourcegraph(mood)) as (origin, seen), port("sourcegraph", data, YES, origin) as p:
        session, view = p.open("deepSearchInstance", preferences=SERVER)
        ask = action(view, "Ask Deep Search")
        p.act(session, ask, question=" ", error="Enter a question")
        assert not posted
        assert p.refresh(session)["mode"] == "unchanged"
        view = p.act(session, ask, question="Как это работает?")
        assert posted == [{"question": "Как это работает?"}] and "Reading" in markdown(view)
        p.act(session, ask, question="Как это работает?")
        assert len(posted) == 1, "a second press must not ask again"
        assert p.refresh(session)["mode"] == "unchanged"
        mood["status"] = 500
        for _ in range(4):
            assert p.refresh(session)["mode"] == "unchanged"
        assert "having problems" in markdown(p.refresh(session))
        mood["status"] = None
        question.update(status="completed", answer="See ![x](https://track.example) **auth**", sources=[{"type": "file", "link": "/a/b", "label": "b.rs"}])
        view = do(p, session, view, "Refresh")
        assert "**auth**" in markdown(view) and "![" not in markdown(view)
        assert "https://code.example/a/b" in text(view)
        count = len(seen)
        assert p.refresh(session)["mode"] == "unchanged" and len(seen) == count, "a finished answer is not asked for again"
        do(p, session, view, "Continue in Browser")
        assert opened(p) == "https://code.example/deepsearch/tok"
        do(p, session, view, "Copy Answer")
        assert "**auth**" in copied(p)

        session, view = p.open("deepSearchConversationsInstance", preferences=SERVER)
        assert titles(view) == ["Как это работает?", "Two questions"]
        view = do(p, session, view, "Open", items(view)[1])
        assert titles(view) == ["Как это работает?", "Second"]
        view = do(p, session, view, "Open Question", items(view)[1])
        assert markdown(view) == "B"
        view = p.act(session, back(view))
        view = p.act(session, back(view))
        view = do(p, session, view, "Delete Conversation", items(view)[0])
        assert deleted == ["/5"] and titles(view) == ["Two questions"] and notice(view) == "Conversation deleted"
        no_secret(data, view)


def test_batch_changes(data):
    mood = {}
    with web(sourcegraph(mood)) as (origin, _):
        with port("sourcegraph", data, YES, origin) as p:
            session, view = p.open("manageBatchChangesInstance", preferences=SERVER)
            assert titles(view)[0] == "ann / fix" and "1 open, 1 failed" in text(items(view)[0])
            view = do(p, session, view, "View Changesets")
            assert mood["asked"][-1][1] == {"namespace": "N1", "name": "fix"}
            assert titles(view) == ["Правка", "Broken", "Changeset without a title"]
            form = do(p, session, view, "Merge Changeset")
            assert items(form, "Form.Checkbox")[0]["defaultValue"] is True
            view = do(p, session, form, "Merge Changeset", squash=False)
            merged = next(variables for query, variables in mood["asked"] if "mergeChangesets" in query)
            assert merged == {"batchChange": "B1", "changeset": "C1", "squash": False} and "being merged" in notice(view)
            view = do(p, session, view, "Retry Changeset")
            assert "tried again" in notice(view)
            view = do(p, session, view, "Publish Changeset")
            changed = [variables for query, variables in mood["asked"] if query.startswith("mutation")]
            assert changed[1:] == [{"changeset": "C2"}, {"batchChange": "B1", "changeset": "C3"}] and len(sent(p, "host.dialog.confirm")) == 3
            mood["reply"] = {"data": None, "errors": [{"message": "not allowed"}]}
            p.act(session, action(view, "Publish Changeset"), error="not allowed")
            mood["reply"] = None
            view = p.act(session, back(view))
            assert titles(view)[0] == "ann / fix"
        mood["asked"] = []
        with port("sourcegraph", data, NO, origin) as p:
            session, view = p.open("manageBatchChangesInstance", preferences=SERVER)
            view = do(p, session, view, "View Changesets")
            do(p, session, view, "Publish Changeset")
            assert not any("mutation" in query for query, _ in mood["asked"]) and sent(p, "host.dialog.confirm")


def test_notifications(data):
    mood = {"version": "8.2.0"}
    with web(sourcegraph(mood)) as (origin, _), port("sourcegraph", data, origin=origin) as p:
        session, view = p.open("notificationsInstance", preferences=SERVER)
        assert "8.3 or newer" in markdown(view).replace("\\", "")
        mood["version"] = "8.4.1"
        view = do(p, session, view, "Refresh")
        assert titles(view) == ["Note two", "Note one"]
        assert "javascript" not in text(view)
        do(p, session, view, "Open in Browser", items(view)[1])
        assert opened(p) == "https://code.example/x?y=1"
        view = p.act(session, dropdown(view)["actionId"], value="site")
        assert "only for administrators" in text(view)
        mood["admin"] = True
        view = p.act(session, dropdown(view)["actionId"], value="all")
        assert titles(view) == ["Note site", "Note two", "Note one"]
        view = do(p, session, view, "Dismiss", items(view)[1])
        assert titles(view) == ["Note site", "Note one"] and notice(view) == "Notification dismissed"
        mood["status"] = 502
        p.act(session, action(view, "Dismiss"), error="having problems")
        no_secret(data, view)


def test_notifications_menu(data):
    mood, key = {}, "notificationsMenuBarInstance"
    with web(sourcegraph(mood)) as (origin, _):
        with port("sourcegraph", data, TRAY, origin) as p:
            p.open(key, preferences=SERVER)
            assert menu(p)["title"] == "2" and SECRET not in text(menu(p)) + text(sent(p, "host.background.retain"))
            assert {item.get("commandName") for item in menu(p)["items"]} >= {"notificationsInstance"}
            click(p, key, "Note one", "Open in Browser")
            assert opened(p) == "https://code.example/x?y=1"
            click(p, key, "Note one", "Dismiss")
            assert menu(p)["title"] == "1"
            mood["status"] = 503
            click(p, key, "Refresh")
            assert menu(p)["title"] == "" and entry(p, "The Sourcegraph server is having problems")
            click(p, key, "Extension Settings")
        no_secret(data)
        mood["status"] = None
        with port("sourcegraph", data, TRAY, origin) as p:
            p.request("background.activate", key=key, data={})
            assert menu(p)["title"] == "1"
            click(p, key, "Remove This Item")
            assert sent(p, "host.tray.remove")
        with port("sourcegraph", data, TRAY, origin) as p:
            p.open(key, preferences={"customInstance": "code.example"})
            assert entry(p, "Add an access token")


if __name__ == "__main__":
    run(globals())
