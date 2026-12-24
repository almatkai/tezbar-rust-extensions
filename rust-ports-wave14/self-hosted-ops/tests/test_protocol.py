"""Protocol tests for the self-hosted-ops lane. Run through tools/verify.py.

Every request goes to a local server and PicGo is a stand-in package in a temporary home, so
nothing here can reach a real account, server or PicGo configuration.
"""
import base64
from contextlib import contextmanager
from datetime import date, datetime, timedelta, timezone
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = sys.platform == "win32"


def ago(**time):
    return (datetime.now(timezone.utc) - timedelta(**time)).isoformat(timespec="seconds")


# --- a fake service and helpers ---------------------------------------------------------------

class Site:
    """Canned answers by "METHOD path", with `prefix` left out of the path. An answer is JSON
    data, a finished (status, body), or a function of the query and the body."""

    def __init__(self, prefix, table, allowed=lambda headers: True, changes=()):
        self.prefix, self.table, self.allowed, self.changes = prefix, table, allowed, changes
        self.down = self.stuck = None  # an answer for every request, or only for changes
        self.writes, self.asked = [], []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{host}{unquote(path)}".removeprefix(self.prefix)
        query = dict(parse_qsl(query, keep_blank_values=True))
        change = method != "GET" or key.endswith(self.changes or ("\0",))
        if change:
            self.writes.append((method, key, query, json.loads(body) if body else None))
        else:
            self.asked.append((key, query))
        if self.down or (change and self.stuck):
            return self.down or self.stuck
        if not self.allowed({name.lower(): value for name, value in headers.items()}):
            return 401, {"message": "who are you"}
        answer = self.table.get(f"{method} {key}")
        if callable(answer):
            answer = answer(query, json.loads(body) if body else None)
        if answer is None:
            return 404, {"message": f"no {method} {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)


@contextmanager
def drive(data, slug, site, secrets=(), env=None, effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret
    may be in a view, a host call or a file of the extension."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": say, **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        port.say, port.replies, inner = say, [], port.request

        def request(*args, **params):
            reply = inner(*args, **params)
            port.replies.append(reply)
            return reply

        port.request = request
        yield port
        shown = json.dumps([port.replies, port.calls, port.events], ensure_ascii=False)
        stored = b"".join(f.read_bytes() for f in Path(data).rglob("*") if f.is_file())
        for secret in secrets:
            assert secret not in shown, f"{secret[:4]}… is visible: {shown[max(0, shown.find(secret) - 200):][:260]}"
            assert secret.encode() not in stored, "A secret is stored in plain text"


def props(view):
    return view["root"]["props"]


def markdown(view):
    return props(view)["markdown"].replace("\\", "")


def pairs(metadata):
    return {n["props"]["title"]: n["props"]["text"] for n in metadata["children"]}


def row(view, title, kind="List.Item"):
    found = next((p for p in items(view, kind) if p["title"] == title), None)
    assert found, f"No {title!r} in {titles(view, kind)}: {props(view)} {view['root']['children'][:1]}"
    return found


def panel(view, title):
    """Markdown and labels beside a list row."""
    item = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    detail = item["children"][0]
    return detail["props"]["markdown"].replace("\\", ""), pairs(detail["metadata"])


def notes(item):
    return [a.get("text") or a["tag"]["value"] for a in item["accessories"]]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def options(view, field):
    node = next(n for n in view["root"]["children"] if n["props"].get("id") == field)
    return {o["props"]["title"]: o["props"]["value"] for o in node["children"]}


def dump(view):
    return json.dumps(view["root"], ensure_ascii=False)


def toast(view, style="success"):
    effect = view["effects"][0]
    assert effect.get("style") == style, effect
    return effect["title"]


def press(port, session, view, title, item=None, /, **values):
    return port.act(session, action(view, title, row(view, item) if item else None), **values)


def choose(port, session, view, value):
    """Picks `value` in the dropdown of the search bar."""
    dropdown = props(view)["searchBarAccessory"]
    assert value in [o["props"]["value"] for o in dropdown["children"]], dropdown
    return port.act(session, dropdown["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def opened(port):
    method, params = port.calls[-1]
    assert method == "host.shell.open", port.calls[-1]
    return params["target"]


def copied(port):
    method, params = [c for c in port.calls if c[0] == "host.clipboard.write"][-1]
    return params["text"]


def refuses(port, session, view, title, item=None, /, *, named=(), **values):
    """The question comes, and "Cancel" changes nothing."""
    port.say["response"] = 0
    reply = press(port, session, view, title, item, **values)
    port.say["response"] = 1
    assert reply["mode"] == "unchanged", reply
    method, question = port.calls[-1]
    assert method == "host.dialog.confirm", port.calls[-1]
    for name in named:
        assert name in question["title"] + question["message"], (name, question)


def once(port, site, session, view, title, item=None, /, **values):
    """A change is sent one time, also when the server fails. Then it is done again and works.
    Returns the last view and the request."""
    count, site.stuck = len(site.writes), (503, "down")
    view = press(port, session, view, title, item, **values)
    assert "503" in toast(view, "failure"), view["effects"]
    assert len(site.writes) == count + 1, site.writes
    site.stuck = None
    view = press(port, session, view, title, item, **values)
    toast(view)
    assert len(site.writes) == count + 2 and site.writes[-1] == site.writes[-2], site.writes
    return view, site.writes[-1]


def guarded(port, site, session, view, title, item=None, /, *, named=(), **values):
    count = len(site.writes)
    refuses(port, session, view, title, item, named=named, **values)
    assert len(site.writes) == count, site.writes
    return once(port, site, session, view, title, item, **values)


def fails_and_recovers(data, slug, site, command, preferences, good, secret=None, odd=((200, "[1]"),)):
    """Every kind of trouble gives a readable screen, nothing is asked twice, "Refresh" recovers."""
    with drive(data, slug, site, [secret] if secret else []) as port:
        session = view = None
        for down, said in [((503, "down"), "503"), ((429, {}), "limiting"), ((404, {}), "could not find"),
                           ((200, "<html>hello"), "could not be read"), ((200, "null"), ""), *((o, "") for o in odd),
                           ((401, {"message": f"bad {secret}"}), "did not accept your key")]:
            site.down, before = down, len(site.asked)
            if session is None:
                session, view = port.open(command, preferences=preferences)
            else:
                view = press(port, session, view, "Refresh")
            assert said in dump(view) and good not in dump(view), (down, view)
            asked = [json.dumps(a) for a in site.asked[before:]]
            assert asked and len(asked) == len(set(asked)), asked
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open", port.calls[-1]
        site.down = None
        view = press(port, session, view, "Refresh")
        assert good in dump(view), view
        port.dispose(session)
        assert not site.writes, site.writes


def needs_setup(data, slug, command, said, preferences=None):
    """Without a key nothing is sent, and the screen says what to do."""
    site = Site("", {})
    with drive(data, slug, site) as port:
        session, view = port.open(command, preferences=preferences)
        assert said in dump(view), view
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open" and not site.asked


def bearer(secret):
    return lambda headers: headers.get("authorization") == f"Bearer {secret}"


TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


def menus(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def entries(port):
    return [entry["title"] for entry in menus(port)[-1]["items"]]


def click(port, title):
    menu = menus(port)[-1]
    entry = next(i for i in menu["items"] if i["title"].startswith(title))
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def pump(port, method, count):
    """Serves host calls of background work until `method` was called `count` times."""
    while sum(name == method for name, _ in port.calls) < count:
        frame = port._frame(30)
        if frame["type"] == "request":
            port._serve(frame)


# --- Coolify ----------------------------------------------------------------------------------

CO_TOKEN = "co-secret-0451"
CO = {"coolify_url": "https://coolify.example/", "api_token": CO_TOKEN}
CO_KEY = "-----BEGIN KEY-----\nprivate-0451\n-----END KEY-----"


def coolify():
    resources = [
        {"uuid": "a1", "name": "Сайт 🚀", "type": "application", "status": "running:healthy", "server": {"name": "главный"}},
        {"uuid": "a2", "name": "api", "type": "application", "status": "running:unhealthy"},
        {"uuid": "d1", "name": "db", "type": "standalone-postgresql", "status": "exited:unhealthy"},
    ]
    deployment = {"deployment_uuid": "x1", "application_name": "Сайт", "server_name": "главный", "status": "in_progress",
                  "created_at": ago(minutes=5), "deployment_url": "/project/1/deployment/x1", "logs": "log-line-77"}
    table = {
        "GET servers": [{"uuid": "s1", "name": "Главный", "description": "Основной", "ip": "10.0.0.5", "is_reachable": True, "is_usable": True},
                        {"uuid": "s2", "name": "old", "description": None, "ip": "10.0.0.6", "is_reachable": 0, "is_usable": 0}],
        "GET servers/s1": {"uuid": "s1", "ip": "10.0.0.5", "port": 22, "user": "root", "proxy": {"type": "TRAEFIK", "status": "running"}},
        "GET servers/s1/resources": resources[:1],
        "POST servers": (201, {"uuid": "s3"}),
        "GET security/keys": [{"id": 3, "uuid": "k1", "name": "deploy", "description": "Для сервера", "public_key": "ssh-ed25519 AAAA",
                               "private_key": CO_KEY, "is_git_related": True}],
        "GET resources": resources,
        "GET applications/a1/restart": {"message": "Restart request queued."},
        "GET applications/a1/stop": {"message": "Stopping."},
        "GET databases/d1/start": {"message": "Starting."},
        "DELETE applications/a2": {"message": "Deletion queued."},
        "GET deployments/applications/a1": {"count": 1, "deployments": [deployment]},
        "GET deployments/applications/a2": (500, "down"),
        "GET teams": [{"id": 0, "name": "Команда", "description": "Все"}],
        "GET teams/0/members": [{"id": 1, "name": "Анна", "email": "a@example.com", "two_factor_confirmed_at": None}],
        "GET projects": [{"uuid": "p1", "name": "Магазин", "description": None}],
        "GET projects/p1": {"uuid": "p1", "environments": [{"id": 5, "name": "production", "description": ""}]},
        "GET projects/p1/production": {"id": 5, "applications": [resources[0]], "postgresqls": [resources[2]], "services": []},
        "GET applications/a1/envs": [{"uuid": "e1", "key": "DB_PASSWORD", "value": "`hidden-0451`", "is_build_time": True}],
        "POST projects": (201, {"uuid": "p2"}),
        "PATCH projects/p1": (201, {"uuid": "p1"}),
        "DELETE projects/p1": {"message": "Project deleted."},
    }
    return Site("coolify.example/api/v1/", table, bearer(CO_TOKEN), changes=("/restart", "/stop", "/start"))


def test_coolify_trouble(data):
    needs_setup(data / "a", "coolify", "servers", "API token")
    needs_setup(data / "b", "coolify", "servers", "starting with http", {**CO, "coolify_url": "coolify.example"})
    fails_and_recovers(data / "c", "coolify", coolify(), "servers", CO, "Главный", CO_TOKEN)


def test_coolify_servers(data):
    site = coolify()
    with drive(data, "coolify", site, [CO_TOKEN, "private-0451"]) as port:
        session, view = port.open("servers", preferences=CO)
        assert titles(view) == ["Главный", "old"]
        assert [notes(row(view, t))[0] for t in titles(view)] == ["Ready", "Unreachable"]
        assert titles(port.search(session, "ОСНОВНОЙ")) == ["Главный"]
        assert "No Matches" in dump(port.search(session, "нет такого"))
        view = port.search(session, "")
        press(port, session, view, "Open in Coolify", "Главный")
        assert opened(port) == "https://coolify.example/server/s1"
        view = press(port, session, view, "View Details", "Главный")
        assert '"user": "root"' in markdown(view) and pairs(view["root"]["metadata"])["Proxy"] == "TRAEFIK running"
        view = press(port, session, back(port, session, view), "View Resources", "Главный")
        assert titles(view) == ["Сайт 🚀"]
        view = press(port, session, back(port, session, view), "Add Server", "old")
        assert options(view, "private_key_uuid") == {"deploy": "k1"}
        form = {"name": "Новый", "description": "", "ip": "srv.example", "port": "99999", "user": "root",
                "private_key_uuid": "k1", "is_build_server": True}
        view = press(port, session, view, "Add Server", **form)
        assert toast(view, "failure") and "65535" in fields(view)["port"]["error"] and not site.writes
        assert fields(view)["name"]["defaultValue"] == "Новый"
        view, sent = once(port, site, session, view, "Add Server", **{**form, "port": "2222"})
        assert sent == ("POST", "servers", {}, {**form, "port": 2222})
        assert "Новый" in toast(view) and titles(view) == ["Главный", "old"]


def test_coolify_resources(data):
    site = coolify()
    with drive(data, "coolify", site, [CO_TOKEN]) as port:
        session, view = port.open("resources", preferences=CO)
        assert titles(view) == ["Сайт 🚀", "api", "db"] and "Not healthy" in notes(row(view, "api"))
        view, sent = once(port, site, session, view, "Deploy", "db")
        assert sent[1] == "databases/d1/start" and "Starting." in toast(view)
        view, sent = guarded(port, site, session, view, "Redeploy", "Сайт 🚀", named=["Сайт"])
        assert sent[:2] == ("GET", "applications/a1/restart")
        view, sent = guarded(port, site, session, view, "Stop", "Сайт 🚀", named=["Сайт"])
        assert sent[1] == "applications/a1/stop"
        view = press(port, session, view, "Delete…", "api")
        choice = {"delete_volumes": True, "delete_connected_networks": False, "delete_configurations": True, "docker_cleanup": False}
        view, sent = guarded(port, site, session, view, "Delete Resource", named=["api", "volumes"], **choice)
        assert sent[:3] == ("DELETE", "applications/a2", {k: str(v).lower() for k, v in choice.items()})
        assert "Deleted api" in toast(view) and "api" in titles(view)
        site.table["GET resources"] = []
        assert "No Resources" in dump(press(port, session, view, "Refresh"))


def test_coolify_deployments(data):
    site = coolify()
    with drive(data, "coolify", site, [CO_TOKEN, "log-line-77"]) as port:
        session, view = port.open("search-deployments", preferences=CO)
        assert titles(view) == ["1 application(s) gave no answer", "Сайт"] and notes(row(view, "Сайт"))[0] == "in_progress"
        press(port, session, view, "Open Deployment", "Сайт")
        assert opened(port) == "https://coolify.example/project/1/deployment/x1"
        # No history at all is a failure, not an empty list.
        site.table["GET deployments/applications/a1"] = (503, "down")
        view = press(port, session, view, "Refresh")
        assert "Server Trouble" in dump(view)
        site.table["GET deployments/applications/a1"] = site.table["GET deployments/applications/a2"] = {"deployments": []}
        assert "No Deployments" in dump(press(port, session, view, "Refresh"))


def test_coolify_projects_teams_and_keys(data):
    site = coolify()
    with drive(data / "a", "coolify", site, [CO_TOKEN]) as port:
        session, view = port.open("projects", preferences=CO)
        view = press(port, session, view, "View Environments", "Магазин")
        view = press(port, session, view, "View Resources", "production")
        assert titles(view) == ["Сайт 🚀", "db"]
        view = press(port, session, view, "View Environment Variables", "Сайт 🚀")
        assert "hidden-0451" not in dump(view) and panel(view, "DB_PASSWORD")[1]["Build variable"] == "Yes"
        press(port, session, view, "Copy Value", "DB_PASSWORD")
        assert copied(port) == "`hidden-0451`"
        view = press(port, session, view, "Show Values", "DB_PASSWORD")
        assert "hidden-0451" in panel(view, "DB_PASSWORD")[0]
        for _ in range(3):
            view = back(port, session, view)
        assert titles(view) == ["Магазин"]
        view = press(port, session, view, "Add Project", "Магазин")
        assert "error" in fields(press(port, session, view, "Add Project", name=" ", description=""))["name"] and not site.writes
        view = press(port, session, port.search(session, ""), "Add Project", name="Блог", description="x")
        assert site.writes == [("POST", "projects", {}, {"name": "Блог", "description": "x"})] and "Блог" in toast(view)
        view = press(port, session, view, "Update Project", "Магазин")
        assert fields(view)["name"]["defaultValue"] == "Магазин"
        view, sent = once(port, site, session, view, "Update Project", name="Лавка", description="")
        assert sent == ("PATCH", "projects/p1", {}, {"name": "Лавка", "description": ""})
        view, sent = guarded(port, site, session, view, "Delete Project", "Магазин", named=["Магазин"])
        assert sent[:2] == ("DELETE", "projects/p1")
        session, view = port.open("teams", preferences=CO)
        view = press(port, session, view, "View Members", "Команда")
        assert notes(row(view, "Анна")) == ["2FA off"]
        press(port, session, view, "Copy Email", "Анна")
        assert copied(port) == "a@example.com"
    with drive(data / "b", "coolify", site, [CO_TOKEN]) as port:
        session, view = port.open("private-keys", preferences=CO)
        assert "private-0451" not in json.dumps(port.replies)
        press(port, session, view, "Copy Public Key", "deploy")
        assert copied(port) == "ssh-ed25519 AAAA"
        press(port, session, view, "Copy Private Key", "deploy")
        assert copied(port) == CO_KEY and "private-0451" not in json.dumps(port.replies)
        assert "private-0451" in markdown(press(port, session, view, "Show Private Key", "deploy"))


def test_coolify_menu(data):
    site, preferences = coolify(), {**CO, "maxDeployments": "5"}
    with drive(data, "coolify", site, [CO_TOKEN], effects=TRAY) as port:
        port.open("menu-bar-deployments", error="API token")
        assert not port.calls and not site.asked
        port.open("menu-bar-deployments", preferences=preferences)
        assert "Сайт – in progress, 5 minutes ago" in entries(port), entries(port)
        assert ("deployments/applications/a1", {"take": "5"}) in site.asked
        search = next(i for i in menus(port)[-1]["items"] if i["title"] == "Search Deployments")
        assert search["commandName"] == "search-deployments"
        click(port, "Сайт")
        assert ("host.shell.open", {"target": "https://coolify.example/project/1/deployment/x1"}) in port.calls
        site.down = (503, "down")
        click(port, "Refresh Now")
        assert any("503" in title for title in entries(port)), entries(port)
        site.down = None
        click(port, "Refresh Now")
        assert any(title.startswith("Сайт") for title in entries(port))
        click(port, "Open Settings")
        assert "host.settings.open" in [method for method, _ in port.calls]
    # Tezbar starts again and hands the lease back, without the preferences.
    with drive(data, "coolify", site, [CO_TOKEN], effects=TRAY) as port:
        port.request("background.activate", key="menu-bar-deployments", data={})
        pump(port, "host.tray.set", 1)
        assert any(t.startswith("Сайт") for t in entries(port)), entries(port)
        click(port, "Remove This Item")
        assert [m for m, _ in port.calls][-2:] == ["host.background.release", "host.tray.remove"]


# --- Gotify -----------------------------------------------------------------------------------

GO_TOKEN = "go-secret-0451"
GO = {"endpoint": "https://gotify.example/push/", "token": GO_TOKEN}


def gotify():
    messages = [
        {"id": 5, "appid": 1, "title": "Резерв", "message": "Ваш код 123456 готов", "priority": 5, "date": ago(minutes=3),
         "extras": {"metadata::extract::regex": "\\d{6}", "client::notification": {"click": {"url": "https://example.com/x"}}}},
        {"id": 4, "appid": 2, "title": "", "message": "*сборка*\nвторая", "priority": 0, "date": "когда-то"},
        {"id": 3, "appid": 2, "title": "Старое", "message": "", "priority": 0, "date": ago(days=2)},
    ]

    def page(app=None):
        def answer(query, _):
            since = int(query["since"])
            found = [m for m in site.messages if (not since or m["id"] < since) and app in (None, m["appid"])][:2]
            return {"messages": found, "paging": {"limit": 2, "size": len(found), "since": 0}}
        return answer

    site = Site("gotify.example/push/", {
        "GET application": [{"id": 1, "name": "Бэкап", "token": "app-secret-1"}, {"id": 2, "name": "CI", "token": "app-secret-2"}],
        "GET message": page(), "GET application/2/message": page(2),
        "DELETE message/5": (200, ""), "DELETE application/2/message": (200, ""),
    }, lambda headers: headers.get("x-gotify-key") == GO_TOKEN)
    site.messages = messages
    return site


def test_gotify_trouble(data):
    needs_setup(data / "a", "gotify", "messages", "client token", {"endpoint": "http://10.0.0.2:8080"})
    fails_and_recovers(data / "b", "gotify", gotify(), "messages", GO, "Резерв", GO_TOKEN)
    # Nothing listens there.
    with Port(BINS, LANE, "gotify", data / "c", {}, "http://127.0.0.1:9") as port:
        _, view = port.open("messages", preferences=GO)
        assert "No Answer from Gotify" in dump(view) and action(view, "Refresh"), view


def test_gotify_messages(data):
    site = gotify()
    secrets = [GO_TOKEN, "app-secret-1", "app-secret-2"]
    with drive(data, "gotify", site, secrets) as port:
        session, view = port.open("messages", preferences=GO)
        assert titles(view) == ["Резерв", "*сборка*"] and view["refreshMs"] == 10_000
        text, labels = panel(view, "Резерв")
        assert text == "123456" and labels["Original"] == "Ваш код 123456 готов" and labels["From"] == "Бэкап"
        press(port, session, view, "Copy Message", "Резерв")
        assert copied(port) == "123456"
        press(port, session, view, "Open Link", "Резерв")
        assert opened(port) == "https://example.com/x"
        assert props(view)["pagination"]["hasMore"]
        view = more(port, session)
        assert titles(view)[-1] == "Старое" and not props(view)["pagination"]["hasMore"]
        # A new message appears by itself; trouble meanwhile does not disturb the list.
        assert port.refresh(session)["mode"] == "unchanged"
        site.down = (503, "down")
        assert port.refresh(session)["mode"] == "unchanged"
        site.down = None
        site.messages.insert(0, {"id": 6, "appid": 2, "title": "Новое ✨", "message": "# x", "date": ago()})
        view = port.refresh(session)
        assert titles(view) == ["Новое ✨", "Резерв", "*сборка*", "Старое"] and notes(row(view, "Новое ✨")) == ["New"]
        view = press(port, session, view, "Mark as Read", "Новое ✨")
        assert notes(row(view, "Новое ✨")) == [] and port.refresh(session)["mode"] == "unchanged"
        view, sent = guarded(port, site, session, view, "Delete Message", "Резерв")
        assert sent[:2] == ("DELETE", "message/5")
        view = choose(port, session, view, "2")
        assert titles(view) == ["Новое ✨", "*сборка*"]
        view, sent = guarded(port, site, session, view, "Delete All Messages", "Новое ✨", named=["CI"])
        assert sent[:2] == ("DELETE", "application/2/message")
        site.messages.clear()
        assert "No Messages" in dump(press(port, session, view, "Refresh"))
        _, view = port.open("messages", preferences=GO)
        assert props(view)["searchBarAccessory"]["props"]["value"] == "2"


# --- changedetection.io -----------------------------------------------------------------------

CD_KEY = "cd-secret-0451"
CD = {"instance_url": "https://cd.example", "api_key": CD_KEY}
PNG = b"\x89PNG\r\n\x1a\n" + bytes(40)


def changes():
    table = {
        "GET api/v1/watch": {
            "w1": {"url": "https://shop.example/цена", "title": None, "page_title": "Цена", "viewed": False, "last_changed": 1_700_000_100,
                   "last_checked": 1_700_000_200, "last_error": False},
            "w2": {"url": "https://b.example", "title": "B", "viewed": True, "last_changed": 1_700_000_300, "last_checked": 1, "last_error": "HTTP 403"},
            "w3": {"url": "https://c.example", "title": "C", "viewed": True, "last_changed": 1_600_000_000, "last_checked": 0},
        },
        "GET api/v1/watch/w1": {"title": "Цена *сегодня*", "tags": ["t1"], "check_count": 7, "method": "GET", "paused": False, "last_error": False},
        "GET api/v1/tags": {"t1": {"title": "Покупки"}},
        "GET api/v1/watch/w1/history/latest": (200, "100 ₽\n```\n# не заголовок"),
        "GET static/screenshot/w1": (200, PNG),
        "GET api/v1/watch/w1/history": {"1700000000": "/a", "1700000100": "/b"},
        "PUT api/v1/watch/w1": (200, "OK"),
        "DELETE api/v1/watch/w1": (204, ""),
        "POST api/v1/watch": (201, {"uuid": "w4"}),
    }
    return Site("cd.example/", table, lambda headers: headers.get("x-api-key") == CD_KEY)


def test_changedetection_trouble(data):
    needs_setup(data / "a", "changedetection-io", "list-watches", "API key", {"instance_url": "http://nas:5000"})
    fails_and_recovers(data / "b", "changedetection-io", changes(), "list-watches", CD, "shop.example", CD_KEY)


def test_changedetection_watches(data):
    site = changes()
    first = "https://shop.example/цена"
    with drive(data, "changedetection-io", site, [CD_KEY]) as port:
        session, view = port.open("list-watches", preferences=CD)
        assert titles(view) == [first, "https://b.example", "https://c.example"]
        assert row(view, "https://b.example")["subtitle"] == "HTTP 403"
        view = choose(port, session, view, "changed_asc")
        assert titles(view) == [first, "https://c.example", "https://b.example"]
        press(port, session, view, "Open Diff", first)
        assert opened(port) == "https://cd.example/diff/w1#text"
        view = press(port, session, view, "View Details", first)
        assert "Цена *сегодня*" in markdown(view) and "100 ₽" in markdown(view) and "data:image/png;base64," in markdown(view)
        assert pairs(view["root"]["metadata"])["Tags"] == "Покупки"
        # The page is still useful without a snapshot and a screenshot.
        latest = site.table.pop("GET api/v1/watch/w1/history/latest"), site.table.pop("GET static/screenshot/w1")
        view = press(port, session, view, "Refresh")
        assert "Nothing has been stored" in markdown(view) and "data:image" not in markdown(view) and latest
        view = press(port, session, view, "View History")
        assert len(titles(view)) == 2
        port.act(session, action(view, "Open Diff", items(view)[0]))
        assert opened(port) == "https://cd.example/diff/w1?from_version=1700000000&to_version=1700000100#text"
        view = back(port, session, back(port, session, view))
        view = press(port, session, view, "Mark as Seen", first)
        assert site.writes[-1][:2] == ("PUT", "api/v1/watch/w1") and site.writes[-1][3]["last_viewed"] > 1_700_000_000
        assert len(site.writes) == 1 and toast(view)
        view, sent = guarded(port, site, session, view, "Delete Watch", first, named=[first])
        assert sent[:2] == ("DELETE", "api/v1/watch/w1")
        count = len(site.writes)
        view = press(port, session, view, "Create Watch", first)
        form = {"title": "", "paused": True, "muted": False, "method": "GET"}
        view = press(port, session, view, "Create Watch", url="shop.example", **form)
        assert "https://" in fields(view)["url"]["error"] and len(site.writes) == count
        view, sent = once(port, site, session, view, "Create Watch", url="https://new.example/я", **form)
        assert sent[3] == {"url": "https://new.example/я", "paused": True, "notification_muted": False, "method": "GET"}
        _, view = port.open("list-watches", preferences=CD)
        assert titles(view)[1] == "https://c.example", "The order is remembered"
        site.table["GET api/v1/watch"] = {}
        _, view = port.open("list-watches", preferences=CD)
        assert "No Watches" in dump(view)


# --- LiteLLM ----------------------------------------------------------------------------------

LL_KEY = "sk-secret-0451"
LL = {"baseUrl": "https://llm.example/", "apiKey": LL_KEY}


def litellm():
    def figures(spend, count):
        return {"spend": spend, "prompt_tokens": 1000, "completion_tokens": 500, "api_requests": count}

    def activity(query, _):
        page = int(query["page"])
        rows = [{"date": date.today().isoformat(), "metrics": figures(site.spend, 3),
                 "breakdown": {"models": {"gpt-5": {"metrics": figures(site.spend, 3)}}}},
                {"date": date.today().isoformat(), "metrics": figures(0.5, 1),
                 "breakdown": {"models": {"модель": {"metrics": figures(0.5, 1)}}}}]
        return {"results": rows[page - 1:page], "metadata": {"has_more": page < 2}}

    site = Site("llm.example/", {
        "GET user/daily/activity": activity,
        "GET user/info": {"user_info": {"max_budget": 50, "spend": 2, "budget_duration": "1mo"}, "keys": [{"token": "hash-secret-1"}]},
    }, bearer(LL_KEY))
    site.spend = 1.5
    return site


def test_litellm_trouble(data):
    needs_setup(data / "a", "litellm", "usage", "virtual key", {"baseUrl": "http://localhost:4000"})
    fails_and_recovers(data / "b", "litellm", litellm(), "usage", LL, "$2.00", LL_KEY)


def test_litellm_usage(data):
    site = litellm()
    with drive(data, "litellm", site, [LL_KEY, "hash-secret-1"], effects={"host.clipboard.pasteText": True}) as port:
        session, view = port.open("usage", preferences=LL)
        assert notes(row(view, "Today")) == ["$2.00"] and row(view, "Today")["subtitle"] == "3.0k tokens · 4 requests"
        assert notes(row(view, "This Month")) == ["4% of budget", "$2.00"]
        assert notes(row(view, "Monthly Budget")) == ["$2.00 / $50.00"]
        assert titles(view)[-2:] == ["gpt-5", "модель"]
        assert titles(port.search(session, "МОДЕЛЬ")) == ["модель"]
        assert "No Matches" in dump(port.search(session, "🤷"))
        view = port.search(session, "")
        press(port, session, view, "Copy Value", "gpt-5")
        assert copied(port) == "$1.50"
        press(port, session, view, "Open Dashboard", "gpt-5")
        assert opened(port) == "https://llm.example/ui"
        # Trouble keeps the figures and says so.
        site.down = (503, "down")
        view = press(port, session, view, "Refresh")
        assert "503" in row(view, "Showing Saved Figures")["subtitle"] and notes(row(view, "Today")) == ["$2.00"]
        site.down, site.spend = None, 3.5
        view = press(port, session, view, "Refresh")
        assert "Showing Saved Figures" not in titles(view) and notes(row(view, "Today")) == ["$4.00"]
        view = press(port, session, view, "Share Usage", "Today")
        assert "Today: $4.00" in markdown(view) and "- gpt-5: $3.50" in markdown(view)
        press(port, session, view, "Copy Usage")
        press(port, session, view, "Paste Usage")
        assert port.calls[-1] == ("host.clipboard.pasteText", {"text": copied(port)}) and "gpt-5" in copied(port)


def test_litellm_menu(data):
    site, preferences = litellm(), {**LL, "showBudgetPercentage": True}
    with drive(data, "litellm", site, [LL_KEY, "hash-secret-1"], effects=TRAY) as port:
        port.open("menu-bar-usage", preferences={"baseUrl": "https://llm.example"}, error="virtual key")
        assert not port.calls and not site.asked
        port.open("menu-bar-usage", preferences=preferences)
        assert menus(port)[-1]["title"] == "$2.00 · 4%" and "Today: $2.00" in entries(port)
        click(port, "Open Dashboard")
        assert ("host.shell.open", {"target": "https://llm.example/ui"}) in port.calls
        site.spend = 9.5
        click(port, "Refresh Now")
        assert menus(port)[-1]["title"] == "$10.00 · 20%"
        site.down = (503, "down")
        click(port, "Refresh Now")
        assert menus(port)[-1]["title"] == "$10.00 · 20%" and entries(port)[0].startswith("Saved figures.")
        site.down = None
    with drive(data, "litellm", site, [LL_KEY], effects=TRAY) as port:
        port.request("background.activate", key="menu-bar-usage", data={})
        pump(port, "host.tray.set", 1)
        assert any(t.startswith("Today: $10.00") for t in entries(port)), entries(port)
        click(port, "Remove This Item")
        assert [m for m, _ in port.calls][-2:] == ["host.background.release", "host.tray.remove"]


# --- Tududi -----------------------------------------------------------------------------------

TU_TOKEN = "tt_secret_0451"
TU = {"apiUrl": "https://tu.example/api", "token": TU_TOKEN}


def tududi():
    tasks = [
        {"id": 1, "uid": "t1", "name": "Купить молоко 🥛", "status": 0, "priority": 2, "due_date": "2026-02-03T00:00:00.000Z",
         "note": "**2 литра**", "project_id": 12, "tags": [{"name": "срочно"}]},
        {"id": 2, "uid": "t2", "name": "Read", "status": 1, "priority": 0, "note": None, "project_id": None},
    ]
    note = {"id": 9, "uid": "n1", "title": "Идеи", "content": "# Список\nраз", "project_id": 12, "Tags": [{"name": "срочно"}]}
    return Site("tu.example/api/v1/", {
        "GET projects": {"projects": [{"id": 12, "uid": "p12", "name": "Дом"}]},
        "GET tags": [{"id": 1, "name": "срочно"}],
        "GET tasks": lambda query, _: {"tasks": tasks[1:] if query["type"] == "today" else tasks},
        "GET notes": [note],
        "PATCH task/t1": {}, "PATCH task/t2": {},
        "POST task": (201, {"uid": "new1"}), "POST note": (201, {"uid": "new2"}),
    }, bearer(TU_TOKEN))


def test_tududi_trouble(data):
    needs_setup(data / "a", "tududi", "all-tasks", "API token", {"apiUrl": "http://localhost:3002"})
    fails_and_recovers(data / "b", "tududi", tududi(), "all-tasks", TU, "Купить", TU_TOKEN)
    fails_and_recovers(data / "c", "tududi", tududi(), "create-task", TU, "Дом", TU_TOKEN, odd=())


def test_tududi_tasks(data):
    site, milk = tududi(), "Купить молоко 🥛"
    with drive(data, "tududi", site, [TU_TOKEN]) as port:
        _, view = port.open("today-tasks", preferences=TU)
        assert titles(view) == ["Read"]
        session, view = port.open("all-tasks", preferences=TU)
        assert titles(view) == [milk, "Read"] and notes(row(view, milk)) == ["Not Started", "Дом", "Feb 3, 2026"]
        view = choose(port, session, view, "status-1")
        assert titles(view) == ["Read"]
        view = choose(port, session, view, "project-12")
        assert titles(view) == [milk]
        assert titles(port.search(session, "дом молоко")) == [milk]
        view = port.search(session, "")
        view, sent = once(port, site, session, view, "Add to Today", milk)
        body = {"name": milk, "priority": 2, "status": 6, "note": "**2 литра**", "due_date": "2026-02-03T00:00:00.000Z",
                "project_id": 12, "tags": [{"name": "срочно"}]}
        assert sent == ("PATCH", "task/t1", {}, body)
        view, sent = once(port, site, session, view, "Set Priority: Low", milk)
        assert sent[3] == {**body, "priority": 0, "status": 0}
        view = press(port, session, view, "Show Details", milk)
        assert pairs(view["root"]["metadata"]) == {"Status": "Not Started", "Priority": "High", "Due": "Feb 3, 2026", "Project": "Дом", "Tags": "срочно"}
        press(port, session, view, "Open in Tududi")
        assert opened(port) == "https://tu.example/task/t1"
        view = press(port, session, view, "Set Status: Waiting")
        assert site.writes[-1][3]["status"] == 4 and pairs(view["root"]["metadata"])["Status"] == "Waiting"
        view, sent = once(port, site, session, view, "Complete Task")
        assert sent[3]["status"] == 2 and titles(view) == [milk], "Back in the list"
        # Names of projects are a nicety; without them the tasks are still shown.
        site.table["GET projects"] = (500, "down")
        assert len(titles(port.open("all-tasks", preferences=TU)[1])) == 2


def test_tududi_notes_and_forms(data):
    site = tududi()
    with drive(data, "tududi", site, [TU_TOKEN]) as port:
        session, view = port.open("all-notes", preferences=TU)
        assert notes(row(view, "Идеи")) == ["Дом", "срочно"]
        view = press(port, session, view, "Show Note", "Идеи")
        assert "# Список" in markdown(view)
        press(port, session, view, "Copy Content")
        assert copied(port) == "# Список\nраз"
        session, view = port.open("create-task", preferences=TU)
        assert options(view, "project") == {"No Project": "", "Дом": "12"}
        form = {"name": "Новая", "priority": "high", "dueDate": "завтра", "status": "0", "project": "12", "tags": ["срочно"],
                "note": "x", "today": True}
        view = press(port, session, view, "Create Task", **form)
        assert "2026-01-31" in fields(view)["dueDate"]["error"] and not site.writes
        site.stuck = (422, {"error": "Имя занято"})
        view = press(port, session, view, "Create Task", **{**form, "dueDate": ""})
        assert "Имя занято" in toast(view, "failure") and fields(view)["name"]["defaultValue"] == "Новая"
        site.stuck = None
        view = press(port, session, view, "Create Task", **{**form, "dueDate": "2026-03-04"})
        assert site.writes[-1] == ("POST", "task", {}, {"name": "Новая", "priority": 2, "status": 6, "note": "x", "due_date": "2026-03-04",
                                                        "project_id": 12, "tags": [{"name": "срочно"}]})
        press(port, session, view, "Open in Tududi")
        assert opened(port) == "https://tu.example/task/new1"
        view = press(port, session, view, "Create Another")
        assert fields(view)["name"]["defaultValue"] == ""
        session, view = port.open("create-note", preferences=TU)
        assert fields(press(port, session, view, "Create Note", title="", content="x"))["title"]["error"]
        view = press(port, session, port.search(session, ""), "Create Note", title="Мысль", content="а\nб", project="12", tags=["срочно"])
        assert site.writes[-1] == ("POST", "note", {}, {"title": "Мысль", "content": "а\nб", "project_uid": "p12", "tags": ["срочно"]})
        assert "Note Created" in markdown(view)


# --- Shelve -----------------------------------------------------------------------------------

def test_shelve_encrypt(data):
    secret, password = "тайна-0451 🔑", "pass-0451"
    link = "https://vault.shelve.cloud?id=o75-adqf"
    site = Site("vault.shelve.cloud/", {"POST api/vault": (200, json.dumps(link))}, lambda headers: "authorization" not in headers)
    form = {"secret": secret, "reads": "3", "ttl": "Infinite", "password": password}
    with drive(data, "shelve", site, [secret, password]) as port:
        session, view = port.open("encrypt")
        view = press(port, session, view, "Encrypt Secret", **{**form, "reads": "0"})
        assert "1 to 100" in fields(view)["reads"]["error"] and not site.writes
        refuses(port, session, view, "Encrypt Secret", named=["vault.shelve.cloud"], **form)
        assert not site.writes
        site.stuck = (400, {"message": f"Bad password {password}"})
        view = press(port, session, view, "Encrypt Secret", **form)
        assert "Bad password ***" in toast(view, "failure") and len(site.writes) == 1
        site.stuck = (429, "")
        view = press(port, session, view, "Encrypt Secret", **form)
        assert "limiting" in toast(view, "failure")
        site.stuck = (200, "<html>")
        view = press(port, session, view, "Encrypt Secret", **form)
        assert "did not send a link" in toast(view, "failure") and len(site.writes) == 3
        site.stuck = None
        view = press(port, session, view, "Encrypt Secret", **form)
        assert site.writes[-1] == ("POST", "api/vault", {}, {"value": secret, "reads": 3, "ttl": "Infinite", "password": password})
        assert len(site.writes) == 4 and copied(port) == link
        assert pairs(view["root"]["metadata"]) == {"Reads allowed": "3", "Available for": "No limit"}
        port.effects["host.clipboard.write"] = False
        assert toast(press(port, session, view, "Copy Link"), "failure")
        assert fields(press(port, session, view, "Share Another Secret"))["reads"]["defaultValue"] == "1"


def test_shelve_decrypt(data):
    value = "```\nтайна 🔑\n# не заголовок"
    site = Site("vault.shelve.cloud/", {"POST api/vault": {"decryptedValue": value, "reads": 2, "ttl": "6d 23h"}})
    with drive(data, "shelve", site, ["pass-0451"], effects={"host.clipboard.write": False}) as port:
        session, view = port.open("decrypt")
        view = press(port, session, view, "Decrypt Secret", vaultUrl="https://evil.example?id=a", password="pass-0451")
        assert fields(view)["vaultUrl"]["error"] and not site.writes
        form = {"vaultUrl": "https://vault.shelve.cloud?id=o75-adqf", "password": "pass-0451"}
        site.stuck = (404, "")
        view = press(port, session, view, "Decrypt Secret", **form)
        assert "expired" in toast(view, "failure") and fields(view)["vaultUrl"]["defaultValue"] == form["vaultUrl"]
        site.stuck = None
        view = press(port, session, view, "Decrypt Secret", **form)
        assert len(site.writes) == 2 and site.writes[-1] == ("POST", "api/vault", {"id": "o75-adqf"}, {"password": "pass-0451"})
        # The read is used up, so the value has to be shown even though copying failed.
        assert "````\n" + value in markdown(view) and "Copy Value" in markdown(view)
        assert pairs(view["root"]["metadata"]) == {"Reads left": "2", "Time left": "6d 23h"}
        port.effects["host.clipboard.write"] = True
        press(port, session, view, "Copy Value")
        assert copied(port) == value


# --- Grist ------------------------------------------------------------------------------------

GR_KEY = "gr-secret-0451"
GR = {"api_key": GR_KEY}


def grist():
    records = [{"id": 1, "fields": {"manualSort": 1, "Имя": "Анна", "Теги": ["L", "a", "б"], "Оплачено": True}},
               {"id": 2, "fields": {"manualSort": 2, "Имя": "", "Теги": None, "Оплачено": False}}]
    return Site("docs.getgrist.com/api/", {
        "GET orgs": [{"id": 1, "name": "Компания", "domain": "acme", "access": "owners", "createdAt": ago(days=9)},
                     {"id": 2, "name": "Personal", "domain": None, "access": "viewers"}],
        "GET orgs/1/workspaces": [{"id": 10, "name": "Отдел", "access": "owners", "orgDomain": "acme",
                                   "docs": [{"id": "docA", "name": "План 1", "updatedAt": ago(days=1)}]}],
        "GET orgs/2/workspaces": [],
        "GET docs/docA/tables": {"tables": [{"id": "Table1", "fields": {"tableRef": 1}}]},
        "GET docs/docA/tables/Table1/records": {"records": records},
        "POST orgs/1/workspaces": 11,
        "DELETE workspaces/10": {},
    }, bearer(GR_KEY))


def test_grist_trouble(data):
    needs_setup(data / "a", "grist", "search-organizations", "API key")
    fails_and_recovers(data / "b", "grist", grist(), "search-organizations", GR, "Компания", GR_KEY)


def test_grist_browse_and_change(data):
    site = grist()
    with drive(data, "grist", site, [GR_KEY]) as port:
        session, view = port.open("search-organizations", preferences=GR)
        assert titles(view) == ["Компания", "Personal"]
        empty = press(port, session, view, "Workspaces", "Personal")
        assert "no workspace yet" in dump(empty) and "Create Workspace" not in [a["title"] for a in empty["actions"]]
        view = press(port, session, back(port, session, empty), "Workspaces", "Компания")
        press(port, session, view, "Open in Grist", "Отдел")
        assert opened(port) == "https://docs.getgrist.com/o/acme/ws/10"
        view = press(port, session, view, "Documents", "Отдел")
        press(port, session, view, "Open in Grist", "План 1")
        assert unquote(opened(port)) == "https://docs.getgrist.com/docA/План 1"
        view = press(port, session, view, "Tables", "План 1")
        site.down = (503, "down")
        view = press(port, session, view, "Records", "Table1")
        assert "Server Trouble" in dump(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Анна", "No"] and panel(view, "Анна")[1]["Теги"] == "a, б"
        press(port, session, view, "Copy Record", "Анна")
        assert "Имя: Анна" in copied(port) and "Оплачено: Yes" in copied(port)
        view = port.search(session, "анна")
        assert titles(view) == ["Анна"]
        for _ in range(3):
            view = back(port, session, view)
        assert titles(view) == ["Отдел"]
        view = press(port, session, view, "Create Workspace", "Отдел")
        assert fields(press(port, session, view, "Create Workspace", name=" "))["name"]["error"] and not site.writes
        view, sent = once(port, site, session, port.search(session, ""), "Create Workspace", name="Новый 🗂")
        assert sent == ("POST", "orgs/1/workspaces", {}, {"name": "Новый 🗂"})
        view, sent = guarded(port, site, session, view, "Delete Workspace", "Отдел", named=["Отдел", "documents"])
        assert sent[:2] == ("DELETE", "workspaces/10")


# --- ArchiSteamFarm ---------------------------------------------------------------------------

AS_KEY = "asf-secret-0451"
AS = {"asfUrl": "http://asf.local:1242/", "ipcPassword": AS_KEY}


def farm():
    def good(result=None):
        return {"Success": True, "Message": "OK", "Result": result}

    bots = {
        "Бот 1": {"BotName": "Бот 1", "Nickname": "Нора", "s_SteamID": "76561198000000001", "IsConnectedAndLoggedOn": True, "KeepRunning": True,
                  "AvatarHash": "a" * 40, "CardsFarmer": {"Paused": False, "TimeRemaining": "01:30:00",
                                                          "CurrentGamesFarming": [{"GameName": "Игра", "CardsRemaining": 3}]}},
        "alt": {"BotName": "alt", "Nickname": None, "SteamID": 0, "IsConnectedAndLoggedOn": False, "KeepRunning": False,
                "CardsFarmer": {"Paused": True, "CurrentGamesFarming": []}},
    }
    token = "TwoFactorAuthentication/Token"
    return Site("asf.local/Api/", {
        "GET Bot/ASF": good(bots),
        "POST Bot/Бот 1/Pause": good(), "POST Bot/Бот 1/Stop": good(), "POST Bot/alt/Resume": good(),
        "POST Bot/alt/Start": {"Success": False, "Message": "Бот занят"},
        "POST Command": good("<ASF> Готово"),
        f"GET Bot/Бот 1/{token}": good({"Бот 1": good("AB12C")}),
        f"GET Bot/alt/{token}": good({"alt": {"Success": False, "Message": "no"}}),
    }, lambda headers: headers.get("authentication") == AS_KEY)


def test_asf_trouble(data):
    needs_setup(data / "a", "archisteamfarm", "dashboard", "starting with http", {"asfUrl": "asf.local"})
    site = farm()
    fails_and_recovers(data / "b", "archisteamfarm", site, "dashboard", AS, "Бот 1", AS_KEY)
    # ASF can also refuse with a status of 200.
    site.down = (200, {"Success": False, "Message": "Закрыто"})
    with drive(data / "c", "archisteamfarm", site) as port:
        assert "Закрыто" in dump(port.open("dashboard", preferences=AS)[1])


def test_asf_dashboard(data):
    site = farm()
    with drive(data, "archisteamfarm", site, [AS_KEY]) as port:
        session, view = port.open("dashboard", preferences=AS)
        assert titles(view) == ["alt", "Бот 1", "Update ASF", "Restart ASF"]
        labels = panel(view, "Бот 1")[1]
        assert labels["Игра"] == "3 cards left" and labels["Time Remaining"] == "1 h 30 min" and labels["Steam ID"] == "76561198000000001"
        view, sent = once(port, site, session, view, "Pause Farming", "Бот 1")
        assert sent == ("POST", "Bot/Бот 1/Pause", {}, {"Permanent": True, "ResumeInSeconds": 0})
        view, _ = once(port, site, session, view, "Resume Farming", "alt")
        view, sent = guarded(port, site, session, view, "Stop Bot", "Бот 1", named=["Бот 1"])
        assert sent[1] == "Bot/Бот 1/Stop"
        view = press(port, session, view, "Start Bot", "alt")
        assert "Бот занят" in toast(view, "failure")
        view, sent = guarded(port, site, session, view, "Update ASF", "Update ASF")
        assert sent[3] == {"Command": "update"} and "Готово" in toast(view)
        view, sent = guarded(port, site, session, view, "Restart ASF", "Restart ASF")
        assert sent[3] == {"Command": "restart"}
        assert titles(port.search(session, "нора")) == ["Бот 1"]


def test_asf_codes(data):
    site = farm()
    with drive(data, "archisteamfarm", site, [AS_KEY]) as port:
        session, view = port.open("copy-2fa", preferences=AS)
        reply = press(port, session, view, "Copy 2FA Code", "Бот 1")
        assert copied(port) == "AB12C" and "Бот 1" in reply["effects"][0]["title"] and "AB12C" not in json.dumps(port.replies)
        view = press(port, session, view, "Copy 2FA Code", "alt")
        assert "no authenticator" in toast(view, "failure")
        site.table["GET Bot/ASF"] = {"Success": True, "Result": {}}
        assert "No Bots" in dump(press(port, session, view, "Refresh"))


# --- SendPortal -------------------------------------------------------------------------------

SP_KEY = "sp-secret-0451"
SP = {"sendportal_url": "https://sp.example", "sendportal_api_key": SP_KEY}


def sendportal():
    def person(number, email, gone=None):
        return {"id": number, "email": email, "first_name": "Анна", "last_name": None, "created_at": ago(days=number), "unsubscribed_at": gone}

    def pages(*pages):
        def answer(query, _):
            page = int(query["page"])
            return {"data": pages[page - 1], "links": {"next": "x" if page < len(pages) else None}, "meta": {"current_page": page}}
        return answer

    return Site("sp.example/api/v1/", {
        "GET subscribers": pages([person(1, "a@example.com"), person(2, "b@example.com", ago(days=1))], [person(3, "вася@пример.рф")]),
        "GET templates": pages([{"id": 7, "name": "Письмо", "content": "<h1>Привет</h1><script>evil()</script>", "created_at": ago(days=3)}]),
        "GET tags": pages([{"id": 21, "name": "vip"}], [{"id": 22, "name": "новые"}]),
        "POST subscribers": (201, {"data": {}}), "POST templates": (201, {"data": {}}),
        "DELETE subscribers/1": (204, ""), "DELETE templates/7": (204, ""),
    }, bearer(SP_KEY))


def test_sendportal_trouble(data):
    needs_setup(data / "a", "sendportal", "subscribers", "API key", {"sendportal_url": "http://localhost:8000"})
    fails_and_recovers(data / "b", "sendportal", sendportal(), "subscribers", SP, "a@example.com", SP_KEY)
    fails_and_recovers(data / "c", "sendportal", sendportal(), "templates", SP, "Письмо", SP_KEY)


def test_sendportal_subscribers(data):
    site = sendportal()
    with drive(data, "sendportal", site, [SP_KEY]) as port:
        session, view = port.open("subscribers", preferences=SP)
        assert [notes(i)[0] for i in items(view)] == ["Subscribed", "Unsubscribed"] and props(view)["pagination"]["hasMore"]
        # The one that is asked for is on a page that has not been loaded.
        view = press(port, session, port.search(session, "вася"), "Look Further")
        assert titles(view) == ["вася@пример.рф"]
        view = port.search(session, "")
        assert len(titles(view)) == 3 and not props(view)["pagination"]["hasMore"]
        view = choose(port, session, view, "unsubscribed")
        assert titles(view) == ["b@example.com"]
        view = choose(port, session, view, "all")
        press(port, session, view, "Copy Email", "a@example.com")
        assert copied(port) == "a@example.com"
        press(port, session, view, "Open in SendPortal", "a@example.com")
        assert opened(port) == "https://sp.example/subscribers/1"
        view, sent = guarded(port, site, session, view, "Delete Subscriber", "a@example.com", named=["a@example.com"])
        assert sent[:2] == ("DELETE", "subscribers/1")
        assert titles(more(port, session))[-1] == "вася@пример.рф"
        count = len(site.writes)
        view = press(port, session, port.search(session, ""), "New Subscriber", "a@example.com")
        form = {"email": "новый", "first_name": "Ян", "last_name": "", "tags": ["новые"], "subscribed": True}
        view = press(port, session, view, "Save Subscriber", **form)
        assert fields(view)["email"]["error"] and len(site.writes) == count
        view, sent = once(port, site, session, view, "Save Subscriber", **{**form, "email": "new@example.com"})
        assert sent[3] == {"email": "new@example.com", "first_name": "Ян", "last_name": "", "tags": [22]}
        view = press(port, session, view, "New Subscriber", "a@example.com")
        press(port, session, view, "Save Subscriber", email="x@example.com", subscribed=False)
        assert site.writes[-1][3]["unsubscribed_at"].endswith("Z")


def test_sendportal_templates(data):
    site = sendportal()
    with drive(data, "sendportal", site, [SP_KEY, "evil()"]) as port:
        session, view = port.open("templates", preferences=SP)
        assert "Привет" in panel(view, "Письмо")[0]
        press(port, session, view, "Open in SendPortal", "Письмо")
        assert opened(port) == "https://sp.example/templates/7/edit"
        view = press(port, session, view, "New Template", "Письмо")
        view = press(port, session, view, "Save Template", name="", content=" ")
        assert fields(view)["name"]["error"] and fields(view)["content"]["error"] and not site.writes
        view, sent = once(port, site, session, view, "Save Template", name="Акция", content="<p>Да</p>")
        assert sent == ("POST", "templates", {}, {"name": "Акция", "content": "<p>Да</p>"})
        view, sent = guarded(port, site, session, view, "Delete Template", "Письмо", named=["Письмо"])
        assert sent[:2] == ("DELETE", "templates/7")


# --- PicGo ------------------------------------------------------------------------------------

# Behaves like PicGo-Core 2 as far as the extension uses it, and writes down what it was told.
FAKE_CORE = r"""
const fs = require("fs"), os = require("os"), path = require("path"), { EventEmitter } = require("events");
const same = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();
class PicGo extends EventEmitter {
  constructor() {
    super();
    console.log("noise from PicGo");
    this.baseDir = path.join(os.homedir(), ".picgo");
    this.configPath = path.join(this.baseDir, "config.json");
    const read = (file, other) => { try { return JSON.parse(fs.readFileSync(file, "utf8")); } catch { return other; } };
    const packages = path.join(this.baseDir, "package.json");
    fs.mkdirSync(this.baseDir, { recursive: true });
    const all = read(this.configPath, { uploader: "github", active: {}, lists: {} });
    const save = () => fs.writeFileSync(this.configPath, JSON.stringify(all));
    const plugins = () => read(packages, { dependencies: {} });
    const log = (...what) => fs.appendFileSync(path.join(this.baseDir, "log.jsonl"), JSON.stringify(what) + "\n");
    const list = (type) => all.lists[type] || [];
    const find = (type, name) => list(type).find((c) => same(c._configName, name));
    const fields = {
      github: [
        { name: "repo", type: "input", required: true, default: "", alias: "Repo", message: "user/repo" },
        { name: "token", type: "password", required: true, default: (find("github", "Мой") || {}).token },
        { name: "branch", type: "list", choices: ["main", "gh-pages"], default: "main" },
        { name: "cdn", type: "confirm", default: false },
      ],
      ftp: [{ name: "host", type: "input", required: true }, { name: "pwd", type: "password", required: true }],
    };
    this.settings = {};
    this.getConfig = (name) => (name === "picBed.uploader" ? all.uploader : undefined);
    this.setConfig = (values) => Object.assign(this.settings, values);
    this.helper = { uploader: { get: (type) => fields[type] && { config: () => fields[type] } } };
    this.uploaderConfig = {
      listUploaderTypes: () => Object.keys(fields),
      getConfigList: list,
      getActiveConfig: (type) => list(type).find((c) => c._id === all.active[type]),
      use: (type, name) => { all.uploader = type; all.active[type] = find(type, name)._id; save(); log("use", type, name); },
      rename: (type, from, to) => { find(type, from)._configName = to; save(); },
      createOrUpdate: (type, name, values) => {
        let config = find(type, name);
        if (!config) (all.lists[type] = list(type)).push((config = { _id: `id-${Date.now()}`, _configName: name }));
        Object.assign(config, values);
        all.uploader = type; all.active[type] = config._id; save();
      },
      copy: (type, name, to) => { all.lists[type].push({ ...find(type, name), _id: `id-${Date.now()}`, _configName: to }); save(); },
      remove: (type, name) => { all.lists[type] = list(type).filter((c) => !same(c._configName, name)); save(); log("remove", name); },
    };
    this.pluginLoader = {
      getFullList: () => Object.keys(plugins().dependencies),
      getPlugin: (name) => ({ uploader: name.replace("picgo-plugin-", "") }),
    };
    const change = (work) => ([name], options) => {
      log(work, name, options);
      if (name.endsWith("-broken")) { this.emit("failed", new Error("npm stopped")); return new Promise(() => {}); }
      const info = plugins();
      if (work === "uninstall") delete info.dependencies[name]; else info.dependencies[name] = "1.0.0";
      fs.writeFileSync(packages, JSON.stringify(info));
      return Promise.resolve({ success: true, body: [name] });
    };
    this.pluginHandler = { install: change("install"), update: change("update"), uninstall: change("uninstall") };
    this.upload = async (files) => {
      const config = list(all.uploader).find((c) => c._id === all.active[all.uploader]);
      log("upload", files === undefined ? "clipboard" : files, this.settings);
      if (config.repo === "broken") {
        this.emit("notification", { title: "Upload failed", body: `bad token ${config.token}` });
        return new Error("failed");
      }
      return (files || ["clip.png"]).map((file) => ({
        imgUrl: `https://img.example/${encodeURIComponent(path.basename(file))}`, fileName: path.basename(file), extname: path.extname(file),
        type: all.uploader, base64Image: "x".repeat(1000), buffer: {},
      }));
    };
  }
}
module.exports = { PicGo };
"""
FAKE_NPM = r"""
const fs = require("fs"), path = require("path"), args = process.argv.slice(2);
fs.appendFileSync(path.join(__dirname, "npm.log"), JSON.stringify(args) + "\n");
if (fs.existsSync(path.join(__dirname, "npm-broken"))) { console.error("npm error network"); process.exit(1); }
const target = path.join(args[args.indexOf("--prefix") + 1], "node_modules", "picgo");
fs.mkdirSync(target, { recursive: true });
for (const file of ["package.json", "index.js"]) fs.copyFileSync(path.join(__dirname, "core", file), path.join(target, file));
"""
PG_TOKEN = "gh-secret-0451"
PG_FORM = {"_configName": "Мой", "github.repo": "me/pics", "github.token": PG_TOKEN, "github.branch": "gh-pages", "github.cdn": True}


class Machine:
    """A home and a program directory of their own, with the real Node.js and a stand-in npm."""

    def __init__(self, root, version=None):
        self.data, self.home, self.bin = root / "data", root / "home", root / "Программы"
        for folder in (self.home, self.bin / "core"):
            folder.mkdir(parents=True)
        node = subprocess.run(["node" if WINDOWS else "/opt/homebrew/opt/node/bin/node", "-p", "process.execPath"], capture_output=True, text=True, check=True).stdout.strip()
        path = [self.bin]
        if not WINDOWS:
            (self.bin / "node").symlink_to(node)
        elif (Path(node).parent / "node_modules" / "picgo").exists():
            # The PicGo of this computer must not be found.
            shutil.copy(node, self.bin)
        else:
            path.append(Path(node).parent)
        self.package(self.bin / "core", "2.0.2")
        if version:
            self.package(self.bin / "node_modules" / "picgo", version)
        (self.bin / "npm.js").write_text(FAKE_NPM, encoding="utf-8")
        if WINDOWS:
            (self.bin / "npm.cmd").write_text(f'@"{node}" "%~dp0npm.js" %*\r\n', encoding="utf-8")
        else:
            (self.bin / "npm").write_text('#!/bin/sh\nexec "${0%/*}/node" "${0%/*}/npm.js" "$@"\n', encoding="utf-8")
            (self.bin / "npm").chmod(0o755)
        self.env = {"PATH": os.pathsep.join(map(str, path)), "HOME": str(self.home), "USERPROFILE": str(self.home),
                    "APPDATA": str(self.home / "AppData"), "PROGRAMFILES": str(self.home / "Programs")}

    def package(self, folder, version):
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "package.json").write_text(json.dumps({"name": "picgo", "version": version, "main": "index.js"}), encoding="utf-8")
        (folder / "index.js").write_text(FAKE_CORE, encoding="utf-8")

    def log(self, name=None):
        file = self.home / ".picgo" / "log.jsonl"
        lines = [json.loads(line) for line in file.read_text(encoding="utf-8").splitlines()] if file.exists() else []
        return [line for line in lines if name in (None, line[0])]

    def npm(self):
        file = self.bin / "npm.log"
        return [json.loads(line) for line in file.read_text(encoding="utf-8").splitlines()] if file.exists() else []

    def picture(self, name="Фото 1.png"):
        file = self.home / name
        file.write_bytes(PNG)
        return str(file)

    def drive(self, site=None, secrets=(PG_TOKEN,)):
        return drive(self.data, "picgo", site or Site("", {}), secrets, self.env)


def test_picgo_setup(data):
    machine = Machine(data, "1.5.6")
    with machine.drive() as port:
        session, view = port.open("upload-images", preferences={"npmMirror": "https://npm.example/"})
        assert "Version 1.5.6 was found" in markdown(view)
        refuses(port, session, view, "Install PicGo-Core")
        assert not machine.npm()
        (machine.bin / "npm-broken").touch()
        view = press(port, session, view, "Install PicGo-Core")
        assert "npm error network" in toast(view, "failure") and len(machine.npm()) == 1
        (machine.bin / "npm-broken").unlink()
        view = press(port, session, view, "Install PicGo-Core")
        assert "installed" in toast(view) and "No Uploader Config" in dump(view)
        sent = machine.npm()[-1]
        assert sent[:2] == ["install", "picgo@2"] and "--registry=https://npm.example/" in sent and "--ignore-scripts" in sent
        assert (machine.data / "picgo-core" / "node_modules" / "picgo" / "index.js").is_file()
    if WINDOWS:
        # Elsewhere the usual directories of Homebrew are searched too.
        machine.env["PATH"] = str(machine.home)
        with machine.drive() as port:
            session, view = port.open("upload-images")
            assert "Node.js Is Needed" in markdown(view)
            press(port, session, view, "Get Node.js")
            assert opened(port).startswith("https://nodejs.org/")


def test_picgo_upload(data):
    machine = Machine(data, "2.0.2")
    with machine.drive() as port:
        session, view = port.open("upload-images")
        view = press(port, session, view, "Add Config")
        # What was typed as a secret is gone from the form, also for a field with an unusual name.
        view = port.act(session, fields(view)["_uploader"]["actionId"], _uploader="ftp", **PG_FORM)
        assert set(fields(view)) == {"_uploader", "_configName", "ftp.host", "ftp.pwd"} and fields(view)["_configName"]["defaultValue"] == "Мой"
        view = press(port, session, view, "Save Config", **{"_uploader": "ftp", "_configName": "f", "ftp.host": "", "ftp.pwd": PG_TOKEN})
        assert fields(view)["ftp.host"]["error"] and fields(view)["ftp.pwd"]["defaultValue"] == ""
        view = port.act(session, fields(view)["_uploader"]["actionId"], _uploader="github")
        view = press(port, session, view, "Save Config", _uploader="github", **PG_FORM)
        assert "Мой" in toast(view) and list(options(view, "uploaderConfig")) == ["github: Мой"], view
        config = fields(view)["uploaderConfig"]["defaultValue"]
        view = press(port, session, view, "Upload Images", uploaderConfig=config, files=[])
        assert fields(view)["files"]["error"]
        view = press(port, session, view, "Upload Images", uploaderConfig=config, files=[str(machine.home / "нет.png")])
        assert "нет.png" in fields(view)["files"]["error"] and not machine.log("upload")
        files = [machine.picture(), machine.picture("b.PNG")]
        view = press(port, session, view, "Upload Images", uploaderConfig=config, files=files)
        assert machine.log("upload") == [["upload", files, {}]]
        assert copied(port) == "https://img.example/%D0%A4%D0%BE%D1%82%D0%BE%201.png\nhttps://img.example/b.PNG"
        press(port, session, view, "Copy as Markdown", "Markdown")
        assert copied(port).startswith("![](https://img.example/")
        view = press(port, session, view, "Show Pictures", "URL")
        assert titles(view, "Grid.Item") == ["Фото 1.png", "b.PNG"]
        view = choose(port, session, view, "html")
        port.act(session, action(view, "Copy HTML", items(view, "Grid.Item")[1]))
        assert copied(port) == '<img src="https://img.example/b.PNG" />'
        view = back(port, session, view)
        refuses(port, session, view, "Upload from Clipboard", named=["Мой"], uploaderConfig=config)
        assert len(machine.log("upload")) == 1
        view = press(port, session, view, "Upload from Clipboard", uploaderConfig=config)
        assert machine.log("upload")[-1][1] == "clipboard" and len(machine.log("upload")) == 2
        # Other settings: a proxy only for this upload, a format of one's own, no copying.
        count = len(port.calls)
        session, view = port.open("upload-images", preferences={"proxy": "http://127.0.0.1:7890", "customFormat": "$fileName$extName",
                                                                "autoCopyAfterUpload": False})
        view = press(port, session, view, "Upload Images", uploaderConfig=config, files=files[:1])
        assert machine.log("upload")[-1][2] == {"picBed.proxy": "http://127.0.0.1:7890"} and len(port.calls) == count
        assert "Фото 1.png" in panel(view, "Custom")[0]


def test_picgo_configs(data):
    machine = Machine(data, "3.0.0")
    with machine.drive() as port:
        session, view = port.open("uploader-management")
        view = press(port, session, view, "Add Config")
        view = press(port, session, view, "Save Config", _uploader="github", **PG_FORM)
        assert titles(view) == ["Мой"] and notes(row(view, "Мой")) == ["Default"]
        assert panel(view, "Мой")[1] == {"Repo": "me/pics", "token": "Set, not shown", "branch": "gh-pages", "cdn": "Yes"}
        view = press(port, session, view, "Duplicate Config", "Мой")
        assert sorted(titles(view)) == ["Мой", "Мой Copy"]
        # An empty key keeps the saved one; a wrong one shows up without the key.
        view = press(port, session, view, "Edit Config", "Мой Copy")
        assert fields(view)["github.token"]["defaultValue"] == "" and fields(view)["github.repo"]["defaultValue"] == "me/pics"
        view = press(port, session, view, "Save Config", **{**PG_FORM, "_configName": "мой"})
        assert "already a config" in toast(view, "failure")
        view = press(port, session, view, "Save Config", **{**PG_FORM, "_configName": "Broken", "github.repo": "broken", "github.token": ""})
        assert panel(view, "Broken")[1]["token"] == "Set, not shown"
        press(port, session, view, "Open Config File", "Мой")
        assert Path(opened(port)) == machine.home / ".picgo" / "config.json"
        upload, form = port.open("upload-images")
        broken = options(form, "uploaderConfig")["github: Broken"]
        form = press(port, upload, form, "Upload Images", uploaderConfig=broken, files=[machine.picture()])
        assert "bad token ***" in toast(form, "failure"), form["effects"]
        view = press(port, session, view, "Set as Default", "Мой")
        assert notes(row(view, "Мой")) == ["Default"]
        refuses(port, session, view, "Delete Config", "Broken", named=["Broken"])
        assert not machine.log("remove")
        view = press(port, session, view, "Delete Config", "Broken")
        assert titles(view) == ["Мой"] and machine.log("remove") == [["remove", "Broken"]]


def test_picgo_plugins(data):
    machine = Machine(data, "2.0.2")

    def package(name, about):
        return {"package": {"name": name, "description": about, "version": "1.2.3", "date": ago(days=3), "publisher": {"username": "me"},
                            "keywords": ["picgo"]}, "downloads": {"monthly": 50, "weekly": 9}, "dependents": "2"}

    found = {"objects": [package("picgo-plugin-s3", "Хранилище S3 🗄"), package("picgo-plugin-broken", ""), package("left-pad", "")]}
    site = Site("registry.npmjs.com/-/v1/", {"GET search": found})
    with machine.drive(site) as port:
        site.down = (503, "down")
        session, view = port.open("plugin-search")
        assert "npm Did Not Answer" in dump(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["s3", "broken"] and panel(view, "s3")[1]["About"] == "Хранилище S3 🗄"
        view = port.search(session, "s3")
        assert site.asked[-1] == ("search", {"text": "picgo-plugin-s3", "from": "0", "size": "20"})
        press(port, session, view, "Open on npm", "s3")
        assert opened(port) == "https://www.npmjs.com/package/picgo-plugin-s3"
        refuses(port, session, view, "Install Plugin", "s3", named=["picgo-plugin-s3", "permissions"])
        assert not machine.log()
        view = press(port, session, view, "Install Plugin", "broken")
        assert "npm stopped" in toast(view, "failure")
        view = press(port, session, view, "Install Plugin", "s3")
        assert [line[:2] for line in machine.log("install")] == [["install", "picgo-plugin-broken"], ["install", "picgo-plugin-s3"]]
        assert notes(row(view, "s3")) == ["Installed"] and notes(row(view, "broken")) == []
        session, view = port.open("plugin-management")
        assert titles(view) == ["s3"]
        view = press(port, session, view, "Update Plugin", "s3")
        assert len(machine.log("update")) == 1 and "Updated s3" in toast(view)
        refuses(port, session, view, "Uninstall Plugin", "s3")
        view = press(port, session, view, "Uninstall Plugin", "s3")
        assert len(machine.log("uninstall")) == 1 and "No Plugins" in dump(view)


if __name__ == "__main__":
    run(globals())
