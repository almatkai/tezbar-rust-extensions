"""Protocol tests for the tasks-b lane. Run through tools/verify.py."""
import base64
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import sys
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import urlopen

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
# Letters only: Markdown escapes anything else, which would hide a leak.
SECRET = "SyntheticKeyXq"
NOW = datetime.now(timezone.utc).replace(microsecond=0)
TODAY = datetime.now().date()
BASICS = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True}


def iso(moment):
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


class Api:
    """A synthetic service. Routes are "METHOD host/path" with data or a function of (query, body)."""

    def __init__(self, routes):
        self.routes, self.fail, self.changes, self.asked, self.missing = routes, None, [], [], []

    def __call__(self, method, host, path, query, headers, body):
        if self.fail:
            return self.fail
        data = json.loads(body) if body else None
        route = self.routes.get(f"{method} {host}{path}")
        if route is None:
            self.missing.append(f"{method} {host}{path}")
            return 404, {"message": "Not found"}
        asked = {k: v[0] for k, v in parse_qs(query, keep_blank_values=True).items()}
        self.asked.append((path, asked, data))
        if method != "GET" and not path.endswith("/search/jql"):
            self.changes.append((method, path, data))
        reply = route(asked, data) if callable(route) else route
        return reply if isinstance(reply, tuple) else (200, reply)

    def last(self, path):
        """The query and body of the latest request to `path`."""
        return next((query, body) for asked, query, body in reversed(self.asked) if asked == path)


FAILURES = [
    (503, "down"),
    (429, {"message": "slow down"}, {"Retry-After": "60"}),
    (404, {"message": "gone"}),
    (200, "not json"),
    (200, {"odd": 1}),
    (401, {"message": f"Bad key {SECRET}"}),
]


def dumps(value):
    return json.dumps(value, ensure_ascii=False)


def port(slug, data, origin=None, answer=None, **effects):
    """A running extension. `answer["yes"]` is what the user clicks in a question: 0 or 1."""
    known = dict(BASICS)
    if answer is not None:
        known["host.dialog.confirm"] = lambda _: {"response": answer["yes"]}
    known.update({"host." + name.replace("_", ".", 1): effect for name, effect in effects.items()})
    return Port(BINS, LANE, slug, data, known, origin)


def called(running, method):
    return [params for name, params in running.calls if name == method]


def recovers(running, api, command, preferences, good, failures=FAILURES):
    """Every failure is a screen without the key, and Refresh shows the data once it is there."""
    for failure in failures:
        api.fail = failure
        session, view = running.open(command, preferences=preferences)
        assert SECRET not in dumps(view), view
        assert good not in dumps(view["root"]), (failure, view)
        view = running.act(session, action(view, "Refresh"))
        api.fail = None
        view = running.act(session, action(view, "Refresh"))
        assert good in dumps(view), (failure, view)
        running.dispose(session)


def needs_key(running, command, title, **preferences):
    session, view = running.open(command, preferences=preferences)
    assert title in dumps(view["root"]), view
    running.act(session, action(view, "Open Settings"))
    assert called(running, "host.settings.open")


def said(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def markdown(view):
    return view["root"]["props"]["markdown"]


def row(view, title):
    return next(props for props in items(view) if props["title"] == title)


def do(running, session, view, label, title=None, /, error=None, **values):
    """Runs the action `label`, of the row `title` if one is given."""
    return running.act(session, action(view, label, row(view, title) if title else None), error=error, **values)


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if n["props"].get("id")}


def options(view, name):
    node = next(n for n in view["root"]["children"] if n["props"].get("id") == name)
    return {n["props"]["value"]: n["props"]["title"] for n in node["children"]}


def choose(running, session, view, value):
    return running.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def choices(view):
    return {n["props"]["value"]: n["props"]["title"] for n in view["root"]["props"]["searchBarAccessory"]["children"]}


def back(running, session, view):
    return running.act(session, view["root"]["props"]["backActionId"])


def facts(node):
    return {n["props"]["title"]: n["props"]["text"] for n in node["metadata"]["children"]}


def sections(view):
    return titles(view, "List.Section")


def notes(props):
    return [a.get("text") or a["tag"]["value"] for a in props["accessories"]]


def empty(view):
    return items(view, "List.EmptyView")[0]["title"]


def header(call, name):
    return next((v for k, v in call[4].items() if k.lower() == name.lower()), None)


def stored(folder):
    return b"".join(path.read_bytes() for path in folder.rglob("*") if path.is_file())


# ---- simple-memo ----

def test_simple_memo_keeps_memos(data):
    answer = {"yes": 0}
    with port("simple-memo", data, answer=answer) as app:
        session, view = app.open("search-memos")
        assert empty(view) == "No Memos Yet"
        first, form = app.open("create-memo")
        failed = do(app, first, form, "Save Memo", title="  ", content="# Привет")
        assert fields(failed)["title"]["error"] == "Enter a title" and fields(failed)["content"]["defaultValue"] == "# Привет"
        done = do(app, first, failed, "Save Memo", title="Заметка 😀", content="# Привет\nмир")
        assert "Memo Saved" in markdown(done), done
        app.open("quick-memo", arguments={"content": "купить хлеб и молоко завтра"})
        app.open("quick-memo", arguments={"content": " "}, error="Type the text")
        view = do(app, session, view, "New Memo")
        view = back(app, session, view)
        view = app.search(session, "")
        session, view = app.open("search-memos")
        assert titles(view) == [f"{TODAY} - купить хлеб и молоко…", "Заметка 😀"], view
        view = app.search(session, "мир ЗАМЕТКА")
        assert titles(view) == ["Заметка 😀"] and "# Привет" in dumps(view)
        view = do(app, session, view, "Open Memo", "Заметка 😀")
        app.act(session, action(view, "Copy Memo"))
        assert called(app, "host.clipboard.write")[-1] == {"text": "# Привет\nмир"}
        view = do(app, session, view, "Edit Memo")
        assert fields(view)["title"]["defaultValue"] == "Заметка 😀"
        view = do(app, session, view, "Save Memo", title="Новое", content="x")
        assert view["title"] == "Новое" and "Memo Saved" in said(view)
        view = back(app, session, view)
        assert titles(view)[0] == "Новое" and len(titles(view)) == 2
        kept = do(app, session, view, "Delete Memo", "Новое")
        assert kept["mode"] == "unchanged"
        answer["yes"] = 1
        view = do(app, session, view, "Delete Memo", "Новое")
        assert len(titles(view)) == 1
        view = do(app, session, view, "Delete All Memos")
        assert empty(view) == "No Memos Yet"


