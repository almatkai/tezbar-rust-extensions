"""Protocol tests for the applications-06 lane. Run through tools/remote.py."""
import base64
import itertools
import json
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qs, parse_qsl

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OPEN, COPY, PASTE = "host.shell.open", "host.clipboard.write", "host.clipboard.pasteText"
ASK, SETTINGS, SELECTED, CLIPBOARD = "host.dialog.confirm", "host.settings.open", "host.selection.read", "host.clipboard.read"
HIDE, LAUNCH, LEAVE, AI = "host.window.visibility", "host.window.launchCommand", "host.navigation.popToRoot", "host.ai.ask"
FINE = {name: {"ok": True} for name in (OPEN, COPY, PASTE, SETTINGS, HIDE, LAUNCH, LEAVE)}
YES, NO = {"response": 1}, {"response": 0}


def port(slug, folder, origin=None, answer=YES, env=None, selected="", clipboard="", **more):
    effects = {**FINE, ASK: answer, SELECTED: {"text": selected}, CLIPBOARD: {"text": clipboard}, **more}
    return Port(BINS, LANE, slug, folder / "data", effects, origin=origin, env=env)


def called(it, method):
    return [params for name, params in it.calls if name == method]


def copied(it):
    return called(it, COPY)[-1]["text"]


def pasted(it):
    return called(it, PASTE)[-1]["text"]


def opened(it):
    return called(it, OPEN)[-1]["target"]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def words(view):
    """The Markdown of a page."""
    return view["root"]["props"]["markdown"]


def sections(view):
    return titles(view, "List.Section")


def names(view):
    return [entry["title"] for entry in view["actions"]]


def accessories(props):
    return [a.get("text") or a["tag"]["value"] for a in props.get("accessories", [])]


def facts(view):
    """The side panel of a page or of all rows, as pairs."""
    return [(n["props"].get("title"), n["props"].get("text")) for n in nodes(view["root"]) if n["type"].endswith((".Label", ".Link"))]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")}


def filled(view, **more):
    """What the app sends for a form in which only `more` was changed."""
    return {**{name: props.get("defaultValue") for name, props in fields(view).items()}, **more}


def pick(it, session, view, value, **more):
    """Chooses an entry of the dropdown beside the search field."""
    return it.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value, **more)


def back(it, session, view):
    return it.act(session, view["root"]["props"]["backActionId"])


def more(it, session):
    return it.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def until(it, session, view, good, seconds=20):
    """Asks for updates, as the app does when the extension reports one, until the page is right."""
    end = time.monotonic() + seconds
    while not good(view):
        assert time.monotonic() < end, f"It never became right: {json.dumps(view['root'], ensure_ascii=True)[:1500]}"
        time.sleep(0.05)
        newer = it.refresh(session)
        view = newer if isinstance(newer, dict) and "root" in newer else view
    return view


def kept(folder):
    """Everything the extension wrote for itself."""
    files = [path for path in (folder / "data").rglob("*") if path.is_file()]
    return "\n".join(path.read_bytes().decode("utf-8", "replace") for path in files)


def header(call, name):
    return next((value for key, value in call[4].items() if key.lower() == name), None)


def places(seen):
    """The addresses that were asked, without headers and bodies."""
    return json.dumps([call[1:4] for call in seen])


# Bark

BARK = {"deviceToken": "https://api.day.app/dEvIcE123/"}


class Phone:
    def __init__(self):
        self.answer = 200, {"code": 200, "message": "success"}

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host, path, query) == ("POST", "api.day.app", "/push", ""), (method, host, path, query)
        return self.answer


def test_bark_sends_the_form(folder):
    phone = Phone()
    with web(phone) as (origin, seen), port("bark", folder, origin, selected=" Привет\nмир ") as it:
        session, view = it.open("send-message-to-bark", preferences=BARK)
        assert fields(view)["message"]["defaultValue"] == "Привет мир" and "dEvIcE123" not in json.dumps(view)
        form = filled(view, title="T", icon="https://a.example/i.png", sound="bell.caf", badge="x")
        view = it.act(session, action(view, "Send Message"), error="Check the Form", **form)
        assert "error" in fields(view)["badge"] and fields(view)["title"]["defaultValue"] == "T" and not seen
        form["badge"] = "3"
        phone.answer = 500, "<html>dEvIcE123</html>"
        view = it.act(session, action(view, "Send Message"), error="Service Trouble", **form)
        # Whether it arrived is not known, so it is not sent again by itself.
        assert len(seen) == 1 and fields(view)["message"]["defaultValue"] == "Привет мир" and "dEvIcE123" not in json.dumps(view)
        phone.answer = 400, {"code": 400, "message": "failed to get device token: dEvIcE123"}
        view = it.act(session, action(view, "Send Message"), error="Device Not Known", **form)
        phone.answer = 200, {"code": 200}
        assert not called(it, HIDE)
        view = it.act(session, action(view, "Send Message"), **form)
        assert json.loads(seen[-1][5]) == {"device_key": "dEvIcE123", "body": "Привет мир", "title": "T", "icon": "https://a.example/i.png", "sound": "bell.caf", "badge": 3}
        assert called(it, HIDE) == [{"visible": False}] and fields(view)["message"]["defaultValue"] in ("", None)
        it.dispose(session)
        _, view = it.open("send-message-to-bark", preferences={**BARK, "autoGetMessage": False})
        assert (fields(view)["sound"]["defaultValue"], fields(view)["icon"]["defaultValue"]) == ("bell.caf", "https://a.example/i.png")
    assert "dEvIcE123" not in kept(folder) and "Привет" not in kept(folder)


def test_bark_quick_message(folder):
    phone = Phone()
    with web(phone) as (origin, seen), port("bark", folder, origin, NO, clipboard="secret note") as it:
        it.open("quick-send-message-to-bark", preferences=BARK)
        assert "secret note" in called(it, ASK)[0]["message"] and not seen, "found text is sent only after a yes"
        it.effects[ASK] = YES
        it.open("quick-send-message-to-bark", preferences=BARK)
        assert json.loads(seen[0][5])["body"] == "secret note" and len(seen) == 1
        it.open("quick-send-message-to-bark", preferences={**BARK, "autoCloseWindow": False}, arguments={"message": "typed", "title": "T", "subTitle": "S"})
        assert json.loads(seen[1][5]) == {"device_key": "dEvIcE123", "body": "typed", "title": "T", "subtitle": "S", "badge": 0, "sound": "silence.caf"}
        assert len(called(it, ASK)) == 2 and len(called(it, HIDE)) == 1
        it.open("quick-send-message-to-bark", preferences={**BARK, "autoGetMessage": False}, error="no message to send")
        phone.answer = 429, ""
        it.open("quick-send-message-to-bark", preferences=BARK, arguments={"message": "x"}, error="Too Many Requests")
        session, view = it.open("send-message-to-bark", preferences={"deviceToken": "ab" * 32})
        assert words(view).startswith("# Device Key Needed") and len(seen) == 3
        it.act(session, action(view, "Open Settings"))
        assert called(it, SETTINGS)


