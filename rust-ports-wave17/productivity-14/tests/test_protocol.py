"""Protocol tests for the productivity-14 lane. Run through tools/verify.py.

Every web request goes to a local server, the Fish shell is a stand-in in the folder of the test, and
every link, copy, paste, menu and question comes to this file. Nothing here reaches a real account, a
program of the user, the clipboard or a recording. The cards of Oblique Strategies are made up.
"""
from base64 import b64decode
from contextlib import contextmanager, redirect_stdout
from datetime import datetime, timedelta, timezone
from io import StringIO
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SOURCES = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/"


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key, headers = f"{method} {host}{unquote(path)}", {name.lower(): value for name, value in headers.items()}
        body = body.decode(errors="replace")
        self.calls.append((key, unquote(query), headers, body))
        if self.down:
            return self.down
        answer = self.answer(key, dict(parse_qsl(query)), body, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def answer(self, key, query, body, headers):
        answer = self.table.get(key)
        return answer(query, body, headers) if callable(answer) else answer

    def count(self, part):
        return len([call for call in self.calls if part in call[0]])


@contextmanager
def drive(data, slug, site=None, secrets=(), env=None, origin=None, **more):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say, store = {"response": 1}, data / "ext"
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.clipboard.pasteText": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), "host.tray.set": True, "host.tray.remove": True,
            "host.background.retain": {"retained": True}, "host.background.release": {"retained": False}}
    host.update({"host." + name.replace("_", "."): effect for name, effect in more.items()})
    with web(site or Site()) as (local, _), Port(BINS, LANE, slug, store, host, origin or local, env) as port:
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls, port.events], ensure_ascii=False)
    for secret in secrets:
        assert secret not in shown, f"{secret} was shown"
        for file in store.rglob("*"):
            assert not file.is_file() or secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def says(view):
    return json.dumps(view, ensure_ascii=False)


def quiet(work, *args, **values):
    """For steps that have to fail or to change nothing, which the harness would report."""
    with redirect_stdout(StringIO()):
        return work(*args, **values)


def wrong(port, session, view, title, words, row=None, /, **values):
    """Presses an action that has to fail with these words. Returns the view that is shown then."""
    reply = quiet(press, port, session, view, title, row, **values)
    failed = says([effect for effect in reply.get("effects") or [] if effect.get("style") == "failure"])
    assert words in failed, f"{title}: {failed!r} instead of {words!r}"
    return reply


def made(port, method):
    return [params for name, params in port.calls if name == "host." + method]


def opened(port):
    return [params.get("url") or params.get("target") for params in made(port, "shell.open")]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def choose(port, session, view, value):
    """Chooses an entry of the menu beside the search field."""
    menu = view["root"]["props"]["searchBarAccessory"]
    assert value in [entry["props"]["value"] for entry in menu["children"]], says(menu)
    return port.act(session, menu["props"]["actionId"], value=value)


def fields(view):
    """The fields of a form by the names in the source; the app sees longer ones."""
    named = [node["props"] for node in nodes(view["root"]) if "~" in str((node.get("props") or {}).get("id"))]
    return {props["id"].split("~")[0]: props for props in named}


def fill(view, **values):
    return {fields(view)[name]["id"]: value for name, value in values.items()}


def facts(view):
    return {props["title"]: props["text"] for props in items(view, "Detail.Metadata.Label")}


def markdown(view):
    return view["root"]["props"]["markdown"]


def stored(data, name):
    return json.loads((data / "ext" / name / "storage.json").read_text(encoding="utf-8"))


def seed(data, name, value):
    path = data / "ext" / name / "storage.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")


def day(offset=0):
    return (datetime.now() + timedelta(days=offset)).strftime("%Y-%m-%d")


# --- universal-inbox --------------------------------------------------------------------------

INBOX_KEY = "inbox-key-for-tests"
INBOX = {"apiKey": INBOX_KEY, "universalInboxBaseUrl": "https://inbox.example.com/"}


class InboxSite(Site):
    def __init__(self):
        super().__init__()
        issue = {"type": "GithubNotification", "content": {"repository": {"name_with_owner": "a/b", "url": "https://github.com/a/b"}, "reason": "mention",
                                                           "subject": {"type": "Issue", "url": "https://api.github.com/repos/a/b/issues/5"}}}
        todo = {"type": "TodoistItem", "content": {"id": "77"}}
        self.notes = [{"id": "n1", "title": "Ошибка в форме", "kind": "Github", "updated_at": "2026-12-24T10:00:00Z", "source_item": {"data": issue}},
                      {"id": "n2", "title": "Buy milk", "kind": "Todoist", "updated_at": "2026-12-24T10:00:00Z", "source_item": {"data": todo},
                       "task": {"id": "t1", "title": "Buy milk", "body": "two", "priority": 1, "project": "Inbox", "status": "Active"}}]
        self.changes = []

    def answer(self, key, query, body, headers):
        assert headers["authorization"] == "Bearer " + INBOX_KEY
        method, path = key.split(" ", 1)
        path = path.removeprefix("inbox.example.com/api/")
        if method != "GET":
            self.changes.append((method, path, json.loads(body)))
            if path.startswith("notifications/") and self.changes[-1][2].get("status"):
                self.notes = [note for note in self.notes if note["id"] != path.split("/")[1]]
            return {}
        if path == "notifications":
            kind = query.get("notification_kind")
            return {"page": 1, "total": 2, "content": [note for note in self.notes if kind in (None, note["kind"])]}
        if path == "tasks/projects/search":
            known = [{"name": "Inbox", "source_id": "1"}, {"name": "Дом", "source_id": "2"}]
            return [project for project in known if query.get("matches", "").lower() in project["name"].lower()]
        if path == "tasks/search":
            return [{"id": "t9", "title": "Fix the form", "project": "Work"}]


def test_inbox_list_details_and_filter(data):
    site = InboxSite()
    with drive(data, "universal-inbox", site, [INBOX_KEY]) as port:
        session, view = port.open("index", preferences=INBOX)
        assert titles(view) == ["Ошибка в форме", "Buy milk"]
        assert site.calls[0][1] == "status=Unread,Read&with_tasks=true" and INBOX_KEY not in site.calls[0][1]
        press(port, session, view, "Open in Browser", "Ошибка в форме")
        assert opened(port) == ["https://github.com/a/b/issues/5"]
        detail = press(port, session, view, "Show Details", "Ошибка в форме")
        assert facts(detail)["Repository"] == "a/b" and facts(detail)["Reason"] == "mention" and "Ошибка" in markdown(detail)
        view = back(port, session, detail)
        assert titles(port.search(session, "milk")) == ["Buy milk"]
        view = port.search(session, "")
        view = choose(port, session, view, "Github")
        assert titles(view) == ["Ошибка в форме"] and "notification_kind=Github" in site.calls[-1][1]
    assert not list((data / "ext").rglob("storage.json")), "nothing is kept"


