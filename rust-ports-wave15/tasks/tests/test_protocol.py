"""Protocol tests for the tasks lane. Run through tools/verify.py."""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import socket
import struct
import sys
from threading import Thread
import time
from urllib.parse import parse_qs, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
# Letters only: Markdown escapes anything else, which would hide a leak.
SECRET = "SyntheticKeyXq"
NOW = datetime.now(timezone.utc).replace(microsecond=0)


def iso(moment):
    return moment.strftime("%Y-%m-%dT%H:%M:%S.000Z")


class Api:
    """A synthetic service. Routes are "METHOD host/path" with data or a function of (query, body)."""

    def __init__(self, routes):
        self.routes, self.fail, self.changes, self.missing = routes, None, [], []

    def __call__(self, method, host, path, query, headers, body):
        if self.fail:
            return self.fail
        data = json.loads(body) if body else None
        route = self.routes.get(f"{method} {host}{path}")
        if route is None:
            self.missing.append(f"{method} {host}{path}")
            return 404, {"message": "Not found"}
        if method != "GET":
            self.changes.append((method, path, data))
        reply = route(parse_qs(query), data) if callable(route) else route
        return reply if isinstance(reply, tuple) else (200, reply)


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


def recovers(port, api, command, preferences, good, failures=FAILURES):
    """Every failure is a screen without the key, and Refresh shows the data once it is there."""
    for failure in failures:
        api.fail = failure
        session, view = port.open(command, preferences=preferences)
        assert SECRET not in dumps(view), view
        assert good not in dumps(view["root"]), (failure, view)
        view = port.act(session, action(view, "Refresh"))
        api.fail = None
        view = port.act(session, action(view, "Refresh"))
        assert good in dumps(view), (failure, view)
        port.dispose(session)


def needs_key(port, command, title, **preferences):
    _, view = port.open(command, preferences=preferences)
    assert title in view["root"]["props"]["markdown"], view
    action(view, "Open Settings")


def said(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def markdown(view):
    return view["root"]["props"]["markdown"]


def row(view, title):
    return next(props for props in items(view) if props["title"] == title)


def do(port, session, view, label, title=None, /, **values):
    """Runs the action `label`, of the row `title` if one is given."""
    return port.act(session, action(view, label, row(view, title) if title else None), **values)


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if n["props"].get("id")}


def options(view, name):
    node = next(n for n in view["root"]["children"] if n["props"].get("id") == name)
    return {n["props"]["value"]: n["props"]["title"] for n in node["children"]}


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def choices(view):
    return {n["props"]["value"]: n["props"]["title"] for n in view["root"]["props"]["searchBarAccessory"]["children"]}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def facts(node):
    return {n["props"]["title"]: n["props"]["text"] for n in node["metadata"]["children"]}


def sections(view):
    return titles(view, "List.Section")


def notes(props):
    return [a.get("text") or a["tag"]["value"] for a in props["accessories"]]


def header(call, name):
    return next((v for k, v in call[4].items() if k.lower() == name.lower()), None)


def confirms(answer):
    return lambda _: {"response": answer["yes"]}


# ---- tasklink ----

TRACKER = {"url": "https://t.example/i/$1?a=1&b=2", "format": "JIRA_STYLE"}


def test_tasklink_links_and_opens(data):
    selected = {"text": "Баг AB-12 <b> и CD-3 😀"}
    effects = {"host.selection.read": lambda _: selected["text"], "host.clipboard.write": True, "host.clipboard.paste": True,
               "host.clipboard.pasteText": True, "host.shell.open": True}
    with Port(BINS, LANE, "tasklink", data, effects) as port:
        _, reply = port.open("issue_id_to_markdown_link", preferences=TRACKER)
        assert "Linked 2 issues" in dumps(reply), reply
        assert port.calls[-1] == ("host.clipboard.pasteText", {
            "text": "Баг [AB-12](https://t.example/i/AB-12?a=1&b=2) <b> и [CD-3](https://t.example/i/CD-3?a=1&b=2) 😀"})
        port.calls.clear()
        port.open("issue_id_to_html_link", preferences=TRACKER)
        written = port.calls[1][1]
        assert written["text"] == selected["text"] and '<a href="https://t.example/i/AB-12?a=1&amp;b=2">AB-12</a> &lt;b&gt;' in written["html"], written
        assert port.calls[2][0] == "host.clipboard.paste"
        port.calls.clear()
        port.open("open_selected_issues", preferences={**TRACKER, "format": "GITHUB_STYLE"}, error="No issue IDs")
        selected["text"] = "#7 and #8"
        port.calls.clear()
        port.open("open_selected_issues", preferences={**TRACKER, "format": "GITHUB_STYLE"})
        assert [c[1]["target"] for c in port.calls[1:]] == ["https://t.example/i/7?a=1&b=2", "https://t.example/i/8?a=1&b=2"], port.calls


def test_tasklink_changes_nothing_without_input(data):
    selected = {"value": ""}
    with Port(BINS, LANE, "tasklink", data, {"host.selection.read": lambda _: selected["value"], "host.clipboard.pasteText": False}) as port:
        port.open("issue_id_to_markdown_link", preferences=TRACKER, error="No text selected")
        selected["value"] = RuntimeError("nothing is selected")
        port.open("issue_id_to_html_link", preferences=TRACKER, error="No text selected")
        selected["value"] = "A-1 " * 31
        port.open("open_selected_issues", preferences=TRACKER, error="at most 30")
        port.open("issue_id_to_markdown_link", preferences=TRACKER, error="could not paste")
        port.open("open_selected_issues", preferences={"url": "", "format": "JIRA_STYLE"}, error="issue tracker")


# ---- atomtick ----

@contextmanager
def time_server(ahead):
    """An SNTP server whose clock is `ahead` seconds ahead."""
    server = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    server.bind(("127.0.0.1", 0))
    state = {"up": True, "asked": 0}

    def serve():
        while True:
            try:
                packet, peer = server.recvfrom(256)
            except OSError:
                return
            state["asked"] += 1
            now = time.time() + ahead + 2208988800
            stamp = struct.pack(">II", int(now), int(now % 1 * 2**32))
            server.sendto(b"\x1c\x01" + bytes(22) + packet[40:48] + stamp * 2 if state["up"] else b"?", peer)

    Thread(target=serve, daemon=True).start()
    try:
        yield {"TEZBAR_W15_NTP": f"127.0.0.1:{server.getsockname()[1]}"}, state
    finally:
        server.close()


def test_atomtick_shows_and_copies_the_exact_time(data):
    with time_server(3600) as (env, state):
        with Port(BINS, LANE, "atomtick", data, {"host.clipboard.write": True, "host.settings.open": True}, env=env) as port:
            zones = {"timezoneOverride": "Asia/Almaty", "showGmtHand": True, "gmtTimezone": "Мир/Город"}
            session, view = port.open("analog-clock", preferences=zones)
            assert "data:image/svg+xml;base64," in markdown(view) and "Asking a time server" in markdown(view), view
            view = port.refresh(session)
            shown = facts(view["root"])
            assert shown["Time Server"] == "time.nist.gov" and shown["Time Zone"] == "Asia/Almaty", shown
            drift = shown["System Clock Drift"].split()
            assert abs(int(drift[0]) - 3600000) < 2000 and drift[2] == "behind", shown
            assert "not a time zone" in shown["GMT Hand"], shown
            expected = {(NOW + timedelta(hours=6, seconds=s)).strftime("%H:%M") for s in range(0, 120)}
            assert markdown(view).rsplit("# ", 1)[1][:5] in expected, markdown(view)[-60:]
            port.refresh(session)
            assert state["asked"] == 1, state
            port.act(session, action(view, "Open Settings"))
            _, reply = port.open("copy-atomic-time", preferences=zones)
            copied = datetime.fromisoformat(port.calls[-1][1]["text"].replace("Z", "+00:00"))
            assert abs((copied - datetime.now(timezone.utc)).total_seconds() - 3600) < 5, copied
            assert state["asked"] == 1 and "Copied" in dumps(reply), reply