# UptimeRobot

ROBOT = {"main_api_key": "u123-robotkey"}


class Robot:
    def __init__(self, count=2):
        self.monitors = [{"id": n, "friendly_name": f"Seite {n}", "url": "https://a.example/?token=geheim", "type": 1, "status": 9 if n == 1 else 2,
                          "interval": 300, "create_datetime": 1_700_000_000, "http_password": "hunter2"} for n in range(1, count + 1)]
        self.broken, self.made = None, []

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host, query) == ("POST", "api.uptimerobot.com", ""), (method, host, query)
        if self.broken:
            return self.broken
        form = dict(parse_qsl(body.decode()))
        if form.pop("api_key") != ROBOT["main_api_key"]:
            return 200, {"stat": "fail", "error": {"type": "invalid_parameter", "parameter_name": "api_key", "message": "api_key is wrong"}}
        name = path.rsplit("/", 1)[1]
        if name == "getAccountDetails":
            return 200, {"stat": "ok", "account": {"email": "me@a.example", "up_monitors": 1, "down_monitors": 1, "monitor_limit": 50, "registered_at": "2020-01-02T12:00:00Z"}}
        if name == "getMonitors":
            start = int(form["offset"])
            return 200, {"stat": "ok", "pagination": {"total": len(self.monitors)}, "monitors": self.monitors[start:start + int(form["limit"])]}
        self.made.append((name, form))
        if name == "deleteMonitor":
            self.monitors = [m for m in self.monitors if str(m["id"]) != form["id"]]
        else:
            self.monitors.append({"id": 900 + len(self.made), "friendly_name": form["friendly_name"], "type": int(form["type"]), "status": 1, "interval": 300})
        return 200, {"stat": "ok"}


def test_uptime_robot_account(folder):
    robot = Robot()
    robot.broken = 503, "down"
    with web(robot) as (origin, seen), port("uptime-robot", folder, origin) as it:
        session, view = it.open("account-details", preferences=ROBOT)
        assert words(view).startswith("# Service Trouble") and len(seen) == 3
        robot.broken = None
        view = it.act(session, action(view, "Refresh"))
        assert ("Email", "me@a.example") in facts(view) and ("Registered", "2020-01-02") in facts(view) and "| Limit | 50 |" in words(view)
        count = len(seen)
        session, view = it.open("account-details", preferences=ROBOT)
        assert ("Email", "me@a.example") in facts(view) and len(seen) == count, "kept for a day"
        it.act(session, action(view, "Refresh Account Details"))
        assert len(seen) == count + 1
        session, view = it.open("account-details", preferences={"main_api_key": "wrong"})
        assert words(view).startswith("# Key Refused") and "Open Settings" in names(view), "another key gets no old data"
        _, view = it.open("account-details", preferences={"main_api_key": ""})
        assert words(view).startswith("# Key Missing")
    assert "robotkey" not in kept(folder)


def test_uptime_robot_monitors(folder):
    robot = Robot(60)
    with web(robot) as (origin, seen), port("uptime-robot", folder, origin, NO) as it:
        session, view = it.open("monitors", preferences=ROBOT)
        assert len(items(view)) == 50 and view["root"]["props"]["pagination"]["hasMore"]
        assert accessories(items(view)[0])[:2] == ["Down", "every 5 minutes"], accessories(items(view)[0])
        assert not re.search("hunter2|geheim|robotkey", json.dumps(view))
        view = more(it, session)
        assert len(items(view)) == 60 and "pagination" not in view["root"]["props"]
        first = items(view)[0]
        it.act(session, action(view, "Open in Dashboard", first))
        assert opened(it) == "https://dashboard.uptimerobot.com/monitors/1"
        it.act(session, action(view, "Delete Monitor", first))
        assert len(called(it, ASK)) == 1 and not robot.made
        it.effects[ASK] = YES
        view = it.act(session, action(view, "Delete Monitor", first))
        assert robot.made == [("deleteMonitor", {"format": "json", "id": "1"})] and len(items(view)) == 59
        view = it.act(session, action(view, "Add New Monitor"))
        view = it.act(session, action(view, "Create Monitor"), error="Check the Form", **filled(view, url="a.example"))
        assert set(name for name, props in fields(view).items() if "error" in props) == {"url", "friendly_name"}
        robot.broken = 200, {"stat": "fail", "error": {"type": "already_exists", "message": "monitor already exists"}}
        view = it.act(session, action(view, "Create Monitor"), error="UptimeRobot Refused", **filled(view, url="https://a.example", friendly_name="Блог"))
        robot.broken = None
        view = it.act(session, action(view, "Switch to Ping Monitoring"), **filled(view))
        assert "interval" not in fields(view) and fields(view)["friendly_name"]["defaultValue"] == "Блог"
        view = it.act(session, action(view, "Create Monitor"), **filled(view, url="10.0.0.1"))
        assert robot.made[-1] == ("newMonitor", {"format": "json", "type": "3", "url": "10.0.0.1", "friendly_name": "Блог", "timeout": "30"})
        assert view["title"] == "Monitors" and len(robot.made) == 2
    assert not re.search("hunter2|geheim|robotkey", kept(folder)) and "robotkey" not in places(seen)


# Synology Download Station

NAS = {"nasUrl": "https://nas.local:5001", "username": "Анна", "password": "pass & wort"}


class Station:
    def __init__(self):
        self.tasks = [
            {"id": "dbid_1", "title": "Linux.iso", "type": "bt", "status": "downloading", "size": "2048", "username": "Анна",
             "additional": {"detail": {"uri": "magnet:?xt=urn:btih:1", "destination": "video", "unzip_password": "hunter2"}, "transfer": {"size_downloaded": "512", "speed_download": 10}}},
            {"id": "dbid_2", "title": "Film", "type": "https", "status": "finished", "size": 5, "username": "Анна"},
        ]
        self.sessions, self.logins, self.calls, self.broken = set(), 0, [], None

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host, query) == ("POST", "nas.local", ""), (method, host, query)
        if self.broken:
            return self.broken
        form = dict(parse_qsl(body.decode()))
        no = lambda code: (200, {"success": False, "error": {"code": code}})
        if path == "/webapi/auth.cgi":
            if form["method"] == "logout":
                self.sessions.discard(form["_sid"])
                return 200, {"success": True}
            if form["passwd"] != NAS["password"]:
                return no(400)
            self.logins += 1
            self.sessions.add(f"sid-geheim-{self.logins}")
            return 200, {"success": True, "data": {"sid": f"sid-geheim-{self.logins}"}}
        assert path == "/webapi/DownloadStation/task.cgi"
        if form.pop("_sid") not in self.sessions:
            return no(106)
        if form["method"] == "list":
            return 200, {"success": True, "data": {"tasks": self.tasks}}
        self.calls.append((form["method"], form.get("id") or form.get("uri"), form.get("destination")))
        if form["method"] == "delete":
            self.tasks = [task for task in self.tasks if task["id"] != form["id"]]
        for task in self.tasks:
            if task["id"] == form.get("id"):
                task["status"] = {"pause": "paused", "resume": "downloading"}[form["method"]]
        return 200, {"success": True, "data": [{"id": form.get("id"), "error": 0}]}


