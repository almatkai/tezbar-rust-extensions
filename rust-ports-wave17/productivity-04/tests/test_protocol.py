"""Protocol tests for the productivity-04 lane. Run through tools/remote.py.

Nothing real is touched. lpass, task, rsync, sox and the player are stand-ins in a temporary
folder, which is also the whole search path; the home folder is empty; and every request goes to a
local server."""
import base64
import hashlib
import json
import os
from pathlib import Path
import sys
from threading import Event
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import urlopen

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import MAC, Port, action, items, mac_only, nodes, run, titles  # noqa: E402

BINS = sys.argv[1]
KEY = "TESTKEY0123456789"
YES, NO = {"response": 1}, {"response": 0}
SSE = {"Content-Type": "text/event-stream"}
NAMES = {"open": "host.shell.open", "copy": "host.clipboard.write", "read": "host.clipboard.read", "paste": "host.clipboard.pasteText",
         "select": "host.selection.read", "settings": "host.settings.open", "confirm": "host.dialog.confirm", "apps": "host.apps.list",
         "open_with": "host.shell.openWithApp", "blur": "host.window.suppressBlur", "retain": "host.background.retain", "release": "host.background.release"}


# ---- Helpers

def web(routes):
    """The fixture server. `routes` gets the address without a scheme, lower-case headers and JSON
    where the body is JSON."""
    def call(method, host, path, query, headers, body):
        try:
            body = json.loads(body)
        except ValueError:
            pass
        return routes(method, host + path, {k.lower(): v for k, v in headers.items()}, body)
    return harness.web(call)


def port_of(slug, data, origin=None, env=None, **effects):
    home = Path(data) / "home"
    home.mkdir(parents=True, exist_ok=True)
    clean = {"HOME": str(home), "USERPROFILE": str(home), "PATH": str(Path(data) / "no programs"), "SHELL": "/bin/sh",
             "TEZBAR_PORT_FIXTURE_TOOLS": str(Path(data) / "no tools")}
    known = {NAMES[name]: effect for name, effect in effects.items()}
    return Port(BINS, LANE, slug, Path(data) / "data", known, origin or "http://127.0.0.1:9", clean | (env or {}))


class Programs:
    """Stand-ins for the programs a user installs. Each value is Python source; `HERE` is the folder."""

    def __init__(self, data, **sources):
        self.folder = Path(data) / "my programs"
        self.folder.mkdir(exist_ok=True)
        self.env, self.log = {"PATH": str(self.folder)}, self.folder / "log"
        for name, source in sources.items():
            script = self.folder / f"{name}.py"
            script.write_text(f"import json, os, sys, time\nHERE = {str(self.folder)!r}\nwith open({str(self.log)!r}, 'a') as log:\n"
                              f"    log.write(json.dumps([{name!r}, *sys.argv[1:]]) + chr(10))\n"
                              f"def say(text, to=sys.stdout):\n    to.buffer.write(text.encode())\n    to.flush()\n{source}\n", encoding="utf-8")
            self.path(name).write_text(f'@"{sys.executable}" -IB "{script}" %*\n' if os.name == "nt"
                                       else f'#!/bin/sh\nexec "{sys.executable}" -IB "{script}" "$@"\n', encoding="utf-8")
            self.path(name).chmod(0o755)

    def path(self, name):
        return self.folder / (name + (".cmd" if os.name == "nt" else ""))

    def started(self, name=None):
        lines = self.log.read_text(encoding="utf-8").splitlines() if self.log.exists() else []
        return [call[1:] for call in map(json.loads, lines) if name in (None, call[0])]


def said(reply):
    return " ".join([reply.get("message") or "", *[e.get("title") or "" for e in reply.get("effects") or []]])


def dumps(value):
    return json.dumps(value, ensure_ascii=False)


def markdown(view):
    """The text of a page without the backslashes that keep it plain."""
    return view["root"]["props"]["markdown"].replace("\\", "")


def buttons(view, item=None):
    ids = (item or view["root"]["props"])["actionIds"]
    return [next(a["title"] for a in view["actions"] if a["id"] == i) for i in ids]


def row(view, title):
    return next(props for props in items(view) if props["title"] == title)


def aside(view, title):
    node = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return node["children"][0]["props"]["markdown"].replace("\\", "")


def labels(node):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(node) if n["type"].endswith("Metadata.Label")}


def side_labels(view, title):
    return labels(next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)["children"][0])


def notes(item):
    return [a["text"] for a in item["accessories"]]


def empty(view):
    return items(view, "List.EmptyView")[0]["title"]