def test_inbox_changes_happen_once(data):
    site = InboxSite()
    with drive(data, "universal-inbox", site, [INBOX_KEY]) as port:
        session, view = port.open("index", preferences=INBOX)
        port.say["response"] = 0
        press(port, session, view, "Delete Notification", "Buy milk")
        press(port, session, view, "Unsubscribe from Notification", "Buy milk")
        assert len(made(port, "dialog.confirm")) == 2 and not site.changes
        port.say["response"] = 1
        view = press(port, session, view, "Snooze", "Ошибка в форме")
        method, path, body = site.changes.pop()
        assert (method, path, list(body)) == ("PATCH", "notifications/n1", ["snoozed_until"]) and not site.changes
        assert datetime.fromisoformat(body["snoozed_until"].replace("Z", "+00:00")) > datetime.now(timezone.utc)
        view = press(port, session, view, "Complete Task", "Buy milk")
        assert site.changes == [("PATCH", "tasks/t1", {"status": "Done"})] and "Completed the task" in says(view)
        view = press(port, session, view, "Delete Notification", "Buy milk")
        assert site.changes[1:] == [("PATCH", "tasks/t1", {"status": "Deleted"})], "a task is deleted as a task"
        view = press(port, session, view, "Unsubscribe from Notification", "Ошибка в форме")
        assert site.changes[2:] == [("PATCH", "notifications/n1", {"status": "Unsubscribed"})] and titles(view) == ["Buy milk"]
        site.down, before = (500, "x"), site.count("PATCH")
        wrong(port, session, view, "Complete Task", "may have arrived", "Buy milk")
        assert site.count("PATCH") == before + 1, "sent once, also without a good answer"


def test_inbox_create_plan_and_link(data):
    site = InboxSite()
    with drive(data, "universal-inbox", site, [INBOX_KEY]) as port:
        session, view = port.open("index", preferences=INBOX)
        form = press(port, session, view, "Create Task…", "Ошибка в форме")
        assert fields(form)["title"]["defaultValue"] == "Ошибка в форме" and fields(form)["dueAt"]["defaultValue"] == day() and '"Inbox"' in says(form)
        form = wrong(port, session, form, "Create Task", "Enter a title", **fill(form, title=" ", dueAt=day(1), priority="4"))
        form = wrong(port, session, form, "Create Task", "today or a later day", **fill(form, title="x", dueAt="2001-01-01", priority="4"))
        assert not site.changes
        picker = press(port, session, form, "Choose Project…", **fill(form, title="Починить", dueAt="tomorrow", priority="2"))
        assert titles(picker) == ["Inbox", "Дом"]
        picker = port.search(session, "дом")
        assert titles(picker) == ["Дом"] and site.calls[-1][1] == "matches=дом"
        form = press(port, session, picker, "Choose Project", "Дом")
        assert fields(form)["title"]["defaultValue"] == "Починить" and '"Дом"' in says(form)
        view = press(port, session, form, "Create Task", **fill(form, title="Починить", dueAt="tomorrow", priority="2"))
        method, path, body = site.changes.pop()
        due = datetime.fromisoformat(body.pop("due_at")["content"].replace("Z", "+00:00")).astimezone()
        assert (method, path, body) == ("POST", "notifications/n1/task", {"title": "Починить", "priority": 2, "project": {"name": "Дом", "source_id": "2"}})
        assert due.strftime("%Y-%m-%d") == day(1) and titles(view) == ["Ошибка в форме", "Buy milk"]

        form = press(port, session, view, "Plan Task…", "Buy milk")
        view = press(port, session, form, "Plan Task", **fill(form, dueAt="", priority="3"))
        assert site.changes.pop() == ("PATCH", "tasks/t1", {"project": "Inbox", "priority": 3})

        tasks = press(port, session, view, "Link to Task…", "Ошибка в форме")
        port.search(session, "fix")
        assert site.calls[-1][1] == "matches=fix"
        tasks = port.search(session, "")
        view = press(port, session, tasks, "Link to Task", "Fix the form")
        assert site.changes == [("PATCH", "notifications/n1", {"status": "Deleted", "task_id": "t9"})] and titles(view) == ["Buy milk"]


def test_inbox_problems_and_the_way_back(data):
    site = InboxSite()
    with drive(data, "universal-inbox", site, [INBOX_KEY]) as port:
        _, view = port.open("index", preferences={"universalInboxBaseUrl": INBOX["universalInboxBaseUrl"]})
        assert "API Key Needed" in says(view)
        session, view = port.open("index", preferences={**INBOX, "universalInboxBaseUrl": "inbox"})
        assert "Check the Instance URL" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        assert made(port, "settings.open")
        session, view = port.open("index", preferences=INBOX)
        for down, words in [((401, {"message": INBOX_KEY + " is wrong"}), "Not Accepted"), ((503, "x"), "Service Trouble"), ((200, "[" * 5000), "Unexpected Answer"), ((200, {"content": 5}), "Unexpected Answer")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view), (down, view)
        before = len(site.calls)
        site.down = (302, "", {"Location": "/other.example.com/steal"})
        view = press(port, session, view, "Refresh")
        assert "HTTP 302" in says(view) and len(site.calls) == before + 1, "a redirect is not followed"
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["Ошибка в форме", "Buy milk"]


# --- super-productivity -----------------------------------------------------------------------

SP_TOKEN = "productivity-token-for-tests"
SP = {"accessToken": SP_TOKEN}


