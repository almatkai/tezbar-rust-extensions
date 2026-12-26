"""Protocol tests for the developer-tools-12 lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder. Every service is a local
server with test data, and every token is made up.
"""
from base64 import b64encode
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "ЁЖ 🦔" + "x" * 5000
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.openWithApp", "host.clipboard.write", "host.clipboard.pasteText", "host.settings.open",
    "host.window.visibility", "host.navigation.popToRoot")}


# --- helpers ----------------------------------------------------------------------------------

class Host(Port):
    """Remembers what each session shows. The ids of actions hold for one drawing only, so the
    helpers below look them up there, like a person who clicks on what is on screen now."""

    def request(self, method, **params):
        reply = super().request(method, **params)
        self.replies.append(reply)
        if isinstance(reply, dict) and "root" in reply:
            self.shows[params["sessionId"]] = reply
        return reply


class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body.decode("utf-8", "replace")
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, start):
        return [call for call in self.calls if call[0].startswith(start)]


@contextmanager
def start(slug, data, site=None, effects=None, secrets=()):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, in a host call or readable in a file."""
    data = Path(data).resolve()
    home = data / "home"
    home.mkdir(parents=True, exist_ok=True)
    with web(site or Site()) as (origin, _):
        port = Host(BINS, LANE, slug, data / "store", dict(WORKING))
        port.say, port.replies, port.shows = {"response": 1}, [], {}
        port.effects |= {"host.dialog.confirm": lambda _: dict(port.say), **(effects or {})}
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"PATH": "", "HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin}
        with port:
            yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in (data / "store").rglob("*"):
        if file.is_file():
            for secret in secrets:
                assert secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def opened(port):
    return called(port, "host.shell.open")[-1]["target"]


def asked(port):
    """The questions so far."""
    return called(port, "host.dialog.confirm")


def item(view, title):
    found = [row for row in items(view) if row["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def side(view, title):
    """The texts at the right edge of a row."""
    return [one["text"] if "text" in one else one["tag"]["value"] for one in item(view, title)["accessories"]]


def do(port, session, title, row=None, /, error=None, **values):
    view = port.shows[session]
    return port.act(session, action(view, title, item(view, row) if row else None), error=error, **values)


def offers(port, session, row=None):
    """The actions of a row, or of the whole view, in the order of the menu."""
    view = port.shows[session]
    names = {one["id"]: one["title"] for one in view["actions"]}
    owners = [item(view, row)] if row else [node.get("props") or {} for node in nodes(view["root"])]
    return [names[key] for props in owners for key in props.get("actionIds") or []]


def said(reply):
    """The title of the notice that came with a reply. The kit writes "title: message"."""
    return reply["effects"][0]["title"].split(": ")[0]


def fields(port, session):
    return {node["props"]["id"]: node for node in nodes(port.shows[session]["root"]) if node["type"].startswith("Form.") and node["props"].get("id")}


def submit(port, session, title, error=None, **values):
    """Sends all fields of the form, as the app does."""
    now = {name: node["props"].get("defaultValue") for name, node in fields(port, session).items()}
    unknown = set(values) - set(now)
    assert not unknown, f"no such field: {unknown} in {list(now)}"
    return do(port, session, title, error=error, **{**now, **values})


def choose(port, session, value):
    """Uses the menu beside the search field."""
    root = port.shows[session]["root"]
    menu = next(node["props"] for node in nodes(root) if node["type"] == "List.Dropdown")
    values = [node["props"]["value"] for node in nodes(root) if node["type"] == "List.Dropdown.Item"]
    assert value in values, (value, values)
    return port.act(session, menu["actionId"], value=value)


def back(port, session):
    return port.act(session, port.shows[session]["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def empty(view):
    found = items(view, "List.EmptyView")[0]
    return found["title"], found["description"]


def page(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def panel(view):
    """The labels and tags at the side of a Detail."""
    return {node["props"]["title"]: node["props"].get("text") or " ".join(child["props"]["text"] for child in node.get("children") or [])
            for node in nodes(view["root"]) if node["type"].endswith((".Label", ".TagList", ".Link"))}


def headings(view):
    return [node["props"]["title"] for node in nodes(view["root"]) if node["type"] == "List.Section"]


# --- strftime-cheatsheet, mongodb-objectid, cookie-string-parser, uk-bank-holidays ---------------

def test_strftime(data):
    with start("strftime-cheatsheet", data) as p:
        s, view = p.open("search-format-codes")
        assert len(titles(view)) == 23 and headings(view)[:2] == ["Time", "Day"]
        assert offers(p, s, "%H") == ["Copy to Clipboard", "Paste in Active App", "Open in Browser"]
        do(p, s, "Copy to Clipboard", "%H")
        assert copied(p) == "%H"
        do(p, s, "Open in Browser", "%H")
        assert opened(p) == "https://strftime.org/"
        assert titles(p.search(s, "WEEKDAY short")) == ["%a"]
        assert empty(p.search(s, LONG))[0] == "No Results"
        s, view = p.open("search-format-codes", preferences={"defaultAction": "paste"})
        first = item(view, "%%")["actionIds"][0]
        p.act(s, first)
        assert called(p, "host.clipboard.pasteText") == [{"text": "%%"}]
        p.effects["host.clipboard.pasteText"] = RuntimeError("no active app")
        do(p, s, "Paste in Active App", "%H", error="no active app")


def test_mongodb(data):
    with start("mongodb-objectid", data) as p:
        s, view = p.open("convert-objectid-to-timestamp", arguments={"objectid": "507f191e810c19729de860ea"})
        assert titles(view)[1:] == ["2012-10-17T20:46:22.000Z", "1350506782"]
        assert [row["subtitle"] for row in items(view)] == ["Date", "ISO String", "Timestamp"]
        do(p, s, "Copy", "1350506782")
        assert copied(p) == "1350506782"
        assert titles(p.search(s, "iso")) == ["2012-10-17T20:46:22.000Z"]
        for bad in ("", "zz", LONG):
            _, view = p.open("convert-objectid-to-timestamp", arguments={"objectid": bad})
            assert empty(view)[0] == "Invalid ObjectId"
        s, view = p.open("convert-timestamp-to-objectid", arguments={"timestamp": "1350506782"})
        assert titles(view) == ["507f191e0000000000000000"]
        do(p, s, "Copy")
        assert copied(p) == "507f191e0000000000000000"
        _, view = p.open("convert-timestamp-to-objectid", arguments={"timestamp": "1700000000000"})
        assert empty(view)[0] == "Invalid Timestamp" and "milliseconds" in empty(view)[1]


def test_cookies(data):
    with start("cookie-string-parser", data) as p:
        s, view = p.open("index", arguments={"cookies": "Foo=test;Bar=hello; имя=Ёж 🦔;Bar=bye"})
        assert [(row["title"], row["subtitle"]) for row in items(view)] == [("Foo", "test"), ("Bar", "bye"), ("имя", "Ёж 🦔")]
        do(p, s, "Copy All As Text", "Foo")
        assert copied(p) == "Foo=test; Bar=bye; имя=Ёж 🦔"
        do(p, s, "Copy All As Object", "Foo")
        assert json.loads(copied(p)) == {"Foo": "test", "Bar": "bye", "имя": "Ёж 🦔"}
        do(p, s, "Copy Item As Text", "Bar")
        assert copied(p) == "Bar=bye"
        do(p, s, "Copy Item As Object", "Bar")
        assert json.loads(copied(p)) == {"Bar": "bye"}
        do(p, s, "Edit Item", "Bar")
        assert fields(p, s)["value"]["props"]["defaultValue"] == "bye"
        submit(p, s, "Save", error="Check the Form", key=" ", value="")
        assert [fields(p, s)[name]["props"]["error"] for name in ("key", "value")] == ["Key is required", "Value is required"]
        view = submit(p, s, "Save", key="Baz", value="1=2")
        assert [(row["title"], row["subtitle"]) for row in items(view)] == [("Foo", "test"), ("Baz", "1=2"), ("имя", "Ёж 🦔")]
        do(p, s, "Edit Item", "Foo")
        assert titles(do(p, s, "Discard Changes")) == ["Foo", "Baz", "имя"]
        assert titles(do(p, s, "Delete Item", "Foo")) == ["Baz", "имя"]
        assert titles(p.search(s, "ёж")) == ["имя"]
        _, view = p.open("index", arguments={"cookies": "nothing here"})
        assert empty(view)[0] == "No cookies found"
        _, view = p.open("index", arguments={"cookies": ";".join(f"k{n}={LONG[:900]}" for n in range(400))})
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]


HOLIDAYS = {"england-and-wales": {"division": "england-and-wales", "events": [
    {"title": "Christmas Day", "date": "2020-12-25", "notes": "", "bunting": True},
    {"title": "New Year’s Day", "date": "2098-01-01"}, {"title": "Good Friday", "date": "2098-04-18"}]}, "scotland": {"events": []}}


def test_bank_holidays(data):
    address = "GET www.gov.uk/bank-holidays.json"
    site = Site({address: HOLIDAYS})
    with start("uk-bank-holidays", data, site) as p:
        s, view = p.open("index")
        assert [(row["title"], row["subtitle"]) for row in items(view)] == [("New Year’s Day", "1 January 2098"), ("Good Friday", "18 April 2098")]
        do(p, s, "Copy Event Date", "Good Friday")
        assert copied(p) == "2098-04-18"
        do(p, s, "Open in Browser", "Good Friday")
        assert opened(p) == "https://www.gov.uk/bank-holidays"
        assert titles(p.search(s, "april")) == ["Good Friday"]
        p.search(s, "")
        for down, title in ((503, ""), "Service Trouble"), ((429, ""), "Too Many Requests"), ((404, ""), "Not Found"), ((200, "<html>"), "Unreadable Answer"), ((200, "[]"), "Unreadable Answer"):
            site.down = down
            assert empty(do(p, s, "Refresh"))[0] == title
        site.down = None
        assert len(titles(do(p, s, "Refresh"))) == 2
        _, reply = p.open("next-holiday")
        assert reply["mode"] == "no-view" and "New Year’s Day, 1 January 2098" in json.dumps(reply, ensure_ascii=False)
        site.down = (500, "")
        p.open("next-holiday", error="GOV.UK has problems")
        site.down, site.table[address] = None, {"england-and-wales": {"events": []}}
        p.open("next-holiday", error="not published")
        _, view = p.open("index")
        assert empty(view)[0] == "No Upcoming Bank Holidays"


# --- user-agent ------------------------------------------------------------------------------------

def test_user_agent(data):
    chosen = {"text": "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.6478.71 Mobile Safari/537.36"}
    with start("user-agent", data, effects={"host.selection.read": lambda _: chosen["text"]}) as p:
        s, view = p.open("parse-user-agent")
        assert [call["visible"] for call in called(p, "host.window.visibility")] == [False, True]
        shown = page(view)
        for line in ("**Google Pixel 7 mobile**", "**Android 13**", "**Chrome 126.0.6478.71**", "**Blink 126.0.6478.71**", f"`{chosen['text']}`"):
            assert line in shown, shown
        assert "CPU" not in shown
        do(p, s, "Copy as JSON")
        assert json.loads(copied(p)) == {
            "ua": chosen["text"], "browser": {"name": "Chrome", "version": "126.0.6478.71", "major": "126"}, "engine": {"name": "Blink", "version": "126.0.6478.71"},
            "os": {"name": "Android", "version": "13"}, "device": {"vendor": "Google", "model": "Pixel 7", "type": "mobile"}, "cpu": {}}
        chosen["text"] = LONG
        _, view = p.open("parse-user-agent")
        assert "Empty user agent" in page(view)
        for nothing in ("  ", RuntimeError("nothing selected")):
            chosen["text"] = nothing
            before = len(called(p, "host.window.visibility"))
            s, view = p.open("parse-user-agent")
            assert "Unable to get selected text" in page(view)
            assert called(p, "host.window.visibility")[before:][-1] == {"visible": True}
        chosen["text"] = "curl/8.4.0 (x86_64)"
        assert "From Selected Text" in page(do(p, s, "Refresh"))


# --- lyne ------------------------------------------------------------------------------------------

@mac_only
def test_lyne(data):
    apps = [{"name": "Notes", "bundleId": "com.apple.Notes", "path": "/srv/Notes.app"}]
    with start("lyne", data, effects={"host.apps.list": lambda _: list(apps)}) as p:
        s, _ = p.open("create-horizontal-lines")
        submit(p, s, "Submit", error="Lyne is not installed", horizontal_line_positions="100, 200")
        assert fields(p, s)["horizontal_line_positions"]["props"]["defaultValue"] == "100, 200"
        do(p, s, "Get Lyne on the App Store")
        assert opened(p).startswith("https://apps.apple.com/")
        apps.append({"name": "Lyne", "bundleId": "net.lyneapp.lyne", "path": "/srv/Lyne.app"})
        submit(p, s, "Submit", error="Check the Form", horizontal_line_positions="a, 5")
        assert "not valid" in fields(p, s)["horizontal_line_positions"]["props"]["error"]
        reply = submit(p, s, "Submit", horizontal_line_positions="100, 200", horizontal_line_layout="Сетка 1")
        assert opened(p) == "lyne://create-horizontal?lines=100,200&layout=%D0%A1%D0%B5%D1%82%D0%BA%D0%B0%201"
        assert "Horizontal Lines Created" in json.dumps(reply)
        assert called(p, "host.window.visibility") == [{"visible": False}]
        s, _ = p.open("create-vertical-lines")
        submit(p, s, "Submit", vertical_line_positions="7")
        assert opened(p) == "lyne://create-vertical?lines=7"
        s, _ = p.open("create-rectangle")
        submit(p, s, "Submit", horizontal_line_positions="1,2", vertical_line_positions="3,4")
        assert opened(p) == "lyne://create-rectangle?hlines=1,2&vlines=3,4"


# --- gitee ----------------------------------------------------------------------------------------

GITEE, GITEE_TOKEN = "gitee.com/api/v5", "made-up-gitee-token"
ME = {"name": "Аня", "html_url": "https://gitee.com/anya", "avatar_url": "https://gitee.com/a.png"}


def repo(number, **extra):
    return {"id": number, "human_name": f"Аня/Repo {number}", "full_name": f"anya/repo-{number}", "name": f"Repo {number}", "path": f"repo-{number}", "namespace": {"path": "anya"},
            "owner": ME, "description": "Описание", "html_url": f"https://gitee.com/anya/repo-{number}", "stargazers_count": number, "forks_count": 2, "open_issues_count": 3,
            "updated_at": "2026-02-03T04:05:06+08:00", "language": "Rust", "license": "MIT", "project_labels": [{"name": "tool"}], "members": ["anya"], **extra}


def issue(number, title, **extra):
    return {"id": number, "number": f"I{number}", "title": title, "body": "Текст *issue*", "html_url": f"https://gitee.com/anya/repo/issues/I{number}", "user": ME, "assignee": None,
            "repository": {"human_name": "Аня/Repo"}, "repository_url": "https://gitee.com/api/v5/repos/anya/repo", "comments": 4, "state": "open", "updated_at": "2026-02-03T04:05:06+08:00",
            "labels": [{"name": "bug", "color": "ff0000"}], **extra}


def test_gitee_repositories(data):
    def mine(query, _, headers):
        assert headers["authorization"] == f"token {GITEE_TOKEN}" and GITEE_TOKEN not in json.dumps(query)
        first = (int(query["page"]) - 1) * 20
        return [repo(n) for n in range(first, min(first + 20, 25))]

    site = Site({
        f"GET {GITEE}/user/repos": mine, f"GET {GITEE}/search/repositories": lambda query, *_: [repo(7)] if query["q"] == "tezbar" else [],
        f"GET {GITEE}/repos/anya/repo-7/readme": {"content": b64encode("# Привет".encode()).decode()}})
    with start("gitee", data, site, secrets=[GITEE_TOKEN]) as p:
        s, view = p.open("my-repositories")
        assert empty(view)[0] == "Access Token Missing"
        assert offers(p, s) == ["Open Settings", "Refresh", "Create a Token on Gitee"]
        do(p, s, "Open Settings")
        assert called(p, "host.settings.open") == [{"section": "extensions"}] and not site.calls
        key = {"accessToken": GITEE_TOKEN}
        s, view = p.open("my-repositories", preferences=key)
        assert len(titles(view)) == 20 and view["root"]["props"]["pagination"]["hasMore"]
        assert item(view, "Аня/Repo 7")["subtitle"] == "🌟 7" and side(view, "Аня/Repo 7") == ["Rust", "2026-02-03"]
        view = more(p, s)
        assert len(titles(view)) == 25 and not view["root"]["props"]["pagination"]["hasMore"]
        for title, text in {"Copy Repository URL": "https://gitee.com/anya/repo-7", "Copy Clone Command": "git clone https://gitee.com/anya/repo-7", "Copy Name with Owner": "anya/repo-7",
                            "Copy Repository Name": "Repo 7", "Copy Repository Owner": "Аня"}.items():
            do(p, s, title, "Аня/Repo 7")
            assert copied(p) == text
        view = do(p, s, "Show Detail", "Аня/Repo 7")
        assert "Описание" in page(view) and "# Привет" in page(view)
        assert panel(view) == {"Owner": "Аня", "Star": "7", "Fork": "2", "Open Issue": "3", "Last Update": "2026-02-03", "Language": "Rust", "License": "MIT", "Labels": "tool", "Members": "anya"}
        do(p, s, "Open in Browser")
        assert opened(p) == "https://gitee.com/anya/repo-7"
        back(p, s)
        assert "no README" in page(do(p, s, "Show Detail", "Аня/Repo 3"))

        s, view = p.open("search-repositories", preferences=key)
        assert empty(view)[0] == "Welcome to Gitee"
        do(p, s, "Go to Gitee")
        assert opened(p) == "https://gitee.com/"
        assert titles(p.search(s, "tezbar")) == ["Аня/Repo 7"]
        assert empty(p.search(s, "мост & 🦔"))[0] == "No Repositories"
        assert site.sent(f"GET {GITEE}/search")[-1][1]["q"] == "мост & 🦔"
        for status, title in (401, "Not Signed In"), (403, "No Access"), (429, "Too Many Requests"), (502, "Service Trouble"):
            site.down = (status, {"message": GITEE_TOKEN})
            view = p.search(s, "tezbar")
            assert empty(view)[0] == title and view["root"]["props"]["__hasServerSearch"]
        site.down = None
        assert titles(do(p, s, "Refresh")) == ["Аня/Repo 7"]


def test_gitee_issues_and_notifications(data):
    unread = {"Новое": True, "Старое": False}

    def threads(query, *_):
        rows = [{"id": n, "content": title, "unread": state, "updated_at": "2026-02-03T00:00:00Z", "html_url": f"https://gitee.com/n/{n}", "actor": ME, "repository": {"human_name": "Аня/Repo"}}
                for n, (title, state) in enumerate(reversed(unread.items()))]
        return {"total_count": 2, "list": rows if query["type"] != "referer" else []}

    def read(*_):
        unread["Новое"] = False
        return 205, ""

    site = Site({
        f"GET {GITEE}/issues": lambda query, *_: [issue(1, f"Open {query['filter']}")] if query["state"] == "open" else [issue(2, "Идёт")],
        f"GET {GITEE}/notifications/threads": threads, f"PATCH {GITEE}/notifications/threads/1": read})
    key = {"accessToken": GITEE_TOKEN}
    with start("gitee", data, site, secrets=[GITEE_TOKEN]) as p:
        s, view = p.open("my-issues", preferences=key)
        assert titles(view) == ["Open all", "Идёт"] and headings(view) == ["Open · 1 issue", "Progressing · 1 issue"]
        assert titles(choose(p, s, "assigned")) == ["Open assigned", "Идёт"]
        view = do(p, s, "Show Detail", "Open assigned")
        assert "Текст *issue*" in page(view) and panel(view)["Labels"] == "bug" and panel(view)["Number"] == "#I1" and "Assignee" not in panel(view)
        s, view = p.open("my-issues", preferences=key)
        assert titles(view)[0] == "Open assigned"  # the choice is remembered
        site.down = (500, "")
        view = do(p, s, "Refresh", "Идёт")
        assert empty(view)[0] == "Service Trouble" and items(view, "List.Dropdown")
        site.down = None
        assert titles(choose(p, s, "created"))[0] == "Open created"

        s, view = p.open("notifications", preferences=key)
        assert titles(view) == ["Новое", "Старое"] and headings(view) == ["Unread", "Read"]
        assert "Mark as Read" not in offers(p, s, "Старое")
        view = do(p, s, "Mark as Read", "Новое")
        assert said(view) == "Marked as Read" and headings(view) == ["Read"]
        assert len(site.sent("PATCH")) == 1
        assert empty(choose(p, s, "referer"))[0] == "No Notifications"
        # A failed change is sent once and told.
        unread["Новое"] = True
        choose(p, s, "all")
        site.table[f"PATCH {GITEE}/notifications/threads/1"] = (503, "")
        do(p, s, "Mark as Read", "Новое", error="Service Trouble")
        assert len(site.sent("PATCH")) == 2


# --- sanity ---------------------------------------------------------------------------------------

def test_sanity(data):
    token = "made-up-sanity-token"
    base = "v2023-03-08"

    def projects(_, __, headers):
        if headers.get("authorization") != f"Bearer {token}":
            return 401, {"message": "Session not found"}
        return [{"id": "abc123", "displayName": "Блог", "studioHost": "blog", "organizationId": "o1", "createdAt": "2024-05-06T07:08:09Z", "metadata": {}},
                {"id": "def456", "displayName": "Bare", "createdAt": "bad"}, {"id": "x", "displayName": "Off", "isDisabled": True}, {"id": "evil.example/", "displayName": "Evil"}]

    site = Site({f"GET api.sanity.io/{base}/projects": projects,
                 f"GET abc123.api.sanity.io/{base}/datasets": [{"name": "production", "aclMode": "public", "createdAt": "2024-05-06T07:08:09Z"}, {"name": "тест", "aclMode": "private"}]})
    login = data.resolve() / "home" / ".config" / "sanity" / "config.json"
    with start("sanity", data, site, secrets=[token]) as p:
        s, view = p.open("search-projects")
        assert empty(view)[0] == "Not Authenticated" and "npx sanity login" in empty(view)[1] and not site.calls
        login.parent.mkdir(parents=True)
        login.write_text('{"authToken": "old"}', encoding="utf-8")
        assert empty(do(p, s, "Refresh"))[0] == "Not Authenticated"
        login.write_text(json.dumps({"authToken": token}), encoding="utf-8")
        view = do(p, s, "Refresh")
        assert [(row["title"], row["subtitle"]) for row in items(view)] == [("Блог", "blog"), ("Bare", "not deployed")]
        assert "2024" in side(view, "Блог")[0] and "Open Studio" not in offers(p, s, "Bare")
        do(p, s, "Open Studio", "Блог")
        assert opened(p) == "https://blog.sanity.studio/"
        do(p, s, "Manage Project", "Блог")
        assert opened(p) == "https://www.sanity.io/organizations/o1/project/abc123"
        assert titles(p.search(s, "блог")) == ["Блог"]
        view = do(p, s, "Search Datasets", "Блог")
        assert titles(view) == ["production", "тест"] and side(view, "production")[0] == "public"
        do(p, s, "Open in Browser", "production")
        assert opened(p) == "https://www.sanity.io/organizations/o1/project/abc123/datasets?name=production"
        back(p, s)
        p.search(s, "")
        assert empty(do(p, s, "Search Datasets", "Bare"))[0] == "Not Found"
        back(p, s)
        for down, title in ((500, ""), "Service Trouble"), ((200, "{}"), "Unreadable Answer"):
            site.down = down
            assert empty(do(p, s, "Refresh"))[0] == title
        site.down = None
        assert len(titles(do(p, s, "Refresh"))) == 2
    assert login.read_text(encoding="utf-8") == json.dumps({"authToken": token})


# --- shopify-theme-resources ----------------------------------------------------------------------

def test_shopify(data):
    entries = "".join(f'{{ title: "Font {n}", url: "https://shopify.dev/f/{n}", keyword: ["font", "k{n}"], description: "About {n}" }},\n' for n in range(24))
    script = f"""import {{ DocType }} from "./types";