def test_synology_tasks(folder):
    station = Station()
    with web(station) as (origin, seen), port("synology-download-station", folder, origin, NO) as it:
        session, view = it.open("list-tasks", preferences=NAS)
        assert sections(view) == ["Downloading", "Finished"] and accessories(item(view, "Linux.iso")) == ["25%", "↓ 10 B/s", "2m"]
        assert "hunter2" not in json.dumps(view)
        station.sessions.clear()  # The NAS was restarted.
        view = it.act(session, action(view, "Pause Task", item(view, "Linux.iso")))
        assert station.calls == [("pause", "dbid_1", None)] and station.logins == 2 and sections(view) == ["Paused", "Finished"]
        view = it.act(session, action(view, "Resume Task", item(view, "Linux.iso")))
        it.act(session, action(view, "Delete Task", item(view, "Film")))
        assert len(called(it, ASK)) == 1 and len(station.calls) == 2
        it.effects[ASK] = YES
        view = it.act(session, action(view, "Delete Task", item(view, "Film")))
        assert titles(view) == ["Linux.iso"] and station.calls[-1][:2] == ("delete", "dbid_2")
        it.act(session, action(view, "Copy Download URL", item(view, "Linux.iso")))
        assert copied(it) == "magnet:?xt=urn:btih:1"
        view = it.act(session, action(view, "Show Details", item(view, "Linux.iso")))
        assert ("Destination", "video") in facts(view) and ("Progress", "25% (512 B of 2 KB)") in facts(view)
        view = pick(it, session, view, "paused")
        assert not items(view) and titles(view, "List.EmptyView") == ["No Paused Tasks"]
        view = pick(it, session, view, "all")
        station.tasks[0]["additional"]["transfer"]["size_downloaded"] = 1024
        assert ("Progress", "50% (1 KB of 2 KB)") in facts(it.refresh(session)), "it follows a running download"
        station.broken = 502, ""
        it.request("session.call", sessionId=session, operation="extension:refresh-session", payload={}, error="Not a Synology NAS?")
        assert "root" not in it.refresh(session), "one notice is enough"
        station.broken = None
        assert titles(it.refresh(session)) == ["Linux.iso"]
        assert station.sessions
        it.dispose(session)
        assert not station.sessions, "signed out"
        _, view = it.open("list-tasks", preferences=NAS)
    assert not re.search("sid-geheim|pass|%D0%90", places(seen))
    assert not re.search("sid-geheim|wort|Анна|Linux", kept(folder))


def test_synology_sign_in(folder):
    station = Station()
    with web(station) as (origin, seen), port("synology-download-station", folder, origin) as it:
        session, view = it.open("list-tasks", preferences={**NAS, "password": "falsch"})
        assert words(view).startswith("# Sign\\-In Failed") and len(seen) == 1 and "falsch" not in json.dumps(view)
        it.refresh(session)
        assert len(seen) == 1, "a wrong password is not tried again by itself"
        for url, title in (("http://nas.example.com:5000", "Address Not Valid"), ("", "Address Not Valid"), ("https://u:p@nas.local", "Address Not Valid")):
            _, view = it.open("list-tasks", preferences={**NAS, "nasUrl": url})
            assert words(view).startswith(f"# {title}"), url
        assert len(seen) == 1
        station.broken = 302, "", {"Location": "https://other.example/"}
        session, view = it.open("list-tasks", preferences=NAS)
        assert words(view).startswith("# Another Address") and "other.example" not in places(seen)
        station.broken = None
        view = it.act(session, action(view, "Refresh"))
        assert len(items(view)) == 2


def test_synology_adds_a_task(folder):
    station = Station()
    with web(station) as (origin, _), port("synology-download-station", folder, origin) as it:
        session, view = it.open("add-task", preferences=NAS)
        view = it.act(session, action(view, "Add Task"), error="Check the Form", url="https://a.example/1\nnope", destination="video")
        assert "Line 2" in fields(view)["url"]["error"] and not station.calls
        station.broken = 503, ""
        view = it.act(session, action(view, "Add Task"), error="Not a Synology NAS?", url="https://a.example/1", destination="/video/")
        assert fields(view)["url"]["defaultValue"] == "https://a.example/1"
        station.broken = None
        view = it.act(session, action(view, "Add Task"), url="https://a.example/1?x=1,2\nmagnet:?xt=urn:btih:2", destination="/video/")
        assert station.calls == [("create", "https://a.example/1?x=1%2C2,magnet:?xt=urn:btih:2", "video")]
        assert view["title"] == "Download Tasks" and len(items(view)) == 2
        view = back(it, session, view)
        assert fields(view)["url"]["defaultValue"] in ("", None)


# Gradle Plugins

def gradle_row(name, about="Brews tea"):
    return f'''<tr><td><div class="plugin-header"><h3 class="plugin-id"><a href="/plugin/{name}">{name}</a></h3><span class="plugin-tag">#tea</span></div>
        <p>{about}</p></td><td><span class="latest-version">1.2</span><span class="date">(01 May 2026)</span></td></tr>'''


def gradle_plugin(version, latest=""):
    return f'''<html><h1 id="plugin-id">org.example.tea</h1><a id="plugin-owner-link">Tea House</a><a id="vcsUrl" href="https://git.example/tea">x</a>
        <div class="version-info"><h3>Version {version} {latest}</h3></div><p id="plugin-version-description">Brews чай</p>
        <pre><code class="language-gradle">plugins {{\n  id("org.example.tea") version "{version}"\n}}</code></pre>
        <details><summary>The legacy method</summary><pre><code>apply(plugin = "org.example.tea")</code></pre></details>
        <div class="other-versions"><ul class="dropdown-menu"><li><a href="/plugin/org.example.tea/1.2">1.2 (latest)</a></li><li><a href="/plugin/org.example.tea/1.1">1.1</a></li></ul></div></html>'''


