"""Protocol tests for the productivity-08 lane. Run through tools/verify.py.

Every web request goes to a local server, comodoro is a stand-in in the folder of the test, and every
link, copy, notice, menu and question comes to this file. Nothing here reaches a real account, a
carrier, the clipboard or a program of the user.
"""
from contextlib import contextmanager, redirect_stdout
from datetime import datetime, timedelta, timezone
from io import StringIO
import json
import os
from pathlib import Path
import sys
from threading import Thread
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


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
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(dict(parse_qsl(query)), body, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def count(self, part):
        return len([call for call in self.calls if part in call[0]])


TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


@contextmanager
def drive(data, slug, site=None, secrets=(), env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say, store = {"response": 1}, data / "ext"
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.clipboard.pasteText": True, "host.window.visibility": True,
            "host.settings.open": True, "host.notifications.show": True, "host.dialog.confirm": lambda _: dict(say), **TRAY}
    with web(site or Site()) as (origin, _), Port(BINS, LANE, slug, store, host, origin, env) as port:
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


def field(view, name):
    return next(node["props"] for node in nodes(view["root"]) if node["props"].get("id") == name)


def stored(data, name):
    return json.loads((data / "ext" / name / "storage.json").read_text(encoding="utf-8"))


def seed(data, name, value):
    path = data / "ext" / name / "storage.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(value if isinstance(value, str) else json.dumps(value, ensure_ascii=False), encoding="utf-8")
    return path


def menu(port):
    """The menu bar item as it is now: (title, titles of the entries)."""
    last = made(port, "tray.set")[-1]
    return last["title"], [entry["title"] for entry in last["items"]]


def click(port, key, title, **more):
    entry = next(e for e in made(port, "tray.set")[-1]["items"] if e["title"] == title)
    return port.request("background.event", resourceId=key, actionId=entry["id"], **more)


def until(port, key, ready):
    """Serves the background work until `ready()`."""
    end = time.time() + 15
    while not ready():
        assert time.time() < end, f"nothing happened: {port.calls[-3:]}"
        port.request("background.event", resourceId=key, actionId="old", error="no longer available")
        time.sleep(0.05)


def day(offset=0):
    return (datetime.now() + timedelta(days=offset)).strftime("%Y-%m-%d")


def ago(**delta):
    return (datetime.now(timezone.utc) - timedelta(**delta)).strftime("%Y-%m-%dT%H:%M:%S.000Z")


# --- hipster-ipsum ----------------------------------------------------------------------------

HIPSUM = "GET hipsum.co/api/"


def test_hipster_text_is_copied(data):
    site = Site({HIPSUM: ["Я малыш tote bag.", "Second\u0007 one."]})
    with drive(data, "hipster-ipsum", site) as port:
        _, reply = port.open("paragraphs", arguments={"numberOfParagraphs": "2"})
        assert "Copied 2 paragraphs" in says(reply), reply
        assert made(port, "clipboard.write")[0]["text"] == "Я малыш tote bag.\nSecond one."
        assert site.calls[0][1] == "type=hipster-centric&paras=2&start-with-lorem=0"
        port.open("sentences", preferences={"type": "hipster-latin", "startWithLorem": True, "sentences": "5"})
        assert site.calls[1][1] == "type=hipster-latin&sentences=5&start-with-lorem=1"


def test_hipster_text_is_pasted(data):
    with drive(data, "hipster-ipsum", Site({HIPSUM: ["A."]})) as port:
        _, reply = port.open("sentences", preferences={"action": "paste"})
        assert "Pasted 3 sentences" in says(reply)
        assert [name for name, _ in port.calls] == ["host.window.visibility", "host.clipboard.pasteText"]
        port.calls.clear()
        port.open("paragraphs", preferences={"action": "pasteAndCopy"})
        assert [name for name, _ in port.calls] == ["host.window.visibility", "host.clipboard.pasteText", "host.clipboard.write"]


def test_hipster_problems_are_said(data):
    site = Site({HIPSUM: ["A."]})
    with drive(data, "hipster-ipsum", site) as port:
        for down, words in [((500, "x"), "Service Trouble"), ((200, "<html>"), "Unreadable Answer"), ((200, []), "No Text"), ((429, "x"), "Too Many Requests")]:
            site.down = down
            port.open("paragraphs", error=words)
        assert not port.calls
        site.down = None
        port.open("paragraphs")
        assert made(port, "clipboard.write")[0]["text"] == "A."


# --- youtube-subscriber-count -----------------------------------------------------------------

CHANNELS, YOUTUBE_KEY = "GET www.googleapis.com/youtube/v3/channels", "yt-key-for-tests"
YOUTUBE = {"youtubeApiKey": YOUTUBE_KEY, "youtubeChannelId": "UCtest_1", "celebrationThreshold": "10"}


def subscribers(count, **more):
    return {"items": [{"statistics": {"subscriberCount": str(count), **more}}]}


def test_youtube_count_and_notice(data):
    site = Site({CHANNELS: subscribers(1234)})
    with drive(data, "youtube-subscriber-count", site, [YOUTUBE_KEY]) as port:
        port.open("index", preferences=YOUTUBE)
        assert menu(port) == ("1,234", ["1,234 subscribers", "Open in YouTube Studio", "-", "Refresh Now", "Open Settings", "Remove This Item"])
        key, query, headers, _ = site.calls[0]
        assert headers["x-goog-api-key"] == YOUTUBE_KEY and "id=UCtest_1" in query and YOUTUBE_KEY not in query
        assert "1,234" in made(port, "notifications.show")[0]["body"]
        site.table[CHANNELS] = subscribers(1240)
        click(port, "index", "Refresh Now")
        assert menu(port)[0] == "1,240" and len(made(port, "notifications.show")) == 1, "six more are not enough"
        site.table[CHANNELS] = subscribers(1245)
        click(port, "index", "Refresh Now")
        click(port, "index", "Refresh Now")
        assert len(made(port, "notifications.show")) == 2, "told once"
        click(port, "index", "Open in YouTube Studio")
        assert made(port, "shell.open")[0]["url" if "url" in made(port, "shell.open")[0] else "target"] == "https://studio.youtube.com/channel/UCtest_1"
        click(port, "index", "Open Settings")
        assert made(port, "settings.open")
    # The app starts again and hands the item back.
    with drive(data, "youtube-subscriber-count", site, [YOUTUBE_KEY]) as port:
        port.request("background.activate", key="index", data={})
        until(port, "index", lambda: made(port, "tray.set"))
        assert menu(port)[0] == "1,245" and not made(port, "notifications.show")
        click(port, "index", "Remove This Item")
        assert made(port, "tray.remove") and made(port, "background.release")
    assert not list((data / "ext").glob("*.protected"))


def test_youtube_problems_are_in_the_menu(data):
    site = Site({CHANNELS: subscribers(5000)})
    with drive(data, "youtube-subscriber-count", site, [YOUTUBE_KEY]) as port:
        port.open("index", preferences={"youtubeChannelId": "UC1"})
        assert menu(port)[0] == "Check Credentials" and not site.calls
        port.open("index", preferences={**YOUTUBE, "youtubeChannelId": "a&key=b"})
        assert menu(port)[0] == "Check Credentials" and not site.calls
        port.open("index", preferences={**YOUTUBE, "localeFormat": False, "celebrationThreshold": "0"})
        assert menu(port)[0] == "5000" and not made(port, "notifications.show")
        quota = {"error": {"errors": [{"reason": "quotaExceeded"}]}}
        for down, title, words in [((400, {}), "Check Credentials", "did not accept"), ((403, quota), "No Count", "daily limit"), ((503, "x"), "No Count", "problems"),
                                   ((200, "[["), "No Count", "not valid JSON"), ((200, {"items": []}), "Check Credentials", "does not know"),
                                   ((200, subscribers(1, hiddenSubscriberCount=True)), "No Count", "hides")]:
            site.down = down
            click(port, "index", "Refresh Now")
            assert menu(port)[0] == title and words in menu(port)[1][0], (down, menu(port))
        site.down = None
        click(port, "index", "Refresh Now")
        assert menu(port)[0] == "5000"


# --- comodoro ---------------------------------------------------------------------------------

COMODORO = """
import json, pathlib, sys, time
here, words = pathlib.Path(__file__).resolve().parent, sys.argv[1:]
with open(here / "log", "a", encoding="utf-8") as log:
    log.write(json.dumps(words) + "\\n")
mode = (here / "mode").read_text()
if mode == "slow":
    time.sleep(6)
    (here / "survived").write_text("")
if mode == "down":
    sys.stderr.write("\\x1b[31mError:\\x1b[0m cannot connect to the server\\nmore\\n")
    sys.exit(1)
if (words[0] == "timer") != (mode == "old"):
    sys.stderr.write("error: unrecognized subcommand\\n")
    sys.exit(2)
if "get" in words:
    sys.stdout.buffer.write("Работа 24:59\\n".encode())
"""


def comodoro(data):
    """A stand-in on a test PATH. Its file "mode" says how it behaves."""
    tools = data / "bin"
    tools.mkdir()
    script = tools / ("comodoro.py" if os.name == "nt" else "comodoro")
    script.write_text(f"#!{sys.executable} -IB\n{COMODORO}", encoding="utf-8")
    script.chmod(0o755)
    if os.name == "nt":
        (tools / "comodoro.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0comodoro.py" %*\r\n', encoding="utf-8")
    (tools / "mode").write_text("new")

    def asked():
        log = tools / "log"
        lines = log.read_text(encoding="utf-8").splitlines() if log.exists() else []
        log.unlink(missing_ok=True)
        return [json.loads(line) for line in lines]
    return tools, asked


TIMER = {"preset": "моя работа", "protocol": "TCP"}


def test_comodoro_runs_the_program(data):
    tools, asked = comodoro(data)
    with drive(data, "comodoro", env={"PATH": str(tools)}) as port:
        port.open("start", preferences=TIMER)
        assert asked() == [["start", "tcp", "--account", "моя работа"]]
        port.open("stop", preferences=TIMER)
        assert asked() == [["stop", "tcp", "--account", "моя работа"]]
        assert not port.calls, "no menu until the user asks for it"
        port.open("get", preferences=TIMER)
        assert menu(port)[0] == "Работа 24:59" and menu(port)[1][:3] == ["Работа 24:59", "Start", "Stop"]
        asked()
        click(port, "get", "Start")
        assert asked()[0] == ["start", "tcp", "--account", "моя работа"]
        (tools / "mode").write_text("old")
        port.open("stop", preferences=TIMER)
        assert ["timer", "stop", "моя работа", "tcp"] in asked()


def test_comodoro_problems_are_said(data):
    tools, asked = comodoro(data)
    with drive(data, "comodoro", env={"PATH": str(tools)}) as port:
        port.open("start", preferences={**TIMER, "binaryPath": "no-such-timer"}, error="was not found")
        port.open("start", preferences={"preset": "--config=x", "protocol": "tcp"}, error="Set the preset")
        assert asked() == []
        (tools / "mode").write_text("down")
        port.open("start", preferences=TIMER, error="Failed to start: Error: cannot connect to the server")
        assert len(asked()) == 1
        port.open("get", preferences=TIMER)
        assert menu(port)[0] == "-" and "cannot connect" in menu(port)[1][0]
        (tools / "mode").write_text("new")
        click(port, "get", "Refresh Now")
        assert menu(port)[0] == "Работа 24:59"
        click(port, "get", "Remove This Item")
        (tools / "mode").write_text("slow")
        port.open("stop", preferences=TIMER, error="did not answer")
        if os.name != "nt":  # there the stand-in is a second program behind a .cmd file
            time.sleep(2)
            assert not (tools / "survived").exists(), "a hidden program was left running"


# --- time-logs --------------------------------------------------------------------------------

def log(name, task, start, end, project=None, active=False):
    entry = {"id": name, "description": task, "startTime": start, "endTime": end, "isActive": active, "createdAt": start}
    return {**entry, "projectId": project} if project else entry


HOME = {"id": "p1", "name": "Дом", "color": "#30A46C", "createdAt": "2026-01-01T00:00:00.000Z"}
WORK = {"id": "p2", "name": "Work", "color": "#abcdef", "createdAt": "2026-01-01T00:00:00.000Z"}


def book(data):
    return stored(data, "time-logs")


def test_time_timer_starts_and_stops(data):
    with drive(data, "time-logs") as port:
        port.open("stopTimer", error="No Timer Is Running")
        _, reply = port.open("startTimer", arguments={"project": "Дом", "description": "Отчёт 🎵"})
        assert "Дом — Отчёт 🎵 timer started." in says(reply), reply
        entry, project = book(data)["timeEntries"][0], book(data)["projects"][0]
        assert (entry["description"], entry["isActive"], entry["projectId"], project["name"]) == ("Отчёт 🎵", True, project["id"], "Дом")
        port.open("startTimer", arguments={"project": "1", "description": "Second"})
        assert [e["description"] for e in book(data)["timeEntries"]] == ["Second"] and len(book(data)["projects"]) == 1
        _, reply = port.open("stopTimer")
        assert "Discarded" in says(reply) and book(data)["timeEntries"] == []
        _, view = port.open("startTimer", arguments={"project": "?", "description": "x"})
        assert titles(view) == ["1. Дом"] and book(data)["timeEntries"] == []


def test_time_length_is_rounded_up(data):
    seed(data, "time-logs", {"timeEntries": [log("1", "A", ago(minutes=20), None, "p1", True)], "projects": [HOME]})
    with drive(data, "time-logs") as port:
        _, reply = port.open("stopTimer")
        assert "Дом — A timer stopped. Saved 00:30" in says(reply), reply
        entry = book(data)["timeEntries"][0]
        begin, end = (datetime.fromisoformat(entry[name].replace("Z", "+00:00")) for name in ("startTime", "endTime"))
        assert end - begin == timedelta(minutes=30) and not entry["isActive"]


def test_time_survives_a_clock_set_back(data):
    seed(data, "time-logs", {"timeEntries": [log("1", "A", ago(hours=-2), None, None, True)]})
    with drive(data, "time-logs") as port:
        _, reply = port.open("stopTimer")
        assert "clock was set back" in says(reply)
        assert len(book(data)["timeEntries"]) == 1 and book(data)["timeEntries"][0]["endTime"]


def test_time_damaged_file_is_kept(data):
    for damaged in ('{"timeEntries": [{"id": "1"', '{"timeEntries": {"1": 2}}'):
        path = seed(data, "time-logs", damaged)
        with drive(data, "time-logs") as port:
            port.open("startTimer", arguments={"description": "x"}, error="Saved Data Cannot Be Read")
            port.open("stopTimer", error="Saved Data Cannot Be Read")
            for command in ("viewProjects", "exportLogs", "viewLogs"):
                session, view = port.open(command)
                assert "Saved Data Cannot Be Read" in says(view)
            assert path.read_text(encoding="utf-8") == damaged
            seed(data, "time-logs", {"timeEntries": [log("1", "Rescued", ago(minutes=9), ago(minutes=1))]})
            assert "Rescued" in titles(press(port, session, view, "Refresh"))


def test_time_two_commands_write_at_once(data):
    failed = []

    def add(name):
        try:
            with drive(data, "time-logs") as port:
                session, view = port.open("viewLogs")
                for number in range(8):
                    form = press(port, session, view, "Add Time Log")
                    view = press(port, session, form, "Save Time Log", description=f"{name}{number}", project="none", duration="00:10", startDateTime=f"{day()} 10:00")
        except BaseException as error:
            failed.append(error)
    both = [Thread(target=add, args=(name,)) for name in "ab"]
    [thread.start() for thread in both]
    [thread.join() for thread in both]
    assert not failed, failed
    assert sorted(e["description"] for e in book(data)["timeEntries"]) == sorted(f"{name}{number}" for name in "ab" for number in range(8))


def test_time_logs_are_shown_and_changed(data):
    noon = f"{day()}T12:00:00"
    old = (datetime.now().replace(day=1) - timedelta(days=130)).strftime("%Y-%m-%dT12:00:00")
    seed(data, "time-logs", {"projects": [HOME, WORK], "timeEntries": [
        log("1", "Чай", noon, f"{day()}T12:30:00", "p1"), log("2", "Чай", noon, f"{day()}T12:15:00", "p1"),
        log("3", "Mail", noon, f"{day()}T13:00:00", "p2"), log("4", "Old", old, old.replace("T12", "T13")), {"id": "5", "startTime": "?"}]})
    with drive(data, "time-logs") as port:
        session, view = port.open("viewLogs")
        rows = ["Total Hours", "Дом — Чай", "Дом — Чай", "Work — Mail", "Load Previous Time Logs", "1 time log cannot be read and stay in the file"]
        assert sorted(titles(view)) == sorted(rows), titles(view)
        assert "01:45" in says(item(view, "Total Hours"))
        view = press(port, session, view, "Load Previous Time Logs")
        view = press(port, session, view, "Load Previous Time Logs")
        assert "Old" in titles(view)
        view = press(port, session, view, "Switch to Daily Summary")
        assert "00:45" in says(item(view, "Дом — Чай [x2]")) and book(data)["viewMode"] == "monthly"
        menu_id = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = port.act(session, menu_id, value="p2")
        assert [title for title in titles(view) if "Mail" in title or "Чай" in title] == ["Mail"]
        view = port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="all")
        view = port.search(session, "чАй")
        assert "Work — Mail" not in titles(view)
        # Deleting asks, and does nothing after "Cancel".
        port.say["response"] = 0
        press(port, session, view, "Delete Time Logs", "Дом — Чай [x2]")
        assert "2 time logs" in made(port, "dialog.confirm")[0]["message"] and len(book(data)["timeEntries"]) == 5
        port.say["response"] = 1
        view = press(port, session, view, "Delete Time Logs", "Дом — Чай [x2]")
        assert [e["id"] for e in book(data)["timeEntries"]] == ["3", "4", "5"], "the unreadable one stays"
        view = port.search(session, "")
        view = press(port, session, view, "Resume", "Work — Mail")
        assert [title for title in titles(view)][0] == "Work — Mail"
        running = book(data)["timeEntries"][-1]
        assert running["isActive"] and running["projectId"] == "p2"
        wrong(port, session, view, "Stop Timer", "Discarded")
        assert len(book(data)["timeEntries"]) == 3


def test_time_logs_are_edited(data):
    seed(data, "time-logs", {"projects": [HOME], "timeEntries": [log("1", "A", f"{day()}T10:00:30", f"{day()}T10:07:30", "p1")]})
    with drive(data, "time-logs") as port:
        session, view = port.open("viewLogs")
        form = press(port, session, view, "Edit Time Log", "Дом — A")
        assert (field(form, "duration")["defaultValue"], field(form, "project")["defaultValue"]) == ("00:07", "p1")
        values = {"description": "B", "project": "p1", "duration": "00:07", "startDateTime": f"{day()} 10:00"}
        form = wrong(port, session, form, "Save Time Log", "Enter hours and minutes", **{**values, "duration": "soon"})
        assert field(form, "duration")["error"] and field(form, "description")["defaultValue"] == "B"
        view = press(port, session, form, "Save Time Log", **values)
        entry = book(data)["timeEntries"][0]
        assert (entry["description"], entry["startTime"], entry["endTime"]) == ("B", f"{day()}T10:00:30", f"{day()}T10:07:30"), "only the task changed"
        # A project made on the way is chosen, and what was typed is still there.
        form = press(port, session, view, "Add Time Log")
        quiet(port.act, session, "description", value="Новая задача")
        shown = quiet(port.act, session, "duration", value="01:05")
        assert "01:15" not in says(shown) and "rounded up" in says(shown)
        form = quiet(port.act, session, "project", value="create_new")
        form = wrong(port, session, form, "Save Project", "Enter a name", name=" ", color="")
        form = press(port, session, form, "Save Project", name="Дача", color="#E5484D")
        dacha = book(data)["projects"][-1]
        assert (dacha["name"], field(form, "project")["value"], field(form, "description")["defaultValue"]) == ("Дача", dacha["id"], "Новая задача")
        press(port, session, form, "Save Time Log", description="Новая задача", project=dacha["id"], duration="01:05", startDateTime=f"{day()} 08:00")
        entry = book(data)["timeEntries"][-1]
        begin, end = (datetime.fromisoformat(entry[name].replace("Z", "+00:00")) for name in ("startTime", "endTime"))
        assert end - begin == timedelta(minutes=75) and entry["projectId"] == dacha["id"]


def test_time_list_follows_the_timer(data):
    seed(data, "time-logs", {"timeEntries": [log("1", "A", ago(minutes=20, seconds=5), None, None, True)]})
    with drive(data, "time-logs") as port:
        session, view = port.open("viewLogs")
        assert "00:20" in says(item(view, "A"))
        port.refresh(session)
        assert "root" not in port.refresh(session), "nothing changed"
        seed(data, "time-logs", {"timeEntries": [log("1", "A", ago(minutes=61), None, None, True)]})
        assert "01:01" in says(port.refresh(session))
        session, view = port.open("viewLogs")
        view = press(port, session, view, "Stop Timer")
        assert "A timer stopped" in says(view["effects"]) and "01:15" in says(item(view, "A"))


def test_time_projects(data):
    seed(data, "time-logs", {"projects": [WORK], "timeEntries": [log("1", "A", f"{day()}T10:00:00", f"{day()}T11:00:00", "p2")]})
    with drive(data, "time-logs") as port:
        session, view = port.open("viewProjects")
        form = press(port, session, view, "Edit Project", "Work")
        assert field(form, "color")["defaultValue"] == "#abcdef" and "Current Color" in says(form)
        view = press(port, session, form, "Save Project", name="Работа", color="#3E8EF7")
        assert book(data)["projects"] == [{**WORK, "name": "Работа", "color": "#3E8EF7"}]
        view = press(port, session, press(port, session, view, "Add New Project"), "Save Project", name="Two", color="")
        assert titles(view) == ["Работа", "Two"]
        port.say["response"] = 0
        press(port, session, view, "Delete Project", "Работа")
        assert len(book(data)["projects"]) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Delete Project", "Работа")
        assert titles(view) == ["Two"] and "projectId" not in book(data)["timeEntries"][0]


def test_time_export(data):
    start = f"{day()}T10:00:00"
    seed(data, "time-logs", {"projects": [HOME], "timeEntries": [log("1", "Чай", start, f"{day()}T10:30:00", "p1"), log("2", "Чай", start, f"{day()}T10:15:00", "p1")]})
    us = datetime.now().strftime("%m/%d/%Y")
    with drive(data, "time-logs") as port:
        session, form = port.open("exportLogs")
        form = press(port, session, form, "Export to Clipboard", project="all", timeFrame="this_month", dailySummary=True)
        text = made(port, "clipboard.write")[0]["text"]
        assert text.startswith("# Дом — Time Logs\nDates: ") and text.endswith(f"Total Hours: 0:45\n\n- [{us}] Чай — 0:45\n"), text
        form = quiet(port.act, session, "timeFrame", value="custom")
        values = {"project": "p1", "timeFrame": "custom", "dailySummary": False}
        form = wrong(port, session, form, "Export to Clipboard", "before the start", **values, startDate=day(), endDate=day(-1))
        assert field(form, "endDate")["error"]
        form = wrong(port, session, form, "Export to Clipboard", "Nothing to Export", **values, startDate="2001-01-01", endDate="2001-02-01")
        press(port, session, form, "Export to Clipboard", **values, startDate=day(), endDate=day())
        copies = made(port, "clipboard.write")
        assert len(copies) == 2 and copies[1]["text"].count("Чай") == 2


def test_time_menu_bar(data):
    with drive(data, "time-logs") as port:
        _, reply = port.open("menuBarTimer")
        assert "will appear" in says(reply) and not made(port, "tray.set")
        # Not `port.open`: that forbids host calls right after the command, and the menu may make one.
        port.request("session.open", sessionId="start", commandName="startTimer", argumentValues={"project": "Дом", "description": "Чай"}, preferences={}, launchContext={})
        until(port, "menuBarTimer", lambda: made(port, "tray.set"))
        assert menu(port)[0] == "Дом — Чай · 00:00" and menu(port)[1][0] == "Stop Timer"
        saved = book(data)
        saved["timeEntries"][0]["startTime"] = ago(minutes=5)
        seed(data, "time-logs", saved)
        click(port, "menuBarTimer", "Refresh Now")
        assert menu(port)[0].endswith("00:05")
        click(port, "menuBarTimer", "Stop Timer")
        assert "Saved 00:15" in made(port, "notifications.show")[0]["body"]
        until(port, "menuBarTimer", lambda: made(port, "tray.remove"))
        assert book(data)["timeEntries"][0]["endTime"]


# --- ship24-client ----------------------------------------------------------------------------

SHIP_KEY = "ship-key-for-tests"
SHIP = {"apiKey": SHIP_KEY}
TRACKERS = "api.ship24.com/public/v1/trackers"


def tracking(milestone, **event):
    return {"data": {"trackings": [{
        "tracker": {"trackerId": "t1", "courierCode": ["dhl"], "isTracked": True, "createdAt": "2026-03-01T08:00:00"},
        "shipment": {"statusMilestone": milestone, "originCountryCode": "KZ"},
        "events": [{"datetime": "2026-03-01T10:00:00", "status": "Accepted"}, {"datetime": "2026-03-02T11:30:00", "status": "Прибыло", "location": "Алматы", **event}]}]}}


def found(number):
    return f"GET {TRACKERS}/search/{number}/results"


def test_ship24_packages(data):
    site = Site({f"POST {TRACKERS}/track": (201, {"data": {}}), found("A 1/б"): tracking("in_transit"), found("B2"): tracking("delivered")})
    with drive(data, "ship24-client", site, [SHIP_KEY]) as port:
        session, view = port.open("my-packages", preferences=SHIP)
        assert "No Packages" in says(view)
        form = wrong(port, session, press(port, session, view, "Add Package"), "Add Package", "Enter the tracking number", trackingNumber=" ", packageName="")
        view = press(port, session, form, "Add Package", trackingNumber=" A 1/б ", packageName="Книги 📚")
        assert "Tracking information found" in says(view["effects"]) and site.count("POST") == 1
        assert json.loads(next(call[3] for call in site.calls if "POST" in call[0])) == {"trackingNumber": "A 1/б"}
        assert all(call[2]["authorization"] == f"Bearer {SHIP_KEY}" and SHIP_KEY not in call[1] for call in site.calls)
        row = item(view, "Книги 📚")
        assert "A 1/б • dhl • Mar 2, 2026" == row["subtitle"] and "in transit" in says(row)
        view = press(port, session, press(port, session, view, "Add Package"), "Add Package", trackingNumber="B2", packageName="")
        assert titles(view) == ["Книги 📚", "B2"] and len(stored(data, "packages")["parcels"]) == 2
        page = press(port, session, view, "Show Details", "Книги 📚")
        text = page["root"]["props"]["markdown"]
        assert "| 02 Mar 2026 11:30 | Прибыло | Алматы |" in text and "**Origin:** KZ" in text
        press(port, session, page, "Copy Tracking Number")
        assert made(port, "clipboard.write")[0]["text"] == "A 1/б"
        press(port, session, page, "Track on Ship24 Website")
        assert "tracking?p=A%201%2F%D0%B1" in says(made(port, "shell.open"))
        form = press(port, session, page, "Rename Package")
        assert field(form, "name")["defaultValue"] == "Книги 📚"
        page = press(port, session, form, "Rename Package", name="")
        assert page["title"] == "A 1/б" and "name" not in stored(data, "packages")["parcels"][0]
        port.say["response"] = 0
        press(port, session, page, "Remove Package")
        assert len(stored(data, "packages")["parcels"]) == 2
        port.say["response"] = 1
        view = press(port, session, page, "Remove Package")
        assert titles(view) == ["B2"] and site.count("POST") == 2


def test_ship24_problems(data):
    seed(data, "packages", {"parcels": [{"trackingNumber": "A1", "name": "Lamp", "addedAt": ago(days=1)}]})
    site = Site({found("A1"): tracking("delivered")})
    with drive(data, "ship24-client", site, [SHIP_KEY]) as port:
        session, view = port.open("my-packages")
        assert "Ship24 API Key Missing" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        assert made(port, "settings.open")
        site.down = 401, {"errors": [{"code": "auth_invalid", "message": f"bad {SHIP_KEY}"}]}
        session, view = port.open("my-packages", preferences=SHIP)
        assert "Key Not Accepted" in says(view) and action(view, "Open Settings")
        site.down = 403, {"errors": [{"code": "no_active_subscription"}]}
        view = press(port, session, view, "Refresh")
        assert action(view, "Open Ship24 Plans")
        for down, words in [((500, "x"), "has problems"), ((404, {}), "does not know"), ((200, "{"), "not valid JSON"), ((200, {"data": 1}), "unexpected"), ((429, {"code": "quota_limit_reached"}), "quota")]:
            site.down = down
            session, view = port.open("my-packages", preferences=SHIP)
            assert titles(view) == ["Lamp"] and words in says(item(view, "Lamp")), (down, says(item(view, "Lamp")))
        page = press(port, session, view, "Show Details", "Lamp")
        assert "quota" in page["root"]["props"]["markdown"]
        site.down = None
        page = press(port, session, page, "Refresh Status")
        assert "**Origin:** KZ" in page["root"]["props"]["markdown"]
        session, view = port.open("my-packages", preferences=SHIP)
        view = press(port, session, view, "Refresh Status", "Lamp")
        assert "delivered" in says(item(view, "Lamp"))
        # A failed search keeps the form and saves nothing.
        form = press(port, session, view, "Add Package")
        form = wrong(port, session, form, "Add Package", "Failed to Add Package", trackingNumber="C3", packageName="Cup")
        assert field(form, "trackingNumber")["defaultValue"] == "C3" and len(stored(data, "packages")["parcels"]) == 1


def test_ship24_damaged_file_is_kept(data):
    path = seed(data, "packages", "[")
    with drive(data, "ship24-client") as port:
        _, view = port.open("my-packages", preferences=SHIP)
        assert "Saved Data Cannot Be Read" in says(view) and path.read_text() == "["


# --- delivery-tracker -------------------------------------------------------------------------

KEYS = {"upsClientId": "ups-id-test", "upsClientSecret": "ups-secret-test", "fedexApiKey": "fedex-id-test", "fedexSecretKey": "fedex-secret-test"}
UPS, FEDEX = "onlinetools.ups.com", "apis.fedex.com"
UPS_LOGIN, FEDEX_LOGIN, FEDEX_TRACK = f"POST {UPS}/security/v1/oauth/token", f"POST {FEDEX}/oauth/token", f"POST {FEDEX}/track/v1/trackingnumbers"


def ups(number):
    return f"GET {UPS}/api/track/v1/details/{number}"


def ups_package(code, kind, when):
    return {"trackResponse": {"shipment": [{"package": [{"currentStatus": {"code": code}, "deliveryDate": [{"type": kind, "date": when.replace("-", "")}]}]}]}}


def fedex_package(code, kind, when):
    return {"output": {"completeTrackResults": [{"trackResults": [{"latestStatusDetail": {"code": code}, "dateAndTimes": [{"type": kind, "dateTime": when}]}]}]}}


def carriers():
    return Site({
        UPS_LOGIN: {"access_token": "ups-token-test", "expires_in": "14399"}, FEDEX_LOGIN: {"access_token": "fedex-token-test", "expires_in": 3599},
        ups("1Z1"): ups_package("005", "SDD", day()), ups("1Z2"): ups_package("011", "DEL", day(-1)),
        FEDEX_TRACK: fedex_package("IT", "ESTIMATED_DELIVERY", day(3) + "T00:00:00-06:00")})


HIDDEN = [*KEYS.values(), "ups-token-test", "ups-token-new", "fedex-token-test"]


def delivery(name, number, carrier, **more):
    return {"id": number, "name": name, "trackingNumber": number, "carrier": carrier, **more}


def sections(view):
    return {node["props"]["title"]: [child["props"]["title"] for child in node["children"]] for node in nodes(view["root"]) if node["type"] == "List.Section"}


def deliveries(data):
    return stored(data, "deliveries")["deliveries"]


def test_delivery_by_hand(data):
    site = carriers()
    with drive(data, "delivery-tracker", site) as port:
        session, form = port.open("track-new-delivery")
        assert field(form, "carrier")["value"] == "usps" and field(form, "manualDeliveryDate")
        form = wrong(port, session, form, "Track Delivery", "Enter a name", name="", carrier="usps", trackingNumber="", manualDeliveryDate="", notes="")
        assert field(form, "trackingNumber")["error"]
        values = {"name": "Книги 📚", "carrier": "usps", "trackingNumber": "94 00", "manualDeliveryDate": day(), "notes": "У двери"}
        form = wrong(port, session, form, "Track Delivery", "Enter a day", **{**values, "manualDeliveryDate": "soon"})
        view = press(port, session, form, "Track Delivery", **values)
        assert sections(view) == {"Arriving Today": ["Книги 📚"]}, says(view)
        assert "New Delivery Added" in says(view["effects"]) and "Delivery expected today" in says(view)
        form = press(port, session, view, "Track New Delivery")
        form = wrong(port, session, form, "Track Delivery", "already tracked with Книги 📚", **{**values, "name": "Again"})
        view = press(port, session, form, "Track Delivery", **{**values, "name": "Lamp", "trackingNumber": "95", "manualDeliveryDate": day(1), "notes": ""})
        assert sections(view)["In Transit"] == ["Lamp"] and "1 day until delivery" in says(item(view, "Lamp"))
        form = press(port, session, view, "Edit Delivery", "Lamp")
        assert field(form, "manualDeliveryDate")["defaultValue"] == day(1)
        view = press(port, session, form, "Save Delivery", name="Лампа", carrier="usps", trackingNumber="95", manualDeliveryDate="", notes="")
        assert "En route" in says(item(view, "Лампа"))
        page = press(port, session, view, "Show Details", "Книги 📚")
        assert "У двери" in page["root"]["props"]["markdown"] and "USPS" in says(page["root"]["metadata"])
        view = port.act(session, page["root"]["props"]["backActionId"])
        press(port, session, view, "Open in Browser", "Книги 📚")
        assert "tools.usps.com" in says(made(port, "shell.open")) and "94%2000" in says(made(port, "shell.open"))
        press(port, session, view, "Copy Tracking Number", "Лампа")
        assert made(port, "clipboard.write")[0]["text"] == "95"
        view = press(port, session, view, "Manually Mark as Delivered", "Лампа")
        assert sections(view)["Delivered"] == ["Лампа"] and action(view, "Manually Mark as Undelivered", item(view, "Лампа"))
        port.say["response"] = 0
        press(port, session, view, "Delete All Delivered Deliveries")
        press(port, session, view, "Delete Delivery", "Книги 📚")
        assert len(made(port, "dialog.confirm")) == 2 and len(deliveries(data)) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Delete All Delivered Deliveries")
        assert titles(view) == ["Книги 📚"]
        view = press(port, session, view, "Delete Delivery", "Книги 📚")
        assert "No Deliveries" in says(view) and deliveries(data) == [] and stored(data, "deliveries")["packages"] == {}
    assert not site.calls, "nobody is asked without keys"


def test_delivery_archive(data):
    seed(data, "deliveries", {"deliveries": [delivery("A", "1", "usps"), delivery("B", "2", "usps")]})
    with drive(data, "delivery-tracker") as port:
        session, view = port.open("track-deliveries")
        view = press(port, session, view, "Archive Delivery", "A")
        assert titles(view) == ["B"]
        session, view = port.open("view-archived")
        assert titles(view) == ["A"] and "Archived " + datetime.now().strftime("%b") in says(view)
        press(port, session, press(port, session, view, "Show Details"), "Copy Tracking Number")
        session, view = port.open("view-archived")
        view = press(port, session, view, "Unarchive Delivery")
        assert "No Archived Deliveries" in says(view)
        assert deliveries(data) == [delivery("A", "1", "usps"), delivery("B", "2", "usps")]


def seeded(data):
    seed(data, "deliveries", {"deliveries": [
        delivery("Книги", "1Z1", "ups"), delivery("Lamp", "1Z2", "ups"), delivery("Cup", "77 1", "fedex"), delivery("Letter", "94", "usps", manualDeliveryDate=day(1)),
        delivery("Gone", "1Z9", "ups", archived=True, archivedAt=ago(days=3))]})


def test_delivery_carriers(data):
    seeded(data)
    site = carriers()
    with drive(data, "delivery-tracker", site, HIDDEN) as port:
        session, view = port.open("track-deliveries", preferences=KEYS)
        assert sections(view) == {"Arriving Today": ["Книги"], "In Transit": ["Letter", "Cup"], "Delivered": ["Lamp"]}, sections(view)
        assert "3 days until delivery" in says(item(view, "Cup")) or "4 days until delivery" in says(item(view, "Cup"))
        assert "Refresh All (Just Checked!)" in says(view["actions"])
        assert all(a["title"] != "Manually Mark as Delivered" for a in view["actions"] if a["id"] in item(view, "Cup")["actionIds"])
        assert (site.count("oauth"), len(site.calls)) == (2, 5), "one sign-in for each carrier"
        for key, query, headers, body in site.calls:
            numbers = ["1Z1", "1Z2"] if FEDEX in key else ["77 1"]
            assert not any(number in key + query + body for number in [*numbers, "94", "1Z9"]), key
            assert not any(secret in key + query for secret in HIDDEN), key
            if "oauth" not in key:
                assert headers["authorization"] == ("Bearer fedex-token-test" if FEDEX in key else "Bearer ups-token-test")
        assert "client_id=fedex-id-test" in next(call[3] for call in site.calls if call[0] == FEDEX_LOGIN)
        chosen = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        assert titles(port.act(session, chosen, value="fedex")) == ["Cup"]
        # Answers are kept as long as the setting says; "Refresh All" asks at once.
        session, view = port.open("track-deliveries", preferences=KEYS)
        assert len(site.calls) == 5
        site.table[ups("1Z1")] = ups_package("011", "DEL", day())
        view = press(port, session, view, "Refresh All (Just Checked!)")
        assert (site.count("oauth"), len(site.calls)) == (2, 8) and "Книги" in sections(view)["Delivered"]
        # With keys the form asks for no date.
        form = press(port, session, view, "Edit Delivery", "Cup")
        assert "Manual Delivery Date" not in says(form)
        form = quiet(port.act, session, "carrier", value="usps")
        assert "Manual Delivery Date" in says(form)


def test_delivery_token_is_renewed_once(data):
    seed(data, "deliveries", {"deliveries": [delivery("A", "1Z1", "ups")]})
    site = carriers()
    answer = site.table[ups("1Z1")]
    with drive(data, "delivery-tracker", site, HIDDEN) as port:
        session, view = port.open("track-deliveries", preferences=KEYS)
        site.table[UPS_LOGIN] = {"access_token": "ups-token-new", "expires_in": "14399"}
        site.table[ups("1Z1")] = lambda _q, _b, headers: answer if headers["authorization"].endswith("new") else (401, {})
        view = press(port, session, view, "Refresh All (Just Checked!)")
        assert site.count("oauth") == 2 and "Not Up to Date" not in sections(view)
        site.table[ups("1Z1")] = 401, {}
        view = press(port, session, view, "Refresh All (Just Checked!)")
        assert site.count("oauth") == 3 and "did not accept your keys" in says(view) and "A" in titles(view)


def test_delivery_problems_and_recovery(data):
    seed(data, "deliveries", {"deliveries": [delivery("A", "1Z1", "ups")]})
    site = carriers()
    with drive(data, "delivery-tracker", site, HIDDEN) as port:
        for down, words in [((401, {}), "did not accept your keys"), ((503, "x"), "has problems"), ((429, "x"), "limits how often"), ((200, "{"), "has problems")]:
            site.down = down
            session, view = port.open("track-deliveries", preferences=KEYS)
            assert words in sections(view)["Not Up to Date"][0] and sections(view)["Unknown Status"] == ["A"], (down, sections(view))
        site.down, site.table[ups("1Z1")] = None, (404, {})
        view = press(port, session, view, "Refresh All (Just Checked!)")
        assert "does not know the tracking number" in says(view)
        assert action(view, "Open Settings")
        site.table[ups("1Z1")] = ups_package("005", "RDD", day())
        view = press(port, session, view, "Refresh All (Just Checked!)")
        assert sections(view) == {"Arriving Today": ["A"]}
        # What was known stays when the next try fails.
        site.down = 500, "x"
        view = press(port, session, view, "Refresh All (Just Checked!)")
        assert sections(view)["Arriving Today"] == ["A"] and "Not Up to Date" in sections(view)


def test_delivery_damaged_file_is_kept(data):
    path = seed(data, "deliveries", '{"deliveries": "x"}')
    with drive(data, "delivery-tracker") as port:
        session, view = port.open("track-deliveries")
        assert "Saved Data Cannot Be Read" in says(view) and path.read_text() == '{"deliveries": "x"}'
        seed(data, "deliveries", {"deliveries": [delivery("A", "1", "usps")]})
        assert titles(press(port, session, view, "Refresh")) == ["A"]


def test_delivery_menu_bar(data):
    seeded(data)
    site = carriers()
    with drive(data, "delivery-tracker", site, HIDDEN) as port:
        port.open("menu-bar", preferences=KEYS)
        title, entries = menu(port)
        assert title == "3" and entries[:2] == ["Arriving Today", "Книги — UPS"], entries
        assert "Letter — 1 day until delivery" in entries and entries[entries.index("Recently Delivered") + 1] == "Lamp — UPS"
        assert {e.get("commandName") for e in made(port, "tray.set")[-1]["items"]} == {None, "track-deliveries", "track-new-delivery"}
        asked = len(site.calls)
        site.table[ups("1Z1")] = 503, "x"
        click(port, "menu-bar", "Refresh Now")
        assert len(site.calls) > asked and "Arriving Today" in menu(port)[1]
    with drive(data, "delivery-tracker", site, HIDDEN) as port:
        asked = len(site.calls)
        site.table[ups("1Z1")] = ups_package("011", "DEL", day())
        port.request("background.activate", key="menu-bar", data={})
        until(port, "menu-bar", lambda: made(port, "tray.set"))
        click(port, "menu-bar", "Refresh Now")
        assert menu(port)[0] == "2" and len(site.calls) > asked, "the keys are still there after a restart"
        click(port, "menu-bar", "Remove This Item")
    assert not list((data / "ext").glob("*.protected"))


if __name__ == "__main__":
    run(globals())
