"""Protocol tests for the notes-and-home lane. Run through tools/verify.py."""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta
import json
from pathlib import Path
import sqlite3
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "sk-test-SECRET-123"
LONG = "ю" * 30_000


class Host:
    """Synthetic host effects. Nothing here reaches the real clipboard, browser or screen."""

    def __init__(self, confirm=True, clipboard="", apps=()):
        self.confirm, self.asked, self.opened, self.copied, self.settings = confirm, [], [], [], []
        self.hidden, self.menus, self.removed, self.with_app, self.picture = [], [], [], [], ""
        self.effects = {
            "host.dialog.confirm": self._confirm,
            "host.clipboard.read": lambda p: {"data": self.picture} if p["format"] == "image" else {"text": clipboard},
            "host.clipboard.write": lambda p: self.copied.append(p["text"]) or True,
            "host.shell.open": lambda p: self.opened.append(p["target"]) or True,
            "host.shell.openWithApp": lambda p: self.with_app.append(p) or True,
            "host.settings.open": lambda p: self.settings.append(p) or {},
            "host.window.visibility": lambda p: self.hidden.append(p) or True,
            "host.apps.list": lambda _: [{"name": name, "path": f"/apps/{name}"} for name in apps],
            "host.tray.set": lambda p: self.menus.append(p) or {"ok": True},
            "host.tray.remove": lambda p: self.removed.append(p) or True,
            "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
            "host.background.release": lambda _: True,
        }

    def _confirm(self, params):
        self.asked.append(params)
        return {"response": 1 if self.confirm else 0}


class Server:
    """Answers `"METHOD path"` from a dictionary; a value may be a function of (query, body)."""

    def __init__(self, answers):
        self.answers, self.seen = answers, []

    def __call__(self, method, host, path, query, headers, body):
        try:
            data = json.loads(body) if body else None
        except ValueError:
            data = body
        headers = {k.lower(): v for k, v in headers.items()}
        query = {k: v[0] for k, v in parse_qs(query).items()}
        self.seen.append((f"{method} {path}", host, query, headers, data))
        answer = self.answers.get(f"{method} {path}", (404, {"message": f"no route {path}"}))
        return answer(query, data) if callable(answer) else answer

    def sent(self, call):
        return [entry[4] for entry in self.seen if entry[0] == call]

    def last(self, call):
        return next(entry for entry in reversed(self.seen) if entry[0] == call)


def port(slug, data, host, origin=None, env=None):
    return Port(BINS, LANE, slug, data, host.effects, origin, env)


@contextmanager
def ready(slug, data, answers, host=None, env=None):
    server, host = Server(answers), host or Host()
    with web(server) as (origin, _), port(slug, data, host, origin, env) as p:
        yield p, server, host


def shown(view):
    return json.dumps(view, ensure_ascii=False).replace("\\\\", "").replace("\\n", "\n")


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id") == name)