def test_gradle_plugins(folder):
    broken = []

    def portal(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "plugins.gradle.org")
        if broken:
            return broken[0]
        if path.startswith("/plugin/"):
            return 200, gradle_plugin("1.1") if path.endswith("/1.1") else gradle_plugin("1.2", "(latest)")
        asked = {key: value[0] for key, value in parse_qs(query).items()}
        rows = [] if asked.get("term") == "nothing" else [gradle_row("org.example.more")] if asked.get("page") else [gradle_row("org.example.tea"), gradle_row("org.example.b")]
        return 200, f'<html><table id="search-results"><tbody>{"".join(rows)}</tbody></table>' + ('<a class="page-link" href="/search?term=tea&page=1">Next</a>' if len(rows) == 2 else "")

    with web(portal) as (origin, seen), port("gradle-plugins", folder, origin) as it:
        session, view = it.open("index")
        assert titles(view) == ["org.example.tea", "org.example.b"] and accessories(items(view)[0]) == ["#tea", "1.2", "01 May 2026"]
        view = it.search(session, "tea & co")
        assert parse_qs(seen[-1][3]) == {"term": ["tea & co"]} and view["root"]["props"]["__hasServerSearch"]
        view = more(it, session)
        assert titles(view)[-1] == "org.example.more" and "pagination" not in view["root"]["props"]
        assert titles(it.search(session, "nothing"), "List.EmptyView") == ["No Plugins Found"]
        broken.append((500, "<html>"))
        view = it.search(session, "tea")
        assert titles(view, "List.EmptyView") == ["Service Trouble"] and view["root"]["props"]["searchText"] == "tea"
        broken[0] = 200, "<html><h1>Welcome</h1></html>"
        view = it.act(session, action(view, "Refresh"))
        assert titles(view, "List.EmptyView") == ["The Page Has Changed"]
        broken.clear()
        view = it.act(session, action(view, "Refresh"))
        it.act(session, action(view, "Open in Browser", items(view)[0]))
        assert opened(it) == "https://plugins.gradle.org/plugin/org.example.tea"
        view = it.act(session, action(view, "Show Details", items(view)[0]))
        assert titles(view) == ["Using the plugins DSL", "The legacy method"] and ("Version", "1.2 (latest)") in facts(view) and ("Owner", "Tea House") in facts(view)
        it.act(session, action(view, "Copy Snippet", items(view)[0]))
        assert copied(it) == 'plugins {\n  id("org.example.tea") version "1.2"\n}'
        it.act(session, action(view, "Open Repository", items(view)[0]))
        assert opened(it) == "https://git.example/tea"
        view = pick(it, session, view, "/plugin/org.example.tea/1.1")
        assert ("Version", "1.1") in facts(view)
        broken.append((404, ""))
        view = pick(it, session, view, "/plugin/org.example.tea/1.2", error="Not Found")
        assert ("Version", "1.1") in facts(view), "the page stays"
        broken.clear()
        view = back(it, session, view)
        assert "org.example.tea" in titles(view)


# Update Clash Subscription

CLASH = "port: 7890\nproxies:\n  - {name: a, type: direct}\nrules:\n  - MATCH,DIRECT\n"


def test_update_clash_subscription(folder):
    home = folder / "home"
    clash = home / ".config" / "clash"
    rules = folder / "rules.json"
    rules.write_text('{"rules": ["- DOMAIN-SUFFIX,пример.рф,DIRECT", "- DOMAIN,b.example,REJECT"]}', encoding="utf-8")
    answers = {"sub.example": (302, "", {"Location": "https://cdn.example/file"}), "cdn.example": (200, CLASH)}
    use = {"subscriptionUrl": "work | https://sub.example/get?token=geheim", "rules": str(rules)}
    with web(lambda method, host, *_: answers[host]) as (origin, seen), port("update-clash-subscription", folder, origin, env={"TEZBAR_W17_HOME": str(home)}) as it:
        it.open("index", preferences=use, error="Start Clash once")
        assert not seen and not home.exists()
        clash.mkdir(parents=True)
        file = clash / "work.yaml"
        file.write_text("old", encoding="utf-8")
        for bad in [(200, "<html>Sign in</html>"), (200, "dm1lc3M6Ly9hYmM="), (200, "a: ["), (200, "proxies: []\nrules: 5\n"), (500, ""), (302, "", {"Location": "http://plain.example/"}), (302, "", {"Location": "/again"})]:
            answers["cdn.example"] = bad
            it.open("index", preferences=use, error="was not changed")
            assert file.read_text(encoding="utf-8") == "old" and [path.name for path in clash.iterdir()] == ["work.yaml"], bad
        assert "plain.example" not in places(seen)
        answers["cdn.example"] = 200, CLASH
        it.open("index", preferences=use)
        assert file.read_bytes().decode() == CLASH.replace("rules:\n", "rules:\n  - DOMAIN-SUFFIX,пример.рф,DIRECT\n  - DOMAIN,b.example,REJECT\n")
        assert all("geheim" not in json.dumps(call[2:5]) for call in seen if call[1] == "cdn.example"), "the next server learns nothing"
        rules.write_text("[]", encoding="utf-8")
        it.open("index", preferences=use, error="has to look like this")
        assert "b.example" in file.read_text(encoding="utf-8")
        it.open("index", preferences={"subscriptionUrl": use["subscriptionUrl"]})
        assert file.read_bytes().decode() == CLASH
        count = len(seen)
        for bad in ("https://sub.example/geheim", "../x | https://sub.example/geheim", "a | http://sub.example/geheim"):
            reply = it.open("index", preferences={"subscriptionUrl": bad}, error="Subscription Not Valid")
            assert "geheim" not in json.dumps(reply)
        assert len(seen) == count
    assert "geheim" not in kept(folder)


# Twingate

GATE = {"apiKey": "gate-geheim", "networkUrl": "https://firma.twingate.com/"}


class Gate:
    def __init__(self):
        self.broken = None

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host, path, query) == ("POST", "firma.twingate.com", "/api/graphql/", ""), (method, host, path, query)
        if self.broken:
            return self.broken
        if next(value for name, value in headers.items() if name.lower() == "x-api-key") != GATE["apiKey"]:
            return 401, {"errors": [{"message": "no"}]}
        node = lambda number, name, address, alias=None: {"node": {"id": f"id{number}", "name": name, "alias": alias, "address": {"value": address}, "remoteNetwork": {"name": "Büro"}}}
        if json.loads(body)["variables"]["after"]:
            return 200, {"data": {"resources": {"edges": [node(3, "Архив", "10.0.0.3")], "pageInfo": {"hasNextPage": False, "endCursor": "c2"}}}}
        return 200, {"data": {"resources": {"edges": [node(1, "Wiki", "10.0.0.1", "wiki.int"), node(2, "Git", "https://git.int")], "pageInfo": {"hasNextPage": True, "endCursor": "c1"}}}}