def test_atomtick_recovers_when_no_server_answers(data):
    with time_server(0) as (env, state):
        state["up"] = False
        with Port(BINS, LANE, "atomtick", data, {"host.clipboard.write": True}, env=env) as port:
            _, reply = port.open("copy-atomic-time")
            assert "system time" in dumps(reply), reply
            session, view = port.open("analog-clock")
            view = port.refresh(session)
            assert "Could not sync" in markdown(view) and facts(view["root"])["Time Server"] == "unsynced", view
            state["up"] = True
            view = port.act(session, action(view, "Resync Now"))
            assert "Could not sync" not in markdown(view) and facts(view["root"])["Last Synced"].endswith("s ago"), view


# ---- mnemosyne ----

def test_mnemosyne_saves_links_and_titles(data):
    api = Api({"POST mnemos.xyz/api/mnemes/add": {}})
    clip = {"text": " https://a.example/статья "}
    keys = {"apiKey": SECRET, "username": "anna"}
    with web(api) as (origin, seen), Port(BINS, LANE, "mnemosyne", data, {"host.clipboard.read": lambda _: clip["text"]}, origin) as port:
        port.open("mneme", preferences=keys, arguments={"title": "Книга 📚"})
        _, reply = port.open("quick-mneme", preferences=keys)
        assert "Saved to Mnemosyne" in dumps(reply), reply
        assert [c[2] for c in api.changes] == [{"source": "raycast", "title": "Книга 📚"}, {"source": "raycast", "url": "https://a.example/статья"}]
        assert (header(seen[0], "X-API-Key"), header(seen[0], "X-Username")) == (SECRET, "anna")
        port.open("mneme", preferences=keys, error="Enter a URL or a title")
        port.open("mneme", arguments={"title": "x"}, error="extension settings")
        clip["text"] = "just words"
        port.open("quick-mneme", preferences=keys, error="Not a valid URL")
        clip["text"] = ""
        port.open("quick-mneme", preferences=keys, error="clipboard has no text")
        assert len(seen) == 2


def test_mnemosyne_reports_failure_then_works(data):
    api = Api({"POST mnemos.xyz/api/mnemes/add": {}})
    with web(api) as (origin, seen), Port(BINS, LANE, "mnemosyne", data, {}, origin) as port:
        call = dict(preferences={"apiKey": SECRET, "username": "anna"}, arguments={"url": "https://a.example"})
        api.fail = (503, "down")
        port.open("mneme", **call, error="HTTP 503")
        api.fail = (401, {"error": f"Key {SECRET} is wrong"})
        port.open("mneme", **call, error="[hidden]")
        api.fail = None
        port.open("mneme", **call)
        # A change is never repeated on its own.
        assert len(seen) == 3


# ---- habitify ----

def habitify():
    always = {"id": "all", "name": "Весь день", "startTime": "00:00", "endTime": "00:00"}
    host = "api.habitify.me/v2"
    journal = [
        {"id": "h1", "name": "Вода 💧", "status": "inprogress", "progress": {"current": 1, "target": 2, "unit": "l", "periodicity": "daily"}, "currentStreak": {"length": 4}},
        {"id": "h2", "name": "Read", "status": "completed"},
    ]
    habits = [
        {"id": "h1", "colorHex": "#112233", "areas": [{"id": "a1", "name": "Здоровье", "colorHex": "#00ff00"}], "timeOfDays": [always]},
        {"id": "h2"},
    ]
    ok = {"data": None}
    return Api({
        f"GET {host}/habits/journal": {"data": journal},
        f"GET {host}/habits": {"data": habits, "pagination": {"total": 2}},
        f"GET {host}/areas": {"data": [{"id": "a1", "name": "Здоровье", "colorHex": "#00ff00"}]},
        f"GET {host}/habits/h1": {"data": {"id": "h1", "type": "good", "goals": [{"isActive": True, "value": 2, "unit": "l", "periodicity": "daily"}]}},
        f"GET {host}/habits/h1/statistics": {"data": {"totalLogs": 5, "completions": 3, "unit": {"symbol": "l"}, "avg": 1.25,
                                                      "dailyProgress": [{"date": "2026-05-24", "status": "completed", "totalLog": 2}]}},
        f"GET {host}/habits/h1/logs": {"data": [{"id": "old", "localLastModifiedDate": 1}, {"id": "new", "localLastModifiedDate": 2}]},
        f"DELETE {host}/habits/h1/logs/new": (204, b""),
        **{f"POST {host}/habits/{key}/logs{path}": ok for key in ("h1", "h2") for path in ("", "/complete", "/skipped", "/undo")},
    })


HABIT = {"apiKey": SECRET}


def test_habitify_checks_off_and_logs(data):
    api, answer = habitify(), {"yes": 0}
    with web(api) as (origin, seen), Port(BINS, LANE, "habitify-raycast", data, {"host.dialog.confirm": confirms(answer)}, origin) as port:
        session, view = port.open("index", preferences=HABIT)
        assert titles(view) == ["Вода 💧"] and header(seen[0], "X-API-Key") == SECRET, view
        water = row(view, "Вода 💧")
        assert water["subtitle"] == "1/2 l" and "⚡4d" in notes(water), water
        view = choose(port, session, view, "tod:all")
        assert titles(view) == ["Вода 💧", "Read"], view
        view = do(port, session, view, "Mark Completed", "Вода 💧")
        assert "Habit Completed" in said(view), view
        view = do(port, session, view, "Undo Today", "Read")
        form = do(port, session, view, "Log Amount", "Вода 💧")
        failed = port.act(session, action(form, "Log Amount"), value="много")
        assert "number above zero" in fields(failed)["value"]["error"], failed
        view = port.act(session, action(failed, "Log Amount"), value="0,5")
        assert "0.5 l" in said(view), view
        do(port, session, view, "Remove Last Log", "Вода 💧")
        assert "DELETE" not in [c[0] for c in api.changes]
        answer["yes"] = 1
        view = do(port, session, view, "Remove Last Log", "Вода 💧")
        day = datetime.now(timezone.utc).strftime("%Y-%m-%d")
        assert api.changes == [
            ("POST", "/v2/habits/h1/logs/complete", {"targetDate": day}), ("POST", "/v2/habits/h2/logs/undo", {"targetDate": day}),
            ("POST", "/v2/habits/h1/logs", {"value": 0.5, "unitSymbol": "l", "targetDate": day}), ("DELETE", "/v2/habits/h1/logs/new", None)], api.changes
        page = do(port, session, view, "Show Statistics", "Вода 💧")
        assert "2026" in markdown(page) and facts(page["root"])["Average"] == "1.3 l", page
        assert not api.missing, api.missing


def test_habitify_other_views_and_cache(data):
    api = habitify()
    with web(api) as (origin, _), Port(BINS, LANE, "habitify-raycast", data, {"host.clipboard.write": True}, origin) as port:
        _, view = port.open("current-time-of-day", preferences=HABIT)
        assert titles(view) == ["Вода 💧"], view
        session, view = port.open("areas", preferences=HABIT)
        view = do(port, session, view, "Show Habits", "Здоровье")
        assert titles(view) == ["Вода 💧"], view
        assert titles(back(port, session, view)) == ["Здоровье"]
        session, view = port.open("today-stats", preferences=HABIT)
        assert sections(view)[0] == "Today · 50% completed" and "By Area" in sections(view), sections(view)
        do(port, session, view, "Copy Summary", "Completed")
        assert "1 of 2 completed" in port.calls[-1][1]["text"], port.calls
        api.fail = (503, "down")
        _, view = port.open("areas", preferences=HABIT)
        assert titles(view) == ["Здоровье"] and "cached" in dumps(view), view
        # What is kept belongs to the key.
        _, view = port.open("areas", preferences={"apiKey": "other"})
        assert "Здоровье" not in dumps(view), view


