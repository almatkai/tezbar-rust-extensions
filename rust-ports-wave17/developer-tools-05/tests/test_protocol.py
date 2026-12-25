"""Protocol tests for the developer-tools-05 lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder and a PATH that holds only
the fake programs made here. The test build finds programs nowhere else, reads browser tabs from
the environment or a fake osascript, and never asks Windows for administrator rights.
"""
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
YES, NO = {"response": 1}, {"response": 0}
ASK, RETAIN, RELEASE = "host.dialog.confirm", "host.background.retain", "host.background.release"
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.openWithApp", "host.shell.reveal", "host.clipboard.write",
    "host.clipboard.pasteText", "host.settings.open", "host.notifications.show")}
WORKING[RETAIN] = lambda p: {"retained": True, "key": p["key"]}
WORKING[RELEASE] = lambda p: {"retained": False, "key": p["key"]}


def folders(data):
    data = Path(data).resolve()
    found = data / "home", data / "bin"
    for folder in found:
        folder.mkdir(parents=True, exist_ok=True)
    return found


@contextmanager
def start(slug, data, effects=None, origin=None, env=None):
    home, programs = folders(data)
    port = Port(BINS, LANE, slug, Path(data).resolve() / "store", {**WORKING, **(effects or {})})
    port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
    port.env |= {"PATH": str(programs), "HOME": str(home), "USERPROFILE": str(home), **(env or {})}
    if origin:
        port.env["TEZBAR_PORT_FIXTURE_ORIGIN"] = origin
    with port:
        yield port