def test_twingate_search(folder):
    gate = Gate()
    gate.broken = 200, {"errors": [{"message": "broken gate-geheim"}]}
    with web(gate) as (origin, seen), port("twingate", folder, origin, NO) as it:
        session, view = it.open("search-resources", preferences=GATE)
        assert titles(view, "List.EmptyView") == ["Twingate Refused"] and "geheim" not in json.dumps(view)
        gate.broken = None
        view = it.act(session, action(view, "Refresh"))
        assert titles(view) == ["Git", "Wiki", "Архив"] and item(view, "Wiki")["subtitle"] == "10.0.0.1 → wiki.int"
        count = len(seen)
        assert titles(it.search(session, "büro WIKI")) == ["Wiki"]
        assert titles(it.search(session, "zzz"), "List.EmptyView") == ["No Resources Found"] and len(seen) == count, "searched on this computer"
        view = it.search(session, "")
        view = it.act(session, action(view, "Add to Favorites", item(view, "Wiki")))
        assert titles(view)[0] == "Wiki"
        view = it.act(session, action(view, "Open in Browser", item(view, "Wiki")))
        assert opened(it).rstrip("/") == "http://wiki.int"
        it.act(session, action(view, "Copy Address", item(view, "Wiki")))
        assert copied(it) == "10.0.0.1"
        view = it.act(session, action(view, "Debug Mode: Off", item(view, "Wiki")))
        view = it.act(session, action(view, "Export Debug Logs", item(view, "Wiki")))
        assert "Debug Mode: On" in names(view) and "Resources fetched" in copied(it) and "geheim" not in copied(it)
        it.act(session, action(view, "Clear All Data", item(view, "Wiki")))
        assert len(called(it, ASK)) == 1 and "Wiki" in kept(folder)
        _, view = it.open("search-resources", preferences={**GATE, "apiKey": "wrong"})
        assert titles(view, "List.EmptyView") == ["Not Signed In"] and "Open Settings" in names(view)
        _, view = it.open("search-resources", preferences={**GATE, "networkUrl": "http://firma.twingate.com"})
        assert titles(view, "List.EmptyView") == ["Address Not Valid"]
    assert "geheim" not in kept(folder) and "geheim" not in places(seen)


def test_twingate_recent(folder):
    with web(Gate()) as (origin, seen), port("twingate", folder, origin, NO) as it:
        _, view = it.open("recent-resources", preferences=GATE)
        assert titles(view, "List.EmptyView") == ["No Recent Resources"] and not seen
        session, view = it.open("search-resources", preferences={**GATE, "shortcutCopyUrl": "ctrl+u"})
        assert next(a for a in view["actions"] if a["title"] == "Copy URL")["shortcut"] == {"modifiers": ["ctrl"], "key": "u"}
        for name in ("Wiki", "Git"):
            view = it.act(session, action(view, "Open in Browser", item(view, name)))
        session, view = it.open("recent-resources", preferences=GATE)
        assert titles(view) == ["Git", "Wiki"] and accessories(items(view)[0]) == ["Büro", "Just now"]
        it.act(session, action(view, "Open Main Search", item(view, "Wiki")))
        sent = called(it, LAUNCH)[0]
        assert sent == {"commandName": "search-resources", "launchContext": {"searchText": "Wiki"}}
        found = it.request("session.open", sessionId="from-recent", commandName="search-resources", argumentValues={}, preferences=GATE, launchContext=sent["launchContext"])
        assert titles(found) == ["Wiki"] and found["root"]["props"]["searchText"] == "Wiki"
        it.act(session, action(view, "Clear Recent Resources"))
        view = it.act(session, action(view, "Add to Favorites", item(view, "Wiki")))
        assert titles(view) == ["Git", "Wiki"]
        it.effects[ASK] = YES
        view = it.act(session, action(view, "Clear Recent Resources"))
        assert titles(view, "List.EmptyView") == ["No Recent Resources"]
    assert "Wiki" not in kept(folder)


# GROQ Tools

def test_groq_form(folder):
    with port("groq-tools", folder) as it:
        session, view = it.open("format-groq")
        view = it.act(session, action(view, "Format"), error="Check the Form", input=" ")
        assert "error" in fields(view)["input"]
        view = it.act(session, action(view, "Format"), error="cannot be formatted", input="*[_type == ")
        assert view["title"] == "Not a GROQ Query" and ("Begin", "11") in facts(view)
        view = it.act(session, action(view, "Edit Input"))
        assert fields(view)["input"]["defaultValue"] == "*[_type == "
        view = it.act(session, action(view, "Clear Input"))
        assert fields(view)["input"]["defaultValue"] == ""
        view = it.act(session, action(view, "Format"), input="*[_type=='чай']{title}")
        it.act(session, action(view, "Copy GROQ to Clipboard"))
        assert copied(it) == '*[_type == "чай"] {\n  title\n}\n' and copied(it).strip() in words(view)
        assert "Copy Details to Clipboard" not in names(view)
        address = "https://abc.apicdn.sanity.io/v1/data/query/production?query=*%5B_type%3D%3D%24t%5D&%24t=%22post%22"
        session, view = it.open("format-groq", arguments={"input": address})
        assert ("Dataset", "production") in facts(view) and ("$t", "post") in facts(view)
        it.act(session, action(view, "Copy Details to Clipboard"))
        assert json.loads(copied(it)) == {"projectId": "abc", "cdn": True, "apiVersion": "v1", "dataset": "production"}
        it.act(session, action(view, "Copy Parameters to Clipboard"))
        assert json.loads(copied(it)) == {"t": "post"}


def test_groq_clipboard_and_selection(folder):
    with port("groq-tools", folder, clipboard="count(*)") as it:
        _, view = it.open("format-groq-from-clipboard")
        assert "count(*)" in words(view)
        it.effects[CLIPBOARD] = {"text": ""}
        _, view = it.open("format-groq-from-clipboard")
        assert "input" in fields(view)
        it.open("format-groq-in-place", error="Select a GROQ query first")
        it.effects[SELECTED] = {"text": "a b"}
        it.open("format-groq-in-place", error="character 2")
        it.effects[SELECTED] = RuntimeError("no selection")
        it.open("format-groq-in-place", error="Select a GROQ query first")
        assert not called(it, PASTE)
        it.effects[SELECTED] = {"text": "*[a==1]"}
        it.open("format-groq-in-place")
        assert [call["text"] for call in called(it, PASTE)] == ["*[a == 1]\n"]


# Safe Secret

class Vault:
    def __init__(self):
        self.broken, self.taken = None, []

    def __call__(self, method, host, path, query, headers, body):
        assert (host, query) == ("safesecret.info", "")
        if self.broken:
            return self.broken
        if (method, path) == ("GET", "/api/v1/params"):
            return 200, {"pin_size": 5, "max_exp_sec": 86400, "allow_no_pin": False}
        assert (method, path) == ("POST", "/api/v1/message")
        self.taken.append(json.loads(body))
        return 201, {"key": "k-1_x", "exp": "2030-01-01T00:00:00Z"}