def test_habitify_recovers(data):
    api = habitify()
    with web(api) as (origin, _), Port(BINS, LANE, "habitify-raycast", data, {}, origin) as port:
        needs_key(port, "index", "API Key Needed")
        for number, failure in enumerate(FAILURES):
            key = SECRET if failure[0] == 401 else f"{SECRET}{number}"
            recovers(port, api, "index", {"apiKey": key}, "Вода 💧", [failure])


# ---- singularityapp ----

def singularity():
    host = "api.singularity-app.com/v2"
    tasks = [
        {"id": "T-1", "title": "Отчёт 😀", "note": "N-T-0a1", "priority": 0, "projectId": "P-1", "start": iso(NOW)},
        {"id": "T-2", "title": "Call", "note": "plain *note*", "priority": 1, "start": iso(NOW), "rrule": "FREQ=DAILY"},
    ]
    change = lambda _, body: body  # noqa: E731
    return Api({
        f"GET {host}/project": {"projects": [{"id": "P-1", "title": "Дом", "emoji": "1f3e0"}, {"id": "P-2", "title": "Kitchen", "parent": "P-1"}]},
        f"GET {host}/task": {"tasks": tasks},
        f"GET {host}/note/N-T-0a1": {"text": json.dumps([{"insert": "Важно", "attributes": {"bold": True}}, {"insert": "\n"}])},
        f"POST {host}/task": {"id": "T-3"},
        f"PATCH {host}/task/T-1": change, f"PATCH {host}/task/T-2": change, f"DELETE {host}/task/T-1": {},
    })


TOKEN = {"apiToken": SECRET}


def test_singularity_lists_and_changes_tasks(data):
    api, answer = singularity(), {"yes": 0}
    with web(api) as (origin, seen), Port(BINS, LANE, "singularityapp", data, {"host.dialog.confirm": confirms(answer)}, origin) as port:
        session, view = port.open("home", preferences=TOKEN)
        assert titles(view) == ["Отчёт 😀", "Call"] and sections(view) == ["Today"], view
        assert header(seen[0], "Authorization") == f"Bearer {SECRET}"
        assert choices(view)["project_P-1"] == "🏠 Дом", choices(view)
        view = port.search(session, "дом")
        assert titles(view) == ["Отчёт 😀"], view
        view = port.search(session, "")
        page = do(port, session, view, "Show Details", "Отчёт 😀")
        assert "**Важно**" in markdown(page) and facts(page["root"])["Project"] == "🏠 Дом", page
        page = do(port, session, page, "Set Priority to Low")
        assert facts(page["root"])["Priority"] == "Low", page
        form = do(port, session, page, "Edit Task")
        assert fields(form)["note"]["defaultValue"] == "Важно", form
        values = {k: v["defaultValue"] for k, v in fields(form).items()}
        bad = do(port, session, form, "Save Changes", **{**values, "deadline": "скоро"})
        assert "Enter a date" in fields(bad)["deadline"]["error"], bad
        page = do(port, session, bad, "Save Changes", **{**values, "title": "Новый", "deadline": "2026-05-24"})
        sent = api.changes[-1][2]
        assert sent["title"] == "Новый" and "note" not in sent and sent["start"] == iso(NOW) and sent["deadline"].startswith("2026-05-2"), sent
        moves = do(port, session, page, "Move to Project")
        page = do(port, session, moves, "Move Here", "Inbox")
        assert api.changes[-1][2] == {"projectId": None} and "Task Moved" in said(page), page
        do(port, session, page, "Delete Task")
        assert api.changes[-1][0] == "PATCH"
        answer["yes"] = 1
        view = do(port, session, page, "Delete Task")
        assert api.changes[-1][:2] == ("DELETE", "/v2/task/T-1") and "Task Deleted" in said(view), view
        view = do(port, session, view, "Complete Task", "Call")
        assert api.changes[-1][2]["checked"] == 1, api.changes
        view = choose(port, session, view, "project_P-2")
        assert "projectId=P-2" in seen[-1][3], seen[-1]
        assert not api.missing, api.missing


def test_singularity_add_and_zen(data):
    api = singularity()
    with web(api) as (origin, _), Port(BINS, LANE, "singularityapp", data, {}, origin) as port:
        session, view = port.open("add-task", preferences=TOKEN)
        assert options(view, "project") == {"": "Inbox", "P-1": "🏠 Дом", "P-2": "\u2003○ Kitchen"}, view
        done = do(port, session, view, "Create Task", title="Хлеб", note="", start="", project="P-2")
        assert "Task Created" in markdown(done) and api.changes == [("POST", "/v2/task", {"title": "Хлеб", "projectId": "P-2"})], api.changes
        assert "title" in fields(do(port, session, done, "Start Again"))
        session, view = port.open("zen-mode", preferences=TOKEN)
        page = do(port, session, view, "Start", bucket="random")
        # The other task repeats, so it is never picked.
        assert "Отчёт 😀" in markdown(page) and facts(page["root"])["Tasks Left Here"] == "1", page
        form = do(port, session, page, "Skip Task")
        values = {k: v["defaultValue"] for k, v in fields(form).items()}
        same = do(port, session, form, "Update and Skip", **values)
        assert "Change the title first" in dumps(same), same
        page = do(port, session, same, "Update and Skip", **{**values, "title": "Отчёт: 1 страница"})
        assert "Task Skipped" in said(page), page
        do(port, session, page, "Complete Task")
        assert api.changes[-1][2]["checked"] == 1


def test_singularity_recovers(data):
    api = singularity()
    with web(api) as (origin, _), Port(BINS, LANE, "singularityapp", data, {}, origin) as port:
        needs_key(port, "home", "API Token Needed")
        recovers(port, api, "home", TOKEN, "Отчёт 😀")
        recovers(port, api, "add-task", TOKEN, "Create Task", FAILURES[:1])


# ---- dida365 ----

def dida():
    host = "api.dida365.com/open/v1"
    tasks = [
        {"id": "t1", "projectId": "p1", "title": "Отчёт 😀", "content": "до вечера", "dueDate": NOW.strftime("%Y-%m-%dT%H:%M:%S.000+0000"), "priority": 5,
         "items": [{"id": "i1", "title": "Черновик", "status": 0}]},
        {"id": "t2", "projectId": "p1", "title": "交房租", "status": 0},
        {"id": "t3", "projectId": "p1", "title": "Finished", "status": 2},
    ]
    return Api({
        f"GET {host}/project": [{"id": "p1", "name": "Дом"}, {"id": "p2", "name": "Closed", "closed": True}],
        f"GET {host}/project/p1/data": {"tasks": tasks},
        f"POST {host}/project/p1/task/t1/complete": (200, b""),
        f"POST {host}/task/t1": lambda _, body: body, f"POST {host}/task/t2": lambda _, body: body,
        f"POST {host}/task": lambda _, body: {"id": "new", **body},
    })


DIDA = {"apiToken": SECRET, "timeZone": "UTC"}