class Productive(Site):
    def __init__(self):
        super().__init__()
        self.tasks = [{"id": "a", "title": "Отчёт", "projectId": "p1", "tagIds": ["t1"], "timeEstimate": 3_600_000, "timeSpent": 1_500_000, "dueDay": day(), "timeSpentOnDay": {day(): 1_200_000}},
                      {"id": "b/1", "title": "Call", "projectId": None, "tagIds": [], "dueDay": day(-3)},
                      {"id": "c", "title": "Someday", "projectId": "p1", "tagIds": []}]
        self.archive = [{"id": "old", "title": "Old one", "dueDay": day(-9)}]
        self.projects = [{"id": "p1", "title": "Shopping"}, {"id": "p2", "title": "Work"}]
        self.tags = [{"id": "t1", "title": "home", "color": "#e57373"}]
        self.current, self.changes = None, []

    def answer(self, key, query, body, headers):
        assert headers["authorization"] == "Bearer " + SP_TOKEN
        method, path = key.split(" ", 1)
        path, data = path.removeprefix("127.0.0.1"), json.loads(body) if body else None
        if method != "GET":
            self.changes.append((method, path, data))
        return {"ok": True, "data": self.work(method, path, query, data)}

    def work(self, method, path, query, data):
        id = path.removeprefix("/tasks/").removesuffix("/start").removesuffix("/archive").removesuffix("/restore")
        if path == "/task-control/current":
            return next((task for task in self.tasks if task["id"] == self.current), None)
        if path == "/task-control/stop":
            self.current = None
        elif path.endswith("/start"):
            self.current = id
        elif path.endswith("/restore"):
            self.archive = []
        elif path.startswith("/tasks/"):  # completed, archived or deleted
            self.tasks, self.archive = [t for t in self.tasks if t["id"] != id], [t for t in self.archive if t["id"] != id]
        elif path == "/tasks" and method == "GET":
            wanted = self.archive if query["source"] == "archived" else self.tasks
            if query.get("tagId") == "TODAY":
                return [task for task in wanted if task.get("dueDay") == day()]
            return [task for task in wanted if query.get("projectId") in (None, task.get("projectId")) and (not query.get("tagId") or query["tagId"] in task["tagIds"])]
        elif path == "/tags" and method == "POST":
            self.tags.append({"id": "new-" + data["title"], **data})
            return self.tags[-1]
        elif path.startswith("/tags/"):
            self.tags = []
        return {"/projects": self.projects, "/tags": self.tags}.get(path, {})


def test_productivity_tasks(data):
    site = Productive()
    with drive(data, "super-productivity", site, [SP_TOKEN]) as port:
        session, view = port.open("view-tasks", preferences=SP)
        assert titles(view) == ["Отчёт", "Call", "Someday"] and item(view, "Отчёт")["subtitle"] == "Shopping"
        assert "est. 1h" in says(item(view, "Отчёт")) and "#home" in says(item(view, "Отчёт"))
        assert titles(port.search(session, "home")) == ["Отчёт"]
        view = port.search(session, "")
        view = choose(port, session, view, "tag:t1")
        assert titles(view) == ["Отчёт"]
        view = choose(port, session, view, "all")
        view = press(port, session, view, "Resume Tracking (25m spent)", "Отчёт")
        assert site.changes == [("POST", "/tasks/a/start", None)]
        port.say["response"] = 0
        press(port, session, view, "Archive", "Someday")
        press(port, session, view, "Delete", "Call")
        assert len(site.changes) == 1 and len(made(port, "dialog.confirm")) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Mark Complete", "Отчёт")
        assert site.changes[1:] == [("PATCH", "/tasks/a", {"isDone": True})] and titles(view) == ["Call", "Someday"]
        view = press(port, session, view, "Archive", "Someday")
        view = press(port, session, view, "Delete", "Call")
        assert site.changes[2:] == [("POST", "/tasks/c/archive", None), ("DELETE", "/tasks/b/1", None)] and "No Tasks" in says(view)


def test_productivity_lists(data):
    site = Productive()
    with drive(data, "super-productivity", site, [SP_TOKEN]) as port:
        _, view = port.open("view-today", preferences=SP)
        assert titles(view) == ["Отчёт"] and "25m spent" in says(view) and "tagId=TODAY" in site.calls[-1][1]
        session, view = port.open("view-scheduled", preferences=SP)
        assert titles(view) == ["Call", "Отчёт"] and titles(view, "List.Section") == ["Overdue", "Today"]
        view = choose(port, session, view, "yes")
        assert titles(view, "List.Section") == ["Overdue", "Today", "No Due Date"]
        session, view = port.open("view-projects", preferences=SP)
        assert titles(view) == ["Shopping", "Work"]
        inside = press(port, session, view, "View Tasks", "Shopping")
        assert titles(inside) == ["Отчёт", "Someday"] and "projectId=p1" in site.calls[-1][1]
        assert titles(back(port, session, inside)) == ["Shopping", "Work"]
        session, view = port.open("view-archived", preferences=SP)
        port.say["response"] = 0
        press(port, session, view, "Delete Permanently", "Old one")
        assert not site.changes
        view = press(port, session, view, "Restore", "Old one")
        assert site.changes == [("POST", "/tasks/old/restore", None)] and "No Tasks" in says(view)


def test_productivity_tags_and_tracking(data):
    site = Productive()
    with drive(data, "super-productivity", site, [SP_TOKEN]) as port:
        session, view = port.open("view-tags", preferences=SP)
        form = press(port, session, view, "Create Tag", "home")
        form = wrong(port, session, form, "Create Tag", "Enter a name", **fill(form, title="", color=""))
        view = press(port, session, form, "Create Tag", **fill(form, title="срочно", color="#64b5f6"))
        assert site.changes == [("POST", "/tags", {"title": "срочно", "color": "#64b5f6"})] and titles(view) == ["home", "срочно"]
        port.say["response"] = 0
        press(port, session, view, "Delete Tag", "home")
        assert len(site.changes) == 1
        port.say["response"] = 1
        view = press(port, session, view, "Delete Tag", "home")
        assert site.changes[1:] == [("DELETE", "/tags/t1", None)] and "No Tags" in says(view)

        session, view = port.open("current-task", preferences=SP)
        assert titles(view)[0] == "No task is being tracked"
        view = press(port, session, view, "Resume Tracking (25m spent)", "Отчёт")
        assert titles(view) == ["Отчёт", "Call", "Someday"] and "20m today" in says(view) and "25m in all" in says(view)
        view = press(port, session, view, "Stop Tracking", "Отчёт")
        assert [path for _, path, _ in site.changes[2:]] == ["/tasks/a/start", "/task-control/stop"] and titles(view)[0] == "No task is being tracked"