def test_simple_memo_shows_very_long_lists(data):
    rows = [{"id": f"m{n}", "title": f"Memo {n}", "content": "ж" * 30000, "updatedAt": iso(NOW)} for n in range(230)]
    with port("simple-memo", data) as app:
        app.open("quick-memo", arguments={"content": "x"})
        path = next(data.rglob("memos/*.json"))
        path.write_text(json.dumps({"rows": rows}), encoding="utf-8")
        session, view = app.open("search-memos")
        assert len(items(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        view = app.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 200
        path.write_text("{broken", encoding="utf-8")
        _, view = app.open("search-memos")
        assert "Something Went Wrong" in markdown(view)


# ---- checklist ----

def test_checklist_is_made_worked_through_and_shared(data):
    answer, clip = {"yes": 1}, {"text": "just words"}
    with port("checklist", data, answer=answer, clipboard_read=lambda _: clip["text"]) as app:
        session, view = app.open("show-checklists")
        form = do(app, session, view, "New Checklist")
        assert fields(form)["title"]["defaultValue"] == ""
        form = do(app, session, form, "Save Checklist", title="", tasks="\n \n")
        assert fields(form)["title"]["error"] and fields(form)["tasks"]["error"]
        view = do(app, session, form, "Save Checklist", title="Релиз 🚀", tasks="Собрать\n\nПроверить")
        assert sections(view) == ["All Checklists"] and items(view)[0]["subtitle"] == "2 tasks"
        do(app, session, view, "Copy to Share", "Релиз 🚀")
        clip["text"] = called(app, "host.clipboard.write")[-1]["text"]
        assert json.loads(clip["text"]) == {"title": "Релиз 🚀", "tasks": [{"name": "Собрать"}, {"name": "Проверить"}]}
        form = do(app, session, view, "New Checklist")
        assert fields(form)["tasks"]["defaultValue"] == "Собрать\nПроверить"
        view = back(app, session, form)
        work = do(app, session, view, "Start Checklist", "Релиз 🚀")
        work = do(app, session, work, "Mark as Completed", "Собрать")
        assert work["title"] == "Релиз 🚀 (1/2)"
        assert titles(choose(app, session, work, "open")) == ["Проверить"]
        work = choose(app, session, choose(app, session, work, "all"), "completed")
        assert titles(work) == ["Собрать"]
        view = back(app, session, work)
        assert sections(view) == ["Open Checklists"] and notes(items(view)[0]) == ["1/2"]
        form = do(app, session, view, "Edit Checklist", "Релиз 🚀")
        view = do(app, session, form, "Save Checklist", title="Релиз", tasks="Собрать\nВыложить\nНаписать")
        assert notes(items(view)[0]) == ["1/3"]
        work = do(app, session, view, "Resume Checklist", "Релиз")
        work = do(app, session, work, "Mark as Completed", "Выложить")
        done = do(app, session, work, "Mark as Completed", "Написать")
        assert "All Done" in markdown(done)
        app.act(session, action(done, "Copy as Markdown"))
        assert called(app, "host.clipboard.write")[-1]["text"] == "- ✅ Собрать\n- ✅ Выложить\n- ✅ Написать\n"
        app.act(session, action(done, "Copy for Jira"))
        assert called(app, "host.clipboard.write")[-1]["text"].startswith("* ✅ Собрать\n")
        view = back(app, session, done)
        assert sections(view) == ["All Checklists"] and notes(items(view)[0]) == []
        view = back(app, session, do(app, session, view, "Start Checklist", "Релиз"))
        view = do(app, session, view, "Close Checklist", "Релиз")
        assert sections(view) == ["All Checklists"]
        assert empty(app.search(session, "нет такого")) == "No Checklist Found"
        view = app.search(session, "")
        assert empty(do(app, session, view, "Delete Checklist", "Релиз")) == "No Checklists Yet"


# ---- project-hub ----

def test_project_hub_groups_and_opens_links(data):
    answer = {"yes": 1}
    with port("project-hub", data, answer=answer) as app:
        session, view = app.open("manage-projects")
        form = do(app, session, view, "New Project")
        assert options(form, "color")["#34C759"] == "Green"
        form = do(app, session, form, "Save Project", title=" ")
        view = do(app, session, form, "Save Project", title="Сайт 🌍", subtitle="Главный", color="#34C759")
        assert titles(view) == ["Сайт 🌍"] and "#34C759" in dumps(items(view)[0]["icon"])
        for url, name in (("example.com/страница", ""), ("http://10.0.0.2:8080/x", "Дома")):
            form = do(app, session, view, "Add Link", "Сайт 🌍")
            form = do(app, session, form, "Save Link", url="javascript:alert(1)", title=name)
            assert "web address" in fields(form)["url"]["error"]
            view = do(app, session, form, "Save Link", url=url, title=name)
        assert notes(items(view)[0]) == ["2 links"]
        links = do(app, session, view, "Show Links", "Сайт 🌍")
        assert titles(links) == ["example.com", "Дома"]
        links = do(app, session, links, "Open Link", "Дома")
        assert called(app, "host.shell.open")[-1]["target"] == "http://10.0.0.2:8080/x"
        do(app, session, links, "Copy URL", "Дома")
        form = do(app, session, links, "Edit Link", "Дома")
        links = do(app, session, form, "Save Link", url="https://a.example", title="Дача")
        links = do(app, session, links, "Delete Link", "example.com")
        assert titles(links) == ["Дача"]
        view = back(app, session, links)
        assert sections(view) == ["Recent Projects", "All Projects"]
        assert titles(app.search(session, "дача")) == ["Сайт 🌍"]
        view = app.search(session, "")
        for n in range(6):
            form = do(app, session, view, "Add Link", "Сайт 🌍")
            view = do(app, session, form, "Save Link", url=f"https://b.example/{n}", title="")
        opened = len(called(app, "host.shell.open"))
        answer["yes"] = 0
        do(app, session, view, "Open All Links", "Сайт 🌍")
        assert len(called(app, "host.shell.open")) == opened
        answer["yes"] = 1
        view = do(app, session, view, "Open All Links", "Сайт 🌍")
        assert len(called(app, "host.shell.open")) == opened + 7 and "7 links" in said(view)
        assert empty(do(app, session, view, "Delete Project", "Сайт 🌍")) == "No Projects Yet"


# ---- jira2git ----

JIRA2GIT = {"domain": "my.atlassian.net", "user": "a@b.c", "token": SECRET}


def test_jira2git_copies_a_branch_name(data):
    api = Api({"GET my.atlassian.net/rest/api/2/issue/AB-12": {"key": "AB-12", "fields": {"summary": "Fix: the login / Вход!"}}})
    page = {"url": "https://my.atlassian.net/browse/AB-12"}
    with web(api) as (origin, seen), port("jira2git", data, origin) as app:
        _, reply = app.open("transform", preferences=JIRA2GIT, arguments=page)
        assert called(app, "host.clipboard.write") == [{"text": "feature/AB-12-fix-the-login-вход"}] and "Copied" in reply["message"]
        assert base64.b64decode(header(seen[0], "Authorization").split()[1]).decode() == f"a@b.c:{SECRET}"
        app.open("transform", preferences=JIRA2GIT, arguments={**page, "prefix": "bug"})
        assert called(app, "host.clipboard.write")[-1]["text"].startswith("bug/AB-12-")
        app.open("transform", preferences=JIRA2GIT, arguments={"url": "https://my.atlassian.net"}, error="no Jira issue key")
        app.open("transform", arguments=page, error="extension settings")
        for failure, message in ((401, "rejected"), (404, "Issue does not exist"), (503, "problems")):
            api.fail = (failure, {"errorMessages": [f"Issue does not exist {SECRET}"]})
            app.open("transform", preferences=JIRA2GIT, arguments=page, error=message)
        api.fail = None
        app.open("transform", preferences=JIRA2GIT, arguments=page)
        assert len(called(app, "host.clipboard.write")) == 3


# ---- everhour ----

EVERHOUR = {"token": SECRET}
EVER = "api.everhour.com"


def everhour(timer):
    def start(_, body):
        timer.update(status="active", duration=60, comment=(body or {}).get("comment"), task={"id": (body or {}).get("task", ""), "name": "Дизайн"})
        return dict(timer)

    def stop(*_):
        timer.clear()
        timer["status"] = "stopped"
        return {"status": "stopped", "taskTime": {"task": {"name": "Дизайн"}}}

    record = {"time": 1800, "task": {"id": "ev:1", "name": "Дизайн", "projects": ["p"]}}
    return Api({
        f"GET {EVER}/projects": lambda q, _: [p for p in ({"id": "p", "name": "Сайт"}, {"id": "q", "name": "App"}) if q["query"].lower() in p["name"].lower()],
        f"GET {EVER}/projects/p/tasks": lambda q, _: [{"id": f"t{q['page']}{n}", "name": f"Task {q['page']}-{n}"} for n in range(250)] if q["page"] == "1" else [{"id": "ev:1", "name": "Дизайн"}],
        f"GET {EVER}/users/me/time": [record, record],
        f"GET {EVER}/timers/current": lambda *_: dict(timer),
        f"POST {EVER}/timers": start,
        f"DELETE {EVER}/timers/current": stop,
        f"POST {EVER}/tasks/ev:1/time": {},
    })


def test_everhour_tracks_time(data):
    timer = {"status": "stopped"}
    api = everhour(timer)
    with web(api) as (origin, seen), port("everhour", data, origin) as app:
        needs_key(app, "index", "Not Set Up")
        session, view = app.open("index", preferences=EVERHOUR)
        assert titles(view) == ["Сайт", "App"] and header(seen[0], "X-Api-Key") == SECRET
        view = app.search(session, "сайт")
        tasks = do(app, session, view, "Show Tasks", "Сайт")
        assert len(items(tasks)) == 250 and tasks["root"]["props"]["pagination"]["hasMore"]
        tasks = app.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert row(tasks, "Дизайн")["subtitle"] == "60 min in the last 7 days"
        session, view = app.open("recentTasks", preferences=EVERHOUR)
        view = do(app, session, view, "Start Timer", "Дизайн")
        assert api.changes[-1] == ("POST", "/timers", {"task": "ev:1"}) and notes(items(view)[0]) == ["Timer running"]
        view = do(app, session, view, "Stop Timer", "Дизайн")
        assert "Timer Stopped: Дизайн" in said(view)
        form = do(app, session, view, "Log Time", "Дизайн")
        form = do(app, session, form, "Log Time", hours="1.5", date="вчера")
        assert fields(form)["date"]["error"]
        view = do(app, session, form, "Log Time", hours="1.5", date="2026-05-24")
        assert api.changes[-1] == ("POST", "/tasks/ev:1/time", {"time": 5400, "date": "2026-05-24"}) and "1h 30m" in said(view)
        assert not api.missing, api.missing


def test_everhour_timer_command_acts_once(data):
    timer = {"status": "stopped"}
    api = everhour(timer)
    with web(api) as (origin, _), port("everhour", data, origin) as app:
        def ask(**arguments):
            return app.open("currentTimer", preferences=EVERHOUR, arguments=arguments)[1]["message"]
        assert ask() == "No timer is running" and ask(quickAction="stop") == "The timer is already stopped" and not api.changes
        assert "started" in ask(quickAction="start", comment="код") and api.changes == [("POST", "/timers", {"comment": "код"})]
        assert "already running" in ask(quickAction="start") and "код" in ask() and len(api.changes) == 1
        assert "stopped: Дизайн" in ask(quickAction="stop") and api.changes[-1][0] == "DELETE"
        app.open("currentTimer", error="API token")
        api.fail = (401, {"message": f"Bad {SECRET}"})
        app.open("currentTimer", preferences=EVERHOUR, error="rejected")


def test_everhour_recovers(data):
    api = everhour({"status": "stopped"})
    with web(api) as (origin, _), port("everhour", data, origin) as app:
        recovers(app, api, "index", EVERHOUR, "Сайт")
        recovers(app, api, "recentTasks", EVERHOUR, "Дизайн")


# ---- clockify ----

CLOCKIFY = {"token": SECRET, "region": "EU"}
CLOCK = "euc1.clockify.me/api/v1"
MENU = {"host.tray.set": {"ok": True}, "host.tray.remove": True, "host.background.release": True,
        "host.background.retain": lambda p: {"retained": True, "key": p["key"]}}


def clockify(running):
    """`running` holds the running entry, if there is one."""
    project = {"id": "p", "name": "Сайт", "clientName": "ООО", "color": "#ff0000"}

    def entry(name, description, start, end):
        return {"id": name, "description": description, "project": project, "projectId": "p", "task": None, "tags": [{"id": "g", "name": "код"}],
                "billable": True, "timeInterval": {"start": iso(start), "end": end and iso(end)}}

    old = [entry("e1", "Вёрстка", NOW - timedelta(days=2), NOW - timedelta(days=2, hours=-1)),
           entry("e2", "Вёрстка", NOW - timedelta(days=3), NOW - timedelta(days=3, hours=-1))]

    def entries(query, _):
        if "in-progress" in query:
            return list(running.values())
        if "start" in query:
            return [entry("e3", "x", NOW - timedelta(minutes=30), NOW)]
        return list(running.values()) + old

    def add(_, body):
        if "end" not in body:
            running["now"] = entry("e9", body["description"], datetime.fromisoformat(body["start"].replace("Z", "+00:00")), None)
        return {"id": "e9"}

    def stop(_, body):
        running.clear()
        return {}

    return Api({
        f"GET {CLOCK}/user": {"id": "u", "defaultWorkspace": "", "activeWorkspace": "w"},
        f"GET {CLOCK}/workspaces/w/user/u/time-entries": entries,
        f"PATCH {CLOCK}/workspaces/w/user/u/time-entries": stop,
        f"POST {CLOCK}/workspaces/w/time-entries": add,
        f"GET {CLOCK}/workspaces/w/projects": [{**project, "billable": True}],
        f"GET {CLOCK}/workspaces/w/projects/p/tasks": [{"id": "k", "name": "Главная"}],
        f"GET {CLOCK}/workspaces/w/tags": [{"id": "g", "name": "код"}, {"id": "h", "name": "звонок"}],
    })


def test_clockify_starts_adds_and_stops(data):
    api = clockify({})
    with web(api) as (origin, seen), port("clockify", data, origin) as app:
        needs_key(app, "index", "Not Set Up")
        session, view = app.open("index", preferences=CLOCKIFY)
        assert titles(view) == ["Вёрстка"] and items(view)[0]["subtitle"] == "Сайт • ООО", view
        assert header(seen[0], "X-Api-Key") == SECRET
        view = do(app, session, view, "Show Tags")
        assert notes(items(view)[0]) == ["код"]
        view = do(app, session, view, "Start Timer", "Вёрстка")
        sent = api.changes[-1][2]
        assert (sent["projectId"], sent["tagIds"], sent["billable"]) == ("p", ["g"], True) and "end" not in sent and "taskId" not in sent
        assert sections(view) == ["Running"] and titles(view) == ["Вёрстка"], "the running entry is not listed twice"
        later = do(app, session, view, "Stop at…")
        later = do(app, session, later, "Stop Timer", end="2020-01-01 10:00")
        assert fields(later)["end"]["error"]
        view = do(app, session, back(app, session, later), "Stop Timer")
        assert api.changes[-1][0] == "PATCH" and "Timer Stopped" in said(view)
        choice = do(app, session, view, "Add Time Entry")
        choice = app.search(session, "ооо")
        form = do(app, session, choice, "Choose Project", "Сайт")
        assert options(form, "task") == {"": "No Task", "k": "Главная"}
        form = do(app, session, form, "Add Entry", description="Звонок 📞", start="2026-01-02 10:00", end="2026-01-02 09:00")
        assert fields(form)["end"]["error"] and fields(form)["description"]["defaultValue"] == "Звонок 📞"
        done = do(app, session, form, "Add Entry", description="Звонок 📞", task="k", tags=["звонок"], start="2026-01-02 10:00", end="2026-01-02 11:30")
        sent = api.changes[-1][2]
        begin, end = (datetime.fromisoformat(sent[name].replace("Z", "+00:00")) for name in ("start", "end"))
        assert end - begin == timedelta(minutes=90) and (sent["taskId"], sent["tagIds"], sent["billable"]) == ("k", ["h"], True)
        assert "Time Entry Added" in markdown(done) and not api.missing


def test_clockify_recovers(data):
    api = clockify({})
    with web(api) as (origin, _), port("clockify", data, origin) as app:
        recovers(app, api, "index", CLOCKIFY, "Вёрстка")


def test_clockify_menu_follows_the_timer(data):
    api = clockify({})
    with web(api) as (origin, _), port("clockify", data, origin) as app:
        app.effects.update(MENU)
        app.open("clockifymenu", error="API key")
        assert not app.calls
        _, reply = app.open("clockifymenu", preferences=CLOCKIFY)
        assert "timer is in the" in reply["message"]
        menu = called(app, "host.tray.set")[-1]
        assert [i["title"] for i in menu["items"] if i["title"]] == ["No timer is running", "Start: Вёрстка • Сайт", "Open Clockify", "Refresh", "Turn Off Menu"]
        kept = called(app, "host.background.retain")
        assert kept == [{"key": "clockifymenu", "durable": True, "data": {"region": "EU"}}]

        def click(name):
            app.request("background.event", resourceId="clockifymenu", actionId=name)
            return [i["title"] for i in called(app, "host.tray.set")[-1]["items"]]
        shown = click("start-0")
        assert shown[0] == "Вёрстка" and "Project: Сайт" in shown and any(t.startswith("30m on Сайт") or t.startswith("0m on") for t in shown), shown
        assert "No timer is running" in click("stop") and [c[0] for c in api.changes] == ["POST", "PATCH"]
        click("site")
        assert called(app, "host.shell.open")[-1]["target"] == "https://app.clockify.me/"
        api.fail = (503, "down")
        assert "problems" in click("refresh")[0]
        api.fail = None
        assert click("refresh")[0] == "No timer is running"
        click("turn-off")
        assert called(app, "host.tray.remove") and called(app, "host.background.release")
        assert SECRET not in dumps(app.calls)
    with web(api) as (origin, _), port("clockify", data / "restart", origin) as app:
        app.effects.update(MENU)
        app.request("background.activate", key="clockifymenu", data={"region": "EU"})
        assert "Open a Clockify command" in dumps(called(app, "host.tray.set")[-1])
        app.request("background.activate", key="other", data={}, error="Unknown background key")
        app.open("index", preferences=CLOCKIFY)
        for _ in range(50):
            if "No timer is running" in dumps(called(app, "host.tray.set")[-1]):
                break
            time.sleep(0.1)
            app.open("index", preferences=CLOCKIFY)
        else:
            raise AssertionError("the menu did not learn the key")


# ---- jira-time-tracking ----

JIRA = {"domain": "my.atlassian.net", "username": "a@b.c", "token": SECRET, "defaultProject": "ab", "customJQL": "status = Open ORDER BY rank"}
SITE = "my.atlassian.net/rest/api/3"


def doc(words):
    return {"type": "doc", "version": 1, "content": [{"type": "paragraph", "content": [{"type": "text", "text": words}]}]}


def jira(logs):
    issue = {"key": "AB-1", "fields": {"summary": "Вход 😀", "project": {"key": "AB", "name": "Сайт"}}}

    def search(_, body):
        if "nextPageToken" in body:
            return {"issues": [{**issue, "key": "AB-2"}], "isLast": True}
        if "worklogDate" in body["jql"]:
            return {"issues": [issue], "isLast": True}
        return {"issues": [issue], "nextPageToken": "n2", "isLast": False}

    def add(_, body):
        logs.append({"id": str(len(logs) + 10), "author": {"accountId": "me", "displayName": "Анна"}, **body})
        return 201, logs[-1]

    routes = {
        f"GET {SITE}/project/search": lambda q, _: {"values": [{"key": "ZZ", "name": "Первый"}], "isLast": False} if q["startAt"] == "0" else {"values": [{"key": "AB", "name": "Сайт"}], "isLast": True},
        f"POST {SITE}/search/jql": search,
        f"GET {SITE}/issue/XY-7": {**issue, "key": "XY-7"},
        f"GET {SITE}/myself": {"accountId": "me"},
        f"GET {SITE}/issue/AB-1/worklog": lambda q, _: {"worklogs": logs[int(q["startAt"]):][:100], "total": len(logs)},
        f"POST {SITE}/issue/AB-1/worklog": add,
        f"PUT {SITE}/issue/AB-1/worklog/1": lambda _, body: logs[0].update(body) or {},
        f"DELETE {SITE}/issue/AB-1/worklog/1": lambda *_: logs.pop(0) and {},
    }
    return Api(routes)


def test_jira_logs_time(data):
    logs = []
    api = jira(logs)
    with web(api) as (origin, _), port("jira-time-tracking", data, origin) as app:
        needs_key(app, "index", "Not Set Up")
        session, view = app.open("index", preferences=JIRA)
        assert choices(view) == {"ZZ": "Первый", "AB": "Сайт"} and titles(view) == ["Вход 😀"]
        assert api.last("/rest/api/3/search/jql")[1]["jql"] == 'project = "AB" AND (status = Open) ORDER BY rank'
        view = app.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert [i["subtitle"] for i in items(view)] == ["AB-1", "AB-2"]
        view = app.search(session, "xy-7")
        assert [i["subtitle"] for i in items(view)] == ["XY-7"]
        assert empty(app.search(session, "xy-8")) == "No Issues Found"
        view = app.search(session, "")
        form = do(app, session, view, "Log Time")
        form = do(app, session, form, "Log Time", timeSpent="2 часа", startedAt="2026-05-24")
        assert "2h 30m" in fields(form)["timeSpent"]["error"] and not logs
        view = do(app, session, form, "Log Time", timeSpent="2h 30m", startedAt="2026-05-24 09:00", description="Код\nтесты")
        assert "2h 30m on AB-1" in said(view) and len(logs) == 1
        assert logs[0]["timeSpentSeconds"] == 9000 and logs[0]["started"].endswith(".000+0000") and len(logs[0]["comment"]["content"]) == 2
        do(app, session, view, "Open in Jira")
        assert called(app, "host.shell.open")[-1]["target"].endswith("/browse/AB-1")


def month_day(day):
    """Noon of a day of this month, the way Jira writes it."""
    moment = datetime.now().replace(day=day, hour=12, minute=0, second=0, microsecond=0).astimezone(timezone.utc)
    return moment.strftime("%Y-%m-%dT%H:%M:%S.000+0000")


def test_jira_shows_and_changes_a_month(data):
    logs = [{"id": "1", "author": {"accountId": "me", "displayName": "Анна"}, "timeSpentSeconds": 3600, "started": month_day(1), "comment": doc("Код")},
            {"id": "2", "author": {"accountId": "other"}, "timeSpentSeconds": 60, "started": month_day(1)},
            {"id": "3", "author": {"accountId": "me"}, "timeSpentSeconds": 60, "started": "2020-01-01T10:00:00.000+0000"}]
    api, answer = jira(logs), {"yes": 1}
    with web(api) as (origin, _), port("jira-time-tracking", data, origin, answer) as app:
        session, view = app.open("viewLoggedTime", preferences=JIRA)
        assert row(view, "AB-1")["accessories"] == [{"text": "1h"}] and row(view, "Total for Month")["subtitle"] == "1h"
        assert "1h logged, 6h to go" in [i["subtitle"] for i in items(view)]
        assert titles(app.search(session, "код")) == ["AB-1", "Total for Month"]
        assert "AB-1" not in titles(app.search(session, ">2"))
        view = app.search(session, "=1")
        view = do(app, session, view, "Show Details", "AB-1")
        assert view["root"]["props"]["isShowingDetail"] and "Анна" in dumps(view)
        form = do(app, session, view, "Edit Work Log", "AB-1")
        assert fields(form)["timeSpent"]["defaultValue"] == "1h" and fields(form)["description"]["defaultValue"] == "Код"
        started = fields(form)["startedAt"]["defaultValue"]
        view = do(app, session, form, "Save Work Log", timeSpent="2h", startedAt=started, description="Код")
        assert api.changes[-1] == ("PUT", "/rest/api/3/issue/AB-1/worklog/1", {"timeSpentSeconds": 7200, "started": month_day(1)})
        view = app.search(session, "")
        form = do(app, session, view, "Log More Time on This Issue", "AB-1")
        assert fields(form)["startedAt"]["defaultValue"] == str(TODAY.replace(day=1))
        view = back(app, session, form)
        view = do(app, session, view, "Previous Month")
        assert "Next Month" in [a["title"] for a in view["actions"]] and "AB-1" not in titles(view)
        view = do(app, session, view, "Current Month")
        answer["yes"] = 0
        do(app, session, view, "Delete Work Log", "AB-1")
        assert len(logs) == 3
        answer["yes"] = 1
        view = do(app, session, view, "Delete Work Log", "AB-1")
        assert len(logs) == 2 and "AB-1" not in titles(view)


def test_jira_server_uses_its_own_requests(data):
    issue = {"key": "AB-1", "fields": {"summary": "Вход", "project": {"key": "AB", "name": "Сайт"}}}
    api = Api({"GET jira.local/x/rest/api/2/project": [{"key": "AB", "name": "Сайт"}],
               "GET jira.local/x/rest/api/2/search": {"issues": [issue], "total": 1},
               "POST jira.local/x/rest/api/2/issue/AB-1/worklog": {}})
    with web(api) as (origin, seen), port("jira-time-tracking", data, origin) as app:
        session, view = app.open("index", preferences={"isJiraCloud": "server", "domain": "http://jira.local/x/", "token": SECRET})
        assert titles(view) == ["Вход"] and header(seen[0], "Authorization") == f"Bearer {SECRET}"
        do(app, session, do(app, session, view, "Log Time"), "Log Time", timeSpent="45m", startedAt="", description="текст")
        assert api.changes[-1][2]["comment"] == "текст"


def test_jira_time_tracking_recovers(data):
    api = jira([{"id": "1", "author": {"accountId": "me"}, "timeSpentSeconds": 3600, "started": month_day(1)}])
    with web(api) as (origin, _), port("jira-time-tracking", data, origin) as app:
        recovers(app, api, "index", JIRA, "Вход")
        recovers(app, api, "viewLoggedTime", JIRA, "AB-1")


# ---- outline-document-search ----

def outline(names):
    def info(host):
        return lambda *_: {"data": {"user": {"name": names[host]}}}

    def search(host):
        return lambda _, body: {"data": [{"document": {
            "id": "d1", "title": f"Кофе {host}", "text": "# Рецепт", "url": "/doc/coffee-1", "emoji": "☕", "collectionId": "c", "createdBy": {"name": "Анна"},
            "collaboratorIds": ["a", "b"], "createdAt": iso(NOW), "updatedAt": iso(NOW)}}] if body["query"] == "кофе" else []}

    routes = {}
    for host in names:
        routes[f"POST {host}/api/auth.info"] = info(host)
        routes[f"POST {host}/api/documents.search"] = search(host)
        routes[f"POST {host}/api/collections.info"] = {"data": {"name": "Кухня"}}
    return Api(routes)


def test_outline_searches_all_instances(data):
    api, answer = outline({"one.example": "Анна", "two.example": "Bob"}), {"yes": 1}
    with web(api) as (origin, seen), port("outline-document-search", data, origin, answer) as app:
        session, view = app.open("search-outline-documents")
        assert empty(view) == "No Outline Instance"
        form = do(app, session, view, "Add Instance")
        form = do(app, session, form, "Save Instance", name="", url="x y", apiKey="")
        assert {"name", "url", "apiKey"} == {k for k, v in fields(form).items() if v.get("error")}
        api.fail = (401, {"message": "no"})
        form = do(app, session, form, "Save Instance", name="Дом", url="https://one.example/", apiKey=SECRET)
        assert "does not accept" in fields(form)["apiKey"]["error"] and SECRET not in dumps(form)
        api.fail = None
        view = do(app, session, form, "Save Instance", name="Дом", url="https://one.example/", apiKey=SECRET)
        assert empty(view) == "Search Outline" and header(seen[-1], "Authorization") == f"Bearer {SECRET}"
        view = app.search(session, "кофе")
        assert titles(view) == ["Кофе one.example"] and "Кухня" in dumps(view) and notes(items(view)[0]) == ["2 authors"]
        do(app, session, view, "Open Document")
        assert called(app, "host.shell.open")[-1]["target"] == "https://one.example/doc/coffee-1"
        assert empty(app.search(session, "чай")) == "No Documents Found"

        manage, view = app.open("manage-outline-instances")
        form = do(app, manage, view, "Add Instance")
        form = do(app, manage, form, "Save Instance", name="дом", url="https://two.example", apiKey=SECRET)
        assert "Another instance" in fields(form)["name"]["error"]
        view = do(app, manage, form, "Save Instance", name="Work", url="https://two.example", apiKey=SECRET)
        assert titles(view) == ["Work", "Дом"] and notes(items(view)[0]) == ["Bob"]
        view = app.search(session, "кофе")
        assert sections(view) == ["Work", "Дом"] and len(choices(view)) == 3
        only = next(key for key, name in choices(view).items() if name == "Дом")
        assert sections(choose(app, session, view, only)) == ["Дом"]

        form = do(app, manage, again(app, manage), "Edit Instance", "Work")
        form = do(app, manage, form, "Save Instance", name="Work", url="https://one.example", apiKey="")
        assert fields(form)["apiKey"]["error"], "the key must not go to another server"
        view = do(app, manage, form, "Save Instance", name="Büro", url="https://two.example", apiKey="")
        assert titles(view) == ["Büro", "Дом"]
        view = do(app, manage, view, "Remove Instance", "Büro")
        assert titles(view) == ["Дом"]
        assert empty(do(app, manage, view, "Remove All Instances")) == "No Outline Instance"
    assert SECRET.encode() not in stored(data)


def again(app, session):
    """The screen that is open: an action that is gone draws it."""
    return app.act(session, "a-gone")


def test_outline_failures_are_readable(data):
    api = outline({"one.example": "Анна"})
    with web(api) as (origin, _), port("outline-document-search", data, origin) as app:
        session, view = app.open("manage-outline-instances")
        do(app, session, do(app, session, view, "Add Instance"), "Save Instance", name="Дом", url="one.example", apiKey=SECRET)
        search, _ = app.open("search-outline-documents")
        for failure in FAILURES:
            api.fail = failure
            view = app.search(search, "кофе")
            assert "Дом: No Answer" == empty(view) and SECRET not in dumps(view), view
            api.fail = None
            assert titles(do(app, search, view, "Refresh")) == ["Кофе one.example"]
        api.fail = FAILURES[-1]
        _, view = app.open("manage-outline-instances")
        assert notes(items(view)[0]) == ["Not working"] and "paste a new key" in items(view)[0]["subtitle"]


# ---- plane ----

PLANE = {"API_KEY": SECRET}
WORK = "api.plane.so/api/v1/workspaces/team"


def plane():
    project = {"id": "p", "name": "Сайт", "identifier": "WEB", "description": "Главный", "total_members": 3, "network": 2}
    item = {"id": "i1", "name": "Вход 😀", "sequence_id": 7, "project": "p", "priority": "high", "state": {"id": "s1", "name": "Todo", "color": "#ff0000"},
            "description_html": "<p>Не <b>работает</b></p>", "start_date": None, "target_date": "2026-06-01", "created_at": iso(NOW), "updated_at": iso(NOW)}
    base = f"{WORK}/projects/p"
    found = {"id": "i1", "name": "Вход 😀", "sequence_id": 7, "project__identifier": "WEB", "project_id": "p", "workspace__slug": "team"}

    def page(rows):
        return lambda q, _: {"results": rows, "next_cursor": "100:1:0", "next_page_results": False}

    def update(_, body):
        item.update({name: {"id": value, "name": "Done"} if name == "state" else value for name, value in body.items()})
        return item

    return Api({
        f"GET {WORK}/projects/": page([project]),
        f"GET {base}/work-items/": lambda q, _: {"results": [item], "next_cursor": "c2", "next_page_results": True} if "cursor" not in q else {"results": [{**item, "id": "i2", "sequence_id": 8}], "next_page_results": False},
        f"GET {base}/work-items/i1/": lambda *_: item,
        f"PATCH {base}/work-items/i1/": update,
        f"GET {WORK}/work-items/search/": lambda q, _: {"issues": [found] if q["search"] == "вход" else []},
        f"GET {base}/states/": page([{"id": "s1", "name": "Todo", "color": "#ff0000"}, {"id": "s2", "name": "Done", "default": True}]),
        f"GET {base}/labels/": page([{"id": "l1", "name": "ошибка"}]),
        f"GET {base}/members/": [{"id": "u1", "display_name": "anna", "email": "a@b.c"}, {"id": "bot", "display_name": "bot", "email": "x_bot@plane.so"}],
        f"GET {base}/cycles/": page([{"id": "c1", "name": "Май", "end_date": "2099-01-01"}, {"id": "c0", "name": "Old", "end_date": "2020-01-01"}]),
        f"GET {base}/modules/": (404, {"error": "Module is not enabled"}),
        f"POST {base}/work-items/": lambda _, body: (201, {"id": "i9", "sequence_id": 9, "project": "p", "name": body["name"]}),
        f"POST {base}/cycles/c1/cycle-issues/": (201, {}),
    })


def test_plane_creates_a_work_item(data):
    api = plane()
    with web(api) as (origin, seen), port("plane", data, origin) as app:
        needs_key(app, "create-work-item", "Not Set Up")
        session, view = app.open("create-work-item", preferences=PLANE)
        assert fields(view)["slug"]["required"] and not seen
        view = do(app, session, view, "Save Workspace", slug="моя")
        assert "short name" in fields(view)["slug"]["error"]
        view = do(app, session, view, "Save Workspace", slug="other")
        assert "does not know" in fields(view)["slug"]["error"]
        view = do(app, session, view, "Save Workspace", slug="https://app.plane.so/team/")
        assert titles(view) == ["Сайт"] and header(seen[-1], "X-API-Key") == SECRET and notes(items(view)[0]) == ["3 members", "Public", "WEB"]
        form = do(app, session, view, "Create Work Item Here", "Сайт")
        assert fields(form)["state"]["defaultValue"] == "s2" and options(form, "cycle") == {"": "No Cycle", "c1": "Май"} and "module" not in fields(form)
        assert options(form, "assignees") == {"anna": "anna"}
        typed = {"name": "Новая", "description": "# План\n- раз", "state": "s1", "priority": "low", "labels": ["ошибка"], "assignees": ["anna"], "cycle": "c1"}
        form = do(app, session, form, "Create Work Item", **typed, start_date="2026-06-02", target_date="2026-06-01")
        assert "before the start" in fields(form)["target_date"]["error"]
        done = do(app, session, form, "Create Work Item", **typed, start_date="", target_date="2026-06-01")
        assert api.changes == [("POST", "/api/v1/workspaces/team/projects/p/work-items/", {
            "name": "Новая", "description_html": "<h1>План</h1><ul><li>раз</li></ul>", "state": "s1", "priority": "low", "labels": ["l1"],
            "assignees": ["u1"], "target_date": "2026-06-01"}), ("POST", "/api/v1/workspaces/team/projects/p/cycles/c1/cycle-issues/", {"issues": ["i9"]})]
        assert "Work Item Created" in markdown(done) and "Новая" in markdown(done)
        do(app, session, done, "Open in Plane")
        assert called(app, "host.shell.open")[-1]["target"] == "https://app.plane.so/team/browse/WEB-9"
    assert SECRET.encode() not in stored(data)


def test_plane_finds_and_edits(data):
    api = plane()
    with web(api) as (origin, _), port("plane", data, origin) as app:
        session, view = app.open("search-work-items", preferences=PLANE)
        view = do(app, session, view, "Save Workspace", slug="team")
        assert empty(view) == "Search Work Items" and choices(view) == {"": "All Projects", "p": "Сайт"}
        view = app.search(session, "вход")
        view = choose(app, session, view, "p")
        assert api.last("/api/v1/workspaces/team/work-items/search/")[0]["project_id"] == "p"
        shown = do(app, session, view, "Show Work Item", "Вход 😀")
        assert facts(shown["root"])["State"] == "Todo" and facts(shown["root"])["Project"] == "Сайт" and "Не работает" in markdown(shown)
        shown = do(app, session, do(app, session, shown, "Change State"), "Choose", "Done")
        assert api.changes[-1][2] == {"state": "s2"} and facts(shown["root"])["State"] == "Done"
        shown = do(app, session, do(app, session, shown, "Change Priority"), "Choose", "Urgent")
        assert api.changes[-1][2] == {"priority": "urgent"}
        form = do(app, session, shown, "Edit Work Item")
        typed = {name: field["defaultValue"] for name, field in fields(form).items()}
        shown = do(app, session, form, "Save Work Item", **{**typed, "name": "Выход"})
        assert api.changes[-1][2] == {"name": "Выход"}, api.changes[-1]
        session, view = app.open("search-projects", preferences=PLANE)
        listed = do(app, session, view, "Show Work Items", "Сайт")
        listed = app.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert [i["subtitle"] for i in items(listed)] == ["WEB-7", "WEB-8"]
        do(app, session, listed, "Copy Identifier")
        view = back(app, session, listed)
        form = do(app, session, view, "Change Workspace")
        assert fields(form)["slug"]


def test_plane_recovers(data):
    api = plane()
    failures = [failure for failure in FAILURES if failure[0] != 404]
    with web(api) as (origin, _), port("plane", data, origin) as app:
        session, view = app.open("search-projects", preferences=PLANE)
        do(app, session, view, "Save Workspace", slug="team")
        recovers(app, api, "search-projects", PLANE, "Главный", failures)
        recovers(app, api, "create-work-item", PLANE, "Главный", failures)
        recovers(app, api, "search-work-items", PLANE, "Сайт", failures)
        api.fail = (404, {"error": "gone"})
        session, view = app.open("search-projects", preferences=PLANE)
        assert "does not know" in fields(view)["slug"]["error"]
        api.fail = None
        assert titles(do(app, session, view, "Save Workspace", slug="team")) == ["Сайт"]


# ---- redmine ----

REDMINE = {"domain": "http://red.local:8080/redmine", "token": SECRET}
RED = "red.local/redmine"


def redmine():
    issue = {"id": 7, "subject": "Вход <b>", "description": "Не работает", "project": {"id": 1, "name": "Сайт"}, "status": {"id": 1, "name": "New"},
             "priority": {"id": 5, "name": "Urgent"}, "assigned_to": {"id": 3, "name": "Анна"}, "author": {"id": 3, "name": "Анна"}, "updated_on": iso(NOW), "created_on": iso(NOW)}
    detail = {**issue, "journals": [{"user": {"name": "Bob"}, "created_on": iso(NOW), "notes": "Смотрю", "details": [{"property": "attr", "name": "done_ratio", "old_value": "0", "new_value": "50"}]}],
              "allowed_statuses": [{"id": 1, "name": "New"}, {"id": 2, "name": "Closed"}]}

    def issues(query, _):
        start = int(query["offset"])
        if query.get("issue_id") == "7":
            return {"issues": [issue], "total_count": 1}
        return {"issues": [{**issue, "id": 7 + start}], "total_count": 2}

    def update(_, body):
        change = body["issue"]
        if "status_id" in change:
            detail["status"] = {"id": change["status_id"], "name": "Closed"}
        return 204, b""

    return Api({
        f"GET {RED}/projects.json": {"projects": [{"id": 1, "name": "Сайт"}]},
        f"GET {RED}/issues.json": issues,
        f"GET {RED}/users/current.json": {"user": {"id": 3}},
        f"GET {RED}/search.json": lambda q, _: {"results": [{"id": 7, "type": "issue"}, {"id": 9, "type": "wiki-page"}] if q["q"] == "вход" else []},
        f"GET {RED}/issues/7.json": lambda *_: {"issue": detail},
        f"PUT {RED}/issues/7.json": update,
        f"GET {RED}/enumerations/issue_priorities.json": {"issue_priorities": [{"id": 5, "name": "Urgent"}, {"id": 4, "name": "Low"}]},
        f"GET {RED}/projects/1/memberships.json": {"memberships": [{"user": {"id": 3, "name": "Анна"}}, {"group": {"id": 8, "name": "Dev"}}, {"id": 1}]},
    })


def test_redmine_lists_and_changes_issues(data):
    api = redmine()
    with web(api) as (origin, seen), port("redmine", data, origin) as app:
        needs_key(app, "issue", "Not Set Up")
        session, view = app.open("open-issues", preferences=REDMINE)
        assert header(seen[0], "X-Redmine-API-Key") == SECRET and items(view)[0]["icon"]["tintColor"] == "red"
        view = app.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 2 and not view["root"]["props"]["pagination"]["hasMore"]
        view = choose(app, session, view, "1")
        assert api.last("/redmine/issues.json")[0]["project_id"] == "1"
        view = app.search(session, "вход")
        assert titles(view) == ["#7 · Вход <b>"] and api.last("/redmine/issues.json")[0]["issue_id"] == "7"
        assert empty(app.search(session, "нет")) == "No Open Issues"
        view = app.search(session, "#7")
        do(app, session, view, "Copy HTML Link")
        assert called(app, "host.clipboard.write")[-1]["text"] == '<a href="http://red.local:8080/redmine/issues/7">7: Вход &lt;b&gt;</a>'
        shown = do(app, session, view, "Show Issue")
        assert "Смотрю" in markdown(shown) and "0 → 50" in markdown(shown)
        shown = do(app, session, do(app, session, shown, "Change Status"), "Choose", "Closed")
        assert api.changes[-1][2] == {"issue": {"status_id": 2}} and facts(shown["root"])["Status"] == "Closed"
        people = do(app, session, shown, "Assign To")
        assert titles(people) == ["Nobody", "Анна", "Dev"] and notes(row(people, "Анна")) == ["Now"]
        shown = do(app, session, people, "Choose", "Nobody")
        assert api.changes[-1][2] == {"issue": {"assigned_to_id": ""}}
        shown = do(app, session, do(app, session, shown, "Change Priority"), "Choose", "Low")
        note = do(app, session, shown, "Add Note")
        note = do(app, session, note, "Add Note", notes=" ")
        assert fields(note)["notes"]["error"] and len(api.changes) == 3
        do(app, session, note, "Add Note", notes="Готово 🎉")
        assert api.changes[-1][2] == {"issue": {"notes": "Готово 🎉"}} and not api.missing
        app.open("issue", preferences=REDMINE)
        assert api.last("/redmine/issues.json")[0]["assigned_to_id"] == "me"
        app.open("created-by-me", preferences=REDMINE)
        assert api.last("/redmine/issues.json")[0]["author_id"] == "3"


def test_redmine_recovers(data):
    api = redmine()
    with web(api) as (origin, _), port("redmine", data, origin) as app:
        for command in ("open-issues", "created-by-me", "issue"):
            recovers(app, api, command, REDMINE, "Вход")


# ---- shortcut ----

SHORTCUT = {"apiToken": SECRET}
CUT = "api.app.shortcut.com/api/v3"


def shortcut():
    story = {"id": 5, "name": "Вход 😀", "description": "Не работает", "app_url": "https://app.shortcut.com/x/story/5", "story_type": "bug", "estimate": 1,
             "owner_ids": ["u1"], "labels": [{"id": 1, "name": "код", "color": "#ff0000"}], "workflow_state_id": 11, "position": 1, "group_id": None, "project_id": None,
             "epic_id": 3, "iteration_id": None, "requested_by_id": "u1", "tasks": [{"description": "раз", "complete": True}],
             "comments": [{"author_id": "u2", "text": "Смотрю", "created_at": iso(NOW)}]}
    stats = {"num_stories_done": 1, "num_stories_unstarted": 2, "num_stories_started": 1, "num_stories_total": 4}
    epic = {"id": 3, "name": "Регистрация", "state": "in progress", "app_url": "https://app.shortcut.com/x/epic/3", "owner_ids": ["u2"], "position": 1, "stats": stats}

    def update(_, body):
        story.update({k: ([{"name": x["name"]} for x in v] if k == "labels" else v) for k, v in body.items()})
        return story

    def pages(query, _):
        if query.get("next") == "2":
            return {"data": [{**story, "id": 6, "name": "Второй", "workflow_state_id": 12}], "next": None}
        assert query["query"] == "owner:anna", query
        return {"data": [story], "next": "/api/v3/search/stories?query=owner%3Aanna&next=2"}

    return Api({
        f"GET {CUT}/member": {"id": "u1", "mention_name": "anna", "workspace2": {"estimate_scale": [0, 1, 2]}},
        f"GET {CUT}/members": [{"id": "u1", "profile": {"name": "Анна"}}, {"id": "u2", "profile": {"name": "Bob"}}],
        f"GET {CUT}/workflows": [{"id": 1, "name": "Dev", "default_state_id": 11, "states": [{"id": 11, "name": "Todo", "position": 1}, {"id": 12, "name": "Done", "position": 2}]}],
        f"GET {CUT}/groups": (403, {"message": "off"}),
        f"GET {CUT}/iterations": [{"id": 1, "name": "Весна", "start_date": "2026-03-01", "end_date": "2026-03-14", "status": "done", "stats": stats, "app_url": "https://app.shortcut.com/x/iteration/1"},
                                  {"id": 2, "name": "Лето", "start_date": "2026-06-01", "end_date": "2026-06-14", "status": "started", "stats": stats, "app_url": "https://app.shortcut.com/x/iteration/2"}],
        f"GET {CUT}/epics": [epic, {**epic, "id": 4, "archived": True}],
        f"GET {CUT}/labels": [{"id": 1, "name": "код"}, {"id": 2, "name": "дизайн"}],
        f"GET {CUT}/projects": [],
        f"GET {CUT}/search/stories": pages,
        f"GET {CUT}/search": {"epics": {"data": [epic]}, "stories": {"data": [story]}},
        f"GET {CUT}/epics/3/stories": [story],
        f"GET {CUT}/iterations/2/stories": [story],
        f"GET {CUT}/stories/5": lambda *_: story,
        f"PUT {CUT}/stories/5": update,
        f"DELETE {CUT}/stories/5": (204, b""),
        f"POST {CUT}/stories": lambda _, body: (201, {**story, "id": 9, "name": body["name"]}),
    })


def test_shortcut_shows_and_changes_stories(data):
    api, answer = shortcut(), {"yes": 0}
    with web(api) as (origin, seen), port("shortcut", data, origin, answer) as app:
        needs_key(app, "assigned-stories", "Not Set Up")
        session, view = app.open("assigned-stories", preferences=SHORTCUT)
        assert sections(view) == ["Dev · Todo", "Dev · Done"] and titles(view) == ["Вход 😀", "Второй"], view
        assert header(seen[0], "Shortcut-Token") == SECRET and notes(items(view)[0]) == ["код", "Анна", "1 point"]
        shown = do(app, session, view, "View Story", "Вход 😀")
        assert facts(shown["root"])["Epic"] == "Регистрация" and "Bob" in markdown(shown) and "✓ раз" in markdown(shown)
        for label, value, sent in (("Set Status", "Dev · Done", {"workflow_state_id": 12}), ("Set Type", "Chore", {"story_type": "chore"}), ("Set Estimate", "None", {"estimate": None}),
                                   ("Set Iteration", "Лето", {"iteration_id": 2}), ("Change Owners", "Bob", {"owner_ids": ["u1", "u2"]}),
                                   ("Change Labels", "код", {"labels": []}), ("Set Team", "None", {"group_id": None})):
            shown = do(app, session, do(app, session, shown, label), "Choose", value)
            assert api.changes[-1] == ("PUT", "/api/v3/stories/5", sent), api.changes[-1]
        form = do(app, session, shown, "Edit Story")
        typed = {name: field["defaultValue"] for name, field in fields(form).items()}
        shown = do(app, session, form, "Save Story", **{**typed, "name": "Выход"})
        assert api.changes[-1][2] == {"name": "Выход"}, api.changes[-1]
        do(app, session, shown, "Copy Story ID")
        assert called(app, "host.clipboard.write")[-1]["text"] == "5"
        do(app, session, shown, "Delete Story")
        assert api.changes[-1][0] == "PUT"
        answer["yes"] = 1
        do(app, session, shown, "Delete Story")
        assert api.changes[-1][0] == "DELETE" and not api.missing, api.missing


def test_shortcut_creates_and_browses(data):
    api = shortcut()
    with web(api) as (origin, _), port("shortcut", data, origin) as app:
        session, form = app.open("create-story", preferences=SHORTCUT)
        assert fields(form)["workflow_state_id"]["defaultValue"] == "11" and "project_id" not in fields(form)
        form = do(app, session, form, "Create Story", name="")
        done = do(app, session, form, "Create Story", name="Новая", story_type="feature", workflow_state_id="11", estimate="2", epic_id="3", iteration_id="", owner_ids=["Bob"])
        assert api.changes == [("POST", "/api/v3/stories", {"name": "Новая", "story_type": "feature", "workflow_state_id": 11, "estimate": 2, "epic_id": 3, "owner_ids": ["u2"]})], api.changes
        assert "Story Created" in markdown(done)
        session, view = app.open("show-iterations", preferences=SHORTCUT)
        assert titles(view) == ["Лето", "Весна"] and notes(items(view)[0]) == ["25%", "2026-06-01 – 2026-06-14", "Started"]
        assert titles(do(app, session, view, "Show Stories", "Лето")) == ["Вход 😀"]
        session, view = app.open("show-epics", preferences=SHORTCUT)
        assert titles(view) == ["Регистрация"] and notes(items(view)[0]) == ["Bob", "25%", "In Progress"]
        assert titles(do(app, session, view, "Show Stories", "Регистрация")) == ["Вход 😀"]
        session, view = app.open("search-stories", preferences=SHORTCUT)
        assert empty(view) == "Search Shortcut"
        view = app.search(session, "вход")
        assert sections(view) == ["Epics", "Stories"]


def test_shortcut_recovers(data):
    api = shortcut()
    with web(api) as (origin, _), port("shortcut", data, origin) as app:
        for command, good in (("assigned-stories", "Вход"), ("show-iterations", "Весна"), ("show-epics", "Регистрация")):
            recovers(app, api, command, SHORTCUT, good)
        api.fail = FAILURES[0]
        _, view = app.open("create-story", preferences={"apiToken": "OtherKey"})
        assert "problems" in markdown(view)
        session, view = app.open("search-stories", preferences=SHORTCUT)
        view = app.search(session, "вход")
        api.fail = None
        assert "Регистрация" in titles(do(app, session, view, "Refresh"))


# ---- taskplane ----

TASK = "supertasks-api.fly.dev"


def taskplane():
    task = {"id": "t1", "ref": 7, "title": "Вход 😀", "description": "Не работает", "isCompleted": False, "dueDate": "2026-06-01T00:00:00.000Z", "Priority": "High",
            "tags": [{"title": "код"}], "members": [{"account": {"name": "Анна"}}], "_count": {"subTasks": 2, "comments": 0}, "createdAt": iso(NOW), "updatedAt": iso(NOW)}
    tasks = [task]
    return Api({
        f"POST {TASK}/auth/login": lambda _, body: (200, SECRET) if body["password"] == "right" else (401, {"message": "no"}),
        f"GET {TASK}/organizations": [{"id": "o1", "name": "Дом", "users": [1, 2]}],
        f"GET {TASK}/organizations/o1/tasks": lambda *_: tasks,
        f"POST {TASK}/organizations/o1/tasks": lambda _, body: (201, {**task, "ref": 8}),
        f"PUT {TASK}/tasks/t1": lambda _, body: task.update(body) or {"isCompleted": task["isCompleted"]},
        f"DELETE {TASK}/tasks/t1": lambda *_: tasks.clear() or {},
    })


def test_taskplane_signs_in_and_changes_tasks(data):
    api, answer = taskplane(), {"yes": 1}
    with web(api) as (origin, seen), port("taskplane", data, origin, answer) as app:
        assert "not signed in" in app.open("sign-out")[1]["message"]
        session, view = app.open("browse-tasks")
        assert "no longer existed" in dumps(view)
        view = do(app, session, view, "Sign In", email="", password="")
        assert fields(view)["password"]["error"]
        view = do(app, session, view, "Sign In", email="a@b.c", password="wrong-pass")
        assert "did not accept" in said(view) and "wrong-pass" not in dumps(view)
        view = do(app, session, view, "Sign In", email="a@b.c", password="right")
        assert titles(view) == ["Дом"] and notes(items(view)[0]) == ["2 members"] and header(seen[-1], "Authorization") == f"Bearer {SECRET}"
        view = do(app, session, view, "Show Tasks", "Дом")
        shown = do(app, session, view, "Show Task", "Вход 😀")
        assert facts(shown["root"])["Priority"] == "High" and facts(shown["root"])["Members"] == "Анна"
        shown = do(app, session, shown, "Mark as Completed")
        assert api.changes[-1] == ("PUT", "/tasks/t1", {"isCompleted": True}) and facts(shown["root"])["Completed"] == "Yes"
        do(app, session, shown, "Open in Taskplane")
        assert called(app, "host.shell.open")[-1]["target"] == "https://app.taskplane.app/o1/tasks?task=7"
        assert empty(do(app, session, shown, "Delete Task")) == "No Tasks" and api.changes[-1][0] == "DELETE"
        create, form = app.open("create-task")
        form = do(app, create, form, "Create Task", organization="o1", title="", dueDate="потом")
        assert fields(form)["title"]["error"] and fields(form)["dueDate"]["error"]
        do(app, create, form, "Create Task", organization="o1", title="Новая", description="x", dueDate="", priority="Low", autoAssign=True)
        assert api.last("/organizations/o1/tasks")[0] == {"autoAssign": "true"}
        assert api.changes[-1][2] == {"data": {"isCompleted": False, "title": "Новая", "description": "x", "dueDate": None, "priority": "Low"}}
        assert SECRET.encode() not in stored(data)
        for failure in FAILURES[:-1]:
            api.fail = failure
            session, view = app.open("browse-tasks")
            api.fail = None
            assert titles(do(app, session, view, "Refresh")) == ["Дом"], failure
        api.fail = FAILURES[-1]
        assert "email" in fields(app.open("browse-tasks")[1])
        api.fail = None
        assert "Signed out" in app.open("sign-out")[1]["message"]
        assert "email" in fields(app.open("create-task")[1])


# ---- google-calendar-quickadd ----

CLIENT = "12-ab.apps.googleusercontent.com"
CALENDAR = {"googleClientId": CLIENT}
GOOGLE = "www.googleapis.com"


def google_server(mode, api):
    """Google's token service. `api` answers everything else."""
    mode.update(grants=0, challenge=None)

    def routes(method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        if host == "oauth2.googleapis.com":
            form = {k: v[0] for k, v in parse_qs(body.decode()).items()}
            if path == "/revoke":
                return 200, {}
            assert form["client_id"] == CLIENT and form["client_secret"] == "google-client-secret", form
            mode["grants"] += 1
            if form["grant_type"] == "authorization_code":
                digest = hashlib.sha256(form["code_verifier"].encode()).digest()
                assert base64.urlsafe_b64encode(digest).decode().rstrip("=") == mode["challenge"]
            elif mode.get("withdrawn"):
                return 400, {"error": "invalid_grant"}
            answer = {"access_token": f"access-{mode['grants']}", "expires_in": 3600, "scope": mode["scope"]}
            if form["grant_type"] == "authorization_code":
                answer["refresh_token"] = "refresh-one"
            return 200, answer
        if given["authorization"] != f"Bearer access-{mode['grants']}" or mode.get("expired") == mode["grants"]:
            return 401, {"error": {"code": 401, "message": "expired"}}
        return api(method, host, path, query, headers, body)
    return routes


def sign_in(app, session, view, mode):
    """Plays the browser. Returns the first screen after the sign-in."""
    view = app.act(session, action(view, "Sign In with Google"), clientSecret="google-client-secret")
    target = urlsplit(called(app, "host.shell.open")[-1]["target"])
    assert (target.scheme, target.netloc) == ("https", "accounts.google.com")
    asked = {k: v[0] for k, v in parse_qs(target.query).items()}
    mode["challenge"], mode["scope"] = asked["code_challenge"], asked["scope"]
    assert asked["redirect_uri"].startswith("http://127.0.0.1:") and asked["code_challenge_method"] == "S256"
    try:
        urlopen(f"{asked['redirect_uri']}?state=wrong&code=x", timeout=10)
        raise AssertionError("an answer with another state was taken")
    except HTTPError as error:
        assert error.code == 404
    assert "Tezbar" in urlopen(f"{asked['redirect_uri']}?state={asked['state']}&code=4%2Fcode", timeout=10).read().decode()
    for _ in range(80):
        view = app.refresh(session)
        if "root" in view:
            return view
        time.sleep(0.1)
    raise AssertionError("the sign-in did not finish")


def test_google_calendar_adds_events(data):
    calendars = [{"id": "me@x.y", "summary": "Анна", "primary": True, "backgroundColor": "#ff0000"}, {"id": "team/1", "summary": "Команда 😀"}]
    api = Api({f"GET {GOOGLE}/calendar/v3/users/me/calendarList": {"items": calendars},
               f"POST {GOOGLE}/calendar/v3/calendars/primary/events": {"id": "e"},
               f"POST {GOOGLE}/calendar/v3/calendars/team%2F1/events": {"id": "e"}})
    mode, model = {}, {"says": '```json\n{"title": "Ужин 🍝", "start": "2026-05-29T19:00:00", "end": "", "description": "Вкусно", "location": "Рим"}\n```'}
    typed = {"eventDetails": "ужин в пятницу 19:00"}
    with web(google_server(mode, api)) as (origin, _), \
            port("google-calendar-quickadd", data, origin, ai_ask=lambda _: {"text": model["says"]}, window_suppressBlur=True) as app:
        app.open("create-event", arguments=typed, error="client ID")
        app.open("create-event", preferences=CALENDAR, arguments=typed, error="Select Default Calendar")
        assert not called(app, "host.ai.ask")
        session, view = app.open("select-default-calendar")
        assert "Desktop app" in markdown(view) and "Google Calendar API" in markdown(view)
        app.act(session, action(view, "Open Settings"))
        session, view = app.open("select-default-calendar", preferences=CALENDAR)
        view = sign_in(app, session, view, mode)
        assert titles(view) == ["Анна", "Команда 😀"] and notes(items(view)[0]) == ["Primary", "Default"]
        _, reply = app.open("create-event", preferences=CALENDAR, arguments=typed)
        assert "Event created: Ужин 🍝" in reply["message"], reply
        assert "ужин в пятницу 19:00" in called(app, "host.ai.ask")[-1]["prompt"]
        _, path, sent = api.changes[-1]
        assert path.endswith("/primary/events") and (sent["start"]["dateTime"], sent["end"]["dateTime"]) == ("2026-05-29T19:00:00", "2026-05-29T20:00:00")
        assert sent["location"] == "Рим" and sent["reminders"]["overrides"] == [{"method": "popup", "minutes": 15}] and "colorId" not in sent

        view = do(app, session, view, "Set as Default Calendar", "Команда 😀")
        assert notes(row(view, "Команда 😀")) == ["Default"] and "Команда" in said(view)
        app.open("create-event", preferences=CALENDAR, arguments={**typed, "color": "11"})
        assert api.changes[-1][1].endswith("/team%2F1/events") and api.changes[-1][2]["colorId"] == "11"
        view = do(app, session, view, "Hide Calendar", "Команда 😀")
        assert titles(view) == ["Анна"] and notes(items(view)[0]) == ["Primary", "Default"]
        view = do(app, session, view, "Show Hidden Calendars (1)")
        assert len(titles(view)) == 2
        do(app, session, view, "Copy Calendar ID", "Команда 😀")
        assert called(app, "host.clipboard.write")[-1]["text"] == "team/1"

        count = len(api.changes)
        model["says"] = "I cannot do that"
        app.open("create-event", preferences=CALENDAR, arguments=typed, error="did not find an event")
        assert len(api.changes) == count
        for failure in FAILURES[:5]:
            api.fail = failure if failure[0] != 200 or failure[1] == "not json" else (500, "x")
            session, view = app.open("select-default-calendar", preferences=CALENDAR)
            assert "Анна" not in dumps(view), view
            api.fail = None
            assert "Анна" in titles(do(app, session, view, "Refresh"))
        mode["expired"] = mode["grants"]
        session, view = app.open("select-default-calendar", preferences=CALENDAR)
        assert "Анна" in titles(view), "an expired token is renewed"
        mode["expired"], mode["withdrawn"] = mode["grants"], True
        view = do(app, session, view, "Refresh")
        assert "Sign in again" in markdown(view), view
        mode.pop("withdrawn")
        view = app.act(session, action(view, "Sign In with Google"))
        app.dispose(session)
        assert [c["suppress"] for c in called(app, "host.window.suppressBlur")][-1] is False
    for secret in ("google-client-secret", "refresh-one", "access-1", "access-2"):
        assert secret.encode() not in stored(data)


if __name__ == "__main__":
    run(globals())