def test_dida_lists_completes_and_checks_items(data):
    api = dida()
    with web(api) as (origin, seen), Port(BINS, LANE, "dida365", data, {"host.clipboard.write": True}, origin) as port:
        session, view = port.open("tasks", preferences=DIDA)
        assert titles(view) == ["Отчёт 😀", "交房租"] and sections(view) == ["Дом"], view
        assert header(seen[0], "Authorization") == f"Bearer {SECRET}"
        steps = do(port, session, view, "Open Checklist", "Отчёт 😀")
        steps = do(port, session, steps, "Complete Item", "Черновик")
        assert api.changes[-1][2]["items"][0]["status"] == 2 and "projectName" not in api.changes[-1][2], api.changes
        view = back(port, session, steps)
        view = do(port, session, view, "Complete Task", "Отчёт 😀")
        assert api.changes[-1][1] == "/open/v1/project/p1/task/t1/complete" and titles(view) == ["交房租"], view
        do(port, session, view, "Copy Task ID", "交房租")
        assert "taskId=t2" in port.calls[-1][1]["text"]
        _, view = port.open("today-tasks", preferences=DIDA)
        assert titles(view) == ["Отчёт 😀"], view


def test_dida_postpones(data):
    api = dida()
    with web(api) as (origin, _), Port(BINS, LANE, "dida365", data, {}, origin) as port:
        session, view = port.open("postpone-task", preferences=DIDA)
        today = datetime.now(timezone.utc)
        view = do(port, session, view, "Tomorrow", "交房租")
        due = (today + timedelta(days=1)).strftime("%Y-%m-%dT00:00:00+0000")
        assert (api.changes[-1][2]["dueDate"], api.changes[-1][2]["isAllDay"]) == (due, True), api.changes
        form = do(port, session, view, "Other Date or Time", "交房租")
        bad = do(port, session, form, "Change Due Date", customDate="когда-нибудь", customTime="")
        assert "Enter a date" in fields(bad)["customDate"]["error"], bad
        view = do(port, session, bad, "Change Due Date", customDate="明天", customTime="下午3点")
        assert api.changes[-1][2]["dueDate"] == due.replace("T00", "T15") and "Due Date Changed" in said(view), api.changes
        do(port, session, view, "Clear Due Date", "Отчёт 😀")
        assert api.changes[-1][2]["dueDate"] is None


def test_dida_creates_tasks(data):
    api = dida()
    clip = "- Купить хлеб\n2) 2026-07-01 交房租 18:30\n"
    create = api.routes["POST api.dida365.com/open/v1/task"]
    with web(api) as (origin, _), Port(BINS, LANE, "dida365", data, {"host.clipboard.read": clip}, origin) as port:
        session, view = port.open("add-task", preferences=DIDA)
        values = dict(title="Звонок", projectId="p1", duePreset="custom", customDueDate="2026-05-24", dueTimePreset="morning", customDueTime="",
                      priority="3", reminder="5m", content="", checklist="a\nb")
        done = do(port, session, view, "Create Task", **values)
        sent = api.changes[-1][2]
        assert (sent["dueDate"], sent["priority"], sent["reminders"], len(sent["items"])) == ("2026-05-24T09:00:00+0000", 3, ["TRIGGER:-PT5M"], 2), sent
        assert "Task Created" in markdown(done)
        session, view = port.open("clipboard-to-task", preferences=DIDA)
        assert "交房租, due 2026-07-01 18:30" in dumps(view), view
        api.routes["POST api.dida365.com/open/v1/task"] = lambda q, b: (400, {"message": "no"}) if b["title"] == "交房租" else create(q, b)
        view = do(port, session, view, "Create Tasks", tasksText=clip, projectId="", priority="0")
        # Only the task that failed is left for the next attempt.
        assert "Created 1, 1 failed" in said(view) and fields(view)["tasksText"]["value"] == "2026-07-01 交房租 18:30", view
        api.routes["POST api.dida365.com/open/v1/task"] = create
        done = do(port, session, view, "Create Tasks", tasksText=fields(view)["tasksText"]["value"], projectId="", priority="0")
        assert "Created 1 Task" in markdown(done) and api.changes[-1][2]["dueDate"] == "2026-07-01T18:30:00+0000", done


def test_dida_recovers(data):
    api = dida()
    with web(api) as (origin, _), Port(BINS, LANE, "dida365", data, {}, origin) as port:
        needs_key(port, "tasks", "API Token Needed")
        recovers(port, api, "tasks", DIDA, "交房租")
        recovers(port, api, "add-task", DIDA, "Create Task", FAILURES[:1])


# ---- notaday ----

def notaday():
    host = "api.notaday.com"
    space = {"id": "w1", "name": "Команда", "color": "#123456", "role": "owner", "memberCount": 2, "memberLimit": 5,
             "members": [{"userId": "u1", "name": "Анна", "role": "owner"}, {"userId": "u2", "name": "Bob", "role": "member"}]}
    entry = {"id": "e1", "type": "task", "title": "Отчёт 😀", "description": "до пятницы", "dueDate": iso(NOW), "channelId": "c1", "tagIds": ["g1"], "estimatedDuration": 90}
    return Api({
        f"GET {host}/entries": [entry, {"id": "e2", "type": "routine", "title": "Stretch", "intervalDays": 3, "workspaceId": "w1", "assigneeId": "u2"},
                                {"id": "e3", "type": "journal", "title": "Diary"}],
        f"GET {host}/entries/e1": entry, f"GET {host}/workspaces": [space], f"GET {host}/users/me": {"id": "u1"},
        f"GET {host}/channels": [{"id": "c1", "name": "Старый", "archived": True, "color": "#8fd3c7"}, {"id": "c2", "name": "Work"}, {"id": "c3", "name": "Общий", "workspaceId": "w1"}],
        f"GET {host}/tags": [{"id": "g1", "name": "дом"}, {"id": "g2", "name": "urgent"}],
        f"GET {host}/workspaces/w1/invites": [{"id": "i1", "email": None, "token": "tok/1", "expiresAt": iso(NOW)}],
        f"PATCH {host}/entries/e1": {}, f"POST {host}/entries": {"id": "e9"},
        f"PATCH {host}/entries/e1/toggle-complete": {}, f"PATCH {host}/entries/e1/toggle-backlog": {},
        f"POST {host}/tags": {}, f"PATCH {host}/tags/g1": {}, f"DELETE {host}/tags/g1": (204, b""),
        f"POST {host}/channels": {}, f"PATCH {host}/channels/c2": {}, f"DELETE {host}/channels/c2": (204, b""),
        f"POST {host}/workspaces": {"id": "w2"}, f"PATCH {host}/workspaces/w1": {}, f"DELETE {host}/workspaces/w1": (204, b""),
        f"POST {host}/workspaces/w1/invites": {"id": "i2", "token": "tok/2", "emailSent": True},
        f"DELETE {host}/workspaces/w1/invites/i1": (204, b""), f"DELETE {host}/workspaces/w1/members/u2": (204, b""),
    })


def test_notaday_entries(data):
    api = notaday()
    with web(api) as (origin, seen), Port(BINS, LANE, "notaday", data, {"host.clipboard.write": True}, origin) as port:
        session, view = port.open("search-entries", preferences=TOKEN)
        assert titles(view) == ["Отчёт 😀", "Stretch"] and header(seen[0], "Authorization") == f"Bearer {SECRET}", view
        assert "1 h 30 min" in notes(row(view, "Отчёт 😀")) and "→ Bob" in notes(row(view, "Stretch")), view
        view = choose(port, session, view, "w1")
        assert titles(view) == ["Stretch"], view
        view = choose(port, session, view, "all")
        assert titles(port.search(session, "пятниц")) == ["Отчёт 😀"]
        view = port.search(session, "")
        form = do(port, session, view, "Edit Entry", "Отчёт 😀")
        shown = fields(form)
        # The archived channel in use can be kept.
        assert options(form, "channel_personal") == {"": "No Channel", "c1": "Старый", "c2": "Work"} and shown["tags_personal"]["defaultValue"] == ["дом"], form
        values = {k: v["defaultValue"] for k, v in shown.items()}
        bad = do(port, session, form, "Save Entry", **{**values, "estimatedDuration": "час"})
        assert "whole number" in fields(bad)["estimatedDuration"]["error"], bad
        view = do(port, session, bad, "Save Entry", **{**values, "title": "Новый", "tags_personal": ["urgent"]})
        sent = api.changes[-1][2]
        assert (sent["title"], sent["tagIds"], sent["channelId"], sent["dueDate"], sent["workspaceId"]) == ("Новый", ["g2"], "c1", iso(NOW), None), sent
        view = do(port, session, view, "Mark as Done", "Отчёт 😀")
        do(port, session, view, "Move to Backlog", "Отчёт 😀")
        assert [c[1] for c in api.changes[1:]] == ["/entries/e1/toggle-complete", "/entries/e1/toggle-backlog"] and not api.missing, api.changes