def test_productivity_new_tasks(data):
    site = Productive()
    with drive(data, "super-productivity", site, [SP_TOKEN]) as port:
        session, view = port.open("create-task", preferences=SP)
        typed = {"title": "Хлеб", "notes": "rye", "projectId": "p1", "tagIds": ["t1"], "dueDay": "someday", "timeEstimateHours": "1.5"}
        view = wrong(port, session, view, "Create Task", "Enter a day", **fill(view, **typed))
        assert fields(view)["title"]["defaultValue"] == "Хлеб" and not site.changes
        site.down = (500, "x")
        view = wrong(port, session, view, "Create Task", "may have arrived", **fill(view, **{**typed, "dueDay": day(2)}))
        assert site.count("POST") == 1, "sent once"
        site.down = None
        view = press(port, session, view, "Create Task", **fill(view, **{**typed, "dueDay": day(2)}))
        assert site.changes == [("POST", "/tasks", {"title": "Хлеб", "notes": "rye", "projectId": "p1", "tagIds": ["t1"], "dueDay": day(2), "timeEstimate": 5_400_000})]
        assert fields(view)["title"]["defaultValue"] == "", "an empty form for the next one"

        session, view = port.open("quick-add", preferences=SP)
        line = "Buy milk +Shop #home #new @tomorrow 30m"
        view = port.act(session, fields(view)["quickInput"]["actionId"], value=line)
        for part in ["📝 Buy milk", "📁 Shopping", "#home, #new (new)", "📅 Tomorrow", "⏱️ 30m"]:
            assert part in says(view), part
        view = press(port, session, view, "Create Task", **fill(view, quickInput=line))
        assert site.changes[1:] == [("POST", "/tags", {"title": "new"}), ("POST", "/tasks", {"title": "Buy milk", "projectId": "p1", "tagIds": ["t1", "new-new"], "dueDay": day(1), "timeEstimate": 1_800_000})]
        assert "1 new tag" in says(view)
        wrong(port, session, view, "Create Task", "Enter a title", **fill(view, quickInput="@today"))


def test_productivity_problems_and_the_way_back(data):
    site = Productive()
    with drive(data, "super-productivity", site, [SP_TOKEN], origin="http://127.0.0.1:9") as port:
        session, view = port.open("view-tasks", preferences=SP)
        assert "Local REST API" in says(view)
        press(port, session, view, "Open Settings")
        assert made(port, "settings.open")
    with drive(data, "super-productivity", site, [SP_TOKEN]) as port:
        _, view = port.open("view-tasks", preferences={**SP, "apiBaseUrl": "http://user:pass@127.0.0.1"})
        assert "Check the API Address" in says(view) and not site.calls
        session, view = port.open("view-tasks", preferences=SP)
        for down, words in [((401, {"ok": False, "error": {"message": SP_TOKEN}}), "Not Accepted"), ((503, "x"), "Service Trouble"), ((200, {"ok": False, "error": {"message": "Busy"}}), "Busy"), ((200, "<html>"), "Unexpected Answer")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view), (down, view)
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["Отчёт", "Call", "Someday"]


def menu(port):
    """The menu bar item as it is now: (title, titles of the entries)."""
    last = made(port, "tray.set")[-1]
    return last["title"], [entry["title"] for entry in last["items"]]


def click(port, title):
    entry = next(e for e in made(port, "tray.set")[-1]["items"] if e["title"] == title)
    return port.request("background.event", resourceId="menu-bar", actionId=entry["id"])


def until(port, ready):
    """Serves the background work until `ready()`."""
    end = time.time() + 15
    while not ready():
        assert time.time() < end, f"nothing happened: {port.calls[-3:]}"
        port.request("background.event", resourceId="menu-bar", actionId="old", error="no longer available")
        time.sleep(0.05)


FOOTER = ["-", "Open Current Task", "Quick Add Task", "-", "Refresh Now", "Open Settings", "Remove This Item"]


def test_productivity_menu_bar(data):
    site = Productive()
    with drive(data, "super-productivity", site, [SP_TOKEN]) as port:
        port.open("menu-bar", preferences=SP)
        assert menu(port) == ("⏸", ["Nothing Is Being Tracked", "-", "Start Tracking", "Отчёт", "Call", "Someday", *FOOTER])
        assert made(port, "background.retain")[0]["durable"] is True
        click(port, "Отчёт")
        until(port, lambda: menu(port)[0] == "Отчёт 20m")
        assert menu(port)[1] == ["Tracking Now", "Отчёт · 20m today", "Stop Tracking", "-", "Start Tracking", "Call", "Someday", *FOOTER]
        click(port, "Stop Tracking")
        until(port, lambda: menu(port)[0] == "⏸")
        assert [path for _, path, _ in site.changes] == ["/tasks/a/start", "/task-control/stop"]
        site.down = (503, "x")
        click(port, "Refresh Now")
        assert menu(port)[1][0] == "Service Trouble"
        site.down = None
        click(port, "Refresh Now")
        assert menu(port)[0] == "⏸"
        click(port, "Open Settings")
        assert made(port, "settings.open")
        # A change in a view reaches the item without a click.
        session, view = port.open("current-task", preferences=SP)
        press(port, session, view, "Start Tracking", "Call")
        until(port, lambda: menu(port)[0].startswith("Call"))
    # The app starts again and hands the item back.
    with drive(data, "super-productivity", site, [SP_TOKEN]) as port:
        port.request("background.activate", key="menu-bar", data={})
        until(port, lambda: made(port, "tray.set"))
        assert menu(port)[0].startswith("Call")
        click(port, "Remove This Item")
        assert made(port, "tray.remove") and made(port, "background.release")
    assert not list((data / "ext").glob("*.protected"))


# --- tny --------------------------------------------------------------------------------------

TNY_TOKEN = "tny-token-for-tests"
TNY = {"accessToken": TNY_TOKEN}


class TnySite(Site):
    def __init__(self):
        super().__init__()
        self.links = [{"id": 1, "url": "https://tny.app/one", "original": "https://example.com/длинный", "clicks": 3, "favicon": None, "createdAt": "2026-12-01T10:00:00Z"},
                      {"id": 2, "url": "https://tny.app/two", "original": "https://example.org/", "clicks": 0, "createdAt": "2026-12-02T10:00:00Z"}]
        self.made, self.gone, self.refusal = [], [], None

    def answer(self, key, query, body, headers):
        assert key == "POST tny.app/api/graphql" and headers["authorization"] == "Bearer " + TNY_TOKEN
        body = json.loads(body)
        query, values = body["query"], body["variables"]
        status = {"success": not self.refusal, "errors": [{"name": "url", "messages": [self.refusal]}] if self.refusal else []}
        if "linkCreate" in query:
            self.made.append(values["url"])
            return {"data": {"linkCreate": {"link": None if self.refusal else {"id": 3, "url": "https://tny.app/new"}, "status": status}}}
        if "linkDestroyById" in query:
            self.gone.append(values["id"])
            self.links = [link for link in self.links if str(link["id"]) != values["id"]]
            return {"data": {"linkDestroyById": {"status": status}}}
        return {"data": {"viewer": {"links": {"data": [link for link in self.links if values["search"] in link["original"]]}}}}