def test_safe_secret(folder):
    vault = Vault()
    vault.broken = 503, ""
    with web(vault) as (origin, seen), port("safe-secret", folder, origin, NO, clipboard="тайна") as it:
        session, view = it.open("share-a-secret")
        assert words(view).startswith("# Service Trouble")
        vault.broken = None
        view = it.act(session, action(view, "Refresh"))
        form = filled(view)
        assert (form["message"], form["expiration"]) == ("тайна", "3600") and re.fullmatch(r"\d{5}", form["pin"])
        view = it.act(session, action(view, "Share Secret"), error="Check the Form", **{**form, "expiration": "90000", "pin": "1"})
        assert "86400" in fields(view)["expiration"]["error"] and "error" in fields(view)["pin"] and not called(it, ASK)
        it.act(session, action(view, "Share Secret"), **form)
        assert len(called(it, ASK)) == 1 and "тайна" not in json.dumps(called(it, ASK), ensure_ascii=False) and "safesecret.info" in called(it, ASK)[0]["message"]
        assert not vault.taken and not called(it, COPY)
        it.effects[ASK] = YES
        vault.broken = 500, ""
        view = it.act(session, action(view, "Share Secret"), error="Service Trouble", **form)
        assert fields(view)["message"]["defaultValue"] == "тайна" and not called(it, COPY)
        vault.broken = None
        reply = it.act(session, action(view, "Share Secret"), **form)
        assert vault.taken == [{"message": "тайна", "exp": 3600, "pin": form["pin"]}] and reply["mode"] == "no-view"
        assert copied(it) == f"https://safesecret.info/message/k-1_x\nPIN: {form['pin']}" and called(it, LEAVE)
        _, view = it.open("share-a-secret", preferences={"serverUrl": "http://safesecret.info"})
        assert words(view).startswith("# Address Not Valid")
    assert "тайна" not in kept(folder)


def test_safe_secret_keeps_the_link_when_copying_fails(folder):
    with web(Vault()) as (origin, _), port("safe-secret", folder, origin, clipboard="x", **{COPY: RuntimeError("busy")}) as it:
        session, view = it.open("share-a-secret")
        form = filled(view)
        view = it.act(session, action(view, "Share Secret"), error="could not be copied", **form)
        assert "message/k" in words(view) and ("PIN", form["pin"]) in facts(view)
        it.effects[COPY] = {"ok": True}
        it.act(session, action(view, "Copy Link and PIN"))
        assert copied(it).endswith(form["pin"])


# Shakespearify

BARD = {"apiKey": "bard-geheim", "copyConvertedText": "yes", "pasteConvertedText": "no"}


class Gemini:
    def __init__(self):
        self.answer = 200, {"candidates": [{"content": {"parts": [{"text": "Good morrow, *friend*"}]}, "finishReason": "STOP"}]}

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host, query) == ("POST", "generativelanguage.googleapis.com", "") and path.endswith("/models/gemini-3.8-flash:generateContent"), (host, path, query)
        assert next(value for name, value in headers.items() if name.lower() == "x-goog-api-key") == BARD["apiKey"]
        return self.answer


def test_shakespearify(folder):
    gemini = Gemini()
    good, gemini.answer = gemini.answer, (400, {"error": {"code": 400, "message": "API key not valid: bard-geheim"}})
    with web(gemini) as (origin, seen), port("shakespearify", folder, origin) as it:
        _, view = it.open("index", preferences={**BARD, "apiKey": ""})
        assert words(view).startswith("# Key Missing") and "Open Settings" in names(view)
        session, view = it.open("index", preferences=BARD)
        view = it.act(session, action(view, "Shakespearify"), error="Check the Form", text=" ")
        view = it.act(session, action(view, "Shakespearify"), error="Key Refused", text="Hello, друг")
        assert "geheim" not in json.dumps(view) and fields(view)["text"]["defaultValue"] == "Hello, друг"
        gemini.answer = 404, {"error": {"code": 404, "message": "model is not found"}}
        view = it.act(session, action(view, "Shakespearify"), error="Model Not Available", text="Hello, друг")
        gemini.answer = 200, {"candidates": [{"content": {"parts": [{"text": "Good"}]}, "finishReason": "MAX_TOKENS"}]}
        view = it.act(session, action(view, "Shakespearify"), error="neither copied nor pasted", text="Hello, друг")
        assert not called(it, COPY) and "Copy to Clipboard" in names(view)
        gemini.answer = good
        view = it.act(session, action(view, "Shakespearify"), text="Hello, друг")
        assert copied(it) == "Good morrow, *friend*" and not called(it, PASTE)
        assert "Good morrow, *friend*" in [n["props"].get("text") for n in nodes(view["root"])]
        assert "Hello, друг" in json.loads(seen[-1][5])["contents"][0]["parts"][0]["text"]
        session, view = it.open("index", preferences={**BARD, "copyConvertedText": "no", "pasteConvertedText": "yes"})
        reply = it.act(session, action(view, "Shakespearify"), text="Second")
        assert pasted(it) == "Good morrow, *friend*" and len(called(it, COPY)) == 1 and reply["mode"] == "no-view"

        it.effects[ASK] = NO
        session, view = it.open("history")
        assert titles(view) == ["Second", "Hello, друг"]
        it.act(session, action(view, "Copy Original", items(view)[1]))
        assert copied(it) == "Hello, друг"
        it.act(session, action(view, "Delete Entry", items(view)[0]))
        view = it.act(session, action(view, "View Details", items(view)[1]))
        assert "Good morrow, \\*friend\\*" in words(view)
        it.effects[ASK] = YES
        view = it.act(session, action(view, "Delete Entry"))
        assert titles(view) == ["Second"]
        view = it.act(session, action(view, "Delete Entry", items(view)[0]))
        assert titles(view, "List.EmptyView") == ["No History Yet"]
    assert "geheim" not in kept(folder) and "geheim" not in places(seen)


# Universities

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==")


def test_universities(folder):
    broken = {}

    def world(method, host, path, query, headers, body):
        if host in broken:
            return broken[host]
        asked = {key: value[0] for key, value in parse_qs(query).items()}
        if host == "universities.hipolabs.com":
            uni = lambda name, country, *pages: {"name": name, "country": country, "web_pages": list(pages)}
            return 200, [] if asked["name"] == "zzz" else [uni("Tartu", "Estonia", "www.ut.example"), uni("Wien", "Austria", "https://wien.example/", "https://w2.example/"), uni("Tartu", "Estonia")]
        assert asked["apiKey"] == "geo-geheim"
        if host == "api.geoapify.com":
            assert asked["text"] == "Wien, Austria"
            return 200, {"results": [{"lon": 16.36, "lat": 48.21}]}
        assert host == "maps.geoapify.com" and asked["marker"].startswith("lonlat:16.36,48.21;type:material;color:#ffbd03")
        return 200, PNG

    with web(world) as (origin, seen), port("universities", folder, origin) as it:
        session, view = it.open("index", preferences={"apiKey": "geo-geheim"})
        assert titles(view, "List.EmptyView") == ["Search for a University"] and not seen
        view = it.search(session, "ü&n")
        assert parse_qs(seen[-1][3]) == {"name": ["ü&n"]} and sections(view) == ["Austria", "Estonia"] and titles(view) == ["Wien", "Tartu"]
        it.act(session, action(view, "Open Website", item(view, "Tartu")))
        assert opened(it) == "http://www.ut.example/"
        broken["maps.geoapify.com"] = 401, {"message": "Invalid apiKey geo-geheim"}
        view = it.act(session, action(view, "Toggle Details", item(view, "Wien")), error="Not Signed In")
        assert ("Country", "Austria") in facts(view), "the details are there without a map"
        broken.clear()
        view = it.act(session, action(view, "Show on Map", item(view, "Wien")))
        assert "data:image/png;base64," in json.dumps(view) and "geheim" not in json.dumps(view) and "Show on Map" in names(view)
        view = it.act(session, action(view, "Toggle Details", item(view, "Wien")))
        assert not facts(view) and accessories(item(view, "Wien")) == ["https://wien.example/"]
        assert titles(it.search(session, "zzz"), "List.EmptyView") == ["No Results"]
        broken["universities.hipolabs.com"] = 502, ""
        view = it.search(session, "wien")
        assert titles(view, "List.EmptyView") == ["Service Trouble"]
        broken.clear()
        assert len(items(it.act(session, action(view, "Refresh")))) == 2