def test_notaday_creates_in_a_space(data):
    api = notaday()
    with web(api) as (origin, _), Port(BINS, LANE, "notaday", data, {}, origin) as port:
        session, view = port.open("create-entry", preferences=TOKEN)
        values = dict(title="Общая задача", description="", type="routine", dueDate="+1", intervalDays="2", estimatedDuration="", space="w1")
        view = do(port, session, view, "Create Entry", **values)
        assert "Space Changed" in said(view) and not api.changes, view
        assert fields(view)["title"]["defaultValue"] == "Общая задача" and options(view, "assignee_w1")["u2"] == "Bob", view
        done = do(port, session, view, "Create Entry", **values, assignee_w1="u2", channel_w1="c3", tags_w1=[])
        sent = api.changes[-1][2]
        assert "Entry Created" in markdown(done) and len(api.changes) == 1
        assert (sent["workspaceId"], sent["assigneeId"], sent["channelId"], sent["intervalDays"], sent["type"]) == ("w1", "u2", "c3", 2, "routine"), sent


def test_notaday_tags_and_channels(data):
    api, answer = notaday(), {"yes": 0}
    with web(api) as (origin, _), Port(BINS, LANE, "notaday", data, {"host.dialog.confirm": confirms(answer)}, origin) as port:
        for command, one, path, name, key in [("manage-tags", "Tag", "/tags", "дом", "g1"), ("manage-channels", "Channel", "/channels", "Work", "c2")]:
            api.changes.clear()
            answer["yes"] = 0
            session, view = port.open(command, preferences=TOKEN)
            form = do(port, session, view, f"Create {one}", name)
            bad = do(port, session, form, f"Create {one}", name="Новый", color="red", archived=False)
            assert "color like" in fields(bad)["color"]["error"], bad
            view = do(port, session, bad, f"Create {one}", name="Новый", color="#AABBCC", archived=False, space="w1")
            assert (api.changes[-1][1], api.changes[-1][2]["workspaceId"]) == (path, "w1") and f"{one} Created" in said(view), api.changes
            form = do(port, session, view, f"Edit {one}", name)
            view = do(port, session, form, f"Save {one}", name="Иначе", color="", archived=True)
            assert api.changes[-1][:2] == ("PATCH", f"{path}/{key}") and api.changes[-1][2]["archived"] is True, api.changes
            do(port, session, view, f"Delete {one}", name)
            assert len(api.changes) == 2
            answer["yes"] = 1
            do(port, session, view, f"Delete {one}", name)
            assert api.changes[-1][:2] == ("DELETE", f"{path}/{key}") and len(api.changes) == 3, api.changes


def test_notaday_spaces(data):
    api, answer = notaday(), {"yes": 1}
    effects = {"host.dialog.confirm": confirms(answer), "host.clipboard.write": True}
    with web(api) as (origin, _), Port(BINS, LANE, "notaday", data, effects, origin) as port:
        session, view = port.open("manage-spaces", preferences=TOKEN)
        people = do(port, session, view, "Show Members", "Команда")
        assert sections(people) == ["Members (2 of 5)", "Open Invites"] and "tok/1" not in dumps(people), people
        people = do(port, session, people, "Copy Invite Link", "Invite link")
        assert port.calls[-1][1]["text"] == "https://app.notaday.com/join/tok%2F1", port.calls
        people = do(port, session, people, "Remove Member", "Bob")
        people = do(port, session, people, "Revoke Invite", "Invite link")
        view = back(port, session, people)
        form = do(port, session, view, "Invite by Email", "Команда")
        bad = do(port, session, form, "Send Invite", email="анна")
        assert "email address" in fields(bad)["email"]["error"], bad
        view = do(port, session, bad, "Send Invite", email="a@b.example")
        view = do(port, session, view, "Copy Invite Link", "Команда")
        form = do(port, session, view, "Create Space", "Команда")
        view = do(port, session, form, "Create Space", name="Дом", color="")
        form = do(port, session, view, "Edit Space", "Команда")
        view = do(port, session, form, "Save Space", name="Дом 2", color="#000000")
        do(port, session, view, "Delete Space", "Команда")
        assert [c[:2] for c in api.changes] == [
            ("DELETE", "/workspaces/w1/members/u2"), ("DELETE", "/workspaces/w1/invites/i1"), ("POST", "/workspaces/w1/invites"), ("POST", "/workspaces/w1/invites"),
            ("POST", "/workspaces"), ("PATCH", "/workspaces/w1"), ("DELETE", "/workspaces/w1")], api.changes
        assert [c[2] for c in api.changes[2:4]] == [{"email": "a@b.example"}, {}] and not api.missing, api.changes


def test_notaday_recovers(data):
    api = notaday()
    with web(api) as (origin, _), Port(BINS, LANE, "notaday", data, {}, origin) as port:
        needs_key(port, "manage-tags", "API Token Needed")
        recovers(port, api, "search-entries", TOKEN, "Отчёт 😀")
        recovers(port, api, "create-entry", TOKEN, "Create Entry", FAILURES[:1])
        recovers(port, api, "manage-spaces", TOKEN, "Команда", FAILURES[:1])


# ---- kaneo ----

def kaneo():
    host = "cloud.kaneo.app/api"
    task = {"id": "t1", "title": "Отчёт 😀", "description": "<p>до <b>пятницы</b></p>", "priority": "high", "status": "to-do", "dueDate": iso(NOW), "assigneeId": "u1", "assigneeName": "Анна"}
    board = {"data": {"columns": [
        {"id": "to-do", "name": "To Do", "tasks": [{"id": "t2", "title": "Later", "priority": "low"}, task]},
        {"id": "done", "name": "Готово", "isFinal": True, "tasks": [{"id": "t3", "title": "Old", "assigneeId": "u1"}]}]}}
    return Api({
        f"GET {host}/project": [{"id": "p1", "name": "Сайт", "statistics": {"totalTasks": 3, "completionPercentage": 33.4}}, {"id": "p2", "name": "Broken"}],
        f"GET {host}/task/tasks/p1": board, f"GET {host}/auth/get-session": {"user": {"id": "u1"}},
        f"GET {host}/task/t1": task,
        f"GET {host}/task-relation/t1": [{"relationType": "subtask", "sourceTaskId": "t1", "targetTaskId": "t2", "targetTask": {"title": "Later"}}],
        f"GET {host}/custom-field/project/p1": [{"id": "f1", "name": "Клиент", "type": "text", "required": True}, {"id": "f2", "name": "Tags", "type": "multiselect", "options": "[\"a\",\"b\"]"}],
        f"GET {host}/custom-field/task/t1": [{"fieldId": "f1", "value": "ООО"}],
        f"GET {host}/notification": [{"id": "n1", "title": "Read one", "isRead": True, "createdAt": iso(NOW)}, {"id": "n2", "type": "task_created", "content": "Новая", "createdAt": iso(NOW)}],
        f"PUT {host}/task/status/t1": {}, f"PUT {host}/task/priority/t1": {}, f"PUT {host}/task/assignee/t1": {}, f"DELETE {host}/task/t1": {},
        f"POST {host}/task/p1": {"id": "t9"}, f"POST {host}/project": {"id": "p9"}, f"DELETE {host}/project/p1": {},
        f"PATCH {host}/notification/n2/read": {}, f"PATCH {host}/notification/read-all": {}, f"DELETE {host}/notification/clear-all": {},
    })