def test_tny_shortens_the_selected_address(data):
    site, chosen, copied = TnySite(), {"text": " https://example.com/a?b=c\n"}, {"text": "https://example.com/copied"}
    with drive(data, "tny", site, [TNY_TOKEN], selection_read=lambda _: dict(chosen), clipboard_read=lambda _: dict(copied)) as port:
        _, reply = port.open("shorten-selected-url-and-copy", preferences=TNY)
        assert "Copied https://tny.app/new" in says(reply) and made(port, "clipboard.write")[0]["text"] == "https://tny.app/new"
        _, reply = port.open("shorten-selected-url-and-replace", preferences=TNY)
        assert made(port, "clipboard.pasteText") == [{"text": "https://tny.app/new"}] and len(made(port, "clipboard.write")) == 1
        chosen["text"] = ""
        port.open("shorten-selected-url-and-copy", preferences=TNY)
        assert site.made == ["https://example.com/a?b=c"] * 2 + ["https://example.com/copied"]
        copied["text"] = "just words"
        port.open("shorten-selected-url-and-copy", preferences=TNY, error="Select an address")
        port.open("shorten-selected-url-and-copy", error="personal access token")
        assert len(site.calls) == 3
        copied["text"] = "https://example.com/x"
        site.down = (500, "x")
        port.open("shorten-selected-url-and-replace", preferences=TNY, error="may have arrived")
        assert len(site.calls) == 4, "sent once"
        site.down, site.refusal = None, "This address is blocked " + TNY_TOKEN
        port.open("shorten-selected-url-and-replace", preferences=TNY, error="This address is blocked •••")
        assert len(made(port, "clipboard.pasteText")) == 1


def test_tny_links(data):
    site = TnySite()
    with drive(data, "tny", site, [TNY_TOKEN]) as port:
        session, view = port.open("manage-links", preferences=TNY)
        first = "https://example.com/длинный"
        assert titles(view) == [first, "https://example.org/"]
        assert {props["title"]: props["text"] for props in items(view, "List.Item.Detail.Metadata.Label")[:3]} == {"Tny URL": "https://tny.app/one", "Original": first, "Clicks": "3"}
        press(port, session, view, "Copy Tny URL", first)
        press(port, session, view, "Copy Original URL", first)
        press(port, session, view, "Replace Selected with Tny URL", first)
        press(port, session, view, "Open Tny URL", first)
        assert [call["text"] for call in made(port, "clipboard.write")] == ["https://tny.app/one", first]
        assert made(port, "clipboard.pasteText") == [{"text": "https://tny.app/one"}] and opened(port) == ["https://tny.app/one"]
        assert titles(port.search(session, "org")) == ["https://example.org/"]
        view = port.search(session, "")
        port.say["response"] = 0
        press(port, session, view, "Delete Tny URL", first)
        assert not site.gone
        port.say["response"] = 1
        view = press(port, session, view, "Delete Tny URL", first)
        assert site.gone == ["1"] and titles(view) == ["https://example.org/"]


def test_tny_problems_and_the_way_back(data):
    site = TnySite()
    with drive(data, "tny", site, [TNY_TOKEN]) as port:
        session, view = port.open("manage-links")
        assert "Access Token Needed" in says(view) and not site.calls
        press(port, session, view, "Create a Token")
        assert opened(port) == ["https://account.chief.app/api/tokens"]
        session, view = port.open("manage-links", preferences=TNY)
        scope = {"errors": [{"message": "Requires the scopes: ['tny:links:read'] " + TNY_TOKEN}], "data": {"viewer": None}}
        for down, words in [((401, {"message": "Unauthenticated."}), "Not Accepted"), ((200, scope), "The Token Is Not Enough"), ((200, {"data": {"viewer": None}}), "A Personal Token Is Needed"), ((503, "x"), "Service Trouble"), ((200, "[["), "Unexpected Answer")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view), (down, view)
        site.down = None
        assert len(titles(press(port, session, view, "Refresh"))) == 2


# --- in-the-time-zone -------------------------------------------------------------------------

CITY_LIST = "GET cdn.jsdelivr.net/npm/city-timezones@1.3.4/data/cityMap.json"
# Nothing here depends on the zone or the clock format of the computer.
CLOCKS = {"timeFormat": "24-hour", "showLocalTimezone": False}
PINNED = {"ids": ["Europe/London|London", "America/New_York|New York", "Asia/Tokyo|Tokyo"], "base": "Europe/London|London"}


def town(name, zone, country, lat, lng, pop):
    return {"city": name, "city_ascii": name, "lat": lat, "lng": lng, "pop": pop, "country": country, "province": name, "timezone": zone}


CITIES = [town("London", "Europe/London", "United Kingdom", 51.49, -0.11, 8e6), town("New York", "America/New_York", "United States of America", 40.75, -73.98, 1e7),
          town("Tokyo", "Asia/Tokyo", "Japan", 35.68, 139.75, 2e7), town("Kolkata", "Asia/Kolkata", "India", 22.49, 88.32, 9e6), town("Nowhere", None, "X", 0, 0, 1)]


def picture(view):
    return b64decode(markdown(view).split("base64,")[1].split(")")[0]).decode()


def base_time(port, session, view, row=None):
    press(port, session, view, "Copy Base ISO", row)
    return datetime.fromisoformat(made(port, "clipboard.write")[-1]["text"])


def row_of(view, name):
    return next(title for title in titles(view) if title.endswith(name))