def item(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def said(reply):
    return reply["effects"][0]["title"]


def choose(p, session, view, value):
    return p.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def back(p, session, view):
    return p.act(session, view["root"]["props"]["backActionId"])


def needs_setup(slug, command, data, preferences, words):
    host = Host()
    with port(slug, data, host) as p:
        session, view = p.open(command, preferences=preferences)
        assert words in shown(view), view
        p.act(session, action(view, "Open Settings"))
        assert host.settings == [{"section": "extensions"}]


FAILURES = [((401, "no"), "did not accept"), ((404, {"message": f"bad {SECRET}"}), "could not find"),
            ((429, "", {"Retry-After": "7"}), "7 s"), ((503, "<html>down</html>"), "having problems"),
            ((200, "not json"), "could not be read"), ((302, "", {"Location": "https://evil.example"}), "redirected")]


def recovery(slug, command, data, preferences, route, good, sign, failures=None):
    """Every kind of failure is readable, hides the key, and Refresh recovers from it."""
    failures = failures or FAILURES
    with ready(slug, data, {**good, route: failures[0][0]}) as (p, server, _):
        session, view = p.open(command, preferences=preferences)
        for answer, words in failures:
            server.answers[route] = answer
            view = p.act(session, action(view, "Refresh"))
            assert words in shown(view), (words, view)
            assert SECRET not in shown(view) and "<html>" not in shown(view)
        server.answers[route] = good[route]
        view = p.act(session, action(view, "Refresh"))
        assert sign in shown(view), view


def offline(slug, command, data, preferences):
    with port(slug, data, Host(), "http://127.0.0.1:9") as p:
        _, view = p.open(command, preferences=preferences)
        assert "Check your connection" in shown(view) or "did not answer" in shown(view), view
        action(view, "Refresh")


# ---------------------------------------------------------------- evernote


def library(folder):
    folder.mkdir()
    db = sqlite3.connect(folder / "User1+RemoteGraph.sql")
    db.executescript("""
        CREATE TABLE Nodes_Notebook(id TEXT, label TEXT);
        CREATE TABLE Nodes_Note(id TEXT, updated INTEGER, source_URL TEXT, label TEXT, snippet TEXT, owner INTEGER,
                                shardId TEXT, deleted INTEGER, parent_Notebook_id TEXT);
        CREATE TABLE Nodes_Task(id TEXT, dueDate INTEGER, status TEXT, label TEXT, updated INTEGER, parent_Note_id TEXT);
    """)
    db.execute("INSERT INTO Nodes_Notebook VALUES ('nb', 'Кухня')")
    note = "INSERT INTO Nodes_Note VALUES (?,?,?,?,?,?,?,?,?)"
    db.execute(note, ("n-1", 1_700_000_000_000, "https://example.com/soup", "Рецепт борща 🍲", "свёкла\nи капуста", 42, "s7", None, "nb"))
    db.execute(note, ("n-2", 1_600_000_000_000, "javascript:alert(1)", None, LONG, 42, "s7", None, None))
    db.execute(note, ("n-3", 1_700_000_000_001, None, "Deleted", "", 42, "s7", 1, None))
    db.execute("INSERT INTO Nodes_Task VALUES ('t1', 1700000000000, 'open', 'Купить свёклу', 5, 'n-1')")
    db.execute("INSERT INTO Nodes_Task VALUES ('t2', NULL, NULL, 'Call', 9, NULL)")
    db.execute("INSERT INTO Nodes_Task VALUES ('t3', NULL, 'completed', 'Done one', 7, 'n-1')")
    db.commit()
    db.close()


def test_evernote_notes(data):
    library(data / "lib")
    host = Host()
    with port("evernote", data / "d", host, env={"TEZBAR_W14_EVERNOTE": str(data / "lib")}) as p:
        session, view = p.open("search-notes")
        assert titles(view) == ["Рецепт борща 🍲", "Untitled"], view
        first, second = items(view)
        assert first["subtitle"].startswith("Кухня · свёкла и")
        p.act(session, first["actionIds"][0])
        p.act(session, action(view, "Open Source", first))
        assert host.opened == ["evernote:///view/42/s7/n-1/n-1", "https://example.com/soup"], host.opened
        assert not any(a["title"] == "Open Source" and a["id"] in second["actionIds"] for a in view["actions"])
        assert titles(p.search(session, "БОРЩ кух")) == ["Рецепт борща 🍲"]
        assert "Nothing found" in shown(p.search(session, "' OR 1=1 --"))


def test_evernote_tasks(data):
    library(data / "lib")
    host = Host()
    with port("evernote", data / "d", host, env={"TEZBAR_W14_EVERNOTE": str(data / "lib")}) as p:
        session, view = p.open("search-tasks")
        assert titles(view) == ["Call", "Купить свёклу"], view
        task = item(view, "Купить свёклу")
        assert "Due 2023-11-1" in shown(task["accessories"]) and task["subtitle"] == "Рецепт борща 🍲"
        p.act(session, action(view, "Open in Evernote", task))
        assert host.opened == ["evernote:///view/42/s7/n-1/n-1"]
        host.effects["host.shell.open"] = RuntimeError("no app")
        p.act(session, action(view, "Open in Evernote", task), error="Is it installed?")


def test_evernote_without_the_app_then_with_it(data):
    host = Host()
    with port("evernote", data / "d", host, env={"TEZBAR_W14_EVERNOTE": str(data / "lib")}) as p:
        session, view = p.open("search-notes")
        assert "No Evernote notes on this computer" in shown(view)
        p.act(session, action(view, "Download Evernote"))
        assert host.opened == ["https://evernote.com/download"]
        (data / "lib").mkdir()
        broken = data / "lib" / "User1+RemoteGraph.sql"
        broken.write_text("nothing useful " * 100)
        view = p.act(session, action(view, "Refresh"))
        assert "could not be read" in shown(view), view
        broken.unlink()
        (data / "lib").rmdir()
        library(data / "lib")
        assert len(items(p.act(session, action(view, "Refresh")))) == 2


# ---------------------------------------------------------------- hackmd

HACK = {"api_token": SECRET}
ME = {"id": "u", "userPath": "anna", "teams": [{"id": "t", "path": "crew", "name": "Команда"}]}


def hack(key, title, changed, **more):
    return {"id": key, "title": title, "tags": ["идея"], "shortId": f"s-{key}", "userPath": "anna", "teamPath": None,
            "publishType": "view", "permalink": None, "lastChangedAt": changed, "createdAt": 1_600_000_000_000,
            "readPermission": "guest", "writePermission": "owner", **more}


def hack_answers():
    one = hack("n1", "Старая", 1_600_000_000_000)
    return {
        "GET /v1/me": (200, ME), "GET /v1/notes": (200, [one, hack("n2", "", 1_700_000_000_000)]),
        "GET /v1/notes/n1": (200, {**one, "content": "# Привет\n<b>x</b> ![p](https://t.example/p.png)"}),
        "GET /v1/teams/crew/notes": (200, [hack("n3", "Team note", 1, teamPath="crew", userPath=None)]),
        "GET /v1/history": (200, [one]),
        "PATCH /v1/notes/n1": (202, "Accepted"), "DELETE /v1/notes/n1": (204, ""),
        "POST /v1/teams/crew/notes": (201, {"id": "n1"}), "POST /v1/notes": (201, {"id": "n1"}),
    }


def test_hackmd_needs_a_token(data):
    needs_setup("hackmd", "browse-notes", data, {}, "HackMD API token")


def test_hackmd_browse_pin_edit_delete(data):
    with ready("hackmd", data, hack_answers()) as (p, server, host):
        session, view = p.open("browse-notes", preferences=HACK)
        assert titles(view) == ["Untitled", "Старая"], view
        assert server.seen[0][1] == "api.hackmd.io" and server.seen[0][3]["authorization"] == f"Bearer {SECRET}"
        old = item(view, "Старая")
        p.act(session, action(view, "Open in Browser", old))
        p.act(session, action(view, "Open Workspace"))
        assert host.opened == ["https://hackmd.io/@anna/s-n1", "https://hackmd.io/?nav=overview"], host.opened
        view = p.act(session, action(view, "Pin Note", old))
        assert titles(view, "List.Section") == ["Pinned", "Notes"] and titles(view)[0] == "Старая"
        assert titles(p.search(session, "ИДЕЯ стар")) == ["Старая"]
        view = p.search(session, "")
        view = p.act(session, action(view, "Show Note", item(view, "Старая")))
        assert "# Привет" in shown(view) and "\\!" not in shown(view) and "Only me" in shown(view), view
        view = p.act(session, action(view, "Edit Note"))
        assert field(view, "content")["defaultValue"].startswith("# Привет")
        server.answers["PATCH /v1/notes/n1"] = (500, "")
        p.act(session, action(view, "Save Note"), content="новое", readPermission="owner", writePermission="owner", error="having problems")
        server.answers["PATCH /v1/notes/n1"] = (202, "Accepted")
        view = p.act(session, action(view, "Save Note"), content="новое", readPermission="owner", writePermission="owner")
        assert said(view) == "Note saved"
        assert server.sent("PATCH /v1/notes/n1")[-1] == {"content": "новое", "readPermission": "owner", "writePermission": "owner"}
        host.confirm = False
        p.act(session, action(view, "Delete Note"))
        assert not server.sent("DELETE /v1/notes/n1") and len(host.asked) == 1
        host.confirm = True
        view = p.act(session, action(view, "Delete Note"))
        assert len(server.sent("DELETE /v1/notes/n1")) == 1 and items(view)


def test_hackmd_teams_have_their_own_notes(data):
    with ready("hackmd", data, hack_answers()) as (p, _, host):
        session, view = p.open("browse-notes", preferences=HACK)
        view = choose(p, session, view, "crew")
        assert titles(view) == ["Team note"]
        p.act(session, action(view, "Copy Note Link", items(view)[0]))
        assert host.copied == ["https://hackmd.io/@crew/s-n3"]


def test_hackmd_create(data):
    with ready("hackmd", data, hack_answers()) as (p, server, _):
        session, view = p.open("create-note", preferences=HACK)
        p.act(session, action(view, "Create Note"), content=" ", error="Write some text")
        view = p.act(session, action(view, "Create Note"), content="текст 🎉", teamPath="crew", readPermission="signed_in", writePermission="bogus")
        assert server.sent("POST /v1/teams/crew/notes") == [{"content": "текст 🎉", "readPermission": "signed_in"}]
        assert said(view) == "Note created" and "Привет" in shown(view)


def test_hackmd_history(data):
    with ready("hackmd", data, hack_answers()) as (p, _, _h):
        session, view = p.open("view-history", preferences=HACK)
        assert titles(view, "List.Section") == ["Recent"] and titles(view) == ["Старая"]
        view = p.act(session, action(view, "Show Note", items(view)[0]))
        assert titles(back(p, session, view)) == ["Старая"]


def test_hackmd_release_notes(data):
    text = "# Release notes\n\n<i class='fa'></i> EE 1.2 2026-12-21 11:54\n---\n- **Новое**\n\n## 1.1\nfix\n"
    with ready("hackmd", data, {"GET /release-notes/download": (200, text)}) as (p, server, host):
        session, view = p.open("view-release-notes", preferences=HACK)
        assert titles(view) == ["EE 1.2", "1.1"], view
        assert "authorization" not in server.seen[0][3]
        p.act(session, action(view, "Copy Changelog", items(view)[0]))
        assert host.copied == ["- **Новое**"]
        assert titles(p.search(session, "FIX")) == ["1.1"]


def test_hackmd_recovers(data):
    recovery("hackmd", "browse-notes", data, HACK, "GET /v1/notes", hack_answers(), "Старая")
    offline("hackmd", "browse-notes", data, HACK)


# ---------------------------------------------------------------- lunatask

AREA = "11111111-2222-4333-8444-555555555555"
LUNA = {"accessToken": SECRET, "defaultAreaId": AREA}
WORK = "99999999-2222-4333-8444-555555555555"


def test_lunatask_needs_a_token(data):
    needs_setup("lunatask", "new-task", data, {"accessToken": SECRET}, "default area ID")


def test_lunatask_areas_and_tasks(data):
    host = Host()
    with ready("lunatask", data, {"POST /v1/tasks": (201, {"task": {}})}, host) as (p, server, _):
        session, view = p.open("add-area")
        p.act(session, action(view, "Save Area"), areaNameField="Работа", areaIDField="not/an id", error="not an area ID")
        view = p.act(session, action(view, "Save Area"), areaNameField="Работа", areaIDField=WORK)
        assert "Area saved" in shown(view)
        assert not any(WORK.encode() in f.read_bytes() for f in data.rglob("*") if f.is_file())
        view = p.act(session, action(view, "Add Another"))
        host.confirm = False
        p.act(session, action(view, "Save Area"), areaNameField="Работа", areaIDField=AREA)
        assert len(host.asked) == 1

        session, view = p.open("new-task", preferences=LUNA)
        assert WORK not in shown(view)
        values = dict(nameField="Отчёт 📈", noteField="", areaIDField="Работа", statusField="next", priorityField="-1", dateField="2026-03-05")
        view = p.act(session, action(view, "Add Task"), **values)
        assert "Отчёт 📈" in shown(view)
        assert server.sent("POST /v1/tasks") == [{"area_id": WORK, "name": "Отчёт 📈", "status": "next", "priority": -1, "scheduled_on": "2026-03-05"}]
        assert server.seen[0][3]["authorization"] == f"bearer {SECRET}"

        session, view = p.open("list-areas")
        assert titles(view) == ["Работа"]
        p.act(session, action(view, "Delete Area"))
        host.confirm = True
        view = p.act(session, action(view, "Delete Area"))
        assert "No extra areas yet" in shown(view)
        view = p.act(session, action(view, "Add Area"))
        view = p.act(session, action(view, "Save Area"), areaNameField="Дом", areaIDField=WORK)
        assert titles(view) == ["Дом"] and said(view) == "Area saved"


def test_lunatask_keeps_the_form_after_a_failure(data):
    with ready("lunatask", data, {"POST /v1/tasks": (401, "")}) as (p, server, _):
        session, view = p.open("new-task", preferences=LUNA)
        assert "areaIDField" not in shown(view)
        for answer, words in [((401, ""), "access token"), ((404, ""), "area"), ((402, ""), "plan"), ((422, {"error": f"bad {SECRET} {AREA}"}), "422"),
                              ((524, ""), "check before trying again"), ((429, ""), "limiting")]:
            server.answers["POST /v1/tasks"] = answer
            p.act(session, action(view, "Add Task"), nameField="x", error=words)
        p.act(session, action(view, "Add Task"), nameField="", error="name")
        p.act(session, action(view, "Add Task"), nameField="x", dateField="soon", error="date")
        server.answers["POST /v1/tasks"] = (204, "")
        assert "Task added" in shown(p.act(session, action(view, "Add Task"), nameField=LONG))


# ---------------------------------------------------------------- workflowy

INBOX = "https://workflowy.com/#/abcdef123456"
FLOWY = {"apiKey": SECRET, "saveLocationUrl": INBOX}
NODES = {"None": [{"id": "a-b-c1", "name": "<b>Дом</b> &amp; сад", "priority": 2}, {"id": "a-b-c0", "name": "First", "note": "n", "priority": 1, "completedAt": 5}],
         "home": [{"id": "x-1", "name": "From shortcut", "priority": 1}], "a-b-c1": [{"id": "x-2", "name": "Внутри", "priority": 1}]}
FLOWY_GOOD = {"GET /api/v1/targets": (200, {"targets": [{"key": "home", "type": "shortcut", "name": None}, {"key": "inbox", "type": "system", "name": "Inbox"}]}),
              "GET /api/v1/nodes": lambda query, _: (200, {"nodes": NODES.get(query["parent_id"], [])})}


def test_workflowy_needs_a_key(data):
    needs_setup("workflowy-inbox", "view", data, {}, "Workflowy API key")
    needs_setup("workflowy-inbox", "index", data, {"apiKey": SECRET}, "inbox bullet")


def test_workflowy_send(data):
    with ready("workflowy-inbox", data, {"POST /api/bullets/create/": (500, "")}) as (p, server, host):
        session, view = p.open("index", preferences=FLOWY)
        p.act(session, action(view, "Send and Close"), new_bullet_title="Мысль 💡", new_bullet_note="x", error="having problems")
        assert not host.hidden
        server.answers["POST /api/bullets/create/"] = (200, {})
        again = p.act(session, action(view, "Send and Add Another"), new_bullet_title="Мысль 💡", new_bullet_note="x")
        assert not host.hidden and said(again) == "Sent to Workflowy"
        body = server.sent("POST /api/bullets/create/")[-1]
        assert (len(body.pop("new_bullet_id")), body) == (36, {"new_bullet_title": "Мысль 💡", "new_bullet_note": "x", "save_location_url": INBOX})
        view = p.act(session, action(again, "Add Another"))
        p.act(session, action(view, "Send and Close"), new_bullet_title="b", new_bullet_note="")
        assert host.hidden == [{"visible": False}] and len(server.sent("POST /api/bullets/create/")) == 3


def test_workflowy_view(data):
    with ready("workflowy-inbox", data, FLOWY_GOOD) as (p, _, host):
        session, view = p.open("view", preferences=FLOWY)
        assert titles(view) == ["First", "Дом & сад"], view
        p.act(session, action(view, "Open in Workflowy", items(view)[1]))
        assert host.opened == ["https://workflowy.com/#/c1"]
        view = p.act(session, action(view, "Show Items Inside", items(view)[1]))
        assert titles(view) == ["Внутри"] and titles(view, "List.Section") == ["Дом & сад"]
        view = p.act(session, action(view, "Show Items Inside", items(view)[0]))
        assert "Nothing here" in shown(view)
        view = back(p, session, back(p, session, view))
        assert titles(choose(p, session, view, "home")) == ["From shortcut"]


def test_workflowy_recovers(data):
    recovery("workflowy-inbox", "view", data, FLOWY, "GET /api/v1/nodes", FLOWY_GOOD, "First")


# ---------------------------------------------------------------- twos

TWOS = {"apiKey": SECRET}
THINGS = {"lists": [{"id": 5, "title": "Молоко и хлеб"}], "things": [
    {"id": "t1", "list_id": "l1", "text": "Молоко", "type": "todo", "completed": False, "url": "https://shop.example/m"},
    {"id": "t2", "list_id": "zz", "text": "", "type": "note", "photo_text": "Чек", "url": "javascript:1"}]}
TWOS_GOOD = {"GET /api/v1/lists": (200, {"lists": [{"id": "l1", "title": "Покупки", "emoji": "🛒"}, {"id": "l2", "title": ""}]}),
             "GET /api/v1/search": lambda query, _: (200, THINGS if query["query"] == "молоко" else {"lists": [], "things": []}),
             "PATCH /api/v1/things/t1": (200, {}), "POST /api/v1/things": (201, {"id": "t9"}), "POST /api/v1/lists": (201, {"id": "l9"})}


def test_twos_needs_a_key(data):
    for command in ("add-thing", "search-things", "create-list"):
        needs_setup("twos", command, data, {}, "Twos API key")


def test_twos_search_open_and_complete(data):
    host = Host(apps=["NewTwos"])
    with ready("twos", data, TWOS_GOOD, host) as (p, server, _):
        session, view = p.open("search-things", preferences=TWOS)
        assert titles(view) == ["🛒 Покупки", "Untitled List"] and titles(view, "List.Section") == ["Recent Lists"]
        view = p.search(session, "молоко")
        assert titles(view) == ["Молоко и хлеб", "Молоко", "Чек"], view
        thing = item(view, "Молоко")
        assert thing["subtitle"] == "🛒 Покупки"
        p.act(session, action(view, "Open in Twos", thing))
        p.act(session, action(view, "Open in Browser", thing))
        p.act(session, action(view, "Open Link", thing))
        assert host.opened == ["twos://list/l1?focus=t1", "https://writethingsdown.com/list/l1?focus=t1", "https://shop.example/m"], host.opened
        view = p.act(session, action(view, "Mark Complete", thing))
        assert server.sent("PATCH /api/v1/things/t1") == [{"completed": True}]
        action(view, "Mark Incomplete", item(view, "Молоко"))
        view = p.search(session, "нет такого")
        view = p.act(session, action(view, "Create Thing"))
        assert field(view, "text")["defaultValue"] == "нет такого"
        view = p.act(session, action(view, "Add Thing"), list_id="l1", text="нет такого", type="todo", url="")
        assert "Thing added" in shown(view)


def test_twos_add_thing(data):
    host = Host()
    with ready("twos", data, TWOS_GOOD, host) as (p, server, _):
        session, view = p.open("add-thing", preferences={**TWOS, "openIn": "browser"})
        assert field(view, "list_id")["defaultValue"] == "l1"
        p.act(session, action(view, "Add Thing"), list_id="l2", text="x", type="", url="nope", error="link")
        server.answers["POST /api/v1/things"] = (400, {"error": "Too long"})
        p.act(session, action(view, "Add Thing"), list_id="l2", text="x", type="", url="", error="Too long")
        server.answers["POST /api/v1/things"] = (201, {"id": "t9"})
        view = p.act(session, action(view, "Add Thing"), list_id="l2", text="Идея", type="note", url="https://example.com")
        assert server.sent("POST /api/v1/things")[-1] == {"list_id": "l2", "text": "Идея", "type": "note", "url": "https://example.com/"}
        p.act(session, action(view, "Open in Twos"))
        assert host.opened == ["https://writethingsdown.com/list/l2?focus=t9"]


def test_twos_create_list(data):
    with ready("twos", data, TWOS_GOOD) as (p, server, _):
        session, view = p.open("create-list", preferences=TWOS)
        p.act(session, action(view, "Create List"), title=" ", emoji="", error="title")
        view = p.act(session, action(view, "Create List"), title="Книги", emoji="📚")
        assert server.sent("POST /api/v1/lists") == [{"title": "Книги", "emoji": "📚"}] and "List created" in shown(view)


def test_twos_recovers(data):
    recovery("twos", "search-things", data, TWOS, "GET /api/v1/lists", TWOS_GOOD, "Покупки")


# ---------------------------------------------------------------- shiori

SHIORI = {"apiKey": SECRET}


def saved_link(key, title="Кот 🐈", **more):
    return {"id": key, "url": f"https://a.example/{key}", "title": title, "domain": "a.example", "summary": "О *котах*",
            "created_at": "2026-01-02T03:04:05Z", "read_at": None, **more}


def shiori_good(count=1):
    links = [saved_link(str(n)) for n in range(count)]

    def page(query, _):
        start = int(query["offset"])
        return 200, {"success": True, "links": links[start:start + int(query["limit"])], "total": count}
    return {"GET /api/links": page, "PATCH /api/links": (200, {"success": True}), "PATCH /api/links/0": (200, {"success": True}),
            "DELETE /api/links/0": (200, {"success": True}), "POST /api/links": (200, {"success": True, "linkId": "z"})}


def test_shiori_needs_a_key(data):
    needs_setup("shiori-sh", "search-links", data, {}, "Shiori API key")


def test_shiori_search_links(data):
    host = Host(clipboard="example.com/new")
    with ready("shiori-sh", data, shiori_good(), host) as (p, server, _):
        session, view = p.open("search-links", preferences=SHIORI)
        assert titles(view) == ["Кот 🐈"] and "Unread" in shown(items(view)[0]["accessories"])
        view = p.act(session, action(view, "Show Details"))
        assert view["root"]["props"]["isShowingDetail"] and "О *котах*" in shown(view)
        p.act(session, action(view, "Open Link"))
        assert host.opened == ["https://a.example/0"]
        view = p.act(session, action(view, "Mark as Read"))
        assert server.sent("PATCH /api/links") == [{"ids": ["0"], "read": True}]
        view = p.act(session, action(view, "Edit Title & Summary"))
        p.act(session, action(view, "Save"), title="", summary="", error="title")
        p.act(session, action(view, "Save"), title="я" * 501, summary="", error="500")
        view = p.act(session, action(view, "Save"), title="Пёс", summary="")
        assert server.sent("PATCH /api/links/0") == [{"title": "Пёс", "summary": None}] and titles(view) == ["Пёс"]
        view = p.act(session, action(view, "Save Link from Clipboard"))
        assert server.sent("POST /api/links") == [{"url": "https://example.com/new"}]
        host.confirm = False
        p.act(session, action(view, "Delete Link"))
        assert not server.sent("DELETE /api/links/0")
        host.confirm = True
        assert not items(p.act(session, action(view, "Delete Link"))) and len(server.sent("DELETE /api/links/0")) == 1


def test_shiori_filters_and_pages(data):
    with ready("shiori-sh", data, shiori_good(150)) as (p, server, _):
        session, view = p.open("search-links", preferences=SHIORI)
        assert len(items(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        view = p.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 150 and not view["root"]["props"]["pagination"]["hasMore"]
        view = choose(p, session, view, "unread")
        assert server.seen[-1][2]["read"] == "unread" and len(items(view)) == 100
        view = p.search(session, "кот & пёс")
        assert server.seen[-1][2]["search"] == "кот & пёс"
        view = p.act(session, action(view, "Mark as Read", items(view)[0]))
        assert len(items(view)) == 99


def test_shiori_save_link(data):
    with ready("shiori-sh", data, shiori_good()) as (p, server, _):
        _, reply = p.open("save-link", preferences=SHIORI, arguments={"url": "example.com/a", "title": "Мой"})
        assert "Saved to Shiori" in shown(reply)
        assert server.sent("POST /api/links") == [{"url": "https://example.com/a", "title": "Мой"}]
        server.answers["POST /api/links"] = (200, {"success": True, "duplicate": True})
        assert "Already" in shown(p.open("save-link", preferences=SHIORI, arguments={"url": "example.com/a"})[1])
        p.open("save-link", preferences=SHIORI, arguments={"url": "javascript:alert(1)"}, error="not a web link")
        p.open("save-link", arguments={"url": "example.com"}, error="Shiori API key")
        server.answers["POST /api/links"] = (200, {"success": False, "error": f"Limit {SECRET}"})
        p.open("save-link", preferences=SHIORI, arguments={"url": "example.com"}, error="Limit ***")


def test_shiori_save_tab(data):
    with ready("shiori-sh", data, shiori_good(), env={"TEZBAR_PORT_FIXTURE_TAB": "https://пример.example/x"}) as (p, server, _):
        assert "Saved to Shiori" in shown(p.open("save-tab", preferences=SHIORI)[1])
        assert server.sent("POST /api/links")[0]["url"].startswith("https://xn--")
    with port("shiori-sh", data, Host()) as p:
        p.open("save-tab", preferences=SHIORI, error="No open web page")


@mac_only
def test_shiori_save_tab_asks_the_browser(data):
    tools = FakeTools(data / "tools", osascript='print("https://tab.example/x")')
    with ready("shiori-sh", data / "store", shiori_good(), env={"TEZBAR_PORT_FIXTURE_TAB": "live", **tools.env}) as (p, server, _):
        assert "Saved to Shiori" in shown(p.open("save-tab", preferences=SHIORI)[1])
        assert server.sent("POST /api/links")[0]["url"] == "https://tab.example/x"
        assert tools.calls("osascript")[0][1:3] == ["-l", "JavaScript"]
        for answer, error in [("print()", "No open web page"), ("sys.exit(1)", "Automation")]:
            tools.put("osascript", answer)
            p.open("save-tab", preferences=SHIORI, error=error)


def test_shiori_menu(data):
    host = Host()
    with ready("shiori-sh", data, shiori_good(7), host) as (p, server, _):
        p.open("menu-bar", error="Shiori API key")
        p.open("menu-bar", preferences=SHIORI)
        menu = host.menus[-1]
        assert menu["title"] == "7" and SECRET not in shown(menu)
        names = [i["title"] for i in menu["items"]]
        assert names[0] == "7 unread" and names.count("Кот 🐈") == 5 and "2 more" in names, names
        click = lambda title: p.request("background.event", resourceId="menu-bar", actionId=next(i["id"] for i in host.menus[-1]["items"] if i["title"] == title))
        click("Кот 🐈")
        assert host.opened == ["https://a.example/0"]
        server.answers["GET /api/links"] = (503, "")
        click("Refresh")
        assert "having problems" in shown(host.menus[-1])
        server.answers.update(shiori_good(1))
        click("Refresh")
        assert host.menus[-1]["title"] == "1"
    assert not any(SECRET.encode() in f.read_bytes() for f in data.rglob("*") if f.is_file())
    # After a restart the menu comes back by itself.
    with ready("shiori-sh", data, shiori_good(3), host) as (p, _, _h):
        p.request("background.activate", key="menu-bar", data={})
        assert host.menus[-1]["title"] == "3"
        p.request("background.event", resourceId="menu-bar", actionId="turn-off")
        assert host.removed == [{"resourceId": "menu-bar"}]


def test_shiori_recovers(data):
    recovery("shiori-sh", "search-links", data, SHIORI, "GET /api/links", shiori_good(), "Кот 🐈")


# ---------------------------------------------------------------- mastodon

MASTO = {"instance": "https://social.example/", "enableMarkdown": False}


def status(key, content="<p>Привет, <b>мир</b> 🌍</p>", owner="1", **more):
    return {"id": key, "url": f"https://social.example/@anna/{key}", "content": content, "spoiler_text": "", "sensitive": False,
            "visibility": "public", "created_at": "2026-01-02T03:04:05.000Z", "favourites_count": 3, "reblogs_count": 1, "replies_count": 0,
            "favourited": False, "reblogged": False, "bookmarked": False, "media_attachments": [], "reblog": None, "poll": None, "card": None,
            "account": {"id": owner, "acct": "anna", "display_name": "Анна"}, **more}


def masto_good():
    return {
        "POST /api/v1/apps": (200, {"client_id": "cid", "client_secret": "csecret-1"}),
        "POST /oauth/token": (200, {"access_token": SECRET}), "POST /oauth/revoke": (200, {}),
        "GET /api/v1/accounts/verify_credentials": (200, {"id": "1", "acct": "anna"}),
        "GET /api/v1/timelines/home": (200, [status("10"), status("11", owner="2", reblog=status("9", "<p>Inside</p>", "3"))]),
        "GET /api/v1/bookmarks": (200, [status("12", bookmarked=True)]), "GET /api/v1/accounts/1/statuses": (200, [status("10")]),
        "POST /api/v1/statuses": (200, status("20")),
    }


def sign_in(p, host, command="home", **preferences):
    session, view = p.open(command, preferences={**MASTO, **preferences})
    assert "Sign in to social.example" in shown(view), view
    view = p.act(session, action(view, "Open Sign-In Page"))
    assert host.opened.pop().startswith("https://social.example/oauth/authorize?response_type=code&client_id=cid&redirect_uri=urn%3Aietf")
    return session, p.act(session, action(view, "Sign In"), code="the-code")


def test_mastodon_needs_a_server(data):
    needs_setup("mastodon", "home", data, {}, "address of your Mastodon server")


def test_mastodon_sign_in_and_out(data):
    with ready("mastodon", data, masto_good()) as (p, server, host):
        server.answers["POST /oauth/token"] = (400, {"error": "invalid_grant"})
        session, view = p.open("home", preferences=MASTO)
        view = p.act(session, action(view, "Open Sign-In Page"))
        p.act(session, action(view, "Sign In"), code="wrong", error="did not accept this code")
        server.answers["POST /oauth/token"] = (200, {"access_token": SECRET})
        host.opened.clear()
        session, view = sign_in(p, host)
        assert said(view) == "Signed in as anna" and len(items(view)) == 2
        assert server.sent("POST /oauth/token")[-1]["code"] == "the-code"
        assert not any(SECRET.encode() in f.read_bytes() or b"csecret" in f.read_bytes() for f in data.rglob("*") if f.is_file())
        view = p.act(session, action(view, "Sign Out"))
        assert "Sign in to social.example" in shown(view) and server.sent("POST /oauth/revoke")[0]["token"] == SECRET
        session, view = sign_in(p, host)
        # Access withdrawn on the website.
        server.answers["GET /api/v1/timelines/home"] = (401, {"error": "revoked"})
        assert "Sign in to social.example" in shown(p.act(session, action(view, "Refresh")))


def test_mastodon_timeline_actions(data):
    good = masto_good()
    for verb in ("favourite", "reblog", "bookmark"):
        good[f"POST /api/v1/statuses/9/{verb}"] = (200, status("9", "<p>Inside</p>", "3", favourited=True, bookmarked=True))
    good["DELETE /api/v1/statuses/10"] = (200, {})
    good["GET /api/v1/statuses/10"] = (200, status("10", media_attachments=[{"id": "m1"}]))
    good["GET /api/v1/statuses/10/source"] = (200, {"text": "Привет", "spoiler_text": ""})
    good["PUT /api/v1/statuses/10"] = (200, status("10", "<p>Changed</p>"))
    with ready("mastodon", data, good) as (p, server, host):
        session, view = sign_in(p, host, statusLimit="99")
        assert server.last("GET /api/v1/timelines/home")[2]["limit"] == "40"
        assert titles(view) == ["Привет, мир 🌍", "Inside"] and "Boosted by" in shown(view)
        inside = item(view, "Inside")
        assert not any(a["title"] == "Delete Post" and a["id"] in inside["actionIds"] for a in view["actions"])
        view = p.act(session, action(view, "Favourite", inside))
        action(view, "Remove Favourite", item(view, "Inside"))
        host.confirm = False
        p.act(session, action(view, "Boost", item(view, "Inside")))
        assert not server.sent("POST /api/v1/statuses/9/reblog")
        host.confirm = True
        view = p.act(session, action(view, "Reply", item(view, "Inside")))
        assert field(view, "status")["defaultValue"] == "@anna " and field(view, "visibility")["defaultValue"] == "public"
        view = p.act(session, action(view, "Publish Post"), status="@anna да", visibility="public", spoiler_text="")
        assert server.sent("POST /api/v1/statuses")[-1]["in_reply_to_id"] == "9" and said(view) == "Reply published"
        view = p.act(session, action(view, "Edit Post", items(view)[0]))
        view = p.act(session, action(view, "Save Post"), status="Changed", spoiler_text="", sensitive=False)
        assert server.sent("PUT /api/v1/statuses/10") == [{"status": "Changed", "spoiler_text": "", "sensitive": False, "media_ids": ["m1"]}]
        assert titles(view)[0] == "Changed"
        view = p.act(session, action(view, "Delete Post", items(view)[0]))
        assert titles(view) == ["Inside"] and len(server.sent("DELETE /api/v1/statuses/10")) == 1


def test_mastodon_bookmarks_and_own_posts(data):
    with ready("mastodon", data, masto_good()) as (p, server, host):
        session, view = sign_in(p, host, "bookmark")
        assert server.last("GET /api/v1/bookmarks")[2]["limit"] == "20"
        action(view, "Remove Bookmark", items(view)[0])
        p.act(session, action(view, "Open in Browser", items(view)[0]))
        assert host.opened == ["https://social.example/@anna/12"]
        _, view = p.open("my-status", preferences=MASTO)
        assert titles(view) == ["Привет, мир 🌍"] and server.last("GET /api/v1/accounts/1/statuses")[2]["exclude_reblogs"] == "true"


def test_mastodon_simple_post(data):
    with ready("mastodon", data, masto_good()) as (p, server, host):
        session, view = sign_in(p, host, "post-simple-status", enableMarkdown=True, defaultVisibility="unlisted")
        assert field(view, "visibility")["defaultValue"] == "unlisted"
        values = dict(status="Пост 🎉", spoiler_text="", visibility="private", isMarkdown=True, sensitive=False)
        host.confirm = False
        p.act(session, action(view, "Publish Post"), **values)
        assert not server.sent("POST /api/v1/statuses")
        host.confirm = True
        server.answers["POST /api/v1/statuses"] = (502, "")
        p.act(session, action(view, "Publish Post"), **values, error="check before trying again")
        server.answers["POST /api/v1/statuses"] = (200, status("20"))
        view = p.act(session, action(view, "Publish Post"), **values)
        assert "# Published" in shown(view), view
        keys = [entry[3]["idempotency-key"] for entry in server.seen if entry[0] == "POST /api/v1/statuses"]
        assert len(keys) == 2 and keys[0] == keys[1]
        assert server.sent("POST /api/v1/statuses")[-1] == {"status": "Пост 🎉", "spoiler_text": "", "sensitive": False,
                                                            "visibility": "private", "content_type": "text/markdown"}


def test_mastodon_post_with_files_and_time(data):
    host = Host()
    host.picture = base64.b64encode(b"\x89PNG\r\n\x1a\nxx").decode()
    good = masto_good()
    good["POST /api/v2/media"] = (202, {"id": "m7", "url": None})
    good["GET /api/v1/media/m7"] = (200, {"id": "m7", "url": "https://social.example/m7.png"})
    with ready("mastodon", data, good, host) as (p, server, _):
        session, view = sign_in(p, host, "post-status")
        view = p.act(session, action(view, "Add Image from Clipboard"))
        assert "Images: 1" in shown(view)
        values = dict(status="", spoiler_text="", visibility="public", sensitive=True, files=[], description="Кот", scheduled_at="")
        p.act(session, action(view, "Publish Post"), **{**values, "scheduled_at": "2020-01-01 10:00"}, error="five minutes")
        p.act(session, action(view, "Publish Post"), **{**values, "files": [str(data / "gone.png")]}, error="no longer there")
        assert not server.sent("POST /api/v2/media")
        later = (datetime.now() + timedelta(days=2)).strftime("%Y-%m-%d %H:%M")
        view = p.act(session, action(view, "Publish Post"), **{**values, "scheduled_at": later})
        assert "# Scheduled" in shown(view), view
        upload = server.sent("POST /api/v2/media")
        assert len(upload) == 1 and b"\x89PNG" in upload[0] and "Кот".encode() in upload[0]
        body = server.sent("POST /api/v1/statuses")[-1]
        assert body["media_ids"] == ["m7"] and body["sensitive"] is True and body["scheduled_at"].endswith("+00:00")
        assert not list(data.rglob("*.png"))


def test_mastodon_menu(data):
    host = Host()
    good = masto_good()
    good["GET /api/v1/notifications"] = (200, [{"type": "mention"}, {"type": "favourite"}, {"type": "mention"}])
    good["POST /api/v1/notifications/clear"] = (200, {})
    with ready("mastodon", data, good, host) as (p, server, _):
        p.open("menu-bar-notifications", preferences=MASTO, error="Sign in to Mastodon first")
        sign_in(p, host)
        app = {"name": "Reader", "path": "/apps/reader"}
        p.open("menu-bar-notifications", preferences={**MASTO, "openNotificationWith": app})
        assert host.menus[-1]["title"] == "3" and "Mentions: 2" in shown(host.menus[-1]) and SECRET not in shown(host.menus[-1])
        click = lambda title: p.request("background.event", resourceId="menu-bar-notifications",
                                        actionId=next(i["id"] for i in host.menus[-1]["items"] if i["title"] == title))
        # A command without the app preference must not take it away from the menu.
        p.open("home", preferences=MASTO)
        click("Mentions: 2")
        assert host.with_app == [{"path": "https://social.example/notifications", "appPath": "/apps/reader"}], host.with_app
        host.confirm = False
        click("Clear All Notifications")
        assert not server.sent("POST /api/v1/notifications/clear")
        host.confirm = True
        server.answers["GET /api/v1/notifications"] = (200, [])
        click("Clear All Notifications")
        assert len(server.sent("POST /api/v1/notifications/clear")) == 1 and "No notifications" in shown(host.menus[-1])


def test_mastodon_recovers(data):
    good = masto_good()
    with ready("mastodon", data, good) as (p, server, host):
        session, view = sign_in(p, host)
        for answer, words in FAILURES[1:]:
            server.answers["GET /api/v1/timelines/home"] = answer
            view = p.act(session, action(view, "Refresh"))
            assert words in shown(view) and SECRET not in shown(view), view
        server.answers.update(masto_good())
        assert len(items(p.act(session, action(view, "Refresh")))) == 2


# ---------------------------------------------------------------- bring

BRING = {"email": "someone@example.com", "password": SECRET}
CATALOG = {"catalog": {"sections": [{"sectionId": "Früchte", "name": "Fruit", "items": [{"itemId": "Äpfel", "name": "Apples"}]},
                                    {"sectionId": "Brot", "name": "Bakery", "items": [{"itemId": "Brot", "name": "Bread"}]}]}}


def bring_good():
    return {
        "POST /rest/v2/bringauth": (200, {"uuid": "u1", "bringListUUID": "l2", "access_token": "tok-1"}),
        "GET /rest/v2/bringusers/u1/lists": (200, {"lists": [{"listUuid": "l1", "name": "Дом"}, {"listUuid": "l2", "name": "Work"}]}),
        "GET /rest/v2/bringusersettings/u1": (200, {"usersettings": [{"key": "purchaseStyle", "value": "grouped"}], "userlistsettings": [
            {"listUuid": "l2", "usersettings": [{"key": "listArticleLanguage", "value": "en-US"}]}]}),
        "GET /rest/v2/bringlists/l1": (200, {"purchase": []}), "GET /rest/v2/bringlists/l1/details": (200, []),
        "GET /rest/v2/bringlists/l2": (200, {"purchase": [{"name": "Äpfel", "specification": "2 kg"}, {"name": "Хлеб 🍞", "specification": ""}]}),
        "GET /rest/v2/bringlists/l2/details": (200, [{"itemId": "Хлеб 🍞", "userIconItemId": "Brot", "userSectionId": "Brot"}]),
        "PUT /rest/v2/bringlists/l2": (204, ""),
        "GET /locale/catalog.en-US.json": (200, CATALOG), "GET /locale/articles.en-US.json": (200, {"Eigene Artikel": "Own items"}),
        "GET /locale/catalog.de-CH.json": (200, CATALOG), "GET /locale/articles.de-CH.json": (200, {}),
    }


def test_bring_needs_an_account(data):
    needs_setup("bring", "index", data, {"email": "someone@example.com"}, "email address and password")


def test_bring_shows_and_changes_a_list(data):
    with ready("bring", data, bring_good()) as (p, server, _):
        session, view = p.open("index", preferences=BRING)
        assert titles(view, "Grid.Section") == ["Fruit", "Bakery"], view
        apples, bread = items(view, "Grid.Item")
        assert (apples["title"], apples["subtitle"]) == ("Apples", "2 kg")
        assert bread["content"]["source"] == "https://web.getbring.com/assets/images/items/brot.png"
        assert server.last("GET /rest/v2/bringlists/l2")[3]["authorization"] == "Bearer tok-1"
        view = p.search(session, "brea")
        assert titles(view, "Grid.Item") == ["Bread", "brea"]
        view = p.act(session, action(view, "Add to List", items(view, "Grid.Item")[0]))
        assert said(view) == "Added Bread"
        assert parse_qs(server.sent("PUT /rest/v2/bringlists/l2")[-1].decode()) == {"uuid": ["l2"], "purchase": ["Brot"]}
        view = p.search(session, "")
        view = p.act(session, action(view, "Remove from List", item(view, "Apples", "Grid.Item")))
        assert parse_qs(server.sent("PUT /rest/v2/bringlists/l2")[-1].decode()) == {"uuid": ["l2"], "remove": ["Äpfel"]}
        assert "Apples" not in titles(view, "Grid.Item")
        view = choose(p, session, view, "l1")
        assert "The list is empty" in shown(view)
        # The chosen list is remembered, and one sign-in serves every window.
        assert "The list is empty" in shown(p.open("index", preferences=BRING)[1])
        assert len(server.sent("POST /rest/v2/bringauth")) == 1


def test_bring_renews_the_sign_in_once(data):
    with ready("bring", data, bring_good()) as (p, server, _):
        session, view = p.open("index", preferences=BRING)
        tries = []
        server.answers["PUT /rest/v2/bringlists/l2"] = lambda *_: tries.append(1) or ((401, "") if len(tries) == 1 else (204, ""))
        p.act(session, action(view, "Remove from List", item(view, "Apples", "Grid.Item")))
        assert len(tries) == 2 and len(server.sent("POST /rest/v2/bringauth")) == 2


def test_bring_recovers(data):
    recovery("bring", "index", data, BRING, "POST /rest/v2/bringauth", bring_good(), "Apples", [FAILURES[0], *FAILURES[2:]])
    offline("bring", "index", data, BRING)


# ---------------------------------------------------------------- homey

HOMEY = {"address": "192.168.1.20", "apiKey": SECRET}


def homey_good():
    lamp = {"id": "d1", "name": "Лампа 💡", "zone": "z1", "class": "light", "available": True, "capabilities": ["onoff"],
            "capabilitiesObj": {"onoff": {"value": False, "setable": True}}}
    return {
        "GET /api/manager/system/ping": (200, {}, {"X-Homey-ID": "507f"}),
        "GET /api/manager/flow/flowfolder": (200, {"f1": {"id": "f1", "name": "Вечер", "order": 1}}),
        "GET /api/manager/flow/flow": (200, {"a": {"id": "a", "name": "Good night", "folder": "f1", "enabled": True, "triggerable": True},
                                             "b": {"id": "b", "name": "Off", "folder": None, "enabled": False, "triggerable": True}}),
        "GET /api/manager/flow/advancedflow": (200, {"c": {"id": "c", "name": "Big", "folder": "f1", "enabled": True, "triggerable": True}}),
        "POST /api/manager/flow/flow/a/trigger": (200, "true"), "POST /api/manager/flow/advancedflow/c/trigger": (200, "true"),
        "GET /api/manager/zones/zone": (200, {"z1": {"id": "z1", "name": "Кухня"}}),
        "GET /api/manager/devices/device": (200, {"d1": lamp, "d2": {"id": "d2", "name": "Sensor", "zone": "gone", "available": False, "capabilities": []}}),
        "PUT /api/manager/devices/device/d1/capability/onoff": (200, "true"),
    }


def test_homey_needs_an_address_and_a_key(data):
    needs_setup("homey", "flows", data, {}, "address of your Homey Pro")
    needs_setup("homey", "devices", data, {"address": "192.168.1.20"}, "Homey API key")
    needs_setup("homey", "devices", data, {"address": "http://homey.example.com", "apiKey": SECRET}, "open internet")


def test_homey_flows(data):
    with ready("homey", data, homey_good()) as (p, server, host):
        session, view = p.open("flows", preferences=HOMEY)
        assert titles(view, "List.Section") == ["General", "Вечер"] and titles(view) == ["Off", "Big", "Good night"], view
        assert not any(a["title"] == "Start Flow" and a["id"] in items(view)[0]["actionIds"] for a in view["actions"])
        assert said(p.act(session, action(view, "Start Flow", item(view, "Good night")))) == "Started Good night"
        p.act(session, action(view, "Start Flow", item(view, "Big")))
        assert len(server.sent("POST /api/manager/flow/flow/a/trigger")) == 1 == len(server.sent("POST /api/manager/flow/advancedflow/c/trigger"))
        p.act(session, action(view, "Open in Homey", item(view, "Big")))
        assert host.opened == ["https://my.homey.app/homeys/507f/flows/advanced/c"]
        assert server.seen[0][1] == "192.168.1.20" and server.seen[0][3]["authorization"] == f"Bearer {SECRET}"


def test_homey_devices(data):
    with ready("homey", data, homey_good()) as (p, server, _):
        session, view = p.open("devices", preferences=HOMEY)
        assert titles(view, "List.Section") == ["No Zone", "Кухня"] and "Unavailable" in shown(view)
        view = p.act(session, action(view, "Turn On", item(view, "Лампа 💡")))
        assert server.sent("PUT /api/manager/devices/device/d1/capability/onoff") == [{"value": True}]
        server.answers["PUT /api/manager/devices/device/d1/capability/onoff"] = (403, "")
        p.act(session, action(view, "Turn Off"), error="not allowed")
        # One missed update keeps the list; the next one shows the real state again.
        server.answers["GET /api/manager/devices/device"] = (503, "")
        view = p.refresh(session)
        action(view, "Turn Off")
        server.answers.update(homey_good())
        action(p.refresh(session), "Turn On")


def test_homey_recovers(data):
    recovery("homey", "flows", data, HOMEY, "GET /api/manager/flow/flow", homey_good(), "Good night")
    offline("homey", "devices", data, HOMEY)


# ---------------------------------------------------------------- penpot

PEN = {"accessToken": SECRET}
RPC = "/api/rpc/command"
PEN_GOOD = {
    f"GET {RPC}/get-all-projects": (200, [
        {"id": "p1", "name": "Сайт 🎨", "teamId": "t1", "teamName": "Acme", "modifiedAt": "2026-01-02T03:04:05Z"},
        {"id": "p2", "name": "Drafts", "team-id": "t0", "team-name": "Default", "is-default-team": True}]),
    f"GET {RPC}/get-project-files": lambda query, _: (200, [
        {"id": "f1", "name": "Главная", "createdAt": "2026-01-01T00:00:00Z", "modifiedAt": "2026-01-02T00:00:00Z", "thumbnailId": "th1"}]
        if query["project-id"] == "p1" else []),
    f"GET {RPC}/get-file-object-thumbnails": (200, {"a": "https://design.penpot.app/assets/by-id/x1", "b": "https://evil.example/p.png"}),
}


def test_penpot_needs_a_token(data):
    for command in ("search-files", "search-projects"):
        needs_setup("penpot", command, data, {}, "Penpot access token")


def test_penpot_files(data):
    with ready("penpot", data, PEN_GOOD) as (p, server, host):
        session, view = p.open("search-files", preferences=PEN)
        teams = view["root"]["props"]["searchBarAccessory"]["children"]
        assert titles(view) == ["Главная"] and [t["props"]["title"] for t in teams] == ["Acme", "Your Penpot"], view
        assert server.seen[0][3]["authorization"] == f"Token {SECRET}"
        p.act(session, action(view, "Open in Browser"))
        assert host.opened == ["https://design.penpot.app/#/workspace/p1/f1"]
        detail = p.act(session, action(view, "Show Details"))
        assert "by-id/x1" in shown(detail) and "evil" not in shown(detail)
        view = choose(p, session, back(p, session, detail), "p2")
        assert "No files in this project" in shown(view)
        assert "No files in this project" in shown(p.open("search-files", preferences=PEN)[1])


def test_penpot_projects(data):
    with ready("penpot", data, PEN_GOOD) as (p, _, host):
        session, view = p.open("search-projects", preferences=PEN)
        assert titles(view, "List.Section") == ["Acme", "Your Penpot"]
        p.act(session, action(view, "Copy Link", items(view)[0]))
        assert host.copied == ["https://design.penpot.app/#/dashboard/team/t1/projects/p1"]


def test_penpot_recovers(data):
    failures = [*FAILURES, ((403, "<html>challenge</html>"), "turned the request away")]
    recovery("penpot", "search-files", data, PEN, f"GET {RPC}/get-all-projects", PEN_GOOD, "Главная", failures)


run(globals())