KANEO = {"apiToken": SECRET, "workspaceId": "ws 1"}


def test_kaneo_board(data):
    api, answer = kaneo(), {"yes": 0}
    effects = {"host.dialog.confirm": confirms(answer), "host.shell.open": True}
    with web(api) as (origin, seen), Port(BINS, LANE, "kaneo-for-raycast", data, effects, origin) as port:
        session, view = port.open("list-projects", preferences=KANEO)
        assert notes(row(view, "Сайт")) == ["3 tasks", "33% done"] and "workspaceId=ws+1" in seen[0][3], view
        view = do(port, session, view, "Open Project", "Сайт")
        assert titles(view) == ["Отчёт 😀", "Later", "Old"] and sections(view) == ["To Do", "Готово"], view
        assert notes(row(view, "Отчёт 😀"))[0] == "You", view
        assert header(next(c for c in seen if c[2].endswith("get-session")), "x-api-key") == SECRET
        view = do(port, session, view, "Move to Готово", "Отчёт 😀")
        view = do(port, session, view, "Set Priority: Urgent", "Отчёт 😀")
        view = do(port, session, view, "Unassign from Me", "Отчёт 😀")
        assert [c[2] for c in api.changes] == [{"status": "done"}, {"priority": "urgent"}, {"userId": ""}], api.changes
        do(port, session, view, "Open in Kaneo", "Отчёт 😀")
        assert port.calls[-1][1]["target"] == "https://cloud.kaneo.app/dashboard/workspace/ws%201/project/p1/board?taskId=t1", port.calls
        page = do(port, session, view, "Open Task", "Отчёт 😀")
        assert "до пятницы" in markdown(page) and "Later" in markdown(page) and facts(page["root"])["Клиент"] == "ООО", page
        view = back(port, session, page)
        form = do(port, session, view, "Create Task", "Отчёт 😀")
        values = {"title": "Новая", "description": "", "status": "to-do", "priority": "low", "dueDate": "", "custom-f1": "", "custom-f2": ["b"]}
        bad = do(port, session, form, "Create Task", **values)
        assert "Клиент is required" in fields(bad)["custom-f1"]["error"], bad
        view = do(port, session, bad, "Create Task", **{**values, "custom-f1": "Я"})
        assert api.changes[-1][2]["customFields"] == [{"fieldId": "f1", "value": "Я"}, {"fieldId": "f2", "value": "[\"b\"]"}], api.changes
        do(port, session, view, "Delete Task", "Отчёт 😀")
        assert api.changes[-1][0] == "POST"
        answer["yes"] = 1
        view = do(port, session, view, "Delete Task", "Отчёт 😀")
        view = back(port, session, view)
        form = do(port, session, view, "Create Project", "Сайт")
        view = do(port, session, form, "Create Project", name="Новый большой проект", slug="")
        assert api.changes[-1][2] == {"name": "Новый большой проект", "slug": "НБП", "icon": "", "workspaceId": "ws 1"}, api.changes
        do(port, session, view, "Delete Project", "Сайт")
        assert [c[:2] for c in api.changes[-3:]] == [("DELETE", "/api/task/t1"), ("POST", "/api/project"), ("DELETE", "/api/project/p1")], api.changes


def test_kaneo_my_tasks_new_task_and_notifications(data):
    api, answer = kaneo(), {"yes": 1}
    with web(api) as (origin, _), Port(BINS, LANE, "kaneo-for-raycast", data, {"host.dialog.confirm": confirms(answer)}, origin) as port:
        session, view = port.open("my-tasks", preferences=KANEO)
        # One project cannot be loaded; the rest is shown.
        assert titles(view) == ["1 of your projects could not be loaded", "Отчёт 😀"], view
        do(port, session, view, "Move to Готово", "Отчёт 😀")
        session, view = port.open("create-task", preferences=KANEO)
        bad = do(port, session, view, "Create Task", title="", project="", priority="low", dueDate="")
        assert set(k for k, v in fields(bad).items() if v.get("error")) == {"title", "project"}, bad
        done = do(port, session, bad, "Create Task", title="Хлеб", description="", project="p1", priority="low", dueDate="2026-05-24")
        assert "Task Created" in markdown(done) and api.changes[-1][2]["status"] == "to-do" and "customFields" not in api.changes[-1][2], api.changes
        session, view = port.open("notifications", preferences=KANEO)
        assert titles(view) == ["Task Created", "Read one"], view
        view = do(port, session, view, "Mark as Read", "Task Created")
        view = do(port, session, view, "Mark All as Read", "Task Created")
        do(port, session, view, "Clear Notifications", "Task Created")
        assert [c[1] for c in api.changes[-3:]] == ["/api/notification/n2/read", "/api/notification/read-all", "/api/notification/clear-all"], api.changes


def test_kaneo_recovers(data):
    api = kaneo()
    with web(api) as (origin, _), Port(BINS, LANE, "kaneo-for-raycast", data, {}, origin) as port:
        needs_key(port, "list-projects", "API Token Needed", workspaceId="w")
        needs_key(port, "list-projects", "Workspace ID Needed", apiToken="t")
        needs_key(port, "list-projects", "API URL Needed", instanceUrl="kaneo")
        recovers(port, api, "list-projects", KANEO, "Сайт")
        recovers(port, api, "my-tasks", KANEO, "Отчёт 😀")
        recovers(port, api, "notifications", KANEO, "Read one", FAILURES[:1])


# ---- workflowy ----

UUID = "11111111-2222-3333-4444-555555555555"
NEW = "99999999-2222-3333-4444-555555555555"


def workflowy():
    host = "workflowy.com/api/v1"
    nodes = [
        {"id": UUID, "name": "Работа <b>важно</b>", "parent_id": None, "priority": 1, "modifiedAt": 10},
        {"id": "n2", "name": "Отчёт 😀 #Дом", "note": "до пятницы", "parent_id": UUID, "priority": 1, "modifiedAt": 30},
        {"id": "n3", "name": "Old plan @anna", "parent_id": UUID, "priority": 0, "completedAt": 5, "modifiedAt": 20},
    ]
    children = lambda query, _: {"nodes": [n for n in nodes if n["parent_id"] == query["parent_id"][0]]}  # noqa: E731
    return Api({
        f"GET {host}/nodes-export": {"nodes": nodes},
        f"GET {host}/targets": {"targets": [{"key": "ideas", "label": "Идеи", "node_id": UUID}, {"key": "inbox", "type": "system"}]},
        f"GET {host}/nodes": children, f"POST {host}/nodes": {"item_id": NEW},
        f"POST {host}/nodes/n2/complete": {}, f"POST {host}/nodes/n3/uncomplete": {}, f"POST {host}/nodes/n2/uncomplete": {},
    })


FLOWY = {"apiKey": SECRET}


def exports(seen):
    return sum(call[2].endswith("nodes-export") for call in seen)