def test_clocks_timeline_and_steps(data):
    seed(data, "zones", PINNED)
    site = Site({CITY_LIST: CITIES})
    with drive(data, "in-the-time-zone", site) as port:
        session, view = port.open("in-the-time-zone", preferences=CLOCKS)
        assert picture(view).startswith("<svg") and all(name in picture(view) for name in ["London", "New York", "Tokyo"])
        view = press(port, session, view, "Snap to Next Hour")
        start = base_time(port, session, view)
        assert start.minute == 0 and timedelta() < start - datetime.now(timezone.utc) <= timedelta(hours=1)
        view = press(port, session, view, "+1 Hour")
        view = press(port, session, view, "-30 Minutes")
        assert base_time(port, session, view) - start == timedelta(minutes=30)
        view = press(port, session, view, "Snap to Previous Hour")
        assert base_time(port, session, view) == start
        view = press(port, session, view, "Reset to Now")
        assert abs(base_time(port, session, view) - datetime.now(timezone.utc)) < timedelta(minutes=2)
        # Only a new minute draws again; three questions in a row cannot meet three of them.
        assert any("root" not in (port.refresh(session) or {}) for _ in range(3))
        assert site.count(CITY_LIST) == 1
    site.down = (503, "x")
    with drive(data, "in-the-time-zone", site) as port:
        _, view = port.open("in-the-time-zone", preferences=CLOCKS)
        assert "missing" not in markdown(view), "the kept list is used"


def test_clocks_cities(data):
    seed(data, "zones", PINNED)
    with drive(data, "in-the-time-zone", Site({CITY_LIST: CITIES})) as port:
        session, view = port.open("in-the-time-zone", preferences={**CLOCKS, "cityOrder": "custom"})
        view = press(port, session, view, "Edit Timezones")
        assert [title.split()[-1] for title in titles(view)] == ["London", "York", "Tokyo"]
        view = press(port, session, view, "Move Down", row_of(view, "New York"))
        assert stored(data, "zones")["ids"] == ["Europe/London|London", "Asia/Tokyo|Tokyo", "America/New_York|New York"]
        found = port.search(session, "kolk")
        assert titles(found) == ["Kolkata, India"]
        view = press(port, session, found, "Set as Base", "Kolkata, India")
        assert stored(data, "zones")["base"] == "Asia/Kolkata|Kolkata" and titles(view)[0].endswith("Kolkata") and "GMT+5:30" in says(view)
        assert "No Results" in says(port.search(session, "zzzz"))
        view = port.search(session, "")
        view = press(port, session, view, "Remove City", row_of(view, "Tokyo"))
        assert stored(data, "zones")["ids"] == ["Europe/London|London", "America/New_York|New York", "Asia/Kolkata|Kolkata"]
        view = press(port, session, view, "Use System Timezone", titles(view)[0])
        assert stored(data, "zones")["base"] is None and "System timezone" in says(view)
        view = press(port, session, view, "Timeline View", titles(view)[0])
        assert "New York" in picture(view) and "Tokyo" not in picture(view)


def test_clocks_without_the_city_list(data):
    seed(data, "zones", PINNED)
    site = Site({CITY_LIST: CITIES})
    site.down = (503, "x")
    with drive(data, "in-the-time-zone", site) as port:
        session, view = port.open("in-the-time-zone", preferences={**CLOCKS, "timeFormat": "12-hour"})
        assert "Tokyo" in picture(view) and "Sunrise and sunset are missing" in markdown(view)
        press(port, session, view, "Edit Timezones")
        view = port.search(session, "kolkata")
        assert "The city list is not loaded" in says(view)
        site.down = None
        view = press(port, session, view, "Load the City List Again")
        assert titles(view) == ["Kolkata, India"]


# --- fisher -----------------------------------------------------------------------------------

REGISTRY = SOURCES + "fisher/plugin-registry.json"
PLUGINS = [{"name": "z", "url": "https://github.com/alpha/z", "description": "Jump to folders"}, {"name": "fzf", "url": "https://github.com/beta/fzf.fish", "description": "Search files"}]
CORE = "jorgebucaran/fisher"
GITHUB_TOKEN = "github-token-for-tests"
FISH = """
import os, pathlib
here = pathlib.Path(__file__).resolve().parent
kept, mode = here / "installed", (here / "mode").read_text()
plugins, name, command = kept.read_text().split(), os.environ.get("TEZBAR_FISHER_PLUGIN", ""), sys.argv[3]
if mode == "unknown":
    sys.exit(print("fish: Unknown command: fisher", file=sys.stderr) or 127)
print("Welcome to fish")
if mode == "bad" and command != "fisher list":
    sys.exit(print(f"fisher: Plugin not found: {name}", file=sys.stderr) or 1)
if command == "fisher list":
    print("\\n".join(plugins))
elif command == "fisher install $TEZBAR_FISHER_PLUGIN":
    kept.write_text("\\n".join([*plugins, name]))
elif command == "fisher remove $TEZBAR_FISHER_PLUGIN":
    kept.write_text("\\n".join(plugin for plugin in plugins if plugin != name))
elif command not in ("fisher update", "fisher update $TEZBAR_FISHER_PLUGIN"):
    sys.exit(3)
"""


class Fish(FakeTools):
    def __init__(self, folder, *plugins):
        super().__init__(folder, fish=FISH)
        self.mode()
        (self.folder / "installed").write_text("\n".join(plugins))

    def mode(self, mode=""):
        (self.folder / "mode").write_text(mode)

    def changes(self):
        assert all(call[:3] == ["fish", "-l", "-c"] for call in self.calls())
        return [call[3] for call in self.calls() if call[3] != "fisher list"]


def fisher_site():
    return Site({REGISTRY: PLUGINS, "GET api.github.com/repos/alpha/z": {"stargazers_count": 42, "updated_at": "2026-03-05T12:00:00Z"},
                 "GET api.github.com/repos/alpha/z/releases/latest": {"tag_name": "v1.2"}, "GET api.github.com/repos/beta/fzf.fish": {"stargazers_count": 7, "updated_at": "2026-03-05T12:00:00Z"}})