# Commit Message Formatter

COMMIT = {"openAiApiKey": "sk-geheim"}


class OpenAi:
    def __init__(self):
        self.broken, self.count = None, itertools.count(1)

    def __call__(self, method, host, path, query, headers, body):
        assert (method, query) == ("POST", "") and next(value for name, value in headers.items() if name.lower() == "authorization") == "Bearer sk-geheim"
        assert (host, path) in (("api.openai.com", "/v1/chat/completions"), ("127.0.0.1", "/llm/chat/completions")), (host, path)
        if self.broken:
            return self.broken
        arguments = json.dumps({"type": "fix", "message": f"repair чай {next(self.count)}"})
        return 200, {"choices": [{"message": {"tool_calls": [{"function": {"name": "generate_commit_message", "arguments": arguments}}]}}]}


def test_commit_message_search(folder):
    openai = OpenAi()
    messages = lambda view: [title for title in titles(view) if "repair" in title]
    with web(openai) as (origin, seen), port("commit-message-formatter", folder, origin) as it:
        session, view = it.open("search-commit-type", preferences=COMMIT)
        assert sections(view) == ["Gitmoji"] and len(items(view)) == 13 and accessories(items(view)[1]) == ["✨ feat: ..."]
        assert not called(it, COPY), "nothing is copied before it is chosen"
        it.act(session, items(view)[1]["actionIds"][0])
        assert copied(it) == pasted(it) == "✨ feat: " and not seen
        view = it.search(session, "docu")
        assert titles(view)[:2] == ["Writing a commit message…", "Change only the documentation"]
        view = it.search(session, "sort the list")
        view = until(it, session, view, messages)
        assert len(messages(view)) == 2 and len(seen) == 2, "the first text was replaced before it was sent"
        body = json.loads(seen[0][5])
        assert (body["model"], body["reasoning_effort"], body["messages"][1]["content"]) == ("gpt-6-luna", "none", "sort the list")
        assert ("Model", "gpt-6-luna") in facts(view)
        chosen = item(view, messages(view)[0])
        it.act(session, action(view, "Paste", chosen))
        assert pasted(it) == chosen["title"]
        view = it.act(session, action(view, "Regenerate Commit Message", chosen))
        assert view["root"]["props"]["searchText"] == chosen["title"]
        view = until(it, session, view, messages)
        openai.broken = 401, {"error": {"message": "Incorrect API key provided: sk-geheim"}}
        view = until(it, session, it.search(session, "x"), lambda view: "Key Refused" in titles(view))
        assert "geheim" not in json.dumps(view) and len(items(view)) == 14, "the types are still there"
        it.act(session, action(view, "Open Settings"))
        openai.broken = None
        view = until(it, session, it.act(session, action(view, "Try Again")), messages)
        it.dispose(session)
        session, view = it.open("search-commit-type", preferences={**COMMIT, "candidateCount": "1", "action": "copy", "emojiFormat": "code", "copyFormat": "emoji", "openAiBasePath": "http://127.0.0.1:1/llm", "model": "llama"}, arguments={"commitMessage": "tidy"})
        view = until(it, session, view, messages)
        assert messages(view)[0].startswith(":bug:: repair") and "reasoning_effort" not in json.loads(seen[-1][5]) and len(messages(view)) == 1
        session, view = it.open("search-commit-type", preferences={**COMMIT, "openAiBasePath": "http://llm.example"}, arguments={"commitMessage": "tidy"})
        until(it, session, view, lambda view: "Address Not Valid" in titles(view))
    assert "geheim" not in kept(folder) and "geheim" not in places(seen)


def test_commit_message_at_once(folder):
    openai = OpenAi()
    with web(openai) as (origin, seen), port("commit-message-formatter", folder, origin) as it:
        it.open("generate-commit-message", preferences=COMMIT, error="No text selected or copied")
        it.effects[SELECTED] = {"text": "diff --git"}
        openai.broken = 429, {"error": {"message": "slow down"}}
        it.open("generate-commit-message", preferences=COMMIT, error="Too Many Requests")
        openai.broken = 404, {"error": {"message": "The model `x` does not exist"}}
        it.open("generate-commit-message", preferences=COMMIT, error="extension settings")
        assert len(seen) == 2 and not called(it, COPY) and not called(it, PASTE)
        openai.broken = None
        it.open("generate-commit-message", preferences=COMMIT)
        assert copied(it) == pasted(it) == "🐛 fix: repair чай 1"
        it.effects[SELECTED], it.effects[CLIPBOARD] = {"text": ""}, {"text": "from the clipboard"}
        it.open("generate-commit-message", preferences={**COMMIT, "action": "copy", "language": "Simplified Chinese"})
        assert "from the clipboard" in str(seen[-1][5]) and b"Simplified Chinese" in seen[-1][5]
        assert len(called(it, PASTE)) == 1 and len(called(it, COPY)) == 2


# Text Enhance

ENHANCE = {"generationProvider": "openai", "openAIApiKey": "sk-geheim", "openRouterApiKey": "or-geheim"}


class Writer:
    def __init__(self):
        self.broken, self.pause, self.cut, self.count = None, 0, False, 0

    def __call__(self, method, host, path, query, headers, body):
        if host == "openrouter.ai" and path == "/api/v1/models":
            return 200, {"data": [{"id": "openai/gpt-6-luna", "name": "GPT-6 Luna"}, {"id": "a/b", "name": "B"}]}
        assert (method, host, path) == ("POST", "api.openai.com", "/v1/responses") and next(value for name, value in headers.items() if name.lower() == "authorization") == "Bearer sk-geheim"
        time.sleep(self.pause)
        if self.broken:
            return self.broken
        self.count += 1
        return 200, {"status": "incomplete" if self.cut else "completed", "output": [{"content": [{"type": "output_text", "text": f"Better ![чай](https://spy.example) {self.count}"}]}]}


def done(view):
    return view["title"] == "Enhanced Text"