def test_workflowy_searches_a_copy(data):
    api = workflowy()
    effects = {"host.shell.open": True, "host.clipboard.write": True}
    with web(api) as (origin, seen), Port(BINS, LANE, "workflowy", data, effects, origin) as port:
        session, view = port.open("search-nodes", preferences=FLOWY)
        assert titles(view) == ["Отчёт 😀 #Дом", "Old plan @anna", "Работа важно"], view
        assert row(view, "Отчёт 😀 #Дом")["subtitle"] == "Работа важно", view
        view = port.search(session, "пятницы ОТЧЁТ")
        assert titles(view) == ["Отчёт 😀 #Дом"] and exports(seen) == 1, view
        do(port, session, view, "Open in Workflowy", "Отчёт 😀 #Дом")
        do(port, session, view, "Open on the Web", "Отчёт 😀 #Дом")
        assert [c[1]["target"] for c in port.calls] == ["workflowy://workflowy.com/#/n2", "https://workflowy.com/#/n2"], port.calls
        form = do(port, session, view, "Add Child Item", "Отчёт 😀 #Дом")
        view = do(port, session, form, "Capture Item", text="Шаг 1", note="", type="todo")
        assert api.changes[-1][2] == {"parent_id": "n2", "name": "Шаг 1", "position": "top", "layoutMode": "todo"} and "Added to" in said(view), api.changes
        session, view = port.open("complete-task", preferences=FLOWY)
        assert "Old plan @anna" not in titles(view), view
        view = do(port, session, view, "Mark Complete", "Отчёт 😀 #Дом")
        # The copy is changed too, without another export.
        assert api.changes[-1][1].endswith("/n2/complete") and "Отчёт 😀 #Дом" not in titles(view) and exports(seen) == 1, view
        session, view = port.open("browse-tags", preferences=FLOWY)
        assert titles(view) == ["#дом", "@anna"], view
        assert titles(port.search(session, "ann")) == ["@anna"]
        view = port.search(session, "")
        assert titles(do(port, session, view, "Show Items", "#дом")) == ["Отчёт 😀 #Дом"]
        assert not api.missing, api.missing


def test_workflowy_captures(data):
    api = workflowy()
    selected = {"text": "Выделено"}
    effects = {"host.selection.read": lambda _: selected["text"], "host.settings.open": True}
    with web(api) as (origin, seen), Port(BINS, LANE, "workflowy", data, effects, origin) as port:
        _, reply = port.open("quick-capture", preferences=FLOWY, arguments={"text": "Хлеб"})
        assert "Added to Inbox" in said(reply) and exports(seen) == 0, reply
        port.open("quick-capture", preferences={**FLOWY, "quickCaptureDefaultTarget": "Идеи", "quickCaptureDefaultType": "bullet", "capturePosition": "bottom"})
        _, reply = port.open("quick-capture", preferences={**FLOWY, "quickCaptureDefaultTarget": "nowhere"}, arguments={"text": "x"})
        assert "not found" in said(reply), reply
        port.open("add-to-today", preferences={**FLOWY, "quickCaptureDefaultType": "bullet"}, arguments={"text": "Звонок"})
        body = lambda to, name, position="top", kind="todo": {"parent_id": to, "name": name, "position": position, "layoutMode": kind}  # noqa: E731
        assert [c[2] for c in api.changes] == [body("inbox", "Хлеб"), body(UUID, "Выделено", "bottom", "bullets"), body("inbox", "x"), body("today", "Звонок")], api.changes
        selected["text"] = ""
        port.open("quick-capture", preferences=FLOWY, error="Type an item")
        port.open("add-to-today", arguments={"text": "x"}, error="API key")
        assert port.calls[-1][0] == "host.settings.open"
        session, view = port.open("quick-capture-advanced", preferences={**FLOWY, "quickCaptureDefaultTarget": "ideas"})
        assert fields(view)["destination"]["defaultValue"] == "shortcut:ideas" and options(view, "destination")["system:today"] == "Today", view
        done = do(port, session, view, "Capture Item", text="Мысль", note="длинная", destination="shortcut:ideas", type="bullet")
        assert "Added to Идеи" in markdown(done) and api.changes[-1][2]["note"] == "длинная", api.changes
        _, reply = port.open("sync-now", preferences=FLOWY)
        assert "Synced 3 items" in said(reply) and exports(seen) == 1, reply


def test_workflowy_places_and_bookmarks(data):
    api, answer = workflowy(), {"yes": 0}
    with web(api) as (origin, _), Port(BINS, LANE, "workflowy", data, {"host.dialog.confirm": confirms(answer), "host.shell.open": True}, origin) as port:
        session, view = port.open("search-nodes", preferences=FLOWY)
        form = do(port, session, view, "Save as Bookmark", "Отчёт 😀 #Дом")
        do(port, session, form, "Save Bookmark", name="Мой отчёт", note="важно")
        session, view = port.open("open-bookmark", preferences={**FLOWY, "openWorkflowyLocationTarget": "web"})
        assert titles(view) == ["Inbox", "Today", "Tomorrow", "Next Week", "Идеи", "Мой отчёт"], view
        assert notes(row(view, "Идеи")) == ["Old plan @anna • Отчёт 😀 #Дом"], view
        do(port, session, view, "Open in Workflowy", "Идеи")
        assert port.calls[-1][1]["target"] == f"https://workflowy.com/#/{UUID}", port.calls
        inside = do(port, session, view, "Browse Items", "Идеи")
        assert titles(inside) == ["Old plan @anna", "Отчёт 😀 #Дом"], inside
        view = back(port, session, inside)
        do(port, session, view, "Delete Bookmark", "Мой отчёт")
        answer["yes"] = 1
        view = do(port, session, view, "Delete Bookmark", "Мой отчёт")
        assert "Мой отчёт" not in titles(view), view
        session, view = port.open("view-workflowy", preferences={**FLOWY, "viewDefaultTarget": "ideas"})
        view = do(port, session, view, "Mark Incomplete", "Old plan @anna")
        form = do(port, session, view, "Add Item Here", "Old plan @anna")
        view = do(port, session, form, "Capture Item", text="Ещё", note="", type="bullet")
        assert api.changes[-1][2]["parent_id"] == UUID, api.changes
        view = do(port, session, view, "Browse Item", "Отчёт 😀 #Дом")
        assert items(view, "List.EmptyView")[0]["title"] == "No Items", view
        _, view = port.open("view-workflowy", preferences={**FLOWY, "viewDefaultTarget": "nowhere"})
        assert "Location Not Found" in markdown(view), view


def test_workflowy_recovers_and_keeps_the_old_copy(data):
    api = workflowy()
    with web(api) as (origin, seen), Port(BINS, LANE, "workflowy", data, {}, origin) as port:
        _, view = port.open("search-nodes")
        assert items(view, "List.EmptyView")[0]["title"] == "API Key Needed", view
        for number, failure in enumerate(FAILURES):
            key = SECRET if failure[0] == 401 else f"{SECRET}{number}"
            recovers(port, api, "search-nodes", {"apiKey": key}, "Отчёт 😀", [failure])
        port.open("sync-now", preferences=FLOWY)
        session, view = port.open("search-nodes", preferences=FLOWY)
        api.fail = (429, {"message": "wait"}, {"Retry-After": "60"})
        view = do(port, session, view, "Sync Now", "Отчёт 😀 #Дом")
        assert titles(view)[:2] == ["Showing the last saved copy", "Отчёт 😀 #Дом"], view
        count = len(seen)
        view = port.search(session, "отчёт")
        assert len(titles(view)) == 2, view
        assert len(seen) == count, "typing must not sync again"
        port.open("sync-now", preferences=FLOWY, error="one full sync per minute")
        api.fail = None
        assert "Showing" not in titles(do(port, session, view, "Sync Now", "Отчёт 😀 #Дом"))[0]
        assert SECRET not in "".join(p.read_text(encoding="utf-8") for p in data.rglob("*.json"))


# ---- keeply ----