@mac_only
def test_fisher_installed_plugins(data):
    fish, site = Fish(data, CORE, "alpha/z@v1"), fisher_site()
    with drive(data, "fisher", site, [GITHUB_TOKEN], fish.env) as port:
        session, view = port.open("list-installed-plugins", preferences={"githubToken": GITHUB_TOKEN})
        assert titles(view) == ["alpha/z@v1"] and item(view, "alpha/z@v1")["subtitle"] == "Jump to folders"
        view = choose(port, session, view, "all")
        assert titles(view) == [CORE, "alpha/z@v1"] and "Core" in says(item(view, CORE))
        detail = press(port, session, view, "View Details", "alpha/z@v1")
        assert facts(detail) == {"Status": "Installed", "GitHub": "github.com/alpha/z", "Stars": "42", "Last Updated": "5 Mar 2026", "Latest Version": "1.2"}
        assert all(headers["authorization"] == "Bearer " + GITHUB_TOKEN for key, _, headers, _ in site.calls if "api.github.com" in key)
        assert not any("authorization" in headers for key, _, headers, _ in site.calls if "raw." in key)
        press(port, session, detail, "Copy Install Command")
        press(port, session, detail, "Open on GitHub")
        assert made(port, "clipboard.write")[0]["text"] == "fisher install alpha/z@v1" and opened(port) == ["https://github.com/alpha/z"]
        port.say["response"] = 0
        press(port, session, detail, "Remove Plugin")
        assert not fish.changes()
        port.say["response"] = 1
        detail = press(port, session, detail, "Update Plugin")
        detail = press(port, session, detail, "Remove Plugin")
        assert fish.changes() == ["fisher update $TEZBAR_FISHER_PLUGIN", "fisher remove $TEZBAR_FISHER_PLUGIN"] and facts(detail)["Status"] == "Not installed"
        assert titles(back(port, session, detail)) == [CORE]


@mac_only
def test_fisher_search_and_install(data):
    fish, site = Fish(data, CORE, "alpha/z"), fisher_site()
    with drive(data, "fisher", site, env=fish.env) as port:
        site.down = (503, "x")
        session, view = port.open("search-plugins")
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["z", "fzf"] and "Installed" in says(item(view, "z"))
        assert titles(port.search(session, "files")) == ["fzf"]
        view = port.search(session, "")
        view = choose(port, session, view, "uninstalled")
        assert titles(view) == ["fzf"]
        detail = press(port, session, view, "View Details", "fzf")
        assert facts(detail)["Status"] == "Not installed" and facts(detail)["Latest Version"] == "–"
        fish.mode("bad")
        detail = wrong(port, session, detail, "Install Plugin", "Plugin not found: beta/fzf.fish")
        fish.mode()
        detail = press(port, session, detail, "Install Plugin")
        assert fish.changes() == ["fisher install $TEZBAR_FISHER_PLUGIN"] * 2 and facts(detail)["Status"] == "Installed"
        assert "No Plugins" in says(back(port, session, detail))


@mac_only
def test_fisher_remove_and_update(data):
    fish = Fish(data, CORE, "alpha/z", "beta/fzf.fish")
    with drive(data, "fisher", fisher_site(), env=fish.env) as port:
        session, view = port.open("update-plugins")
        assert titles(view) == ["Update All Plugins", "alpha/z", "beta/fzf.fish"]
        view = press(port, session, view, "Update All", "Update All Plugins")
        view = press(port, session, view, "Update Plugin", "alpha/z")
        assert fish.changes() == ["fisher update", "fisher update $TEZBAR_FISHER_PLUGIN"]
        session, view = port.open("remove-plugin")
        assert titles(view) == ["alpha/z", "beta/fzf.fish"], "Fisher itself is not offered"
        port.say["response"] = 0
        press(port, session, view, "Remove Plugin", "alpha/z")
        assert len(fish.changes()) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Remove Plugin", "alpha/z")
        assert titles(view) == ["beta/fzf.fish"] and len(fish.changes()) == 3


@mac_only
def test_fisher_without_fish_or_fisher(data):
    fish = Fish(data, CORE, "alpha/z")
    (fish.folder / "fish").unlink()
    with drive(data, "fisher", fisher_site(), env=fish.env) as port:
        session, view = port.open("list-installed-plugins")
        assert "Fish Was Not Found" in says(view)
        fish.put("fish", FISH)
        fish.mode("unknown")
        view = press(port, session, view, "Refresh")
        assert "Fisher Is Not Installed" in says(view)
        press(port, session, view, "Open the Page of Fisher")
        assert opened(port) == ["https://github.com/jorgebucaran/fisher"]
        _, search = port.open("search-plugins")
        assert titles(search) == ["z", "fzf"] and "What is installed is unknown" in says(search)
        fish.mode()
        assert titles(press(port, session, view, "Refresh")) == ["alpha/z"]


# --- typora-note-creator ----------------------------------------------------------------------

def test_notes_are_made_and_opened(data):
    folder = data / "Заметки"
    folder.mkdir()
    settings, apps = {"notesDir": str(folder), "appPath": "Typora"}, [{"name": "Typora", "path": "/srv/apps/Typora"}]
    with drive(data, "typora-note-creator", apps_list=lambda _: list(apps), shell_openWithApp=True, shell_reveal=True) as port:
        session, view = port.open("create-note", preferences=settings)
        assert (folder / ".note-templates").is_dir()
        (folder / ".note-templates" / "meeting.md").write_text("# Meeting\n", encoding="utf-8")
        press(port, session, view, "Show Template Folder")
        press(port, session, view, "Copy Template Folder Path")
        assert made(port, "shell.reveal")[0]["path"] == made(port, "clipboard.write")[0]["text"] == str(folder / ".note-templates")
        view = press(port, session, view, "Create Note", **fill(view, title=" План ", useIndex=False, template=""))
        note = folder / "План" / "План.md"
        assert note.read_text(encoding="utf-8") == "# План\n\n" and "Created the note" in says(view)
        assert made(port, "shell.openWithApp") == [{"path": str(note), "appPath": "/srv/apps/Typora"}]
        note.write_text("mine", encoding="utf-8")
        view = wrong(port, session, view, "Create Note", "It was not changed", **fill(view, title="План", useIndex=False, template=""))
        assert note.read_text(encoding="utf-8") == "mine" and fields(view)["title"]["defaultValue"] == "План"
        for bad in ["", "../out", "a:b", ".."]:
            view = quiet(press, port, session, view, "Create Note", **fill(view, title=bad, useIndex=False, template=""))
            assert "Check the Form" in says(view), bad
        view = press(port, session, view, "Create Note", **fill(view, title="Team", useIndex=True, template="meeting.md"))
        assert (folder / "Team" / "index.md").read_text(encoding="utf-8") == "# Meeting\n"
        assert fields(view)["template"]["defaultValue"] == "meeting.md" and fields(view)["useIndex"]["defaultValue"] is True, "kept for the next time"
        assert sorted(path.name for path in folder.iterdir()) == [".note-templates", "Team", "План"] and not (data / "out").exists()