def do(port, session, view, label, title=None, error=None):
    """Runs the action `label`, of the row `title` if one is given."""
    return port.act(session, action(view, label, row(view, title) if title else None), error=error)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def fields(view):
    """The form fields by their name without the number behind it."""
    found = [n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")]
    return {(p["id"].rsplit("-", 1)[0] if p["id"][-1].isdigit() else p["id"]): p for p in found}


def submit(port, session, view, button, /, error=None, **changes):
    """Sends a form as the app does: the values it shows, with changes."""
    known = fields(view)
    assert set(changes) <= set(known), (set(changes), set(known))
    values = {name: changes.get(name, p.get("defaultValue", "")) for name, p in known.items()}
    return port.act(session, action(view, button), error=error, **{known[name]["id"]: value for name, value in values.items()})


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def choices(node):
    return [n["props"]["value"] for n in node["children"]]


def calls(port, name):
    return [params for method, params in port.calls if method == NAMES[name]]


def until(port, session, check, seconds=30):
    """Redraws like the app does after `invalidate`, until the view satisfies `check`."""
    end = time.monotonic() + seconds
    while True:
        view = port.refresh(session)
        if view.get("mode") == "view" and check(view):
            return view
        assert time.monotonic() < end, f"Never reached: {dumps(view)[:1500]}"
        time.sleep(0.05)


def ready(view):
    return not view["root"]["props"].get("isLoading")


def eventually(check, seconds=20):
    end = time.monotonic() + seconds
    while not check():
        assert time.monotonic() < end, "it never happened"
        time.sleep(0.05)


def stored(port):
    return b"".join(path.read_bytes() for path in port.data.rglob("*") if path.is_file())


# ---- Morning Coffee

def test_morning_coffee_opens_all_websites(data):
    answer, broken = {"response": 0}, []
    opened = lambda call: RuntimeError("no browser") if call["target"] in broken else True  # noqa: E731
    with port_of("morning-coffee", data, open=opened, confirm=lambda _: answer) as port:
        assert "not added any websites" in said(port.open("index")[1])
        session, view = port.open("setup")
        assert empty(view) == "No Websites Yet"
        view = submit(port, session, do(port, session, view, "Add Website"), "Add Website", url=" news.example/a ")
        assert titles(view) == ["https://news.example/a"] and "saved" in said(view)
        form = do(port, session, view, "Add Website")
        for bad, reason in [("https://", "not a web address"), ("javascript:alert(1)", "not a web address"), ("news.example/a", "already in the list")]:
            submit(port, session, form, "Add Website", error=reason, url=bad)
        view = submit(port, session, form, "Add Website", url="https://пример.рф/☕")
        second = titles(view)[1]
        assert second == "https://xn--e1afmkfd.xn--p1ai/%E2%98%95"
        view = do(port, session, view, "Edit Website", "https://news.example/a")
        assert fields(view)["url"]["defaultValue"] == "https://news.example/a"
        view = submit(port, session, view, "Edit Website", url="http://localhost:3000")
        assert titles(view) == ["http://localhost:3000/", second]
        assert titles(port.search(session, "LOCAL")) == ["http://localhost:3000/"]
        assert empty(port.search(session, "nothing")) == "No Matching Websites"
        view = port.search(session, "")
        assert "2 links" in said(do(port, session, view, "Open All Websites", second))
        assert [call["target"] for call in calls(port, "open")] == titles(view)
        assert "Opened 2 links" in said(port.open("index")[1]) and len(calls(port, "open")) == 4
        broken.append(second)
        port.open("index", error="Opened 1 of 2 links")
        assert do(port, session, view, "Delete Website", second)["mode"] == "unchanged"
        answer.update(YES)
        view = do(port, session, view, "Delete Website", second)
        assert titles(view) == ["http://localhost:3000/"]
    with port_of("morning-coffee", data, open=True) as port:
        assert "Opened 1 link" in said(port.open("index")[1])


# ---- Multilinks

def test_multilinks_open_in_the_chosen_browser(data):
    apps = [{"name": "Google Chrome", "path": "/apps/chrome", "bundleId": "com.google.Chrome"}, {"name": "Notes", "path": "/apps/notes", "bundleId": ""}]
    answer = {"response": 0}
    with port_of("multilinks", data, open=True, open_with=True, apps=lambda _: apps, confirm=lambda _: answer) as port:
        session, view = port.open("multi-links")
        assert empty(view) == "No Multilinks Yet"
        first, form = port.open("create-link")
        menu = next(n for n in nodes(form["root"]) if n["type"] == "Form.Dropdown")
        assert choices(menu) == ["", "Chrome"]
        submit(port, first, form, "Create Multilink", error="Enter a name", links="a.example")
        submit(port, first, form, "Create Multilink", error="at least one link", name="Утро ☕")
        submit(port, first, form, "Create Multilink", error="mailto", name="x", links="a.example\nmailto:a@b.co")
        view = submit(port, first, form, "Create Multilink", name="Утро ☕", links="a.example\n\nhttps://b.example/1", browser="Chrome")
        assert titles(view) == ["Утро ☕"] and "saved" in said(view)
        assert (row(view, "Утро ☕")["subtitle"], notes(row(view, "Утро ☕"))) == ("2 links", ["Chrome"])
        assert "Opened 2 links" in said(do(port, first, view, "Open Links", "Утро ☕"))
        assert calls(port, "open_with") == [{"path": "https://a.example/", "appPath": "/apps/chrome"}, {"path": "https://b.example/1", "appPath": "/apps/chrome"}]
        apps.clear()
        do(port, first, view, "Open Links", "Утро ☕", error="Chrome was not found")
        form = do(port, first, view, "Edit", "Утро ☕")
        assert fields(form)["links"]["defaultValue"] == "https://a.example/\nhttps://b.example/1" and "Chrome (not found)" in dumps(form)
        view = submit(port, first, form, "Update Multilink", name="Work", browser="")
        assert titles(view) == ["Work"] and notes(row(view, "Work")) == ["Default browser"]
        do(port, first, view, "Open Links", "Work")
        assert [call["target"] for call in calls(port, "open")] == ["https://a.example/", "https://b.example/1"]
        assert empty(port.search(first, "утро")) == "No Matching Multilinks"
        view = port.search(first, "")
        assert do(port, first, view, "Delete", "Work")["mode"] == "unchanged"
        answer.update(YES)
        assert empty(do(port, first, view, "Delete", "Work")) == "No Multilinks Yet"
        now, form = port.open("open-multilink")
        assert "Opened 1 link" in said(submit(port, now, form, "Open Links", links="c.example"))
        assert calls(port, "open")[-1]["target"] == "https://c.example/"


# ---- iA Writer

@mac_only
def test_ia_writer_writes_and_searches(data):
    apps = []
    with port_of("raycast-ia-writer", data, open=True, settings=True, apps=lambda _: apps) as port:
        for command in ["daily-note", "quick-search"]:
            port.open(command, arguments={"query": "x"}, error="not installed")
        session, view = port.open("quick-note", preferences={"authToken": KEY})
        assert "Not Installed" in empty(view)
        apps.append({"name": "iA Writer", "path": "/Applications/iA Writer.app", "bundleId": "pro.writer.mac"})
        assert list(fields(do(port, session, view, "Try Again"))) == ["name", "text"]
        session, view = port.open("quick-note")
        assert buttons(view)[0] == "Open Settings" and "token" in markdown(view)
        do(port, session, view, "Open Settings")
        port.open("quick-search", arguments={"query": "чай & мёд"})
        assert calls(port, "open")[-1]["target"] == "ia-writer://x-callback-url/quick-search?query=%D1%87%D0%B0%D0%B9%20%26%20%D0%BC%D1%91%D0%B4"
        port.open("daily-note", preferences={"dateFormat": "[День] YYYY-MM-DD"})
        assert time.strftime("%Y-%m-%d") in calls(port, "open")[-1]["target"] and "/open?path=%D0" in calls(port, "open")[-1]["target"]
        session, view = port.open("quick-note", preferences={"authToken": KEY, "dateFormat": "YYYY"})
        year = time.strftime("%Y")
        assert (fields(view)["name"]["defaultValue"], fields(view)["text"]["defaultValue"]) == (year, f"# {year}\n\n")
        submit(port, session, view, "Create Note", error="file name", name=" .md")
        submit(port, session, view, "Create Note", error="4,000", text="я" * 4001)
        old = fields(view)["text"]["id"]
        view = submit(port, session, view, "Create Note", name="Идея", text="a+b\n☕")
        made = parse_qs(urlsplit(calls(port, "open")[-1]["target"].replace("+", "%2B")).query)
        assert made == {"auth-token": [KEY], "path": ["Идея.md"], "text": ["a+b\n☕"]}
        assert "sent" in said(view) and KEY not in dumps(view) and fields(view)["text"]["id"] != old
        assert fields(do(port, session, view, "Reset Form"))["text"]["id"] != fields(view)["text"]["id"]


# ---- LastPass

VAULT_PASSWORD = "pa55 wörd!"
LPASS = f"""
args, secret = sys.argv[1:], sys.stdin.buffer.readline().decode().rstrip()
mark = HERE + '/signed-in'
if args[0] == 'status':
    on = os.path.exists(mark)
    say('Logged in as me@site.example.' if on else 'Not logged in.')
    sys.exit(0 if on else 1)
if args[0] == 'login':
    if secret != {VAULT_PASSWORD!r}:
        say('Error: bad password ' + secret, sys.stderr)
        sys.exit(1)
    open(mark, 'w').close()
    sys.exit(0)
vault = [dict(id='11', name='Почта 📬', username='me@site.example', url='https://mail.example/in', group='Личное', password='s3cret one', note='Код 7', fullname='Личное/Почта', last_touch='1700000000'),
         dict(id='12', name='Server', username='', url='http://sn', group='', password=''),
         dict(id='13', name='Group', username='', url='http://group', group='', password='')]
if args[0] == 'ls':
    for entry in vault:
        line = args[-1].split('=', 1)[1]
        for code, name in dict(ai='id', an='name', au='username', al='url', ag='group', ap='password').items():
            line = line.replace('%' + code, entry[name])
        say(line + chr(10))
if args[0] == 'show':
    say(json.dumps([entry for entry in vault if entry['id'] == args[-1]]))
"""


def test_lastpass_opens_the_vault(data):
    login = {"email": "me@site.example", "password": VAULT_PASSWORD, "hidePassword": True, "syncRate": "86400000"}
    with port_of("lastpass", data, open=True, copy=True, settings=True) as port:
        session, view = port.open("index", preferences={"email": "", "password": ""})
        view = until(port, session, lambda view: view["root"]["type"] == "Detail")
        assert buttons(view)[0] == "Open Settings"
        do(port, session, view, "Open Settings")
        session, _ = port.open("index", preferences=login)
        view = until(port, session, lambda view: view["root"]["type"] == "Detail")
        assert "not installed" in markdown(view) and "Open Installation Guide" in buttons(view)
    programs = Programs(data, lpass=LPASS)
    with port_of("lastpass", data, env=programs.env, open=True, copy=True, paste=True) as port:
        session, _ = port.open("index", preferences={**login, "password": "wrong-one"})
        view = until(port, session, lambda view: view["root"]["type"] == "Detail")
        assert "did not sign you in" in markdown(view) and "wrong-one" not in dumps(view)
        session, _ = port.open("index", preferences=login)
        view = until(port, session, lambda view: ready(view) and items(view))
        assert titles(view) == ["Почта 📬", "Server"]
        assert side_labels(view, "Почта 📬")["Password"] == "••••••••••••" and "s3cret" not in dumps(view)
        view = do(port, session, view, "Show Password", "Почта 📬")
        assert side_labels(view, "Почта 📬")["Password"] == "s3cret one"
        view = do(port, session, view, "Hide Password", "Почта 📬")
        assert "s3cret" not in dumps(view)
        do(port, session, view, "Copy Password", "Почта 📬")
        do(port, session, view, "Copy Username", "Почта 📬")
        do(port, session, view, "Copy URL", "Почта 📬")
        assert [call["text"] for call in calls(port, "copy")] == ["s3cret one", "me@site.example", "https://mail.example/in"]
        do(port, session, view, "Paste Password", "Почта 📬")
        do(port, session, view, "Paste Username", "Почта 📬")
        assert [call["text"] for call in calls(port, "paste")] == ["s3cret one", "me@site.example"]
        do(port, session, view, "Copy Password", "Server", error="no password")
        do(port, session, view, "Copy Username", "Server", error="no username")
        assert "Open URL" not in buttons(view, row(view, "Server"))
        do(port, session, view, "Open URL", "Почта 📬")
        page = do(port, session, view, "Show Details", "Почта 📬")
        assert "Код 7" in markdown(page) and labels(page["root"])["Full Name"] == "Личное/Почта" and "s3cret" not in dumps(page)
        view = back(port, session, page)
        assert titles(port.search(session, "SITE почта")) == ["Почта 📬"]
        assert empty(port.search(session, "zzz")) == "No Matching Accounts"
        lists = [call for call in programs.started("lpass") if call[0] == "ls"]
        assert "--sync=now" in lists[0], lists
        # The vault is kept for a day; Refresh loads it at once.
        session, _ = port.open("index", preferences={**login, "hidePassword": False})
        view = until(port, session, lambda view: ready(view) and items(view))
        assert side_labels(view, "Почта 📬")["Password"] == "s3cret one"
        assert "--sync=no" in [call for call in programs.started("lpass") if call[0] == "ls"][-1]
        do(port, session, view, "Refresh Vault", "Server")
        until(port, session, lambda view: ready(view) and items(view))
        assert "--sync=now" in [call for call in programs.started("lpass") if call[0] == "ls"][-1]
        assert not any(VAULT_PASSWORD in part or "wrong-one" in part for call in programs.started() for part in call)
        for secret in [VAULT_PASSWORD, "s3cret", "wrong-one"]:
            assert secret.encode() not in stored(port), secret


# ---- Taskwarrior

TASK = """
import uuid
path = HERE + '/tasks.json'
tasks = json.load(open(path, encoding='utf-8')) if os.path.exists(path) else []
args = sys.argv[3:]
if os.path.exists(HERE + '/broken'):
    say('The database is locked.', sys.stderr)
    sys.exit(2)
if args == ['status:pending', 'export']:
    say(json.dumps(tasks))
    sys.exit()
if 'due:nonsense' in args:
    say("'nonsense' is not a valid date", sys.stderr)
    sys.exit(2)
if args[0] == 'add':
    task, words = dict(uuid=str(uuid.uuid4()), status='pending', urgency=len(tasks) + 0.5, entry='20260304T050607Z', tags=[]), args[1:]
    tasks.append(task)
else:
    task, words = next(t for t in tasks if t['uuid'] == args[0]), args[2:]
    if args[1] in ('done', 'delete'):
        tasks.remove(task)
text = []
while words:
    word = words.pop(0)
    if word == '--':
        text, words = words, []
    elif word[0] == '+':
        task['tags'].append(word[1:])
    elif word[0] == '-':
        task['tags'].remove(word[1:])
    elif word.split(':')[0] in ('project', 'priority', 'due'):
        name, value = word.split(':', 1)
        task[name] = '20260331T000000Z' if name == 'due' else value
    else:
        text.append(word)
if text:
    task['description'] = ' '.join(text)
json.dump(tasks, open(path, 'w', encoding='utf-8'))
say('Created task 1.' if args[0] == 'add' else 'Modified 1 task.')
"""


def test_taskwarrior_manages_tasks(data):
    answer = {"response": 0}
    with port_of("raytaskwarrior", data, settings=True, open=True) as port:
        session, view = port.open("list-active-tasks", preferences={"taskPath": "/no/such/task"})
        assert "Taskwarrior path" in markdown(view) and buttons(view)[0] == "Open Settings"
        do(port, session, view, "Open Settings")
        port.open("addTaskSimple", arguments={"taskInput": "x"}, preferences={"taskPath": ""}, error="not found")
    programs = Programs(data, task=TASK)
    path = {"taskPath": str(programs.path("task"))}
    with port_of("raytaskwarrior", data, confirm=lambda _: answer) as port:
        session, view = port.open("list-active-tasks", preferences=path)
        assert empty(view) == "No Tasks Found"
        port.open("addTaskSimple", arguments={"taskInput": "  "}, preferences=path, error="Enter a description")
        _, reply = port.open("addTaskSimple", arguments={"taskInput": 'Купить молоко project:"Дом и сад" +shop don\'t'}, preferences=path)
        assert "Created task 1" in said(reply)
        assert programs.started("task")[-1] == ["rc.confirmation:off", "rc.json.array:on", "add", "Купить", "молоко", "project:Дом и сад", "+shop", "don't"]
        port.open("addTaskSimple", arguments={"taskInput": "x due:nonsense"}, preferences=path, error="due date")
        first, form = port.open("addTaskAdvanced", preferences=path)
        submit(port, first, form, "Add Task", error="Enter a description")
        submit(port, first, form, "Add Task", error="Write + before", description="x", tags="home")
        submit(port, first, form, "Add Task", error="does not know this due date", description="x", due="nonsense")
        view = submit(port, first, form, "Add Task", description="due:x 👋", newProject="Work", tags="+a,+b", due="tomorrow", priority="H")
        assert programs.started("task")[-2][2:] == ["add", "project:Work", "due:tomorrow", "priority:H", "+a", "+b", "--", "due:x 👋"]
        assert titles(view) == ["due:x 👋", "Купить молоко don't"] and "added" in said(view)

        view = do(port, session, do(port, session, port.search(session, ""), "Refresh"), "Start", "due:x 👋")
        assert notes(row(view, "due:x 👋")) == ["In Progress", "Work"]
        view = do(port, session, view, "Stop", "due:x 👋")
        assert notes(row(view, "due:x 👋")) == ["Work"]
        view = choose(port, session, view, "Дом и сад")
        assert titles(view) == ["Купить молоко don't"]
        view = choose(port, session, view, "All")
        assert titles(port.search(session, "МОЛОКО сад")) == ["Купить молоко don't"]
        view = port.search(session, "")
        page = do(port, session, view, "Details", "due:x 👋")
        facts = labels(page["root"])
        assert (facts["Priority"], facts["Tags"], facts["Project"], facts["Urgency"]) == ("High", "a, b", "Work", "1.5")
        form = do(port, session, page, "Modify")
        submit(port, session, form, "Modify Task", error="Nothing was changed")
        view = submit(port, session, form, "Modify Task", description="Новое", project="", tags="-a")
        assert programs.started("task")[-2][3:] == ["modify", "project:", "-a", "--", "Новое"]
        assert do(port, session, view, "Delete", "Новое")["mode"] == "unchanged"
        answer.update(YES)
        view = do(port, session, view, "Delete", "Новое")
        assert titles(view) == ["Купить молоко don't"]
        view = do(port, session, view, "Mark as Done", "Купить молоко don't")
        assert empty(view) == "No Tasks Found" and "done" in said(view)
        (programs.folder / "broken").touch()
        session, view = port.open("list-active-tasks", preferences=path)
        assert "database is locked" in markdown(view)
        (programs.folder / "broken").unlink()
        assert empty(do(port, session, view, "Try Again")) == "No Tasks Found"


# ---- GetSound

AFPLAY = """
import os, time
from pathlib import Path
here = Path(sys.argv[0]).parent
with open(here / 'player.log', 'a') as log:
    log.write(('play' if os.path.isfile(sys.argv[1]) else 'missing file') + chr(10))
(here / 'pid').write_text(str(os.getpid()))
while not (here / 'end-track').exists():
    time.sleep(0.02)
"""


def test_getsound_plays_until_it_is_stopped(data):
    tools, answers = harness.FakeTools(data, **({"afplay": AFPLAY} if MAC else {})), []
    log = tools.folder / "player.log"
    played = lambda: log.read_text().splitlines().count("play") if log.exists() else 0  # noqa: E731

    def routes(method, url, headers, body):
        assert method == "GET" and url.startswith("gs-raycast.s3.amazonaws.com/raycast_gs_") and url.endswith(".mp3")
        return answers.pop(0) if answers else (200, b"ID3 music", {"Content-Type": "audio/mpeg"})

    def stop():
        """Runs the command as open() does. The keep-alive ends by itself a moment after the music, so
        its release can arrive at any time, also while the session closes."""
        session = f"stop-{time.monotonic_ns()}"
        reply = port.request("session.open", sessionId=session, commandName="stop", argumentValues={}, preferences={}, launchContext={})
        port.dispose(session)
        return said(reply)
    with web(routes) as (origin, seen), port_of("getsound", data, origin, tools.env, retain={"retained": True, "key": "getsound"}, release=True) as port:
        assert "No music" in said(port.open("stop")[1])
        answers.append((500, "down"))
        port.open("play", error="having problems")
        answers.append((200, "<html>"))
        port.open("play", error="not music")
        assert played() == 0
        answers.append((403, "missing"))
        assert "Playing" in said(port.open("play")[1])
        assert len(seen) == 4 and calls(port, "retain")
        eventually(lambda: played() == 1)
        assert "already playing" in said(port.open("play")[1]) and len(seen) == 4
        port.open("skip")
        eventually(lambda: played() == 2)
        assert seen[-1][2] != seen[-2][2], "the same track again"
        (tools.folder / "end-track").touch()
        eventually(lambda: len(seen) > 5 and played() > 2)
        (tools.folder / "end-track").unlink()
        # The track that is starting now goes on.
        time.sleep(1)
        released = len(calls(port, "release"))
        assert "Music stopped" in stop()
        if MAC:
            pid = int((tools.folder / "pid").read_text())
            try:
                os.kill(pid, 0)
                raise AssertionError("the player still runs")
            except ProcessLookupError:
                pass
        else:
            assert log.read_text().splitlines()[-1] == "stop" and "missing file" not in log.read_text()
        eventually(lambda: "No music" in stop() and len(calls(port, "release")) > released)
        requests = len(seen)
        time.sleep(1)
        assert len(seen) == requests and not list(port.data.glob("getsound-*")), "it goes on after the stop"


# ---- Rsync Commands

RSYNC = """
say('sending\\n 10%\\r 100%\\n')
if os.path.exists(HERE + '/slow'):
    while True:
        with open(HERE + '/alive', 'a') as alive:
            alive.write('.')
        time.sleep(0.05)
if os.path.exists(HERE + '/denied'):
    say('rsync: Permission denied <b>\\n', sys.stderr)
    sys.exit(23)
"""


def test_rsync_entries_are_kept(data):
    answer = {"response": 0}
    with port_of("rsync-commands", data, copy=True, confirm=lambda _: answer) as port:
        session, view = port.open("rsync-commands")
        assert titles(view) == ["Create New Entry…"]
        form = do(port, session, view, "Create Entry")
        submit(port, session, form, "Create Entry", error="Path is missing for the source")
        page = submit(port, session, form, "Preview", source="/a b", options="exclude")
        assert 'Option "exclude" needs a value' in markdown(page) and "destination" in markdown(page)
        form = back(port, session, page)
        assert fields(form)["source"]["defaultValue"] == "/a b"
        view = submit(port, session, form, "Choose Options", name="Фото 📷", source="/a b/", destination="/srv/x", ssh="destination", user="me", host="site.dev",
                      port="2222", options="", before="echo 1")
        assert len(titles(view)) > 100
        view = do(port, session, port.search(session, "archive links"), "Turn On", "archive")
        assert row(view, "archive")["icon"] == "🟢"
        value = do(port, session, port.search(session, "exclude"), "Set Value", "exclude")
        submit(port, session, value, "Add Option", error="Enter a value")
        view = submit(port, session, value, "Add Option", value="*.log")
        assert notes(row(view, "exclude")) == ["*.log"]
        form = back(port, session, view)
        assert fields(form)["options"]["defaultValue"] == "archive\nexclude=*.log" and fields(form)["name"]["defaultValue"] == "Фото 📷"
        view = submit(port, session, form, "Create Entry")
        assert titles(view) == ["Create New Entry…", "Фото 📷"] and "saved" in said(view)
        expected = "echo 1\nrsync --archive --'exclude=*.log' -e 'ssh -p 2222' '/a b/' me@site.dev:/srv/x"
        do(port, session, view, "Copy to Clipboard", "Фото 📷")
        assert calls(port, "copy")[-1]["text"] == expected
        page = do(port, session, view, "Preview", "Фото 📷")
        assert expected in page["root"]["props"]["markdown"]
        view = back(port, session, page)
        form = do(port, session, view, "Duplicate", "Фото 📷")
        assert fields(form)["name"]["defaultValue"] == "Фото 📷 Duplicate"
        view = submit(port, session, form, "Create Entry", name="Aaa")
        view = do(port, session, view, "Pin", "Фото 📷")
        assert "Pinned Entries" in dumps(view)
        assert titles(view) == ["Create New Entry…", "Фото 📷", "Aaa"]
        view = do(port, session, view, "Unpin", "Фото 📷")
        assert titles(view) == ["Create New Entry…", "Aaa", "Фото 📷"]
        view = choose(port, session, view, "created")
        assert titles(port.search(session, "aaa")) == ["Create New Entry…", "Aaa"]
        view = port.search(session, "")
        assert do(port, session, view, "Delete", "Aaa")["mode"] == "unchanged"
        answer.update(YES)
        assert titles(do(port, session, view, "Delete", "Aaa")) == ["Create New Entry…", "Фото 📷"]


def test_rsync_runs_step_by_step(data):
    answer = {"response": 0}
    done = lambda view: "Copying Files" not in dumps(view)  # noqa: E731
    with port_of("rsync-commands", data, confirm=YES, open=True, copy=True) as port:
        session, view = port.open("rsync-commands")
        view = submit(port, session, do(port, session, view, "Create Entry"), "Create Entry", name="Copy", source="/from/a", destination="/to/b c",
                      options="archive\nexclude=*.tmp", before="echo before 1", after="echo after 2")
        do(port, session, view, "Run", "Copy")
        view = until(port, session, done)
        assert "rsync is not installed" in markdown(view) and "Get rsync" in buttons(view)
    programs = Programs(data, rsync=RSYNC)
    with port_of("rsync-commands", data, env=programs.env, confirm=lambda _: answer, copy=True) as port:
        session, view = port.open("rsync-commands")
        view = submit(port, session, do(port, session, view, "Edit", "Copy"), "Update Entry", description="Каждый день")
        assert do(port, session, view, "Run", "Copy")["mode"] == "unchanged" and programs.started() == []
        assert "rsync --archive" in calls(port, "confirm")[-1]["detail"]
        answer.update(YES)
        do(port, session, view, "Run", "Copy")
        view = until(port, session, done)
        text = view["root"]["props"]["markdown"]
        assert "Files Copied" in text and " 100%\n" in text and "10%\r" not in text, text
        assert text.index("before 1") < text.index("sending") < text.index("after 2")
        assert programs.started("rsync") == [["--archive", "--exclude=*.tmp", "/from/a", "/to/b c"]]
        do(port, session, view, "Copy Output")
        assert "after 2" in calls(port, "copy")[-1]["text"]
        asked = len(calls(port, "confirm"))
        (programs.folder / "denied").touch()
        do(port, session, view, "Run Again")
        view = until(port, session, done)
        assert "ended with code 23" in markdown(view) and "Permission denied" in markdown(view) and "after 2" in markdown(view)
        (programs.folder / "denied").unlink()
        do(port, session, view, "Retry")
        view = until(port, session, done)
        assert "Files Copied" in markdown(view) and len(calls(port, "confirm")) == asked, "it asks only once"
        view = do(port, session, view, "Done")
        assert notes(row(view, "Copy")) == ["4 runs"]
        (programs.folder / "slow").touch()
        view = do(port, session, view, "Run", "Copy")
        alive = programs.folder / "alive"
        eventually(alive.exists)
        listing = back(port, session, view)
        do(port, session, listing, "Run", "Copy", error="still running")
        view = do(port, session, do(port, session, listing, "Show Output", "A Command Is Running"), "Stop")
        assert "Stopped" in markdown(view)
        time.sleep(0.5)
        size = alive.stat().st_size
        time.sleep(0.5)
        assert alive.stat().st_size == size, "rsync still runs"
        (programs.folder / "slow").unlink()
        view = do(port, session, view, "Done")
        count = len(programs.started())
        view = submit(port, session, do(port, session, view, "Edit", "Copy"), "Update Entry", before="exit 3")
        do(port, session, view, "Run", "Copy")
        view = until(port, session, done)
        assert "nothing was copied" in markdown(view) and len(programs.started()) == count
        view = submit(port, session, do(port, session, do(port, session, view, "Done"), "Edit", "Copy"), "Update Entry", before="")
        answer.update(NO)
        session, view = port.open("rsync-commands", preferences={"noVerifyCommands": True})
        do(port, session, view, "Run", "Copy")
        assert "Files Copied" in markdown(until(port, session, done))


# ---- Mistral

def sse(*pieces, end="stop"):
    events = [{"choices": [{"delta": {"content": piece}, "finish_reason": None}]} for piece in pieces]
    if end:
        events.append({"choices": [{"delta": {"content": ""}, "finish_reason": end}]})
    return 200, "".join(f"data: {json.dumps(event)}\n\n" for event in events) + ("data: [DONE]\n\n" if end else ""), SSE


PNG = base64.b64encode(b"\x89PNG\r\n\x1a\n picture").decode()


def test_mistral_keeps_a_conversation(data):
    answers, sent = [], []
    answer = {"response": 0}

    def routes(method, url, headers, body):
        assert (method, url, headers["authorization"]) == ("POST", "api.mistral.ai/v1/chat/completions", f"Bearer {KEY}")
        sent.append(body)
        return answers.pop(0)
    key = {"apiKey": KEY}
    clip = {"image": RuntimeError("no image"), "text": "Из буфера"}
    with web(routes) as (origin, _), port_of("mistral", data, origin, copy=True, settings=True, confirm=lambda _: answer,
                                             read=lambda call: clip[call["format"]]) as port:
        session, view = port.open("ask")
        assert buttons(view)[0] == "Open Settings" and "console.mistral.ai" in markdown(view)
        do(port, session, view, "Open Settings")
        first, form = port.open("system-prompt")
        assert "saved" in said(submit(port, first, form, "Save System Prompt", systemPrompt="Отвечай кратко"))
        assert fields(port.open("system-prompt")[1])["systemPrompt"]["defaultValue"] == "Отвечай кратко"
        assert empty(port.open("conversations")[1]) == "No Conversations Yet"

        session, view = port.open("ask", preferences=key)
        do(port, session, view, "Ask Mistral", error="Type a question")
        assert "Mistral Small" in aside(view, "Ask Question")
        view = choose(port, session, view, "mistral-large-latest")
        assert "Mistral Large" in aside(view, "Ask Question")
        port.search(session, "Привет *мир* 👋")
        answers.append(sse("Вот код:\n```py\npri", "nt(1)\n```\n![x](https://spy.example/a.png)"))
        view = do(port, session, view, "Ask Mistral")
        assert view["root"]["props"]["searchText"] == ""
        view = until(port, session, ready)
        shown = aside(view, "Привет *мир* 👋")
        assert "print(1)" in shown and "![x](" not in view["root"]["children"][0]["children"][0]["props"]["markdown"]
        assert sent[-1] == {"model": "mistral-large-latest", "stream": True, "messages": [{"role": "system", "content": "Отвечай кратко"}, {"role": "user", "content": "Привет *мир* 👋"}]}
        do(port, session, view, "Copy Code", "Привет *мир* 👋")
        do(port, session, view, "Copy Response", "Привет *мир* 👋")
        assert calls(port, "copy")[0]["text"] == "print(1)" and calls(port, "copy")[1]["text"].startswith("Вот код")

        # Failures keep the question, and the next try works.
        port.search(session, "Ещё?")
        for answer_, reason in [((401, {"message": f"bad {KEY}"}), "did not accept"), ((429, {}), "Mistral Large is overloaded"), ((500, "x"), "error 500"),
                                ((400, {"message": "Invalid model"}), "Choose another model"), ((200, "no json"), "empty answer"), (sse("half", end=None), "dropped")]:
            answers.append(answer_)
            do(port, session, view, "Send Message" if view["root"]["props"]["searchText"] or "Failed" not in dumps(view) else "Try Again")
            view = until(port, session, ready)
            assert reason in aside(view, "Ещё?") and KEY not in dumps(view), view
        assert "half" in aside(view, "Ещё?")
        view = do(port, session, view, "Edit Question", "Ещё?")
        assert view["root"]["props"]["searchText"] == "Ещё?" and titles(view) == ["Привет *мир* 👋"]
        answers.append(sse("Да"))
        do(port, session, view, "Send Message")
        view = until(port, session, lambda view: ready(view) and len(items(view)) == 2)
        assert titles(view) == ["Ещё?", "Привет *мир* 👋"] and row(view, "Ещё?")["subtitle"] == "Message 2"
        assert [message["role"] for message in sent[-1]["messages"]] == ["system", "user", "assistant", "user"]

        listed, view = port.open("conversations", preferences=key)
        assert titles(view) == ["Привет *мир* 👋"] and notes(items(view)[0]) == ["2 messages"]
        assert empty(port.search(listed, "zzz")) == "No Matching Conversations"
        view = port.search(listed, "мир")
        open_ = do(port, listed, view, "Continue Conversation")
        assert titles(open_) == ["Ещё?", "Привет *мир* 👋"]
        view = back(port, listed, open_)
        assert do(port, listed, view, "Delete Conversation")["mode"] == "unchanged"
        answer.update(YES)
        assert empty(do(port, listed, view, "Delete Conversation")) == "No Conversations Yet"
        assert KEY.encode() not in stored(port)


def test_mistral_sends_pictures_and_can_be_stopped(data):
    sent, gate = [], Event()

    def routes(method, url, headers, body):
        sent.append(body)
        if len(sent) == 1:
            gate.wait(30)
        return sse("Кот")
    clip = {"image": RuntimeError("no image"), "text": "Из буфера"}
    photo = data / "фото.jpg"
    photo.write_bytes(b"\xff\xd8\xff photo")
    (data / "note.txt").write_text("text")
    with web(routes) as (origin, _), port_of("mistral", data, origin, read=lambda call: clip[call["format"]]) as port:
        session, view = port.open("ask", preferences={"apiKey": KEY, "defaultModel": "codestral-latest"})
        assert "Mistral Small" in aside(view, "Ask Question"), "Codestral ends on 31 December 2026"
        do(port, session, view, "Use Clipboard Image", error="no picture")
        clip["image"] = {"data": PNG, "mimeType": "image/png"}
        view = do(port, session, view, "Use Clipboard Image")
        assert "Mistral Small" in aside(view, "Ask Question") and "goes with the question" in aside(view, "Ask Question")
        page = do(port, session, view, "Quick Look")
        assert PNG in page["root"]["props"]["markdown"]
        view = back(port, session, page)
        view = do(port, session, view, "Use Clipboard Text")
        assert view["root"]["props"]["searchText"] == "Из буфера"
        view = do(port, session, view, "Ask Mistral")
        eventually(lambda: sent)
        do(port, session, view, "Stop", "Из буфера")
        view = port.search(session, "Кто это?")
        gate.set()
        assert titles(view) == ["Send Message"], "nothing had arrived"
        content = sent[0]["messages"][-1]["content"]
        assert sent[0]["model"] == "mistral-small-latest" and content[1] == {"type": "image_url", "image_url": f"data:image/png;base64,{PNG}"}
        view = do(port, session, view, "Send Message")
        view = until(port, session, ready)
        assert "📎 Clipboard" in aside(view, "Кто это?") and "Кот" in aside(view, "Кто это?")
        form = do(port, session, view, "Choose Image", "Кто это?")
        submit(port, session, form, "Use Image", error="Choose a picture")
        submit(port, session, form, "Use Image", error="PNG, JPEG", file=[str(data / "note.txt")])
        submit(port, session, form, "Use Image", error="could not be read", file=[str(data / "gone.png")])
        view = submit(port, session, form, "Use Image", file=[str(photo)])
        assert "Clear Image" in buttons(view, items(view)[0])
        view = do(port, session, view, "Clear Image", "Кто это?")
        assert "Clear Image" not in buttons(view, items(view)[0])
        assert b"photo" not in stored(port) and PNG.encode() not in stored(port)
        _, view = port.open("ask", preferences={"apiKey": KEY, "defaultModel": "pixtral-large-latest"})
        assert "Mistral Medium" in aside(view, "Ask Question")


# ---- Advanced Speech to Text

SOX = """
import struct
sound = struct.pack('<1600h', *([LOUD, -LOUD] * 800))
for _ in range(6000):
    sys.stdout.buffer.write(sound)
    sys.stdout.buffer.flush()
    time.sleep(0.02)
"""


def recording(view):
    """At least a second is recorded. A busy computer can skip the first redraws."""
    return "Stop Recording" in dumps(view) and "0:00" not in dumps(view)


def result(view):
    return view["root"]["type"] == "Detail" and ready(view)


def test_speech_becomes_text(data):
    replies, seen = {"speech": (200, {"text": " Привет, мир. "}), "chat": (200, {"choices": [{"message": {"content": "**Hi**"}}]})}, []

    def routes(method, url, headers, body):
        assert headers["authorization"] == f"Bearer {KEY}"
        seen.append((url, headers, body))
        return replies["speech" if url == "api.openai.com/v1/audio/transcriptions" else "chat"]
    key, paste = {"openaiApiKey": KEY}, []
    with web(routes) as (origin, _), port_of("advanced-speech-to-text", data, origin, settings=True, open=True) as port:
        session, view = port.open("dictate")
        assert buttons(view)[0] == "Open Settings"
        do(port, session, view, "Open Settings")
        session, view = port.open("dictate", preferences=key)
        assert "SoX Is Not Installed" in markdown(view)
        assert empty(port.open("recording-history", preferences=key)[1]) == "No Recordings"
    programs = Programs(data, sox=SOX.replace("LOUD", "9000"))
    with web(routes) as (origin, _), port_of("advanced-speech-to-text", data, origin, programs.env, copy=True,
                                             paste=lambda call: paste.append(call["text"]) or (RuntimeError("no field") if len(paste) == 2 else True)) as port:
        session, view = port.open("dictate", preferences={**key, "language": "ru", "prompt": "Тезбар", "customPromptSlack": "Пиши коротко"})
        view = until(port, session, recording)
        assert titles(view) == ["Stop Recording", "Slack Message", "Email", "Report"]
        do(port, session, view, "Stop and Transcribe", "Stop Recording")
        view = until(port, session, result)
        assert "Привет, мир." in markdown(view) and "Pasted" in labels(view["root"])["Note"]
        assert paste == ["Привет, мир."] and calls(port, "copy") == [{"text": "Привет, мир."}]
        url, headers, body = seen[-1]
        assert headers["content-type"].startswith("multipart/form-data") and b"RIFF" in body and b"audio/wav" in body
        for part in ["gpt-transcribe", 'name="languages[]"', "\r\nru\r\n", "Тезбар"]:
            assert part.encode() in body, part
        assert b"temperature" not in body

        view = do(port, session, view, "Format as Email")
        view = until(port, session, result)
        assert "**Hi**" in markdown(view) and labels(view["root"])["Form"] == "Email"
        assert seen[-1][2]["model"] == "gpt-6-luna" and seen[-1][2]["messages"][1]["content"] == "Привет, мир."
        view = do(port, session, view, "Use Original")
        assert "Привет" in markdown(view) and "Use Original" not in buttons(view)
        replies["chat"] = (429, {"error": {"code": "insufficient_quota"}})
        do(port, session, view, "Format as Slack Message")
        view = until(port, session, result)
        assert "Привет" in markdown(view) and "no credit" in labels(view["root"])["Note"]
        assert seen[-1][2]["messages"][0]["content"] == "Пиши коротко"
        do(port, session, view, "Copy to Clipboard")
        do(port, session, view, "Paste to Selected Field", error="no field")

        # The recording is still there after a failure.
        replies["speech"], replies["chat"] = (500, "down"), (200, {"choices": [{"message": {"content": "Отчёт"}}]})
        do(port, session, view, "New Recording")
        view = until(port, session, recording)
        do(port, session, view, "Stop and Format as Report", "Report")
        view = until(port, session, result)
        assert "error 500" in markdown(view)
        replies["speech"] = (200, {"text": "Итог"})
        do(port, session, view, "Transcribe Again")
        view = until(port, session, result)
        assert "Отчёт" in markdown(view) and len(paste) == 2 and len(programs.started("sox")) == 2
        do(port, session, view, "New Recording")
        view = until(port, session, recording)
        view = do(port, session, view, "Cancel Recording", "Report")
        assert "Recording Cancelled" in markdown(view)

        session, view = port.open("recording-history", preferences={**key, "model": "whisper-1", "temperature": "0.5"})
        assert [notes(item) for item in items(view)] == [["Transcribed"], ["Transcribed"]]
        newest = items(view)[0]
        found = labels(view["root"]["children"][0]["children"][0])
        assert found["Length"] == "1 word" and found["File"].startswith("recording-") and "KB" in found["Size"]
        port.act(session, action(view, "Copy Transcription", newest))
        assert calls(port, "copy")[-1]["text"] == "Итог"
        replies["speech"] = (401, {"error": {"message": f"Incorrect {KEY}"}})
        port.act(session, action(view, "Transcribe Again", newest))
        view = until(port, session, ready)
        assert "did not accept" in dumps(view) and KEY not in dumps(view) and "Open Settings" in buttons(view, items(view)[0])
        replies["speech"] = (200, {"text": "Новый текст"})
        port.act(session, action(view, "Transcribe Again", items(view)[0]))
        view = until(port, session, ready)
        assert "Новый текст" in dumps(view) and calls(port, "copy")[-1]["text"] == "Новый текст"
        assert b"gpt-transcribe" in seen[-1][2] and b"temperature" not in seen[-1][2], "a choice of version 0.1.0 still works"
        assert len(items(port.search(session, "новый"))) == 1 and empty(port.search(session, "zzz")) == "No Matching Recordings"
        view = port.search(session, "")
        files = sorted((port.data / "recordings").glob("*.wav"))
        os.utime(files[0], (1, 1))
        view = port.act(session, action(view, "Refresh List"))
        assert len(items(view)) == 1 and not files[0].exists() and files[1].exists()
        assert KEY.encode() not in stored(port)


def test_silence_is_explained(data):
    programs = Programs(data, sox=SOX.replace("LOUD", "0"))
    with port_of("advanced-speech-to-text", data, env=programs.env) as port:
        session, _ = port.open("dictate", preferences={"openaiApiKey": KEY})
        view = until(port, session, recording)
        do(port, session, view, "Stop and Transcribe", "Stop Recording")
        assert "recording is silent" in markdown(until(port, session, result))
        Programs(data, sox="say('no default audio device', sys.stderr)\nsys.exit(2)")
        do(port, session, port.refresh(session), "New Recording")
        assert "no default audio device" in markdown(until(port, session, result))
        assert not list((port.data / "recordings").glob("*"))


# ---- Dash Off

CLIENT = "12-ab.apps.googleusercontent.com"
SCOPE = "https://www.googleapis.com/auth/gmail.send"


def google(mode, api):
    """Google's token service. `api` answers everything else."""
    mode.update(grants=0)

    def routes(method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        if host == "oauth2.googleapis.com":
            form = {k: v[0] for k, v in parse_qs(body.decode()).items()}
            if path == "/revoke":
                return 200, {}
            assert form["client_id"] == CLIENT and form["client_secret"] == "google-client-secret", form
            if form["grant_type"] == "authorization_code":
                digest = hashlib.sha256(form["code_verifier"].encode()).digest()
                assert base64.urlsafe_b64encode(digest).decode().rstrip("=") == mode["challenge"]
            elif mode.get("withdrawn"):
                return 400, {"error": "invalid_grant"}
            mode["grants"] += 1
            return 200, {"access_token": f"access-{mode['grants']}", "expires_in": 3600, "scope": SCOPE, "refresh_token": "refresh-one"}
        if given["authorization"] != f"Bearer access-{mode['grants']}" or mode.get("expired") == mode["grants"]:
            return 401, {"error": {"code": 401, "message": "expired"}}
        return api(f"{method} {host}{path}", json.loads(body))
    return routes


def sign_in(port, session, view, mode):
    """Plays the browser. Returns the first screen after the sign-in."""
    port.act(session, action(view, "Sign In with Google"), clientSecret="google-client-secret")
    target = urlsplit(calls(port, "open")[-1]["target"])
    assert (target.scheme, target.netloc) == ("https", "accounts.google.com")
    asked = {k: v[0] for k, v in parse_qs(target.query).items()}
    assert asked["scope"] == SCOPE and asked["code_challenge_method"] == "S256"
    mode["challenge"] = asked["code_challenge"]
    try:
        urlopen(f"{asked['redirect_uri']}?state=wrong&code=x", timeout=10)
        raise AssertionError("an answer with another state was taken")
    except HTTPError as error:
        assert error.code == 404
    assert "Tezbar" in urlopen(f"{asked['redirect_uri']}?state={asked['state']}&code=4%2Fcode", timeout=10).read().decode()
    return until(port, session, lambda view: view["root"]["type"] == "Form" and "note" in fields(view))


def opened(mail):
    """The headers and the text of a message as it was sent."""
    raw = base64.urlsafe_b64decode(mail["raw"] + "==").decode("ascii")
    from email import message_from_string, policy
    message = message_from_string(raw, policy=policy.default)
    return message, message.get_content().replace("\r\n", "\n").rstrip("\n")


def test_dash_off_sends_mail_once(data):
    mode, sent, answer, down = {}, [], {"response": 0}, []
    chosen = {"text": "Важно: чай ☕\nCc: spy@x.y"}

    def api(call, body):
        assert call == "POST gmail.googleapis.com/gmail/v1/users/me/messages/send"
        if down:
            return down[0]
        sent.append(body)
        return 200, {"id": "m1"}
    mine = {"googleClientId": CLIENT, "defaultAddresses": "me@site.example, ann@site.example"}
    with harness.web(google(mode, api)) as (origin, seen), \
            port_of("dash-off", data, origin, open=True, copy=True, settings=True, blur=True, confirm=lambda _: answer,
                    select=lambda _: chosen["text"] or RuntimeError("nothing is selected")) as port:
        port.open("email-selected-text", preferences={**mine, "googleClientId": ""}, error="client ID")
        port.open("email-selected-text", preferences=mine, error="Sign in to Google first")
        port.open("email-selected-text", preferences={**mine, "defaultAddresses": "me"}, error="not an email address")
        session, view = port.open("email-form")
        assert "Desktop app" in markdown(view) and "Gmail API" in markdown(view)
        do(port, session, view, "Open Settings")
        session, view = port.open("email-form", preferences=mine)
        view = sign_in(port, session, view, mode)
        assert fields(view)["note"]["defaultValue"] == chosen["text"] and fields(view)["subject"]["defaultValue"] == "Note To Self"
        assert [fields(view)[name]["defaultValue"] for name in ["to-0", "to-1"]] == [True, False]

        assert port.open("email-selected-text", preferences=mine)[1]["mode"] == "unchanged" and sent == []
        answer.update(YES)
        assert "Email sent" in said(port.open("email-selected-text", preferences=mine)[1])
        mail, text = opened(sent[-1])
        assert (mail["To"], mail["Bcc"], mail["Cc"], mail["Subject"], text) == ("me@site.example", "ann@site.example", None, "Note To Self", chosen["text"])
        chosen["text"] = ""
        port.open("email-selected-text", preferences=mine, error="No text is selected")

        submit(port, session, view, "Send", error="Missing recipient", **{"to-0": False})
        submit(port, session, view, "Send", error="not an email address", bcc="x y@z")
        submit(port, session, view, "Send", error="message is empty", note=" ")
        assert len(sent) == 1
        for failure, reason in [((500, "x"), "having problems"), ((429, {}), "rate limiting"),
                                ((403, {"error": {"message": "off", "details": [{"reason": "SERVICE_DISABLED"}]}}), "Gmail API is not enabled")]:
            down[:] = [failure]
            submit(port, session, view, "Send", error=reason)
        down.clear()
        mode["expired"] = mode["grants"]
        page = submit(port, session, view, "Send", subject="Тема " * 20, bcc="bob@site.example, ME@site.example")
        mail, text = opened(sent[-1])
        assert len(sent) == 2 and (mail["To"], mail["Bcc"], mail["Subject"]) == ("me@site.example", "bob@site.example", ("Тема " * 20).strip())
        assert "Email Sent" in markdown(page) and buttons(page) == ["Write Another"]
        view = do(port, session, page, "Write Another")
        assert fields(view)["note"]["defaultValue"] == ""

        mode["expired"], mode["withdrawn"] = mode["grants"], True
        page = submit(port, session, view, "Send", note="x")
        assert "Sign in again" in markdown(page) and len(sent) == 2
        mode.pop("withdrawn")
        view = sign_in(port, session, page, mode)
        page = do(port, session, view, "Sign Out of Google")
        assert "Signed out" in said(page) and seen[-1][2] == "/revoke"
        port.dispose(session)
        assert calls(port, "blur")[-1]["suppress"] is False
        for secret in ["google-client-secret", "refresh-one", "access-1"]:
            assert secret.encode() not in stored(port)


if __name__ == "__main__":
    run(globals())