class Keeply(Api):
    """Accepts one token at a time."""

    def __init__(self):
        host = "api.keeply.tools"
        self.token, self.renews, self.host = "AT-1", True, host
        rows = [
            {"id": "b1", "url": "https://a.example/статья", "title": "[Книга] 😀", "folderId": "f1", "tags": [{"tag": {"id": "g1", "name": "дом"}}], "createdAt": iso(NOW), "note": "прочесть"},
            {"id": "b2", "url": "https://b.example/x", "title": "", "createdAt": iso(NOW)},
            {"id": "b3", "url": "https://c.example", "title": "Archived one", "archived": True},
            {"id": "b4", "url": "https://d.example", "title": "Deleted", "deletedAt": iso(NOW)},
        ]
        super().__init__({
            f"GET {host}/bookmarks": {"data": rows, "total": 4, "limit": 500},
            f"GET {host}/folders": [{"id": "f1", "name": "Чтение", "_count": {"bookmarks": 1}}],
            f"GET {host}/tags": [{"id": "g1", "name": "дом", "count": 1}],
            f"GET {host}/search": lambda query, _: {"hits": rows[:1] if query["q"] == ["книга"] else []},
            f"POST {host}/bookmarks": lambda _, body: {"id": "b9", **body}, f"PATCH {host}/bookmarks/b1": {}, f"DELETE {host}/bookmarks/b1": (204, b""),
            f"POST {host}/tags": {"id": "g9", "name": "новый"}, f"POST {host}/oauth/token": self.exchange,
        })

    def exchange(self, _, body):
        if body.get("grant_type") == "refresh_token":
            if not self.renews or body["refresh_token"] != "RT-1":
                return 400, {"error": "invalid_grant"}
            return {"access_token": self.token, "expires_in": 3600}
        if body.get("code") != "CODE-1":
            return 400, {"error": "bad code"}
        return {"accessToken": self.token, "refreshToken": "RT-1", "expiresIn": 3600}

    def __call__(self, method, host, path, query, headers, body):
        sent = next((v for k, v in headers.items() if k.lower() == "authorization"), None)
        if path != "/oauth/token" and not self.fail and sent != f"ApiKey {self.token}":
            return 401, {"message": f"Bad {sent}"}
        return super().__call__(method, host, path, query, headers, body)


def keeply_sign_in(port, session, view):
    view = do(port, session, view, "Open Sign-In Page", pastedSecret="")
    address = urlsplit(port.calls[-1][1]["target"])
    query = {k: v[0] for k, v in parse_qs(address.query).items()}
    assert address.netloc == "app.keeply.tools" and query["code_challenge_method"] == "S256" and "state" in query, query
    return view, f"https://raycast.com/redirect?packageName=Extension&code=CODE-1&state={query['state']}"


def test_keeply_signs_in_renews_and_signs_out(data):
    api, answer = Keeply(), {"yes": 1}
    effects = {"host.shell.open": True, "host.dialog.confirm": confirms(answer)}
    with web(api) as (origin, seen), Port(BINS, LANE, "keeply", data, effects, origin) as port:
        session, view = port.open("search-bookmarks")
        assert not seen and "pastedSecret" in fields(view), view
        view, address = keeply_sign_in(port, session, view)
        bad = do(port, session, view, "Finish Connecting", pastedSecret=address + "x")
        assert "another sign-in" in fields(bad)["pastedSecret"]["error"] and "CODE-1" not in dumps(bad), bad
        bad = do(port, session, bad, "Finish Connecting", pastedSecret=address.replace("CODE-1", "CODE-2"))
        assert "Not Connected" in said(bad), bad
        view = do(port, session, bad, "Finish Connecting", pastedSecret=address)
        assert "[Книга] 😀" in titles(view) and "Connected to Keeply" in said(view), view
        exchange = api.changes[-1][2]
        assert exchange["clientId"] == "raycast" and len(exchange["codeVerifier"]) == 43, exchange
        assert not any(word in p.read_bytes() for p in data.rglob("*") if p.is_file() for word in (b"AT-1", b"RT-1"))
    api.token = "AT-2"
    with web(api) as (origin, _), Port(BINS, LANE, "keeply", data, effects, origin) as port:
        session, view = port.open("search-bookmarks")
        assert "[Книга] 😀" in titles(view) and api.changes[-1][2]["grant_type"] == "refresh_token", view
        api.token, api.renews = "AT-3", False
        view = do(port, session, view, "Refresh", "[Книга] 😀")
        assert "no longer accepts" in dumps(view) and "pastedSecret" in fields(view), view
        bad = do(port, session, view, "Finish Connecting", pastedSecret="wrong-key")
        assert "wrong-key" not in dumps(bad) and "Check the API key" in said(bad), bad
        view = do(port, session, bad, "Finish Connecting", pastedSecret="AT-3")
        view = do(port, session, view, "Sign Out", "[Книга] 😀")
        assert "pastedSecret" in fields(view) and "Signed Out" in said(view), view


def connected(port):
    session, view = port.open("search-bookmarks")
    return session, do(port, session, view, "Finish Connecting", pastedSecret="AT-1")


def test_keeply_bookmarks(data):
    api, answer = Keeply(), {"yes": 0}
    effects = {"host.shell.open": True, "host.dialog.confirm": confirms(answer), "host.clipboard.write": True}
    with web(api) as (origin, _), Port(BINS, LANE, "keeply", data, effects, origin) as port:
        session, view = connected(port)
        assert titles(view) == ["[Книга] 😀", "b.example"] and sections(view) == ["Чтение", "Unsorted"], view
        assert choices(view)["folder:f1"] == "Чтение (1)", choices(view)
        view = choose(port, session, view, "archived")
        assert titles(view) == ["Archived one"], view
        view = choose(port, session, view, "tag:g1")
        assert titles(view) == ["[Книга] 😀"], view
        do(port, session, view, "Copy as Markdown Link", "[Книга] 😀")
        assert port.calls[-1][1]["text"] == "[\\[Книга\\] 😀](https://a.example/статья)", port.calls
        do(port, session, view, "Open in Browser", "[Книга] 😀")
        view = port.search(session, "книга")
        assert titles(view) == ["[Книга] 😀"], view
        view = port.search(session, "")
        view = do(port, session, view, "Show Details", "[Книга] 😀")
        assert "прочесть" in dumps(view), view
        form = do(port, session, view, "Edit Bookmark", "[Книга] 😀")
        values = {k: v["defaultValue"] for k, v in fields(form).items()}
        assert values["tagIds"] == ["дом"] and values["folderId"] == "f1", values
        view = do(port, session, form, "Save Changes", **{**values, "folderId": "__none__", "note": "", "newTagName": "Новый"})
        assert [c[1] for c in api.changes] == ["/tags", "/bookmarks/b1"], api.changes
        sent = api.changes[-1][2]
        assert (sent["folderId"], sent["note"], sorted(sent["tagIds"])) == (None, "", ["g1", "g9"]), sent
        view = do(port, session, view, "Archive", "[Книга] 😀")
        assert api.changes[-1][2] == {"archived": True}
        do(port, session, view, "Delete Bookmark", "[Книга] 😀")
        assert api.changes[-1][0] == "PATCH"
        answer["yes"] = 1
        do(port, session, view, "Delete Bookmark", "[Книга] 😀")
        assert api.changes[-1][:2] == ("DELETE", "/bookmarks/b1") and not api.missing, api.changes
        session, view = port.open("add-bookmark")
        bad = do(port, session, view, "Save Bookmark", url="нет", title="Х")
        assert "http" in fields(bad)["url"]["error"] and fields(bad)["title"]["defaultValue"] == "Х", bad
        done = do(port, session, bad, "Save Bookmark", url="https://new.example/", title="", folderId="__none__", tagIds=[], newTagName="ДОМ")
        assert api.changes[-1] == ("POST", "/bookmarks", {"url": "https://new.example/", "tagIds": ["g1"]}) and "Bookmark Saved" in markdown(done), api.changes


def test_keeply_recovers(data):
    api = Keeply()
    with web(api) as (origin, _), Port(BINS, LANE, "keeply", data, {}, origin) as port:
        connected(port)
        recovers(port, api, "search-bookmarks", {}, "[Книга] 😀", FAILURES[:-1])
        recovers(port, api, "add-bookmark", {}, "Save Bookmark", FAILURES[:1])


if __name__ == "__main__":
    run(globals())