def test_notes_problems_and_the_way_back(data):
    folder = data / "notes"
    settings = {"notesDir": str(folder), "appPath": {"name": "Mark"}}
    with drive(data, "typora-note-creator", apps_list=[]) as port:
        session, view = port.open("create-note", preferences=settings)
        assert "Notes Folder Not Found" in says(view)
        press(port, session, view, "Open Settings")
        assert made(port, "settings.open")
        folder.mkdir()
        view = press(port, session, view, "Refresh")
        press(port, session, view, "Open Documentation")
        assert opened(port)
        wrong(port, session, view, "Create Note", "Mark was not found", **fill(view, title="one", useIndex=False, template=""))
        assert (folder / "one" / "one.md").exists(), "the note stays, only the app is missing"


# --- oblique-strategies -----------------------------------------------------------------------

CARD_FILE = SOURCES + "oblique-strategies/src/oblique-strategies.json"
CARDS = [{"strategy": "Test card one", "edition": 1}, {"strategy": "Проверка\nsecond line", "edition": 2}]


def test_oblique_random_card(data):
    site = Site({CARD_FILE: CARDS})
    site.down = (503, "x")
    with drive(data, "oblique-strategies", site) as port:
        session, view = port.open("get-oblique-strategy")
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        seen = {markdown(view)}
        view = press(port, session, view, "New Strategy")
        seen.add(markdown(view))
        assert seen == {"| Test card one |\n| - |", "| **Проверка** |\n| - |\n| second line |"}, "never the same card twice in a row"
        press(port, session, view, "Copy to Clipboard")
        press(port, session, view, "Paste")
        assert made(port, "clipboard.write")[0]["text"] == made(port, "clipboard.pasteText")[0]["text"] and made(port, "clipboard.pasteText")[0]["text"] in [card["strategy"] for card in CARDS]
    # Later the cards come from this computer.
    before, site.down = len(site.calls), (503, "x")
    with drive(data, "oblique-strategies", site) as port:
        _, view = port.open("get-oblique-strategy", preferences={"displayMode": "code"})
        assert markdown(view).startswith("```\n") and len(site.calls) == before


def test_oblique_search(data):
    site = Site({CARD_FILE: CARDS})
    with drive(data, "oblique-strategies", site) as port:
        session, view = port.open("search-oblique-strategies")
        assert titles(view) == ["Test card one", "Проверка"] and item(view, "Проверка")["subtitle"] == "second line"
        assert titles(port.search(session, "SECOND")) == ["Проверка"]
        view = port.search(session, "")
        view = choose(port, session, view, "1")
        assert titles(view) == ["Test card one"]
        card = press(port, session, view, "View Strategy", "Test card one")
        assert "Test card one" in markdown(card)
        view = back(port, session, card)
        assert "strategy" in says(press(port, session, view, "Random Strategy", "Test card one")).lower()
        _, view = port.open("search-oblique-strategies")
        assert titles(view) == ["Test card one"], "the edition is kept"


def test_oblique_new_card(data):
    answers, asked = ['"Turn it around"', "Leave a gap"], []

    def ask(params):
        asked.append(params["prompt"])
        return answers.pop(0) if answers else RuntimeError("no provider")
    with drive(data, "oblique-strategies", ai_ask=ask) as port:
        session, view = port.open("generate-new-oblique-strategy", preferences={"displayMode": "h2"})
        assert markdown(view) == "## Turn it around" and "Turn it around" not in asked[0]
        view = press(port, session, view, "New Strategy")
        assert markdown(view) == "## Leave a gap" and "Turn it around" in asked[1]
        view = press(port, session, view, "New Strategy")
        assert "Tezbar AI Did Not Answer" in says(view)
        answers.append("Again")
        assert markdown(press(port, session, view, "Refresh")) == "## Again"


# --- screenpipe -------------------------------------------------------------------------------

class PipeSite(Site):
    def __init__(self):
        super().__init__()
        self.pipes, self.changes, self.refusal = {"search": True, "obsidian": False}, [], None

    def answer(self, key, query, body, headers):
        assert "authorization" not in headers
        if key == "GET localhost/pipes/list":
            return {"success": True, "data": [{"id": id, "enabled": on, "port": 3100 if on else None, "source": "private-source", "config": {"key": "private-config"}} for id, on in self.pipes.items()]}
        to, id = key.removeprefix("POST localhost/pipes/"), json.loads(body)["pipe_id"]
        self.changes.append((to, id))
        if self.refusal:
            return {"success": False, "error": self.refusal}
        self.pipes[id] = to == "enable"
        return {"success": True}


def test_screenpipe_pipes(data):
    site = PipeSite()
    with drive(data, "screenpipe", site, ["private-source", "private-config"]) as port:
        session, view = port.open("list-pipes")
        assert titles(view) == ["Search", "Obsidian"] and "3100" in says(item(view, "Search"))
        press(port, session, view, "Open in Browser", "Search")
        assert opened(port) == ["http://localhost:3100/"]
        assert titles(port.search(session, "obs")) == ["Obsidian"]
        view = port.search(session, "")
        view = press(port, session, view, "Enable Pipe", "Obsidian")
        view = press(port, session, view, "Disable Pipe", "Search")
        assert site.changes == [("enable", "obsidian"), ("disable", "search")] and "Pipe disabled" in says(view)
        site.refusal = "Port is taken"
        view = wrong(port, session, view, "Enable Pipe", "Port is taken", "Search")
        site.refusal, site.down, before = None, (500, "x"), len(site.calls)
        wrong(port, session, view, "Enable Pipe", "may have arrived", "Search")
        assert len(site.calls) == before + 1, "sent once"
    assert {key for key, *_ in site.calls} == {"GET localhost/pipes/list", "POST localhost/pipes/enable", "POST localhost/pipes/disable"}
    assert not list((data / "ext").rglob("storage.json")), "nothing is kept"


def test_screenpipe_problems_and_the_way_back(data):
    with drive(data, "screenpipe", origin="http://127.0.0.1:9") as port:
        _, view = port.open("list-pipes")
        assert "Screenpipe Is Not Running" in says(view)
    site = PipeSite()
    with drive(data, "screenpipe", site) as port:
        session, view = port.open("list-pipes")
        for down, words in [((401, "x"), "Screenpipe Wants a Key"), ((503, "x"), "Service Trouble"), ((200, {"success": False, "error": "Broken"}), "Broken"), ((200, []), "Unexpected Answer"), ((200, {"data": []}), "No Pipes")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view), (down, view)
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["Search", "Obsidian"]


if __name__ == "__main__":
    run(globals())