def test_text_enhance_writes(folder):
    writer = Writer()
    with web(writer) as (origin, seen), port("text-enhance", folder, origin, selected="  Мой draft ") as it:
        session, view = it.open("index", preferences={**ENHANCE, "defaultPurpose": "email", "openAIApiKey": ""})
        form = filled(view)
        assert (form["draft"], form["purpose"], form["tone"], form["generationProvider"]) == ("Мой draft", "email", "natural", "openai")
        view = it.act(session, action(view, "Enhance and Copy"), error="Check the Form", **{**form, "draft": " "})
        view = it.act(session, action(view, "Enhance and Copy"), **form)
        view = until(it, session, view, lambda view: view["title"] == "Key Missing")
        it.act(session, action(view, "Open Settings"))
        assert not seen

        writer.broken = 500, ""
        session, view = it.open("index", preferences=ENHANCE)
        view = it.act(session, action(view, "Enhance and Copy"), **filled(view, tone="formal", customPrompt="No emojis"))
        assert view["title"] == "Enhancing…"
        view = until(it, session, view, lambda view: view["title"] == "Service Trouble")
        writer.broken = None
        view = until(it, session, it.act(session, action(view, "Try Again")), done)
        assert copied(it) == "Better ![чай](https://spy.example) 1" and "![" not in words(view), "the text brings no pictures"
        sent = json.loads(seen[-1][5])
        assert sent["model"] == "gpt-6.1-terra" and all(part in sent["input"] for part in ("Мой draft", "formal", "No emojis"))
        assert ("Tone", "Formal") in facts(view) and ("Model", "OpenAI · gpt-6.1-terra") in facts(view)
        it.act(session, action(view, "Paste Result"))
        assert pasted(it) == copied(it)

        view = until(it, session, it.act(session, action(view, "Regenerate")), done)
        assert "Better ![чай](https://spy.example) 1" in json.loads(seen[-1][5])["input"] and copied(it).endswith("2")
        view = it.act(session, action(view, "Regenerate with Correction"))
        view = it.act(session, action(view, "Regenerate"), error="Check the Form", correction="")
        view = until(it, session, it.act(session, action(view, "Regenerate"), correction="Shorter!"), done)
        assert "Shorter!" in json.loads(seen[-1][5])["input"] and copied(it).endswith("3")
        view = it.act(session, action(view, "Compare with Original"))
        assert "~~Мой draft~~" in words(view)
        view = back(it, session, view)
        view = it.act(session, action(view, "Edit Original Inputs"))
        assert filled(view)["draft"] == "Мой draft" and filled(view)["tone"] == "formal"

        writer.cut = True
        count = len(called(it, COPY))
        view = until(it, session, it.act(session, action(view, "Enhance and Copy"), **filled(view)), done)
        assert "not complete" in words(view) and len(called(it, COPY)) == count
        writer.cut, writer.pause = False, 3
        view = it.act(session, action(view, "Edit Original Inputs"))
        view = it.act(session, action(view, "Enhance and Copy"), **filled(view))
        began = time.monotonic()
        view = it.act(session, action(view, "Cancel Generation"))
        assert view["title"] == "Enhance Text" and time.monotonic() - began < 2
        writer.pause = 0
        view = until(it, session, it.act(session, action(view, "Enhance and Copy"), **filled(view, draft="Second")), done)
        assert "Second" in json.loads(seen[-1][5])["input"] and len(called(it, COPY)) == count + 1
        it.dispose(session)

        it.effects[ASK] = NO
        session, view = it.open("history", preferences=ENHANCE)
        assert len(items(view)) == 4, "the unfinished and the cancelled text are not kept"
        it.act(session, action(view, "Clear All History"))
        view = it.act(session, action(view, "Open Full Result", items(view)[0]))
        it.act(session, action(view, "Copy Original Draft"))
        assert copied(it) == "Second"
        it.effects[ASK] = YES
        view = it.act(session, action(view, "Delete History Item"))
        assert len(items(view)) == 3
        view = it.act(session, action(view, "Clear All History"))
        assert titles(view, "List.EmptyView") == ["No History Yet"]
    assert not re.search("geheim|draft\"?: ?\"Мой|Better", kept(folder)) and "geheim" not in places(seen)


def test_text_enhance_form(folder):
    writer = Writer()
    with web(writer) as (origin, _), port("text-enhance", folder, origin, NO, clipboard="Clip", **{AI: "From Tezbar"}) as it:
        use = {**ENHANCE, "autoCopyResult": False, "saveGenerationHistory": False}
        session, view = it.open("index", preferences=use)
        assert filled(view)["draft"] == "Clip" and "preset" not in fields(view) and "Enhance Text" in names(view)
        form = filled(view, purpose="slack", draft="Draft")
        view = it.act(session, action(view, "Save Current Settings as Preset"), **form)
        view = it.act(session, action(view, "Save Preset"), error="Check the Form", name=" ")
        view = it.act(session, action(view, "Save Preset"), name="Команда")
        assert filled(view)["draft"] == "Draft" and filled(view)["preset"] == "Команда"
        view = it.act(session, action(view, "Reset Settings to Defaults"), **filled(view))
        assert (filled(view)["purpose"], filled(view)["draft"], filled(view)["preset"]) == ("general", "Draft", "")
        view = it.act(session, action(view, "Apply Selected Preset"), error="No Preset Chosen", **filled(view))
        view = it.act(session, action(view, "Apply Selected Preset"), **filled(view, preset="Команда"))
        assert filled(view)["purpose"] == "slack"
        view = it.act(session, action(view, "Use Current Clipboard"), **filled(view))
        assert filled(view)["draft"] == "Clip"

        view = it.act(session, action(view, "Choose Model"), **filled(view))
        assert titles(view) == ["gpt-6.1-terra", "gpt-6-luna"]
        view = it.act(session, action(view, "Use This Model", items(view)[1]))
        assert filled(view)["model"] == "gpt-6-luna"
        view = it.act(session, action(view, "Choose Model"), **filled(view, generationProvider="openrouter"))
        assert titles(view) == ["GPT-6 Luna", "B"]
        view = back(it, session, view)
        assert filled(view)["model"] == "", "a model of another provider is not kept"

        view = it.act(session, action(view, "Enhance Text"), **filled(view, generationProvider="raycast"))
        view = until(it, session, view, done)
        assert words(view) == "From Tezbar" and not called(it, COPY) and "Clip" in called(it, AI)[0]["prompt"]
        it.dispose(session)
        session, view = it.open("index", preferences=use)
        assert (filled(view)["purpose"], filled(view)["generationProvider"]) == ("slack", "raycast"), "the last choices are remembered"
        it.act(session, action(view, "Delete Selected Preset"), **filled(view, preset="Команда"))
        assert len(called(it, ASK)) == 1 and "Команда" in kept(folder)
        it.effects[ASK] = YES
        view = it.act(session, action(view, "Delete Selected Preset"), **filled(view, preset="Команда"))
        assert "preset" not in fields(view)
        _, view = it.open("history", preferences=use)
        assert not items(view)
    assert "Clip" not in kept(folder)


if __name__ == "__main__":
    run(globals())