def fake(path, code, state=None):
    """A real program that records its start and then runs `code`.

    `code` sees `args`, `state` (kept in `<name>.json`), `save()`, `say(text)` and `leave(code)`."""
    log, store = path.with_suffix(".log"), path.with_suffix(".json")
    log.mkdir(parents=True, exist_ok=True)
    store.write_text(json.dumps(state or {}), encoding="utf-8")
    code = f"""import json, os, sys, time
args = sys.argv[1:]
names = ("TEZBAR_TEST_ELEVATED", "NVM_HOME", "NVM_SYMLINK", "GH_HOST")
# A file for each start, because several programs can start at the same time.
with open(os.path.join({str(log)!r}, f"{{time.time_ns():020d}}-{{os.getpid()}}"), "w", encoding="utf-8") as file:
    json.dump(dict(args=args, env={{name: os.environ[name] for name in names if name in os.environ}}), file)
while True:
    try:
        with open({str(store)!r}, encoding="utf-8") as file:
            state = json.load(file)
        break
    except ValueError:
        time.sleep(0.02)  # Another start is writing it.
known = json.dumps(state)
def save():
    # Only a start that changes something writes, or it would undo the change of another one.
    global known
    if json.dumps(state) != known:
        known = json.dumps(state)
        with open({str(store)!r}, "w", encoding="utf-8") as file:
            file.write(known)
def say(text, to="stdout"):
    getattr(sys, to).buffer.write(text.encode())
    getattr(sys, to).buffer.flush()
def leave(code):
    sys.exit(code - (1 << 32) if code > 0x7fffffff else code)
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


def runs(path, *words):
    """The starts of a fake program whose arguments begin with these words."""
    found = [json.loads(f.read_text(encoding="utf-8")) for f in sorted(path.with_suffix(".log").iterdir())]
    return [r for r in found if r["args"][:len(words)] == list(words)]


def held(path):
    return json.loads(path.with_suffix(".json").read_text(encoding="utf-8"))


def edit(path, **changes):
    """Changes what a fake program will answer."""
    path.with_suffix(".json").write_text(json.dumps({**held(path), **changes}), encoding="utf-8")


def until(work, wanted, seconds=40):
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


def opened(port):
    return called(port, "host.shell.open")[-1]["target"]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def do(port, session, view, title, row=None, **values):
    """Runs the action called `title`, of the row called `row` if there is one."""
    return port.act(session, action(view, title, item(view, row) if row else None), **values)


def message(view):
    empty = items(view, "List.EmptyView")[0]
    return empty["title"], empty["description"]


def markdown(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def said(reply):
    return reply["effects"][0]["title"] if reply.get("effects") else reply.get("message") or ""


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def texts(props):
    return [a["text"] for a in props["accessories"]]


def facts(view):
    return {p["title"]: p["text"] for p in items(view, "Detail.Metadata.Label")}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def pick(port, session, view, value):
    """Chooses an entry of the dropdown beside the search field."""
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def loading(view):
    return view["root"]["props"].get("isLoading")


def finish(port, session, view):
    """The last screen of a running change."""
    if loading(view):
        view = until(lambda: port.refresh(session), lambda v: v.get("mode") == "view" and not loading(v))
    until(lambda: (port.refresh(session), len(called(port, RELEASE)) - len(called(port, RETAIN)))[1], lambda left: left == 0)
    return view


# ---------------------------------------------------------------- tmux-cheatsheet

def test_tmux_shows_the_keys_of_the_user(data):
    home, _ = folders(data)
    (home / ".tmux.conf").write_text("set -g prefix C-a\nunbind %\nbind | split-window -h\nsource ~/ещё.conf\n", encoding="utf-8")
    (home / "ещё.conf").write_text("bind -n M-Left select-pane -L\n", encoding="utf-8")
    with start("tmux-cheatsheet", data) as port:
        session, view = port.open("tmux-cheatsheet")
        assert len(titles(view)) == 62 and sections(view)[0] == "Sessions", len(titles(view))
        assert texts(item(view, "tmux split-window -h")) == ["Ctrl+A then |"]
        assert texts(item(view, "tmux select-pane -L")) == ["Ctrl+A then ← or Alt+←"]
        assert texts(item(view, "tmux kill-server")) == []
        view = port.search(session, "SPLITS right")
        assert titles(view) == ["tmux split-window -h"], titles(view)
        do(port, session, view, "Copy Command")
        assert copied(port) == "tmux split-window -h"
        do(port, session, view, "Paste to Terminal")
        assert called(port, "host.clipboard.pasteText") == [{"text": "tmux split-window -h"}]
        shown = do(port, session, view, "Show Details")
        assert facts(shown)["Keys"] == "Ctrl+A then |" and "ещё.conf" in facts(shown)["Configuration"], facts(shown)
        view = back(port, session, shown)
        assert len(titles(view)) == 62
        view = pick(port, session, view, "Copy and Paste")
        assert sections(view) == ["Copy and Paste"] and len(titles(view)) == 7, sections(view)
        for nothing in ("нет такого 🚀", "x" * 5000):
            assert message(port.search(session, nothing))[0] == "Nothing found"
        do(port, session, port.search(session, "нет"), "Set Another Prefix")
        assert called(port, "host.settings.open") == [{"section": "extensions"}]
        _, view = port.open("tmux-cheatsheet", preferences={"prefix": "C-Space"})
        assert texts(item(view, "tmux detach-client")) == ["Ctrl+Space then d"]


# ---------------------------------------------------------------- recent-excel

def test_recent_excel_lists_the_newest_first(data):
    home, _ = folders(data)
    sheets = home / "Документы" / "deep"
    sheets.mkdir(parents=True)
    for age, path in enumerate([sheets / "Отчёт 🚀.xlsx", sheets.parent / "old.XLS", sheets / "~$Отчёт.xlsx", sheets / "a.csv"]):
        path.write_text("x" * 2048, encoding="utf-8")
        os.utime(path, (1_700_000_000 - age * 1000,) * 2)
    with start("recent-excel", data) as port:
        session, view = port.open("search-recent-excel-sheets", preferences={"directories": "~/Документы, ~/gone"})
        assert titles(view) == ["Отчёт 🚀.xlsx", "old.XLS"] and "gone" in sections(view)[0], view
        assert texts(item(view, "old.XLS"))[0] == "2.0 KB"
        view = port.search(session, "отчёт")
        assert titles(view) == ["Отчёт 🚀.xlsx"]
        do(port, session, view, "Open")
        assert opened(port) == str(sheets / "Отчёт 🚀.xlsx")
        do(port, session, view, "Show in Folder")
        do(port, session, view, "Copy Path")
        assert called(port, "host.shell.reveal")[0]["path"] == copied(port) == opened(port)
        (sheets / "Отчёт 🚀.xlsx").unlink()
        port.act(session, action(view, "Open"), error="moved or deleted")
        assert message(do(port, session, view, "Refresh"))[0] == "Nothing found"
        assert titles(port.search(session, "")) == ["old.XLS"]
        _, view = port.open("search-recent-excel-sheets", preferences={"directories": "~/gone"}, arguments={"folderPath": str(sheets.parent)})
        assert titles(view) == ["old.XLS"], view
        _, view = port.open("search-recent-excel-sheets", arguments={"folderPath": "~/gone"})
        assert message(view)[0] == "The folder cannot be opened", view
        session, view = port.open("search-recent-excel-sheets")
        assert message(view)[0] == "No folders chosen"
        do(port, session, view, "Choose Folders")
        assert called(port, "host.settings.open")


# ---------------------------------------------------------------- create-link

TABS = [
    {"browser": "Google Chrome", "title": "Привет [мир] 🚀", "url": "https://h.org/a_(b)?x=1&y=2", "id": "7"},
    {"browser": "Google Chrome", "title": "", "url": "http://b.org/", "id": "8"},
    {"browser": "Firefox", "title": "Settings", "url": "about:config", "id": "9"},
]


def browser(data, tabs):
    """The environment in which the browsers show these tabs. `None` means that they refuse."""
    if WINDOWS:
        return {"TEZBAR_PORT_FIXTURE_TABS": "" if tabs is None else json.dumps(tabs)}, None
    tools = FakeTools(data)
    answer = "sys.exit(1)" if tabs is None else f"print({json.dumps(json.dumps({'tabs': tabs, 'refused': ''}))})"
    tools.put("osascript", answer)
    return tools.env, tools


def test_links_to_the_page_in_front(data):
    env, _ = browser(data, TABS)
    with start("create-link", data, env=env) as port:
        for command, preferences, link in [
            ("copy-plain-text", {}, "https://h.org/a_(b)?x=1&y=2"),
            ("copy-html", {}, '<a href="https://h.org/a_(b)?x=1&amp;y=2">Привет [мир] 🚀</a>'),
            ("copy-markdown", {}, "[Привет \\[мир\\] 🚀](https://h.org/a_%28b%29?x=1&y=2)"),
            ("copy-custom", {}, "https://h.org/a_(b)?x=1&y=2"),
            ("copy-custom", {"customFormat": "{id}: {title} {favicon} {else}"}, "7: Привет [мир] 🚀 https://h.org/favicon.ico {else}"),
        ]:
            _, reply = port.open(command, preferences=preferences)
            assert copied(port) == link, (command, copied(port))
            assert "Привет" in said(reply), reply
        port.open("copy-custom", preferences={"customFormat": ""}, error="No custom format")


def test_tabs_are_listed_and_copied(data):
    env, tools = browser(data, TABS)
    with start("create-link", data, env=env) as port:
        session, view = port.open("show-tabs", preferences={"defaultCopyFormat": "markdown"})
        assert titles(view) == ["Привет [мир] 🚀", "http://b.org/"], view
        names = {a["id"]: a["title"] for a in view["actions"]}
        first = [names[key] for key in items(view)[0]["actionIds"]]
        assert first[:5] == ["Copy as Markdown", "Copy as HTML", "Copy as Plain Text", "Copy as Custom", "Open in Browser"], first
        do(port, session, view, "Copy as Markdown", "http://b.org/")
        assert copied(port) == "[http://b\\.org/](http://b.org/)" or copied(port) == "[](http://b.org/)", copied(port)
        do(port, session, view, "Open in Browser", "http://b.org/")
        assert opened(port) == "http://b.org/"
        assert titles(pick(port, session, view, "b.org")) == ["http://b.org/"]
        assert message(port.search(session, "мир"))[0] == "Nothing found"
        view = pick(port, session, port.search(session, "мир"), "")
        assert titles(view) == ["Привет [мир] 🚀"]
        if tools:
            assert tools.calls("osascript")[0][-1] == "all"
            tools.put("osascript", "sys.exit(1)")
            assert "Automation" in message(do(port, session, view, "Refresh"))[1]
            tools.put("osascript", f"print({json.dumps(json.dumps({'tabs': TABS[:1]}))})")
            assert titles(do(port, session, port.search(session, ""), "Refresh")) == ["Привет [мир] 🚀"]


def test_browsers_without_pages(data):
    env, _ = browser(data / "none", TABS[2:])
    with start("create-link", data / "none", env=env) as port:
        port.open("copy-html", error="No open web page")
        assert message(port.open("show-tabs")[1])[0] == "No tabs found"
    env, _ = browser(data / "refused", None)
    with start("create-link", data / "refused", env=env) as port:
        port.open("copy-markdown", error="browser")
        assert message(port.open("show-tabs")[1])[0] == "The tabs cannot be shown"


def test_slack_links_get_a_title(data):
    _, programs = folders(data)
    github = fake(programs / "gh", 'say(state["title"]) if state["title"] else sys.exit(4)', {"title": "Закрытый запрос\n"})
    pages = {"/ok": (200, "<html><head><title>Кот &amp; пёс 🐈</title></head>" + "x" * 3_000_000), "/broken": (503, "no")}
    clipboard = {"text": ""}
    effects = {"host.clipboard.read": lambda _: {"text": clipboard["text"]}}
    with web(lambda method, host, path, *_: pages.get(path, (404, ""))) as (origin, seen), start("create-link", data, effects, origin) as port:
        def slack(text, **more):
            clipboard["text"] = text
            reply = port.open("copy-clipboard-for-slack", **more)[1]
            return said(reply) if reply else None

        assert "Кот & пёс 🐈" in slack(" https://b.org/ok?a=1&b=2 ")
        written = called(port, "host.clipboard.write")[-1]
        assert written == {"text": "https://b.org/ok?a=1&b=2", "html": '<a href="https://b.org/ok?a=1&amp;b=2">Кот &amp; пёс 🐈</a>'}, written
        assert "without a title" in slack("https://b.org/broken") and "503" in slack("https://b.org/broken")
        assert called(port, "host.clipboard.write")[-1] == {"text": "https://b.org/broken"}
        pages["/broken"] = (200, '<meta property="og:title" content="Снова">')
        assert "Снова" in slack("https://b.org/broken")
        asked = len(seen)
        assert "Закрытый запрос" in slack("https://github.com/a/b/pull/12")
        assert len(seen) == asked and runs(github)[-1]["args"][:5] == ["pr", "view", "12", "--repo", "a/b"]
        assert runs(github)[-1]["env"]["GH_HOST"] == "github.com"
        # Without a signed-in gh the public page is read.
        edit(github, title="")
        pages["/a/b/pull/12"] = (200, "<title>Публичный</title>")
        assert "Публичный" in slack("https://github.com/a/b/pull/12")
        before = len(called(port, "host.clipboard.write"))
        for wrong in ("", "привет 🚀", "file:///etc/passwd", "https://a.b/c d", "https://u:p@a.b"):
            slack(wrong, error="no web address")
        assert len(called(port, "host.clipboard.write")) == before


# ---------------------------------------------------------------- youtrack

ACCOUNT = {"instance": "https://demo.youtrack.cloud/", "token": "perm:secret"}


def issue(number, summary, state="Open", resolved=None):
    return {"idReadable": f"DEMO-{number}", "summary": summary, "updated": 1_700_000_000_000, "resolved": resolved, "project": {"id": "0-1"},
            "customFields": [{"name": "State", "value": {"name": state}}, {"name": "Priority", "value": {"name": "Major"}}]}


class YouTrack:
    """A small YouTrack server that records what is changed."""

    def __init__(self):
        self.down, self.sent = False, []
        self.issues = [issue(1, "Кнопка не работает 🚀"), issue(2, "Second *one*", "Fixed", 1_700_000_000_000)]

    def __call__(self, method, host, path, query, headers, body):
        assert host == "demo.youtrack.cloud" and path.startswith("/api/"), (host, path)
        assert {name.lower(): value for name, value in headers.items()}["authorization"] == "Bearer perm:secret"
        if self.down:
            return 503, "<html>maintenance</html>"
        path, asked = unquote(path)[5:], {key: value[0] for key, value in parse_qs(query).items()}
        data = json.loads(body) if body else None
        if (method, path) == ("GET", "issues"):
            if asked["query"].endswith(":"):
                return 400, {"error": "bad_request", "error_description": "Can't parse"}
            words = asked["query"].lower()
            found = self.issues if words.startswith("for: me") else [i for i in self.issues if words in i["summary"].lower()]
            return 200, found[:int(asked["$top"])]
        if path == "search/assist":
            end = data["caret"]
            return 200, {"suggestions": [{"completionStart": end, "completionEnd": end, "option": "Open", "prefix": " ", "suffix": "", "description": "Состояние", "group": "State"}]}
        if (method, path) == ("GET", "issues/DEMO-1"):
            return 200, {**self.issues[0], "description": "Текст ![](shot.png)", "created": 1_700_000_000_000, "reporter": {"fullName": "Аня"},
                         "tags": [{"name": "ui"}, {"name": "веб"}], "attachments": [{"name": "shot.png", "url": "/api/files/8-1?sign=x"}]}
        if path == "issues/DEMO-1/comments":
            old = [{"id": f"4-{n}", "text": f"old {n}", "created": 1, "author": {"login": "x"}} for n in range(100)]
            last = [{"id": "4-500", "text": "Последний 🚀", "created": 1_700_000_000_000, "author": {"fullName": "Борис"}}, {"id": "4-501", "text": "gone", "deleted": True}]
            return 200, [old, last][int(asked["$skip"]) // 100]
        if path == "issues/DEMO-2/comments":
            return 200, []
        if path == "admin/projects":
            return 200, [{"id": "0-1", "name": "Демо", "shortName": "DEMO"}][:int(asked["$top"])]
        if path == "admin/projects/DEMO":
            return 200, {"id": "0-1", "name": "Демо", "shortName": "DEMO"}
        if path == "admin/projects/0-1/timeTrackingSettings/workItemTypes":
            return 200, [{"id": "7-1", "name": "Разработка"}]
        if path == "tags":
            return 200, [{"id": "6-0", "name": "Star"}, {"id": "6-1", "name": "веб"}]
        if path == "commands/assist":
            good = data["query"] == "State Fixed"
            return 200, {"commands": [{"error": not good, "description": "Set State to <b>Fixed</b>" if good else "Command expected"}]}
        if method == "GET":
            return 404, {"error": "Not Found", "error_description": "Entity not found"}
        self.sent.append((method, path, data))
        if (method, path) == ("DELETE", "issues/DEMO-2"):
            self.issues.pop()
        if path == "commands":
            self.issues[0] = issue(1, self.issues[0]["summary"], "Fixed", 1)
        return 200, {"idReadable": "DEMO-3", "id": "1"} if path == "issues" else ""


def test_youtrack_issues_are_found_and_read(data):
    server = YouTrack()
    with web(server) as (origin, seen), start("youtrack", data, origin=origin) as port:
        session, view = port.open("browse", preferences=ACCOUNT)
        assert titles(view) == ["Кнопка не работает 🚀", "Second *one*"] and sections(view) == ["2 Issues"], view
        assert texts(items(view)[1])[:2] == ["Fixed", "Major"] and items(view)[1]["icon"] == "CheckmarkCircle"
        view = port.search(session, "кнопка")
        assert titles(view) == ["кнопка Open", "Кнопка не работает 🚀"], titles(view)
        view = do(port, session, view, "Apply Search Suggestion", "кнопка Open")
        assert view["root"]["props"]["searchText"] == "кнопка Open", view
        assert port.search(session, "кнопка Open").get("mode") != "view"
        assert titles(port.search(session, "State:")) == ["State: Open"]
        server.down = True
        view = port.search(session, "кнопка")
        assert "503" in message(view)[1] and view["root"]["type"] == "List", view
        server.down = False
        view = do(port, session, view, "Refresh")
        shown = do(port, session, view, "Show Details", "Кнопка не работает 🚀")
        assert "![shot.png](https://demo.youtrack.cloud/api/files/8-1?sign=x)" in markdown(shown), markdown(shown)
        assert facts(shown)["Tags"] == "ui, веб" and facts(shown)["Reporter"] == "Аня" and facts(shown)["State"] == "Open", facts(shown)
        do(port, session, shown, "Copy ID")
        assert copied(port) == "DEMO-1"
        do(port, session, shown, "Copy Link")
        do(port, session, shown, "Open in Browser")
        assert copied(port) == opened(port) == "https://demo.youtrack.cloud/issue/DEMO-1"
        comment = do(port, session, shown, "Show Last Comment")
        assert markdown(comment) == "Последний 🚀" and facts(comment)["Author"] == "Борис", comment
        do(port, session, comment, "Copy Link")
        assert copied(port).endswith("/issue/DEMO-1#focus=Comments-4-500.0-0")
        assert "кнопка" in view["root"]["props"]["searchText"] and titles(back(port, session, comment)) == titles(view)
        assert "perm:secret" not in json.dumps([view, shown, comment, port.calls]) and not server.sent


def test_youtrack_issues_are_changed(data):
    server, answer = YouTrack(), [NO]
    with web(server) as (origin, seen), start("youtrack", data, {ASK: lambda _: answer[0]}, origin) as port:
        session, view = port.open("browse", preferences=ACCOUNT)
        assert "no comments" in said(do(port, session, view, "Show Last Comment", "Second *one*"))
        do(port, session, view, "Delete Issue", "Second *one*")
        assert not server.sent
        form = do(port, session, view, "Add Work", "Second *one*")
        assert titles(form, "Form.Dropdown.Item") == ["No type", "Разработка"]
        port.act(session, action(form, "Add Work"), error="Type the time", date="2026-01-31", time="скоро")
        port.act(session, action(form, "Add Work"), error="Type the date", date="31.01", time="1h")
        view = do(port, session, form, "Add Work", date="2026-01-31", time="1h15m", workTypeId="7-1", comment="Готово 🚀")
        assert server.sent.pop() == ("POST", "issues/DEMO-2/timeTracking/workItems", {
            "duration": {"presentation": "1h 15m"}, "date": 1769817600000, "text": "Готово 🚀", "type": {"id": "7-1"}}), server.sent
        form = do(port, session, view, "Apply Command", "Кнопка не работает 🚀")
        port.act(session, action(form, "Apply Command"), error="Type a command", command=" ")
        form = do(port, session, form, "Check Command", command="нет", comment="c", silent=True)
        fields = {p["id"]: p for p in items(form, "Form.TextField") + items(form, "Form.TextArea")}
        assert fields["command"]["error"] == "Command expected" and fields["command"]["defaultValue"] == "нет", form
        form = do(port, session, form, "Check Command", command="State Fixed", comment="c", silent=True)
        assert any("Set State to Fixed" in p["text"] for p in items(form, "Form.Description")) and not server.sent
        view = do(port, session, form, "Apply Command", command="State Fixed", comment="Да", silent=False)
        assert server.sent.pop() == ("POST", "commands", {"issues": [{"idReadable": "DEMO-1"}], "query": "State Fixed", "comment": "Да", "silent": False})
        assert texts(items(view)[0])[0] == "Fixed" and "DEMO-1" in said(view)
        answer[0] = YES
        view = do(port, session, view, "Delete Issue", "Second *one*")
        assert [c[:2] for c in server.sent] == [("DELETE", "issues/DEMO-2")] and titles(view) == ["Кнопка не работает 🚀"]


def test_youtrack_issues_are_created(data):
    server = YouTrack()
    with web(server) as (origin, seen), start("youtrack", data, origin=origin) as port:
        server.down = True
        session, view = port.open("create", preferences=ACCOUNT)
        assert "503" in markdown(view)
        server.down = False
        form = do(port, session, view, "Try Again")
        assert titles(form, "Form.Dropdown.Item") == ["Демо (DEMO)"] and titles(form, "Form.TagPicker.Item") == ["веб"], form
        port.act(session, action(form, "Create Issue"), error="type a summary", projectId="0-1", summary=" ")
        assert not server.sent
        view = do(port, session, form, "Create Issue", projectId="0-1", summary="Новая 🚀", description="Текст", tags=["6-1"])
        assert server.sent == [("POST", "issues", {"summary": "Новая 🚀", "description": "Текст", "project": {"id": "0-1"}, "tags": [{"id": "6-1", "name": "веб"}]})]
        do(port, session, view, "Copy Link")
        assert copied(port) == "[DEMO-3](https://demo.youtrack.cloud/issue/DEMO-3)"
        do(port, session, view, "Open in Browser")
        assert opened(port) == "https://demo.youtrack.cloud/issue/DEMO-3"
        assert items(do(port, session, view, "Create Another Issue"), "Form.TextField")[0]["id"] == "summary"
        chosen = {**ACCOUNT, "mode": "favorite", "favorite": "DEMO, NONE"}
        _, form = port.open("create", preferences=chosen)
        assert "NONE" in items(form, "Form.Description")[0]["text"] and titles(form, "Form.Dropdown.Item") == ["Демо (DEMO)"]
        _, view = port.open("create", preferences={**chosen, "favorite": ""})
        assert "favorite project IDs" in markdown(view)


def test_youtrack_without_settings(data):
    with start("youtrack", data) as port:
        session, view = port.open("browse")
        assert "permanent token" in message(view)[1]
        do(port, session, view, "Open Settings")
        assert called(port, "host.settings.open")
        assert "not valid" in message(port.open("browse", preferences={"instance": "ftp://x", "token": "a"})[1])[1]
        assert "permanent token" in markdown(port.open("create")[1])


def test_youtrack_shows_many_issues_in_parts(data):
    server = YouTrack()
    server.issues = [issue(n, f"Issue {n}") for n in range(1, 251)]
    with web(server) as (origin, seen), start("youtrack", data, origin=origin) as port:
        session, view = port.open("browse", preferences={**ACCOUNT, "maxIssues": "500"})
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"], sections(view)
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(titles(view)) == 200
        view = do(port, session, view, "Show More Issues", "Issue 1")
        assert len(titles(view)) == 250 and not view["root"]["props"]["pagination"]["hasMore"]


# ---------------------------------------------------------------- node-version-manager

NVM_EXE = '''
have = state["installed"]
if args[0] == "list":
    say("\\r\\n" + "".join(f"  {'*' if v == state['default'] else ' '} {v}{' (Currently using 64-bit executable)' if v == state['default'] else ''}\\r\\n" for v in have))
elif args[0] == "install":
    version = {"22": "22.1.0"}.get(args[1], args[1])
    if version.startswith("99"):
        say("Version 99 is not available.")
    else:
        have.insert(0, version)
        say(f"Downloading node.js version {version}... Complete")
elif args[0] == "uninstall":
    have.remove(args[1])
elif args[0] == "use":
    state["default"] = args[1]
save()
'''

# Only words of the shell itself, because the PATH of a test has no other programs.
NVM_SH = '''
nvm() {
  local version kept="" list
  list=$(<"$NVM_DIR/installed")
  case "$1" in
    ls) for version in $list; do echo "        v$version"; done ;;
    version) echo "v$(<"$NVM_DIR/default")" ;;
    install)
      case "$2" in 22) version=22.1.0 ;; 99) echo "Version '99' not found" >&2; return 3 ;; *) version="${2#v}" ;; esac
      echo "$version $list" > "$NVM_DIR/installed"
      echo "Now using node v$version" ;;
    uninstall)
      for version in $list; do [ "v$version" = "$2" ] || kept="$kept $version"; done
      echo "$kept" > "$NVM_DIR/installed" ;;
    alias) echo "${3#v}" > "$NVM_DIR/default" ;;
  esac
}
'''


def test_nvm_versions_are_changed(data):
    home, programs = folders(data)
    env = {}
    if WINDOWS:
        nvm = fake(programs / "nvm", NVM_EXE, {"installed": ["20.9.0", "18.17.0"], "default": "18.17.0"})
        (programs / "settings.txt").write_text("root: C:\\nvm\r\npath: C:\\fake node\r\n", encoding="utf-8")
    else:
        folder = home / ".nvm"
        folder.mkdir()
        for name, text in {"nvm.sh": NVM_SH, "installed": "18.17.0 20.9.0", "default": "18.17.0"}.items():
            (folder / name).write_text(text, encoding="utf-8")
        env = FakeTools(data, bash='import os\nos.execv("/bin/bash", ["bash", *sys.argv[1:]])').env
    answer = [NO]
    use = {"preferences": {"versionManager": "nvm"}}
    with start("node-version-manager", data, {ASK: lambda _: answer[0]}, env=env) as port:
        session, view = port.open("list", **use)
        assert titles(view) == ["v20.9.0", "v18.17.0"] and texts(item(view, "v18.17.0")) == ["Default"], view
        view = finish(port, session, do(port, session, view, "Make Default", "v20.9.0"))
        assert "Node.js 20.9.0 is the default now" in markdown(view), markdown(view)
        view = do(port, session, view, "Back to List")
        assert texts(item(view, "v20.9.0")) == ["Default"]
        do(port, session, view, "Uninstall", "v18.17.0")
        assert len(called(port, RETAIN)) == 1
        answer[0] = YES
        view = finish(port, session, do(port, session, view, "Uninstall", "v18.17.0"))
        assert titles(do(port, session, view, "Back to List")) == ["v20.9.0"]
        session, form = port.open("install", **use)
        for wrong in ("", "-g", "20; reboot", "двадцать"):
            port.act(session, action(form, "Install"), error="Type a version", version=wrong)
        view = finish(port, session, do(port, session, form, "Install", version=" 22 "))
        assert "Node.js 22.1.0 is installed" in markdown(view), markdown(view)
        form = do(port, session, view, "Back to List")
        view = finish(port, session, do(port, session, form, "Install", version="99"))
        assert "failed" in markdown(view) and "Version" in markdown(view), markdown(view)
        assert "22.1.0" in said(port.open("default", arguments={"version": "22"}, **use)[1])
        port.open("default", arguments={"version": "7"}, error="is not installed", **use)
        session, view = port.open("list", **use)
        assert texts(item(view, "v22.1.0")) == ["Default"] and not called(port, "host.notifications.show")
        if WINDOWS:
            assert runs(nvm)[-1]["env"]["NVM_SYMLINK"] == "C:\\fake node" and runs(nvm)[-1]["env"]["NVM_HOME"] == str(programs)
        # Without the manager the command says how to go on.
        nvm.unlink() if WINDOWS else (home / ".nvm" / "nvm.sh").unlink()
        view = do(port, session, view, "Refresh")
        assert message(view)[0] == "Set up your version manager" and "was not found" in message(view)[1]
        do(port, session, view, "Open Website")
        assert "nvm" in opened(port)


FNM = '''
if args[0] == "list":
    say("".join(f"* v{v}{' default' if v == state['default'] else ''}\\n" for v in state["installed"]) + "* system\\n")
elif args[0] == "install":
    say("Installing Node\\n", "stderr")
    time.sleep(state.get("slow", 0))
    state["installed"].append(args[1].lstrip("v"))
    save()
'''
RELEASES = [
    {"version": "v24.1.0", "date": "2026-02-01", "lts": False},
    {"version": "v20.9.0", "date": "2023-10-24", "lts": "Iron"},
    {"version": "v20.10.0", "date": "2023-11-22", "lts": "Iron"}, {"version": 7},
]


def test_released_versions_are_installed(data):
    _, programs = folders(data)
    fnm = fake(programs / "fnm", FNM, {"installed": ["20.9.0"], "default": "20.9.0"})
    answers = [(500, "no"), (200, "<html>"), (200, RELEASES)]
    use = {"preferences": {"versionManager": "fnm"}}
    with web(lambda method, host, path, *_: answers[0]) as (origin, seen), start("node-version-manager", data, {ASK: YES}, origin) as port:
        session, view = port.open("list-remote", **use)
        assert message(view)[0] == "The versions cannot be shown" and "500" in message(view)[1], view
        answers.pop(0)
        assert "invalid JSON" in message(do(port, session, view, "Refresh"))[1]
        answers.pop(0)
        session, view = port.open("list-remote", **use)
        assert seen[-1][1:3] == ("nodejs.org", "/dist/index.json")
        assert titles(view) == ["v24.1.0", "v20.10.0", "v20.9.0"] and texts(item(view, "v20.9.0")) == ["LTS Iron", "2023-10-24", "Installed"], view
        view = port.search(session, "iron")
        assert titles(view) == ["v20.10.0", "v20.9.0"]
        do(port, session, view, "Open Documentation", "v20.10.0")
        assert opened(port) == "https://nodejs.org/docs/v20.10.0/api/"
        do(port, session, view, "Copy Version", "v20.10.0")
        assert copied(port) == "20.10.0"
        edit(fnm, slow=1)
        view = do(port, session, view, "Install", "v20.10.0")
        assert loading(view) and "goes on when you close" in markdown(view), view
        port.act(session, action(do(port, session, view, "Leave It Running"), "Install", None), error="not finished yet")
        port.dispose(session)
        # Nobody looks, so a notification tells the end.
        until(lambda: (port.open("install", **use), called(port, "host.notifications.show"))[1], bool)
        assert called(port, "host.notifications.show")[0]["body"] == "Node.js 20.10.0 is installed"
        assert held(fnm)["installed"] == ["20.9.0", "20.10.0"]
        # A cancelled installation ends with its program.
        edit(fnm, slow=60)
        session, form = port.open("install", **use)
        view = do(port, session, form, "Install", version="24.1.0")
        until(lambda: runs(fnm, "install", "24.1.0"), bool)
        view = finish(port, session, do(port, session, port.refresh(session), "Cancel"))
        assert "Cancelled" in markdown(view), markdown(view)
        assert held(fnm)["installed"] == ["20.9.0", "20.10.0"]


def test_node_needs_a_version_manager(data):
    with start("node-version-manager", data) as port:
        session, view = port.open("list")
        assert "Choose NVM, FNM or Brew" in message(view)[1]
        do(port, session, view, "Open Settings")
        assert called(port, "host.settings.open")
        port.open("default", arguments={"version": "20"}, error="Choose a version manager")
        for manager in ("nvm", "fnm", "brew"):
            _, view = port.open("list-remote", preferences={"versionManager": manager})
            wanted = "does not exist on Windows" if WINDOWS and manager == "brew" else "was not found"
            assert wanted in message(view)[1], view


BREW = '''
from pathlib import Path
prefix = Path(state["prefix"])
if args == ["--prefix"]:
    say(str(prefix) + "\\n")
elif args[0] == "list":
    say("git 2.44.0\\n" + "".join(f"{n} {v}\\n" for n, v in state["installed"].items()))
elif args[0] == "search":
    say("node\\nnode@18\\nnode@20\\nnode@22\\nnode-build\\n")
elif args[0] == "install":
    if args[-1] == "node@99":
        say('No available formula with the name "node@99".', "stderr"); sys.exit(1)
    state["installed"][args[-1]] = "22.1.0_1"; save()
elif args[0] == "uninstall":
    del state["installed"][args[-1]]; save()
elif args[0] == "link":
    link = prefix / "bin" / "node"
    link.unlink(missing_ok=True)
    link.symlink_to(f"../Cellar/{args[-1]}/1/bin/node")
'''


@mac_only
def test_homebrew_formulas(data):
    _, programs = folders(data)
    prefix = data.resolve() / "brew"
    (prefix / "bin").mkdir(parents=True)
    brew = fake(programs / "brew", BREW, {"prefix": str(prefix), "installed": {"node": "24.1.0", "node@20": "20.9.0"}})
    use = {"preferences": {"versionManager": "brew"}}
    with start("node-version-manager", data, {ASK: YES}) as port:
        assert "20.9.0" in said(port.open("default", arguments={"version": "20"}, **use)[1])
        session, view = port.open("list", **use)
        assert titles(view) == ["v24.1.0", "v20.9.0"] and texts(item(view, "v20.9.0")) == ["Default"], view
        view = finish(port, session, do(port, session, view, "Uninstall", "v24.1.0"))
        assert "node" not in held(brew)["installed"], markdown(view)
        session, view = port.open("list-remote", **use)
        assert titles(view) == ["node", "node@22", "node@20", "node@18"] and texts(item(view, "node@20")) == ["Installed"], view
        view = finish(port, session, do(port, session, view, "Install", "node@22"))
        assert "22.1.0 is installed" in markdown(view), markdown(view)
        session, form = port.open("install", **use)
        view = finish(port, session, do(port, session, form, "Install", version="99"))
        assert "No available formula" in markdown(view)


# ---------------------------------------------------------------- laravel-valet

VALET = '''
from pathlib import Path
home = Path(os.environ["HOME"]) / ".config" / "valet"
if state.get("password"):
    say("sudo: a password is required", "stderr"); sys.exit(1)
verb, *rest = args
if verb == "secure":
    (home / "Certificates").mkdir(exist_ok=True)
    (home / "Certificates" / f"{rest[0]}.test.crt").touch()
elif verb == "unsecure":
    (home / "Certificates" / f"{rest[0]}.test.crt").unlink()
elif verb == "stop":
    (home / "valet.sock").unlink()
else:
    (home / "valet.sock").touch()
say(f"{verb} \\u001b[32mdone\\u001b[0m\\n")
'''


@mac_only
def test_valet_sites_and_services(data):
    home, _ = folders(data)
    answer = [NO]
    apps = [{"name": "PhpStorm", "path": "/Applications/PhpStorm.app"}, {"name": "Zed", "path": "/Applications/Zed.app"}]
    with start("laravel-valet", data, {ASK: lambda _: answer[0], "host.apps.list": apps}) as port:
        session, view = port.open("index")
        assert message(view)[0] == "Laravel Valet is not set up"
        settings = home / ".config" / "valet"
        for folder in (home / "Код" / "shop", home / "Код" / "Блог", settings / "Log", home / ".composer" / "vendor" / "bin"):
            folder.mkdir(parents=True)
        (settings / "config.json").write_text(json.dumps({"tld": "test", "paths": [str(home / "Код")]}), encoding="utf-8")
        (home / "Код" / "shop" / "README.md").write_text("# Магазин 🚀", encoding="utf-8")
        (settings / "Log" / "nginx-error.log").write_text("старая\nпервая строка\n", encoding="utf-8")
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["Start Valet", "Restart Valet", "View Logs", "shop.test", "Блог.test"], titles(view)
        port.act(session, action(view, "Start Valet"), error="was not found")
        valet = fake(home / ".composer" / "vendor" / "bin" / "valet", VALET)
        view = finish(port, session, do(port, session, view, "Start Valet"))
        assert "Valet is running" in markdown(view) and "start done" in markdown(view), markdown(view)
        view = do(port, session, view, "Back to List")
        assert titles(view)[0] == "Stop Valet"
        do(port, session, view, "Stop Valet")
        assert len(runs(valet)) == 1
        do(port, session, view, "Open in Browser", "shop.test")
        assert opened(port) == "http://shop.test/"
        do(port, session, view, "Show in Finder", "shop.test")
        assert called(port, "host.shell.reveal")[0]["path"] == str(home / "Код" / "shop")
        view = finish(port, session, do(port, session, view, "Secure Site", "shop.test"))
        assert "shop uses HTTPS now" in markdown(view)
        view = do(port, session, view, "Back to List")
        assert texts(item(view, "shop.test")) == ["Secured"]
        view = finish(port, session, do(port, session, view, "Unsecure Site", "shop.test"))
        assert [r["args"] for r in runs(valet)] == [["start"], ["secure", "shop"], ["unsecure", "shop"]]
        edit(valet, password=True)
        view = do(port, session, view, "Back to List")
        view = finish(port, session, do(port, session, view, "Restart Valet", "Restart Valet"))
        assert "valet trust" in markdown(view), markdown(view)
        edit(valet, password=False)
        answer[0] = YES
        view = do(port, session, view, "Back to List")
        view = finish(port, session, do(port, session, view, "Stop Valet", "Stop Valet"))
        view = do(port, session, view, "Back to List")
        assert titles(view)[0] == "Start Valet"
        assert titles(port.search(session, "блог")) == ["Блог.test"]
        assert message(port.search(session, "🚀"))[0] == "Nothing found"
        view = port.search(session, "")
        shown = do(port, session, view, "Show Details", "shop.test")
        assert markdown(shown) == "# Магазин 🚀" and facts(shown)["Folder"] == "~/Код/shop", shown
        listed = do(port, session, shown, "Open With")
        assert titles(listed) == ["PhpStorm", "Zed"]
        listed = port.search(session, "zed")
        do(port, session, listed, "Open")
        assert called(port, "host.shell.openWithApp") == [{"path": str(home / "Код" / "shop"), "appPath": "/Applications/Zed.app"}]
        view = back(port, session, listed)
        logs = do(port, session, view, "View Logs", "View Logs")
        assert titles(logs) == ["php-fpm", "nginx", "mailhog", "redis"]
        assert "does not exist yet" in markdown(do(port, session, logs, "View Log", "redis"))
        session, view = port.open("index")
        logs = do(port, session, view, "View Logs", "View Logs")
        log = do(port, session, logs, "View Log", "nginx")
        assert "первая строка" in markdown(log) and port.refresh(session).get("mode") != "view"
        with open(settings / "Log" / "nginx-error.log", "a", encoding="utf-8") as file:
            file.write("вторая строка\n")
        assert "вторая строка" in markdown(port.refresh(session))


# ---------------------------------------------------------------- winget

WINGET = r'''
def option(name):
    return args[args.index(name) + 1] if name in args else None
def table(head, rows):
    sizes = [max(len(row[i]) for row in [head, *rows]) + 1 for i in range(len(head))]
    line = lambda row: "".join(text.ljust(size) for text, size in zip(row, sizes)).rstrip() + "\r\n"
    return line(head) + "-" * sum(sizes) + "\r\n" + "".join(map(line, rows))
verb, name = " ".join(args[:2 if args[0] == "pin" else 1]), option("--id")
codes = state["codes"].get(f"{verb} {name}") or [0]
code = codes.pop(0)
save()
if code > 0xffff:
    say("It failed.\r\n"); leave(code)
elif code:
    say(f"Installer failed with exit code: {code}\r\n"); leave(0x8A150006)
have, updates, catalog = state["installed"], state["updates"], state["catalog"]
if verb == "list":
    say(" - \r \\ \r" + table(["Name", "Id", "Version", "Available", "Source"], [[n, i, v, updates.get(i, ""), "winget"] for i, (n, v) in have.items()]))
elif verb == "upgrade" and "--all" in args:
    for i in [i for i in updates if i not in state["stuck"]]:
        have[i][1] = updates.pop(i)
elif verb == "upgrade" and not name:
    def rows(named):
        return [[have[i][0], i, have[i][1], v, "winget"] for i, v in updates.items() if (i in state["named"]) == named]
    head = ["Name", "Id", "Version", "Available", "Source"]
    if rows(False):
        say(table(head, rows(False)) + "1 upgrades available.\r\n\r\n")
    if rows(True):
        say("The following packages have an upgrade available, but require explicit targeting for upgrade:\r\n" + table(head, rows(True)))
    if not updates:
        say("No installed package found matching input criteria.\r\n"); leave(0x8A150014)
elif verb == "upgrade":
    have[name][1] = updates.pop(name)
elif verb == "search":
    time.sleep(state.get("slow", 0))
    say(table(["Name", "Id", "Version", "Match", "Source"], [[n, i, v, "", "winget"] for i, (n, v) in catalog.items()]))
elif verb == "show" and "--versions" in args:
    say("Found x [y]\r\nVersion\r\n-------\r\n" + "".join(v + "\r\n" for v in state["versions"]))
elif verb == "show":
    say(f"Found {catalog[name][0]} [{name}]\r\nVersion: {catalog[name][1]}\r\nPublisher: Игорь\r\nHomepage: https://www.7-zip.org/\r\nDescription:\r\n  Архиватор\r\n  с *высоким* сжатием\r\n")
elif verb == "install":
    have[name] = [catalog[name][0], option("--version") or catalog[name][1]]
elif verb == "uninstall":
    del have[name]
elif verb == "pin add":
    state["pins"].append(name)
elif verb == "pin remove":
    state["pins"].remove(name)
elif verb == "pin list":
    if state["pins"]:
        say(table(["Name", "Id", "Version", "Source", "Pin type"], [["x", i, "1", "winget", "Blocking"] for i in state["pins"]]))
elif verb == "export":
    packages = [{"PackageIdentifier": i} for i in have]
    with open(option("--output"), "w", encoding="utf-8") as file:
        json.dump({"Sources": [{"Packages": packages}]}, file)
    say("Installed package is not available from any source: x\r\n"); leave(0x8A150014)
save()
'''


def winget(data, **state):
    usual = {
        "installed": {"Git.Git": ["Git", "2.44.0"], "A.Note": ["Блокнот", "1.0"], "C.Chat": ["Chat", "5"], "Microsoft.AppInstaller": ["App Installer", "1.28"]},
        "updates": {"Git.Git": "2.45.0", "C.Chat": "6"}, "named": ["C.Chat"], "stuck": [], "pins": [], "codes": {}, "versions": ["24.09", "23.01"],
        "catalog": {"7zip.7zip": ["7-Zip", "24.09"], "Git.Git": ["Git", "2.45.0"], "G.Desktop": ["GitHub Desktop", "3"], "N.Zip": ["Архив 7zip", "1"]},
    }
    return fake(folders(data)[1] / "winget", WINGET, {**usual, **state})


@windows_only
def test_winget_search_installs_packages(data):
    program = winget(data, slow=1)
    with start("winget", data) as port:
        session, view = port.open("search")
        assert loading(view) and sections(view) == ["Updates · 2", "Installed · 2"], sections(view)
        view = until(lambda: port.refresh(session), lambda v: v.get("mode") == "view" and not loading(v))
        assert sections(view)[-1] == "Available · 3", sections(view)
        view = port.search(session, "7zip")
        assert titles(view) == ["7-Zip", "Архив 7zip"], titles(view)
        shown = do(port, session, view, "Show Details", "7-Zip")
        assert facts(shown)["Publisher"] == "Игорь" and "Архиватор  \nс *высоким* сжатием" in markdown(shown), markdown(shown)
        do(port, session, shown, "Open Homepage")
        assert opened(port) == "https://www.7-zip.org/"
        do(port, session, shown, "Copy Install Command")
        assert copied(port) == "winget install --exact --id 7zip.7zip"
        back(port, session, shown)
        view = finish(port, session, do(port, session, port.search(session, "7-zip"), "Install", "7-Zip"))
        assert "7-Zip is installed." in markdown(view), markdown(view)
        assert runs(program, "install")[0]["args"][1:5] == ["--exact", "--id", "7zip.7zip", "--source"]
        do(port, session, view, "Back to List")
        view = port.search(session, "7-zip")
        assert sections(view) == ["Installed · 1"]
        listed = do(port, session, view, "Install Another Version", "7-Zip")
        assert titles(listed) == ["24.09", "23.01"] and texts(items(listed)[0]) == ["Shown in List"]
        assert titles(port.search(session, "23")) == ["23.01"]
        view = finish(port, session, do(port, session, port.search(session, "23"), "Install and Pin Version"))
        assert "7-Zip 23.01 is installed and pinned" in markdown(view), markdown(view)
        assert held(program)["installed"]["7zip.7zip"][1] == "23.01" and held(program)["pins"] == ["7zip.7zip"]
        do(port, session, view, "Back to List")
        view = port.search(session, "7-zip")
        assert texts(items(view)[0]) == ["Pinned", "23.01"]
        view = finish(port, session, do(port, session, view, "Unpin"))
        assert held(program)["pins"] == [], markdown(view)
        do(port, session, view, "Back to List")
        for nothing in ("🚀", "x" * 9000):
            assert message(port.search(session, nothing))[0] == "Nothing found"
    # The index is kept for the next time.
    edit(program, slow=0)
    with start("winget", data) as port:
        session, view = port.open("search")
        assert not loading(view) and "Available · 2" in sections(view) and len(runs(program, "search")) == 1, sections(view)
        view = do(port, session, view, "Delete Package Index")
        assert "Available" not in str(sections(view))
        view = do(port, session, view, "Update Package Index")
        until(lambda: port.refresh(session), lambda v: v.get("mode") == "view" and "Available · 2" in sections(v))


@windows_only
def test_winget_index_recovers(data):
    program = winget(data, installed={}, updates={}, codes={"search None": [0x8A150107]})
    with start("winget", data) as port:
        session, view = port.open("search")
        if loading(view):
            view = until(lambda: port.refresh(session), lambda v: v.get("mode") == "view" and not loading(v))
        assert message(view) == ("The programs cannot be shown", "There is no connection to the internet."), view
        assert "internet" in message(port.search(session, "7zip"))[1] and len(runs(program, "search")) == 1
        do(port, session, port.search(session, "7zip"), "Refresh")
        view = until(lambda: port.search(session, "7zip"), lambda v: titles(v))
        assert titles(view) == ["7-Zip", "Архив 7zip"]


@windows_only
def test_winget_updates(data):
    program = winget(data, codes={"upgrade Git.Git": [740, 0], "upgrade C.Chat": [0x8A15002B]})
    answer = [NO]
    with start("winget", data, {ASK: lambda _: answer[0]}) as port:
        session, view = port.open("upgradable")
        assert titles(view) == ["Git", "Chat"] and texts(item(view, "Git")) == ["2.44.0 → 2.45.0"], view
        do(port, session, view, "Update All (1)")
        assert "Git" in called(port, ASK)[0]["detail"] and not called(port, RETAIN)
        view = finish(port, session, do(port, session, view, "Update", "Chat"))
        assert "no update that fits" in markdown(view), markdown(view)
        view = do(port, session, view, "Back to List")
        assert titles(view) == ["Git"], titles(view)
        view = do(port, session, view, "Show Refused Updates (1)")
        assert titles(view) == ["Git", "Chat"]
        view = finish(port, session, do(port, session, view, "Update", "Git"))
        tried = runs(program, "upgrade", "--exact", "--id", "Git.Git")
        assert "Git is up to date" in markdown(view) and [r["env"] for r in tried][1] == {"TEZBAR_TEST_ELEVATED": "1"}, tried
        session, view = port.open("upgradable")
        assert message(view)[0] == "Everything is up to date" and "refused" in message(view)[1], view
        # The next version is offered again, and everything is updated together.
        edit(program, updates={"Git.Git": "2.46.0", "A.Note": "2", "C.Chat": "7"}, codes={"upgrade A.Note": [2]})
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["Git", "Блокнот", "Chat"], titles(view)
        answer[0] = YES
        view = finish(port, session, do(port, session, view, "Update All (2)"))
        assert "1 of 2 updated. Блокнот: Its installer ended with code 2." in markdown(view), markdown(view)
        assert held(program)["updates"] == {"A.Note": "2", "C.Chat": "7"}
        view = do(port, session, view, "Back to List")
        view = finish(port, session, do(port, session, view, "Update All as Administrator (1)"))
        assert "1 program updated" in markdown(view) and runs(program, "upgrade", "--all")[0]["env"], markdown(view)


@windows_only
def test_winget_removes_programs(data):
    program = winget(data, updates={}, codes={"uninstall A.Note": [0x8A150057], "uninstall Git.Git": [1618, 0]})
    answer = [NO]
    with start("winget", data, {ASK: lambda _: answer[0]}) as port:
        session, view = port.open("installed")
        assert titles(view) == ["Git", "Блокнот", "Chat", "App Installer"], titles(view)
        do(port, session, view, "Uninstall", "Блокнот")
        do(port, session, view, "Uninstall All Shown")
        assert not runs(program, "uninstall") and "App Installer" not in called(port, ASK)[1]["detail"], called(port, ASK)
        answer[0] = YES
        view = finish(port, session, do(port, session, view, "Uninstall", "Блокнот"))
        assert "Uninstall by Force" in markdown(view), markdown(view)
        edit(program, catalog={**held(program)["catalog"], "A.Note": ["Блокнот", "1.0"]})
        shown = do(port, session, do(port, session, view, "Back to List"), "Show Details", "Блокнот")
        view = finish(port, session, do(port, session, shown, "Uninstall by Force"))
        assert "--force" in runs(program, "uninstall")[-1]["args"] and "A.Note" not in held(program)["installed"], markdown(view)
        # Another installer was busy, so WinGet waits and tries again.
        view = do(port, session, view, "Back to List")
        view = finish(port, session, do(port, session, view, "Uninstall", "Git"))
        assert "Git is uninstalled" in markdown(view) and len(runs(program, "uninstall", "--exact", "--id", "Git.Git")) == 2, markdown(view)
        view = do(port, session, view, "Back to List")
        view = finish(port, session, do(port, session, view, "Uninstall All Shown"))
        assert list(held(program)["installed"]) == ["Microsoft.AppInstaller"] and "1 program uninstalled" in markdown(view)


@windows_only
def test_winget_upgrades_everything_without_a_view(data):
    program = winget(data)
    answer = [NO]
    notes = lambda port: called(port, "host.notifications.show")
    with start("winget", data, {ASK: lambda _: answer[0]}) as port:
        assert "Nothing was updated" in said(port.open("upgrade-all")[1])
        answer[0] = YES
        assert "Updating 1 program" in said(port.open("upgrade-all")[1])
        until(lambda: (port.open("export"), notes(port))[1], bool)
        assert notes(port)[0]["body"] == "1 program updated." and held(program)["updates"] == {"C.Chat": "6"}, notes(port)
        assert "up to date" in said(port.open("upgrade-all")[1])
        edit(program, updates={"Git.Git": "3", "A.Note": "2"}, stuck=["A.Note"])
        port.open("upgrade-all", preferences={"elevateUpgradeAll": True})
        until(lambda: (port.open("export"), notes(port))[1], lambda n: len(n) == 2)
        assert "1 of 2 updated. Блокнот: not updated." in notes(port)[1]["body"] and "administrator" in called(port, ASK)[-1]["detail"]
        until(lambda: (port.open("export"), len(called(port, RELEASE)))[1], lambda n: n == 2)


@windows_only
def test_winget_lists_move_to_another_computer(data):
    program, home = winget(data), folders(data)[0]
    (home / "Папка").mkdir()
    answer = [NO]
    with start("winget", data, {ASK: lambda _: answer[0]}) as port:
        session, form = port.open("export")
        assert [f["defaultValue"] for f in items(form, "Form.TextField")] == ["~/Desktop", "winget-packages.json"]
        port.act(session, action(form, "Export"), error="folder that exists", folder="~/нет", fileName="a")
        port.act(session, action(form, "Export"), error="file name", folder="~/Папка", fileName="../a")
        view = do(port, session, form, "Export", folder="~/Папка", fileName="список", includeVersions=True)
        path = home / "Папка" / "список.json"
        assert "4 packages exported" in markdown(view) and path.is_file() and "--include-versions" in runs(program, "export")[0]["args"]
        do(port, session, view, "Copy Path")
        do(port, session, view, "Show in Explorer")
        assert copied(port) == called(port, "host.shell.reveal")[0]["path"] == str(path)
        form = do(port, session, view, "Export Again")
        port.act(session, action(form, "Export"), error="already exists", folder="~/Папка", fileName="список.json")
        session, form = port.open("import")
        (home / "other.json").write_text("[]", encoding="utf-8")
        port.act(session, action(form, "Import"), error="Choose a file", inputFile=[])
        port.act(session, action(form, "Import"), error="no list of WinGet", inputFile=[str(home / "other.json")])
        do(port, session, form, "Import", inputFile=[str(path)])
        assert not runs(program, "import") and "4 packages" in called(port, ASK)[0]["title"]
        answer[0] = YES
        view = finish(port, session, do(port, session, form, "Import", inputFile=[str(path)], ignoreVersions=True, noUpgrade=True))
        args = runs(program, "import")[0]["args"]
        assert args[:5] == ["import", "--import-file", str(path), "--ignore-versions", "--no-upgrade"] and "--ignore-unavailable" not in args, args
        assert "Every package" in markdown(view), markdown(view)


@windows_only
def test_winget_is_missing(data):
    with start("winget", data) as port:
        session, view = port.open("search")
        assert message(view)[0] == "WinGet was not found"
        do(port, session, view, "Open Microsoft Store")
        do(port, session, view, "Open Settings")
        assert opened(port).startswith("https://apps.microsoft.com/") and called(port, "host.settings.open")
        port.open("upgrade-all", error="WinGet was not found")
        for command in ("installed", "upgradable", "export", "import"):
            assert message(port.open(command, preferences={"wingetPath": "C:\\нет\\winget.exe"})[1])[0] == "WinGet was not found"
        winget(data, updates={})
        view = do(port, session, view, "Try Again")
        assert "Git" in titles(view), view


if __name__ == "__main__":
    run(globals())