export const docList: DocType[] = [
  {{ section: {{ sectionTitle: "Fonts", items: [{entries}] }} }},
  {{ section: {{ sectionTitle: "Inputs", items: [{{ title: "Checkbox", url: "https://shopify.dev/checkbox", keyword: ["input"], description: "Да или нет", example: `
{{ "type": "checkbox" }}
` }}] }} }},
];"""
    address = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/shopify-theme-resources/src/docs.ts"
    site = Site({address: (200, script)})
    with start("shopify-theme-resources", data, site) as p:
        for down, title in ((503, ""), "Service Trouble"), ((404, ""), "Not Found"), ((200, "<html>"), "Unreadable Answer"):
            site.down = down
            s, view = p.open("index")
            assert empty(view)[0] == title
        site.down = None
        view = do(p, s, "Refresh")
        assert headings(view) == ["Fonts", "Inputs"] and len(titles(view)) == 25 and view["root"]["props"]["isShowingDetail"]
        assert "Copy Setting" not in offers(p, s, "Font 1")
        about = next(node for node in nodes(view["root"]) if node["type"] == "List.Item.Detail" and "Да" in node["props"]["markdown"])
        assert '```json\n{ "type": "checkbox" }\n```' in about["props"]["markdown"]
        do(p, s, "Copy Setting", "Checkbox")
        assert '"checkbox"' in copied(p)
        do(p, s, "Open in Browser", "Checkbox")
        assert opened(p) == "https://shopify.dev/checkbox"
        assert titles(p.search(s, "k7")) == ["Font 7"]
        assert empty(p.search(s, LONG))[0] == "No Results"
        asks = len(site.calls)
        _, view = p.open("index")
        assert len(titles(view)) == 25 and len(site.calls) == asks  # kept after the first download


# --- spring-initializr ----------------------------------------------------------------------------

def archive(*names):
    held = io.BytesIO()
    with zipfile.ZipFile(held, "w") as bundle:
        for name in names:
            bundle.writestr(name, "x")
    return held.getvalue()


def test_spring(data):
    def one(*values):
        return {"type": "single-select", "default": values[0], "values": [{"id": value, "name": value.title()} for value in values]}

    metadata = {"type": one("maven-project", "gradle-project"), "language": one("java", "kotlin"), "bootVersion": one("4.0.1"), "packaging": one("jar", "war"), "javaVersion": one("21", "25"),
                "dependencies": {"values": [{"name": "Web", "values": [{"id": "web", "name": "Spring Web"}, {"id": "graphql", "name": "GraphQL"}]}]}}
    site = Site({"GET start.spring.io/": (500, ""), "GET start.spring.io/starter.zip": (200, archive("demo/pom.xml", "demo/src/Приложение.java"))})
    out = data.resolve() / "Проекты 1"
    settings = {"outputDirectory": str(out)}
    with start("spring-initializr", data, site) as p:
        s, view = p.open("spring-initializr", preferences=settings)
        assert "Service Trouble" in page(view)
        site.table["GET start.spring.io/"] = metadata
        do(p, s, "Refresh")
        form = fields(p, s)
        assert list(form) == ["type", "language", "bootVersion", "groupId", "artifactId", "name", "description", "packageName", "packaging", "javaVersion", "dependencies"]
        assert form["type"]["props"]["defaultValue"] == "maven-project" and [c["props"]["title"] for c in form["dependencies"]["children"]] == ["Web: Spring Web", "Web: GraphQL"]
        submit(p, s, "Generate Project", error="Output Folder Not Found")
        assert not site.sent("GET start.spring.io/starter.zip")
        out.mkdir()
        (out / "демо.zip").write_text("mine", encoding="utf-8")
        submit(p, s, "Generate Project", error="Check the Form", artifactId=" ")
        reply = submit(p, s, "Generate Project", artifactId="демо", language="kotlin", dependencies=["web", "graphql"])
        assert "Project Downloaded" in json.dumps(reply)
        sent = site.sent("GET start.spring.io/starter.zip")
        assert len(sent) == 1 and sent[0][1] == {
            "type": "maven-project", "language": "kotlin", "bootVersion": "4.0.1", "packaging": "jar", "javaVersion": "21", "groupId": "com.example", "artifactId": "демо", "name": "demo",
            "description": "", "packageName": "com.example.demo", "dependencies": "web,graphql"}
        assert (out / "демо.zip").read_text(encoding="utf-8") == "mine" and zipfile.is_zipfile(out / "демо (2).zip")
        assert Path(opened(p)) == out and len(called(p, "host.navigation.popToRoot")) == 1

        quiet = {**settings, "openOutputDirectory": False, "popToRootAfterGenerate": False}
        s, _ = p.open("spring-initializr", preferences=quiet)
        reply = submit(p, s, "Generate Project", artifactId="../../evil")
        assert said(reply) == "Project Downloaded" and (out / "evil.zip").exists()
        assert len(called(p, "host.shell.open")) == 1 and len(called(p, "host.navigation.popToRoot")) == 1
        for body in archive("../outside.txt"), archive("/etc/x"), b"<html>", b"":
            site.table["GET start.spring.io/starter.zip"] = (200, body)
            submit(p, s, "Generate Project", error="Project Not Saved", artifactId="bad")
        site.table["GET start.spring.io/starter.zip"] = (400, {"message": "Unknown dependency 'x'"})
        assert "Unknown dependency" in json.dumps(submit(p, s, "Generate Project", error="Project Not Generated", artifactId="bad"))
        assert fields(p, s)["artifactId"]["props"]["defaultValue"] == "bad"
    assert sorted(file.name for file in out.iterdir()) == ["evil.zip", "демо (2).zip", "демо.zip"]


# --- quick-jump -----------------------------------------------------------------------------------

TEAM = {
    "globalPlaceholders": {"domain": "corp.example", "region": "us"},
    "groups": {"shop": {"title": "Магазин", "tags": ["team"], "linkedUrls": ["repo"], "otherUrls": {"code": {"title": "Code", "url": "vscode://file/srv/shop"}},
                        "templatePlaceholders": {"id": "shop-1"}, "appliedTemplates": ["board"]}},
    "urls": {"repo": {"title": "Repo", "url": "https://git.${domain}/r", "tags": ["git"]}, "chrome": {"title": "Chrome", "url": "https://a.example/", "openIn": "Google Chrome"},
             "shell": {"title": "Shell", "url": "https://a.example/", "openIn": "Terminal"}, "script": {"title": "Script", "url": "javascript:alert(1)"},
             "gone": {"title": "Gone", "url": "https://a.example/", "openIn": "Nowhere"}, "secret": {"title": "Login", "url": "https://user:pass@a.example/"}},
    "templates": {"board": {"title": "Board", "templateUrl": "https://grafana.${domain}/${id}?r=${region}"}}}


def test_quick_jump(data):
    file = data.resolve() / "ссылки 1.json"
    apps = [{"name": "Google Chrome", "bundleId": "com.google.Chrome", "path": "/srv/Chrome.app"}, {"name": "Terminal", "bundleId": "x", "path": "/srv/Terminal.app"}]
    settings = {"jsonFilePath": str(file)}
    with start("quick-jump", data, effects={"host.apps.list": lambda _: apps}) as p:
        s, view = p.open("search")
        assert empty(view)[0] == "No Configuration File" and offers(p, s) == ["Open Settings", "Refresh"]
        s, view = p.open("search", preferences=settings)
        assert empty(view)[0] == "Error Loading Data" and "does not exist" in empty(view)[1]
        for bad in ("", "{", "[" * 100_000, "{}", "x" * (1024 * 1024 + 1)):
            file.write_text(bad, encoding="utf-8")
            assert empty(do(p, s, "Refresh"))[0] == "Error Loading Data"
        file.write_text(json.dumps(TEAM), encoding="utf-8")
        view = do(p, s, "Refresh")
        assert titles(view) == ["Магазин", "Repo", "Chrome", "Shell", "Script", "Gone", "Login"] and headings(view) == ["Groups", "All URLs"]

        # Plain web pages open at once, also in a browser.
        do(p, s, "Open in Browser", "Repo")
        assert opened(p) == "https://git.corp.example/r"
        do(p, s, "Open in Google Chrome", "Chrome")
        assert called(p, "host.shell.openWithApp") == [{"path": "https://a.example/", "appPath": "/srv/Chrome.app"}] and not asked(p)
        # Anything else is named first, and "no" means no.
        p.say["response"] = 0
        do(p, s, "Open in Terminal", "Shell")
        assert "https://a.example/" in asked(p)[-1]["message"] and "/srv/Terminal.app" in asked(p)[-1]["message"]
        do(p, s, "Open in Browser", "Login")
        assert "user:pass@a.example" in asked(p)[-1]["message"]
        assert len(asked(p)) == 2 and len(called(p, "host.shell.openWithApp")) == 1 and len(called(p, "host.shell.open")) == 1
        p.say["response"] = 1
        do(p, s, "Open in Terminal", "Shell")
        assert len(called(p, "host.shell.openWithApp")) == 2
        do(p, s, "Open in Browser", "Script", error="Not Opened")
        do(p, s, "Open in Nowhere", "Gone", error="Not Opened")
        assert len(asked(p)) == 3
        do(p, s, "Copy URL", "Repo")
        assert copied(p) == "https://git.corp.example/r"

        view = do(p, s, "Browse Group", "Магазин")
        assert headings(view) == ["Linked URLs", "Other URLs", "Generated From Templates"] and titles(view) == ["Repo", "Code", "Board"]
        do(p, s, "Open in Browser", "Board")
        assert opened(p) == "https://grafana.corp.example/shop-1?r=us"
        do(p, s, "Open in Browser", "Code")
        assert opened(p) == "vscode://file/srv/shop" and "vscode://file/srv/shop" in asked(p)[-1]["message"] and len(asked(p)) == 4
        view = do(p, s, "Show Details", "Board")
        assert "https://grafana.corp.example/shop-1?r=us" in page(view)
        back(p, s)
        back(p, s)
        assert "| `id` | `shop-1` |" in page(do(p, s, "Show Details", "Магазин"))
        back(p, s)
        assert titles(p.search(s, "git corp")) == ["Repo"]
        assert empty(p.search(s, LONG))[0] == "No Results"
        p.search(s, "")
        do(p, s, "Open Config File", "Repo")
        assert Path(opened(p)) == file

        _, view = p.open("search", preferences={**settings, "showAllGroupUrls": True})
        assert titles(view)[:3] == ["Магазин → Repo", "Магазин → Code", "Магазин → Board"] and "Магазин" not in titles(view)

        # A mistake is told, a circle blocks everything until it is gone.
        broken = json.loads(json.dumps(TEAM))
        broken["groups"]["shop"]["linkedUrls"].append("lost")
        file.write_text(json.dumps(broken), encoding="utf-8")
        s, view = p.open("search", preferences=settings)
        assert item(view, "Configuration Issues Detected")["subtitle"] == "1 errors, 0 warnings"
        view = do(p, s, "View Details", "Configuration Issues Detected")
        assert 'non-existent URL "lost"' in titles(view)[0]
        assert "How to Fix" in page(do(p, s, "Show Details", titles(view)[0]))
        broken["globalPlaceholders"] = {"a": "${b}", "b": "${a}"}
        file.write_text(json.dumps(broken), encoding="utf-8")
        s, view = p.open("search", preferences=settings)
        assert titles(view) == ["globalPlaceholders", "All Issues Must Be Fixed"]
        file.write_text(json.dumps(TEAM), encoding="utf-8")
        assert titles(do(p, s, "Refresh", "All Issues Must Be Fixed"))[1] == "Repo"


# --- windmill -------------------------------------------------------------------------------------

WM_TOKEN, WM_OTHER = "made-up-windmill-token", "made-up-other-token"
JOB = "018f1111-2222-3333-4444-555555555555"


def windmill_site():
    def signed(answer):
        def check(query, sent, headers):
            if headers.get("authorization") != f"Bearer {WM_TOKEN}":
                return 401, "Unauthorized"
            return answer(query, sent, headers) if callable(answer) else answer
        return check

    base = "app.windmill.dev/api"
    schema = {"required": ["city"], "properties": {"city": {"type": "string", "default": "Алматы"}, "days": {"type": "integer"}, "db": {"type": "object", "format": "resource-postgresql"},
                                                   "file": {"type": "string", "contentEncoding": "base64"}}}
    table = {
        f"POST {base}/workspaces/exists": lambda _, sent, __: (200, "true" if sent["id"] == "team" else "false"),
        f"GET {base}/w/team/flows/list": [{"path": "f/a/old", "summary": "Старый", "edited_at": "2020-01-01T00:00:00Z"}, {"path": "f/a/new", "summary": "New", "edited_at": "2026-01-01T00:00:00Z"},
                                          {"path": "f/a/star", "starred": True, "edited_at": "2019-01-01T00:00:00Z"}],
        f"GET {base}/w/team/scripts/list": [{"path": "u/me/script", "summary": "S", "draft_only": True}], f"GET {base}/w/team/apps/list": [{"path": "u/me/app", "summary": "A"}],
        f"GET {base}/w/team/flows/get/f/a/old": {"schema": schema}, f"GET {base}/w/team/scripts/get/p/u/me/script": {"schema": {}},
        f"GET {base}/w/team/resources/list": [{"path": "u/me/db", "resource_type": "postgresql"}], f"GET {base}/w/team/resources/get_value/u/me/db": {"host": "db.example"},
        f"POST {base}/w/team/jobs/run/f/f/a/old": (201, JOB), f"POST {base}/w/team/jobs/run/p/u/me/script": (201, JOB),
        f"GET {base}/w/team/jobs_u/completed/get_result_maybe/{JOB}": {"completed": False},
        f"POST {base}/w/team/favorites/star": (200, "ok"), f"POST {base}/w/team/favorites/unstar": (200, "ok"),
        f"GET {base}/w/team/workspaces/get_settings": {"workspace_id": "team", "slack_token": "hidden-setting", "auto_invite": True}}
    return Site({key: signed(answer) for key, answer in table.items()})


def add_workspace(p, s, title="Add Workspace"):
    do(p, s, title)
    return submit(p, s, "Save Workspace", workspaceName="Команда", workspaceId="team", workspaceToken=WM_TOKEN)


def test_windmill_workspaces(data):
    site = windmill_site()
    exists = "POST app.windmill.dev/api/workspaces/exists"
    with start("windmill", data, site, secrets=[WM_OTHER, "hidden-setting"]) as p:
        s, view = p.open("manageWorkspaces")
        assert empty(view)[0] == "No Workspaces Found"
        p.search(s, "My Team")
        do(p, s, "Add Workspace")
        assert fields(p, s)["workspaceId"]["props"]["defaultValue"] == "my-team"
        submit(p, s, "Save Workspace", error="Check the Form", workspaceName="", remoteURL="https://app.windmill.dev")
        assert {name for name, node in fields(p, s).items() if node["props"].get("error")} == {"workspaceName", "remoteURL", "workspaceToken"} and not site.calls
        full = {"workspaceName": "Команда", "workspaceId": "team", "remoteURL": "https://app.windmill.dev/"}
        submit(p, s, "Save Workspace", error="Check the Form", **full, workspaceToken=WM_OTHER)
        assert fields(p, s)["workspaceToken"]["props"]["error"] == "Invalid Token" and fields(p, s)["workspaceToken"]["props"]["defaultValue"] == ""
        submit(p, s, "Save Workspace", error="Check the Form", **{**full, "workspaceId": "other"}, workspaceToken=WM_TOKEN)
        assert fields(p, s)["workspaceId"]["props"]["error"] == "Invalid Workspace"
        # The token of the failed attempt is kept for its own server only.
        asks = len(site.calls)
        submit(p, s, "Save Workspace", error="Check the Form", **{**full, "remoteURL": "https://evil.example/"}, workspaceToken="")
        assert len(site.calls) == asks
        submit(p, s, "Save Workspace", error="Check the Form", **{**full, "workspaceId": "other"}, workspaceToken=WM_TOKEN)
        view = submit(p, s, "Save Workspace", **full, workspaceToken="")
        assert said(view) == "Workspace Saved"
        p.search(s, "")
        assert titles(p.shows[s]) == ["Команда"] and WM_TOKEN not in json.dumps(p.replies)

        do(p, s, "Add Workspace", "Команда")
        submit(p, s, "Save Workspace", error="Check the Form", **full, workspaceToken=WM_TOKEN)
        assert fields(p, s)["workspaceId"]["props"]["error"] == "Workspace already exists"
        back(p, s)
        do(p, s, "Edit Workspace", "Команда")
        view = submit(p, s, "Save Workspace", workspaceName="Новая")
        assert said(view) == "Workspace Edited" and titles(view) == ["Новая"] and site.sent(exists)[-1][3]["authorization"] == f"Bearer {WM_TOKEN}"
        view = do(p, s, "View Workspace Settings", "Новая")
        assert "| `workspace_id` | `\"team\"` |" in page(view) and "(hidden)" in page(view)
        back(p, s)
        assert WM_TOKEN not in json.dumps([p.replies, p.calls])
        # The original copies the whole entry with its token, and only on this command.
        do(p, s, "Copy Config to Clipboard", "Новая")
        assert json.loads(copied(p)) == {"remoteURL": "https://app.windmill.dev/", "workspaceId": "team", "workspaceName": "Новая", "workspaceToken": WM_TOKEN}
        assert WM_TOKEN not in json.dumps(p.replies)

        do(p, s, "Edit Workspace", "Новая")
        p.say["response"] = 0
        do(p, s, "Delete Workspace")
        assert "Новая" in asked(p)[-1]["message"] and list(fields(p, s))
        p.say["response"] = 1
        view = do(p, s, "Delete Workspace")
        assert said(view) == "Workspace Removed" and empty(view)[0] == "No Workspaces Found" and len(asked(p)) == 2
    for file in (data / "store").rglob("*"):
        assert not file.is_file() or WM_TOKEN.encode() not in file.read_bytes(), file.name


def test_windmill_flows(data):
    site = windmill_site()
    upload = data.resolve() / "файл.bin"
    upload.write_bytes(b"\x00\x01")
    run_key = "POST app.windmill.dev/api/w/team/jobs/run/f/f/a/old"
    with start("windmill", data, site, secrets=[WM_TOKEN]) as p:
        s, view = p.open("viewFlows")
        assert empty(view)[0] == "No Workspaces Found"
        view = add_workspace(p, s)
        assert titles(view) == ["f/a/star ⭐️", "f/a/new", "f/a/old"] and side(view, "f/a/new") == ["Команда"]
        for title, target in {"Open Flow": "flows/get/f/a/new", "Edit Flow": "flows/edit/f/a/new", "Open Past Runs": "runs/f/a/new"}.items():
            do(p, s, title, "f/a/new")
            assert opened(p) == f"https://app.windmill.dev/{target}"
        assert said(do(p, s, "Add Star", "f/a/new")) == "Star Added"
        assert site.sent("POST app.windmill.dev/api/w/team/favorites/star")[-1][2] == {"favorite_kind": "flow", "path": "f/a/new"}
        assert said(do(p, s, "Remove Star", "f/a/star ⭐️")) == "Star Removed" and len(site.sent("POST app.windmill.dev/api/w/team/favorites")) == 2
        assert titles(p.search(s, "старый")) == ["f/a/old"]

        do(p, s, "Open Flow Form", "f/a/old")
        form = fields(p, s)
        assert [node["props"]["title"] for node in form.values()] == ["city*", "days", "db", "file"] and form["input-0"]["props"]["defaultValue"] == "Алматы"
        submit(p, s, "Submit Flow", error="Check the Form", **{"input-0": " ", "input-1": "two"})
        assert [fields(p, s)[f"input-{n}"]["props"]["error"] for n in (0, 1)] == ["This input is required", "Enter a whole number"] and not site.sent(run_key)
        good = {"input-0": "Осло", "input-1": "2", "input-2": "u/me/db", "input-3": [str(upload)]}
        # An unclear answer is not sent again by itself.
        works = site.table[run_key]
        site.table[run_key] = (200, "<html>")
        submit(p, s, "Submit Flow", error="No Clear Answer", **good)
        site.table[run_key] = (503, "")
        submit(p, s, "Submit Flow", error="Service Trouble", **good)
        assert len(site.sent(run_key)) == 2
        site.table[run_key] = works
        view = submit(p, s, "Submit Flow", **good)
        assert len(site.sent(run_key)) == 3 and site.sent(run_key)[-1][2] == {"city": "Осло", "days": 2, "db": {"host": "db.example"}, "file": "AAE="}
        assert "The job was started" in page(view)
        do(p, s, "Open Job")
        assert opened(p) == f"https://app.windmill.dev/run/{JOB}"
        result = f"GET app.windmill.dev/api/w/team/jobs_u/completed/get_result_maybe/{JOB}"
        p.refresh(s)
        assert not site.sent(result)  # nothing is asked before the user wants it
        assert "Polled 1 times" in page(do(p, s, "Poll Result"))
        site.table[result] = (503, "")
        p.refresh(s)  # one missed update does not take the page away
        assert "Polled 1 times" in page(p.shows[s])
        site.table[result] = {"completed": True, "success": False, "result": {"error": "Ой"}}
        view = p.refresh(s)
        assert "The job failed" in page(view) and "Ой" in page(view)
        asks = len(site.calls)
        p.refresh(s)
        assert len(site.calls) == asks
        # What was started last moves up.
        _, view = p.open("viewFlows")
        assert titles(view) == ["f/a/star ⭐️", "f/a/old", "f/a/new"]


def test_windmill_scripts_and_apps(data):
    site = windmill_site()
    with start("windmill", data, site, secrets=[WM_TOKEN]) as p:
        s, _ = p.open("viewScripts")
        view = add_workspace(p, s)
        assert titles(view) == ["u/me/script 📝"]
        do(p, s, "Open Script Form", "u/me/script 📝")
        assert "no inputs" in json.dumps(p.shows[s])
        do(p, s, "Submit Script")
        assert site.sent("POST app.windmill.dev/api/w/team/jobs")[-1][2] == {}
        site.table[f"GET app.windmill.dev/api/w/team/jobs_u/completed/get_result_maybe/{JOB}"] = {"completed": True, "success": True, "result": "# Готово"}
        assert "# Готово" in page(do(p, s, "Poll Result"))

        s, view = p.open("viewApps")
        assert titles(view) == ["u/me/app"] and "Open App Form" not in offers(p, s)
        do(p, s, "Open App", "u/me/app")
        assert opened(p) == "https://app.windmill.dev/apps/get/u/me/app"
        identity = [node["props"]["value"] for node in nodes(view["root"]) if node["type"] == "List.Dropdown.Item"]
        assert identity[0] == "All" and len(identity) == 2
        assert titles(choose(p, s, identity[1])) == ["u/me/app"]
        _, view = p.open("viewApps")
        assert items(view, "List.Dropdown")[0]["value"] == identity[1]  # the choice is remembered
        for down, title in ((401, ""), "Invalid Token"), ((500, ""), "Service Trouble"), ((200, "{}"), "Unreadable Answer"):
            site.down = down
            view = do(p, s, "Reload" if titles(p.shows[s]) else "Refresh")
            assert empty(view)[0] == title and items(view, "List.Dropdown")
        site.down = None
        assert titles(do(p, s, "Refresh")) == ["u/me/app"]


if __name__ == "__main__":
    run(globals())
