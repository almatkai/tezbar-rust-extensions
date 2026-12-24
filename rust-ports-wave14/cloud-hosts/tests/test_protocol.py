"""Protocol tests for the cloud-hosts lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a real account or host.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import re
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


def ahead(**time):
    return (datetime.now(timezone.utc) + timedelta(**time)).isoformat(timespec="seconds")


# --- a fake service -------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path", with `prefix` left out. An answer is JSON data for
    `wrap`, a finished (status, body), or a function of the query and the body."""

    def __init__(self, prefix, table, allowed, wrap=lambda data: data, reads=()):
        self.prefix, self.table, self.allowed, self.wrap, self.reads = prefix, table, allowed, wrap, reads
        self.down = self.stuck = None  # a status for every request, or only for changes
        self.writes, self.asked = [], []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{host}{unquote(path)}".removeprefix(self.prefix)
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        change = method not in ("GET", "HEAD") and key not in self.reads
        if change:
            try:
                sent = json.loads(body) if body else None
            except ValueError:
                sent = body
            self.writes.append((method, key, sent))
        else:
            self.asked.append((method, key, query, body))
        status = self.down or (self.stuck if change else None)
        if status:
            return status, "down"
        if not self.allowed(key, headers):
            return 401, {"message": "who are you"}
        answer = self.table.get(f"{method} {key}")
        if callable(answer):
            answer = answer(query, body)
        if answer is None:
            return 404, {"message": f"no {method} {key}"}
        return answer if isinstance(answer, tuple) else (200, self.wrap(answer))


@contextmanager
def drive(data, slug, site, secrets, *, saved=False, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret
    may be in a view, a host call or a file. `saved`: the extension keeps them in its store,
    which is encrypted on Windows only."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.dialog.confirm": say}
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
            assert secret not in shown, "A secret is visible"
            assert secret.encode() not in stored, "A secret is stored in plain text"


def props(view):
    return view["root"]["props"]


def markdown(view):
    return props(view)["markdown"].replace("\\", "")


def labels(root):
    return {n["props"]["title"]: n["props"]["text"] for n in root["metadata"]["children"]}


def row(view, title, kind="List.Item"):
    return next((p for p in items(view, kind) if p["title"] == title), None) or \
        (_ for _ in ()).throw(AssertionError(f"No {title!r} in {titles(view, kind)}"))


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def toast(view, style="success"):
    effect = view["effects"][0]
    assert effect["style"] == style, effect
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


def guarded(port, site, session, view, title, item=None, *, named=(), **values):
    """A change: refusing sends nothing; agreeing sends one request, also when the server fails.
    Then it is done once more, successfully. Returns the last view and the request."""
    count = len(site.writes)
    port.say["response"] = 0
    reply = press(port, session, view, title, item, **values)
    assert reply["mode"] == "unchanged", reply
    assert len(site.writes) == count, site.writes
    question = port.calls[-1]
    assert question[0] == "host.dialog.confirm", question
    for name in named:
        assert name in question[1]["title"] + question[1]["message"], (name, question)
    port.say["response"], site.stuck = 1, 503
    view = press(port, session, view, title, item, **values)
    toast(view, "failure")
    assert len(site.writes) == count + 1, site.writes
    site.stuck = None
    view = press(port, session, view, title, item, **values)
    toast(view)
    assert len(site.writes) == count + 2 and site.writes[-1] == site.writes[-2], site.writes
    return view, site.writes[-1]


def fails_and_recovers(port, site, command, preferences, good):
    """Server trouble is retried, then shown; so is a refused key. "Try Again" recovers."""
    site.down, before = 503, len(site.asked)
    session, view = port.open(command, preferences=preferences)
    assert "503" in json.dumps(view["root"]), view
    assert len(site.asked) - before == 3, site.asked[before:]
    site.down, before = 401, len(site.asked)
    view = press(port, session, view, "Try Again")
    assert len(site.asked) - before == 1, "A refused key must not be sent again"
    press(port, session, view, "Open Settings")
    assert port.calls[-1][0] == "host.settings.open", port.calls[-1]
    site.down = None
    view = press(port, session, view, "Try Again")
    assert good in json.dumps(view["root"], ensure_ascii=False), view
    port.dispose(session)


def needs_setup(port, command, said):
    session, view = port.open(command)
    # A list with a search field of its own shows the message as an empty view.
    assert said in json.dumps(view["root"]), view
    press(port, session, view, "Open Settings")
    assert port.calls[-1][0] == "host.settings.open"


def panel(view, title):
    """The rows beside the list item called `title`."""
    item = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return labels(item["children"][0])


def beside(view, title):
    item = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return item["children"][0]["props"]["markdown"]


def tags(view, title):
    return [a["tag"]["value"] for a in row(view, title)["accessories"] if "tag" in a]


def copied(port, session, view, title, item=None):
    press(port, session, view, title, item)
    method, params = port.calls[-1]
    assert method == "host.clipboard.write", method
    return params["text"]


def opened(port, session, view, title, item=None):
    press(port, session, view, title, item)
    method, params = port.calls[-1]
    assert method == "host.shell.open", method
    return params["target"]


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def wrong(view, name):
    """The complaint at the form field `name`."""
    toast(view, "failure")
    return fields(view)[name]["error"]


def refuses(port, session, view, title, item=None):
    """Answering "Cancel" leaves everything as it is."""
    port.say["response"] = 0
    assert press(port, session, view, title, item)["mode"] == "unchanged"
    assert port.calls[-1][0] == "host.dialog.confirm", port.calls[-1]
    port.say["response"] = 1


# --- Hetzner --------------------------------------------------------------------------------

HZ_TOKEN, HZ_OTHER = "hz-secret-0451", "hz-secret-1984"


def hetzner():
    def server(number, name, status):
        return {"id": number, "name": name, "status": status, "created": "2026-01-02T03:04:05Z",
                "public_net": {"ipv4": {"ip": f"192.0.2.{number}"}, "ipv6": {"ip": "2001:db8::/64"}},
                "location": {"name": "fsn1", "city": "Falkenstein", "country": "DE", "network_zone": "eu-central"},
                "server_type": {"name": "cx22", "cores": 2, "memory": 4.0, "disk": 40,
                                "prices": [{"location": "fsn1", "price_monthly": {"gross": "4.5100000000000000"}}]}}

    servers = [server(1, "web-магазин 🛒", "running"), server(2, "db-1", "off")]

    def pages(query, _):
        page = int(query["page"])
        return {"servers": [servers[page - 1]], "meta": {"pagination": {"next_page": 2 if page == 1 else None}}}

    started = {"action": {"id": 77, "status": "running", "error": None}}
    table = {"GET servers": pages, "GET actions/77": started}
    for verb in ("shutdown", "poweroff", "reboot"):
        table[f"POST servers/1/actions/{verb}"] = (201, started)
    table["POST servers/2/actions/poweron"] = (201, started)
    site = Site("api.hetzner.cloud/v1/", table, lambda _, headers: headers.get("authorization") == f"Bearer {HZ_TOKEN}")
    site.servers = servers
    return site


def hz_project(port, session, form, name="Магазин", number="42", token=HZ_TOKEN, permission="readWrite"):
    return press(port, session, form, "Add Project", name=name, projectId=number, accessToken=token, permission=permission)


def test_hetzner_servers(data):
    site = hetzner()
    with drive(data, "hetzner", site, [HZ_TOKEN], saved=True) as port:
        session, view = port.open("manageServer")
        assert "Add a Project" in json.dumps(view["root"]) and site.asked == []
        form = press(port, session, view, "Add Project")
        assert fields(form)["permission"]["defaultValue"] == "readWrite"
        form = hz_project(port, session, form, number="no number!", token="")
        assert wrong(form, "projectId") and fields(form)["accessToken"]["error"] and fields(form)["name"]["defaultValue"] == "Магазин"
        view = hz_project(port, session, form)
        toast(view)
        assert titles(view) == ["web-магазин 🛒", "db-1"], titles(view)
        info = panel(view, "web-магазин 🛒")
        assert (info["Price"], info["Location"], info["Type"], info["IPv4"]) == ("4.51 per month", "Falkenstein", "CX22", "192.0.2.1"), info
        assert opened(port, session, view, "Open in Browser", "db-1") == "https://console.hetzner.cloud/projects/42/servers/2/overview"
        assert opened(port, session, view, "Create Server", "db-1") == "https://console.hetzner.cloud/projects/42/servers/create"
        assert copied(port, session, view, "Copy IPv4 Address", "db-1") == "192.0.2.2"
        # Nothing is waited for, so the timer costs no request.
        count = len(site.asked)
        assert port.refresh(session)["mode"] == "unchanged" and len(site.asked) == count

        view, sent = guarded(port, site, session, view, "Shut Down", "web-магазин 🛒", named=["web-магазин 🛒"])
        assert sent == ("POST", "servers/1/actions/shutdown", None), sent
        assert tags(view, "web-магазин 🛒") == ["Shutting Down"]
        assert tags(port.refresh(session), "web-магазин 🛒") == ["Shutting Down"]
        site.down = 503
        assert port.refresh(session)["mode"] == "unchanged", "A failed refresh keeps the list"
        site.down = None
        site.servers[0]["status"] = "off"
        view = port.refresh(session)
        assert tags(view, "web-магазин 🛒") == ["Off"]
        count = len(site.asked)
        assert port.refresh(session)["mode"] == "unchanged" and len(site.asked) == count

        asked = sum(name == "host.dialog.confirm" for name, _ in port.calls)
        view = press(port, session, view, "Power On", "db-1")
        assert toast(view) == "Power On Requested: db-1" and tags(view, "db-1") == ["Powering On"]
        assert sum(name == "host.dialog.confirm" for name, _ in port.calls) == asked, "Powering on harms nothing"
        site.table["GET actions/77"] = {"action": {"id": 77, "status": "error", "error": {"message": "server is locked"}}}
        assert tags(port.refresh(session), "db-1") == ["Power On failed: server is locked"]


def test_hetzner_projects(data):
    site = hetzner()
    with drive(data, "hetzner", site, [HZ_TOKEN, HZ_OTHER], saved=True) as port:
        session, form = port.open("addProject")
        view = hz_project(port, session, form)
        assert titles(view) == ["Магазин"] and tags(view, "Магазин") == ["Default"], view
        form = back(port, session, view)
        assert fields(form)["name"]["defaultValue"] == "", "The form is empty again"
        form = hz_project(port, session, form, name="Copy")
        assert wrong(form, "projectId") == "This project is already saved"
        hz_project(port, session, form, name="Test", number="43", token=HZ_OTHER, permission="read")

        session, view = port.open("manageProject")
        assert titles(view) == ["Магазин", "Test"]
        view = press(port, session, view, "Set as Default", "Test")
        assert (tags(view, "Магазин"), tags(view, "Test")) == ([], ["Default"])
        shown = press(port, session, view, "Show Servers", "Test")
        assert "Token Refused" in json.dumps(shown["root"]) and site.asked[-1][1] == "servers"
        view = back(port, session, shown)
        form = press(port, session, view, "Edit Project", "Test")
        view = press(port, session, form, "Save Project", name="Тест", projectId="43", accessToken=HZ_TOKEN, permission="read")
        shown = press(port, session, view, "Show Servers", "Тест")
        offered = {a["title"] for a in shown["actions"]}
        assert titles(shown) and not offered & {"Power On", "Power Off", "Shut Down", "Reboot"}, offered
        view = back(port, session, shown)
        # Without a new token the saved one stays.
        view = press(port, session, press(port, session, view, "Edit Project", "Тест"), "Save Project", name="Тест 2", projectId="43", accessToken="", permission="read")
        assert titles(press(port, session, view, "Show Servers", "Тест 2"))

        session, view = port.open("manageProject")
        refuses(port, session, view, "Delete Project", "Тест 2")
        view = press(port, session, view, "Delete Project", "Тест 2")
        assert titles(view) == ["Магазин"] and tags(view, "Магазин") == ["Default"]
        assert site.writes == []


def test_hetzner_recovers(data):
    site = hetzner()
    with drive(data, "hetzner", site, [HZ_TOKEN], saved=True) as port:
        session, form = port.open("addProject")
        hz_project(port, session, form)
        site.down = 503
        session, view = port.open("manageServer")
        assert "503" in json.dumps(view["root"]) and len(site.asked) == 3
        site.down, site.table["GET servers"] = None, (200, "not json")
        view = press(port, session, view, "Try Again")
        assert "invalid JSON" in json.dumps(view["root"])
        site.table["GET servers"] = {"servers": []}
        view = press(port, session, view, "Try Again")
        assert "No Servers" in json.dumps(view["root"])
        assert opened(port, session, view, "Create Server").endswith("/42/servers/create")


# --- Sevalla --------------------------------------------------------------------------------

SV_KEY, SV_PASSWORD = "sv-secret-0451", "db?пароль-77"
SV = {"api_key": SV_KEY, "company_id": "co-1"}


def sevalla():
    def database(number):
        return {"id": f"db{number}", "name": f"shop-{number}", "display_name": f"Shop {number}", "status": "ready", "type": "postgresql",
                "version": "16", "resource_type_name": "db1", "updated_at": 1738195200000}

    databases = [database(n) for n in range(101)]

    def listed(query, _):
        assert query["company"] == "co-1", query
        start = int(query["offset"])
        return {"company": {"databases": {"items": databases[start:start + int(query["limit"])]}}}

    url = f"postgres://shop:{SV_PASSWORD}@shop.internal:5432/shop"
    details = {**databases[0], "created_at": 1738195200000, "cpu_limit": 500, "memory_limit": 1024, "storage_size": 10240,
               "cluster": {"location": "europe-west3", "display_name": "Frankfurt"}, "internal_hostname": "shop.internal", "internal_port": "5432",
               "internal_connection_string": url, "external_hostname": None, "external_port": None, "external_connection_string": "",
               "data": {"db_name": "shop", "db_user": "shop", "db_password": SV_PASSWORD, "db_root_password": None}}
    site_ = {"id": "st1", "name": "blog-x1", "display_name": "Блог", "status": "deploymentSuccess"}
    deployment = {"id": "dp1", "branch": "main", "status": "success", "commit_message": "Fix *all*\n\nmore", "created_at": 1738195200000}
    table = {
        "GET v2/databases": listed,
        "GET v2/databases/db0": {"database": details},
        "DELETE v2/databases/db1": {"message": "ok"},
        "GET v2/static-sites": {"company": {"static_sites": {"items": [site_]}}},
        "GET v2/static-sites/st1": {"static_site": {**site_, "repo_url": "https://github.com/acme/blog", "default_branch": "main",
                                                    "hostname": "blog.sevalla.page", "created_at": 1738195200000, "deployments": [deployment]}},
        "GET v2/static-sites/deployments/dp1": {"deployment": {**deployment, "repo_url": "https://github.com/acme/blog", "commit_sha": "abcdef0123",
                                                               "author_login": "anna", "started_at": 1738195200000, "finished_at": 1738195242000}},
        "DELETE v2/static-sites/st1": {"message": "ok"},
        "GET v3/resources/clusters": [{"id": "cl1", "name": "eu", "display_name": "Frankfurt", "location": "europe-west3"}],
        "GET v3/resources/database-versions": lambda query, _: [{"type": query["type"], "versions": ["17", "16"]}],
        "GET v3/resources/database-resource-types": [{"id": "rt1", "name": "db1", "cpu_limit": 250, "memory_limit": 256, "storage_limit": 1000}],
        "POST v3/databases": (201, {"id": "new"}),
    }
    return Site("api.sevalla.com/", table, lambda _, headers: headers.get("authorization") == f"Bearer {SV_KEY}")


def test_sevalla_databases(data):
    site = sevalla()
    with drive(data, "sevalla", site, [SV_KEY]) as port:
        needs_setup(port, "search-databases", "API key")
        fails_and_recovers(port, site, "search-databases", SV, "Shop 0")
        session, view = port.open("search-databases", preferences=SV)
        assert len(titles(view)) == 100 and props(view)["pagination"] == {"hasMore": True}
        view = more(port, session)
        assert len(titles(view)) == 101 and props(view)["pagination"] == {"hasMore": False}
        assert row(view, "Shop 0")["subtitle"] == "PostgreSQL 16" and tags(view, "Shop 0") == ["Ready"]
        assert opened(port, session, view, "Open in Sevalla", "Shop 0") == "https://app.sevalla.com/database/shop-0/overview?idCompany=co-1"

        details = press(port, session, view, "Show Details", "Shop 0")
        assert SV_PASSWORD not in json.dumps(details, ensure_ascii=False), "The password is hidden at first"
        info = panel(details, "Details")
        assert (info["Processors"], info["Memory"], info["Location"]) == ("0.5 CPU", "1 GB", "Frankfurt"), info
        assert copied(port, session, details, "Copy Password", "Internal Connection") == SV_PASSWORD
        shown = press(port, session, details, "Show Secrets", "Internal Connection")
        assert panel(shown, "Internal Connection")["Password"] == SV_PASSWORD
        assert panel(shown, "External Connection")["Host"] == "Not available"
        details = press(port, session, shown, "Hide Secrets", "Internal Connection")
        assert SV_PASSWORD not in json.dumps(details, ensure_ascii=False)
        view = back(port, session, details)
        view, sent = guarded(port, site, session, view, "Delete Database", "Shop 1", named=["Shop 1"])
        assert sent == ("DELETE", "v2/databases/db1", None), sent


def test_sevalla_creates_a_database(data):
    site = sevalla()
    with drive(data, "sevalla", site, [SV_KEY, "Geheim?1"]) as port:
        session, view = port.open("search-databases", preferences=SV)
        form = press(port, session, view, "Create a Database", "Shop 0")
        form = press(port, session, form, "Continue", type="mysql", cluster_id="cl1")
        options = [n["props"]["value"] for n in nodes(form["root"]) if n["type"] == "Form.Dropdown.Item"]
        assert options == ["17", "16", "rt1"], options
        asked = next(q for _, key, q, _ in reversed(site.asked) if key.endswith("versions"))
        assert asked == {"cluster_id": "cl1", "type": "mysql"}, asked
        good = dict(display_name="Лавка", version="16", resource_type_id="rt1", db_name="shop", db_user="", db_password="Geheim?1")
        failed = press(port, session, form, "Create Database", **{**good, "db_name": "мой магазин"})
        assert wrong(failed, "db_name") and site.writes == []
        site.stuck = 400
        site.table["POST v3/databases"] = (201, {})
        failed = press(port, session, failed, "Create Database", **good)
        toast(failed, "failure")
        site.stuck = None
        view = press(port, session, failed, "Create Database", **good)
        assert toast(view) == "Creating Database: Лавка" and len(titles(view)) == 100, "Back at the list"
        assert "backActionId" not in props(view)
        assert site.writes[-1][2] == {"display_name": "Лавка", "type": "mysql", "cluster_id": "cl1", "version": "16",
                                      "resource_type_id": "rt1", "db_name": "shop", "db_password": "Geheim?1"}, site.writes[-1]


def test_sevalla_static_sites(data):
    site = sevalla()
    with drive(data, "sevalla", site, [SV_KEY]) as port:
        fails_and_recovers(port, site, "search-static-sites", SV, "Блог")
        session, view = port.open("search-static-sites", preferences=SV)
        assert tags(view, "Блог") == ["Deployed"]
        details = press(port, session, view, "Show Details", "Блог")
        assert panel(details, "Site Details")["Source"] == "acme/blog"
        assert opened(port, session, details, "Visit Site") == "https://blog.sevalla.page/"
        assert opened(port, session, details, "Open Branch") == "https://github.com/acme/blog/tree/main"
        deployment = press(port, session, details, "Show Deployment", "Fix *all*")
        info = labels(deployment["root"])
        assert (info["Duration"], info["Commit"], info["Author"]) == ("42 s", "abcdef0", "anna"), info
        assert "Fix \\*all\\*" in props(deployment)["markdown"]
        assert opened(port, session, deployment, "Open Commit") == "https://github.com/acme/blog/commit/abcdef0123"
        assert opened(port, session, deployment, "Open in Sevalla").startswith("https://app.sevalla.com/staticSite/blog-x1/deployment/dp1?")
        view = back(port, session, back(port, session, deployment))
        _, sent = guarded(port, site, session, view, "Delete Static Site", "Блог", named=["Блог"])
        assert sent[:2] == ("DELETE", "v2/static-sites/st1"), sent


# --- Daytona --------------------------------------------------------------------------------

DT_KEY = "dt-secret-0451"
DT = {"apiKey": DT_KEY, "target": "eu"}
DT_LINK = "https://22222-signed.proxy.example/"


def daytona():
    """Sandboxes need two looks to reach the state asked for."""
    boxes = {}

    def box(key, name, state, used):
        boxes[key] = {"id": key, "name": name, "state": state, "target": "eu", "cpu": 1, "memory": 1, "disk": 3, "lastActivityAt": used,
                      "toolboxProxyUrl": "https://proxy.app.daytona.io/toolbox"}
        return boxes[key]

    box("s1", "Старый", "stopped", "2026-01-01T00:00:00Z")
    box("s2", "Fresh", "started", "2026-02-01T00:00:00Z")
    waiting = {}

    def listed(query, _):
        rows = list(boxes.values())
        return {"items": rows[1:], "nextCursor": None} if query.get("cursor") else {"items": rows[:1], "nextCursor": "c/2"}

    def look(key):
        def answer(*_):
            current = boxes.get(key)
            if current is None:
                return None
            if key in waiting:
                left, goal = waiting[key]
                waiting[key] = (left - 1, goal)
                if left <= 1:
                    current["state"] = goal
                    del waiting[key]
            return dict(current)
        return answer

    def toward(key, state, goal):
        def answer(*_):
            boxes[key]["state"] = state
            waiting[key] = (2, goal)
            return dict(boxes[key])
        return answer

    def create(_, body):
        wanted = json.loads(body)
        made = box("s3", wanted.get("name") or "s3", "creating", "2026-03-01T00:00:00Z")
        waiting["s3"] = (2, "started")
        return dict(made)

    snapshot = {"id": "n1", "name": "snap", "state": "pending", "imageName": "debian:12", "cpu": 2, "mem": 4, "disk": None}
    table = {"GET sandbox": listed, "POST sandbox": create,
             "POST snapshots": snapshot, "GET snapshots/n1": {**snapshot, "state": "active"},
             "POST proxy.app.daytona.io/toolbox/s3/process/code-run": {"exitCode": 0, "result": "привет\n```\n"}}
    for key in ("s1", "s2", "s3"):
        table[f"GET sandbox/{key}"] = look(key)
        table[f"POST sandbox/{key}/start"] = toward(key, "starting", "started")
        table[f"POST sandbox/{key}/stop"] = toward(key, "stopping", "stopped")
        table[f"POST sandbox/{key}/archive"] = toward(key, "archiving", "archived")
        table[f"DELETE sandbox/{key}"] = lambda *_, key=key: boxes.pop(key, None)
        table[f"GET sandbox/{key}/ports/22222/signed-preview-url"] = lambda query, _: {"url": f"{DT_LINK}?for={query['expiresInSeconds']}"}
    site = Site("app.daytona.io/api/", table, lambda _, headers: headers.get("authorization") == f"Bearer {DT_KEY}")
    site.boxes = boxes
    return site


def test_daytona_manages_sandboxes(data):
    site = daytona()
    with drive(data, "daytona", site, [DT_KEY]) as port:
        needs_setup(port, "manage-sandboxes", "API key")
        fails_and_recovers(port, site, "manage-sandboxes", DT, "Fresh")
        session, view = port.open("manage-sandboxes", preferences=DT)
        assert titles(view) == ["Fresh", "Старый"], "The last used comes first"
        assert opened(port, session, view, "Open in Dashboard", "Fresh") == "https://app.daytona.io/dashboard/sandboxes?sandboxId=s2"
        view = press(port, session, view, "Start Sandbox", "Старый")
        assert tags(view, "Старый") == ["Starting"] and site.writes[-1][:2] == ("POST", "sandbox/s1/start")
        site.boxes["s1"]["state"] = "started"
        assert tags(port.refresh(session), "Старый") == ["Started"]
        count = len(site.asked)
        assert port.refresh(session)["mode"] == "unchanged" and len(site.asked) == count
        view = press(port, session, view, "Refresh")

        view, sent = guarded(port, site, session, view, "Stop Sandbox", "Старый", named=["Старый"])
        assert sent[:2] == ("POST", "sandbox/s1/stop")
        # A running sandbox is stopped before it is archived.
        refuses(port, session, view, "Archive Sandbox", "Fresh")
        view = press(port, session, view, "Archive Sandbox", "Fresh")
        assert toast(view) == "Archiving Sandbox: Fresh"
        assert [w[1] for w in site.writes[-2:]] == ["sandbox/s2/stop", "sandbox/s2/archive"], site.writes
        view, sent = guarded(port, site, session, view, "Delete Sandbox", "Старый", named=["Старый"])
        assert sent[:2] == ("DELETE", "sandbox/s1") and titles(view) == ["Fresh"]


def test_daytona_creates_a_sandbox(data):
    site = daytona()
    with drive(data, "daytona", site, [DT_KEY]) as port:
        session, form = port.open("create-sandbox", preferences=DT)
        site.stuck = 503
        form = press(port, session, form, "Create Sandbox", name="Проба", language="typescript", snapshot=" ", publicPreview="false", ephemeral="true")
        toast(form, "failure")
        assert fields(form)["name"]["defaultValue"] == "Проба" and len(site.writes) == 1
        site.stuck = None
        made = press(port, session, form, "Create Sandbox", name="Проба", language="typescript", snapshot=" ", publicPreview="false", ephemeral="true")
        assert site.writes[-1][2] == {"env": {}, "labels": {"code-toolbox-language": "typescript"}, "public": False, "name": "Проба",
                                      "autoDeleteInterval": 0, "target": "eu"}, site.writes[-1]
        assert labels(made["root"])["State"] == "Creating", made
        port.refresh(session)
        made = port.refresh(session)
        assert labels(made["root"])["State"] == "Started" and "is ready" in markdown(made)
        assert port.refresh(session)["mode"] == "unchanged"
        assert copied(port, session, made, "Copy Sandbox ID") == "s3"
        press(port, session, made, "Open Web Terminal")
        assert port.calls[-1] == ("host.shell.open", {"target": f"{DT_LINK}?for=3600"})


def test_daytona_creates_a_snapshot(data):
    site = daytona()
    with drive(data, "daytona", site, [DT_KEY]) as port:
        session, form = port.open("create-snapshot", preferences=DT)
        good = dict(name="", image="debian:12", cpu="2", memory="", disk="", entrypoint="/bin/bash, -lc, echo hi")
        form = press(port, session, form, "Create Snapshot", **{**good, "cpu": "2.5"})
        assert wrong(form, "cpu") and site.writes == []
        made = press(port, session, form, "Create Snapshot", **good)
        sent = site.writes[-1][2]
        assert sent.pop("name").startswith("snapshot-")
        assert sent == {"imageName": "debian:12", "cpu": 2, "entrypoint": ["/bin/bash", "-lc", "echo hi"]}, sent
        assert labels(made["root"])["State"] == "Pending"
        made = port.refresh(session)
        assert labels(made["root"])["State"] == "Active"
        assert opened(port, session, made, "Open in Dashboard") == "https://app.daytona.io/dashboard/snapshots?snapshotId=n1"


def test_daytona_runs_code_and_cleans_up(data):
    site = daytona()
    run_ = "proxy.app.daytona.io/toolbox/s3/process/code-run"
    with drive(data, "daytona", site, [DT_KEY]) as port:
        session, form = port.open("run-code", preferences=DT)
        form = press(port, session, form, "Run Code", code="  ", language="auto")
        assert wrong(form, "code") and site.writes == []
        view = press(port, session, form, "Run Code", code="const x = 'привет'", language="auto")
        assert [w[1] for w in site.writes] == ["sandbox", run_, "sandbox/s3"], site.writes
        assert site.writes[0][2]["autoDeleteInterval"] == 0 and site.writes[1][2] == {"code": "const x = 'привет'", "language": "javascript"}
        assert labels(view["root"])["Exit Code"] == "0" and "````\nпривет\n```\n" in props(view)["markdown"], view
        assert copied(port, session, view, "Copy Output") == "привет\n```\n"

        # The sandbox is deleted after a failure too, and a leftover is named.
        form, site.writes[:] = back(port, session, view), []
        site.table[f"POST {run_}"] = (500, {"message": "боль"})
        assert "боль" in toast(press(port, session, form, "Run Code", code="print(1)", language="python"), "failure")
        assert site.writes[-1][:2] == ("DELETE", "sandbox/s3") and "s3" not in site.boxes
        site.table["DELETE sandbox/s3"] = (500, {})
        session, form = port.open("run-code", preferences=DT)
        assert "s3 could not be deleted" in toast(press(port, session, form, "Run Code", code="print(1)", language="python"), "failure")


def test_daytona_web_terminal(data):
    site = daytona()
    with drive(data, "daytona", site, [DT_KEY]) as port:
        session, form = port.open("web-terminal", preferences=DT)
        assert fields(form)["sandboxId"]["defaultValue"] == "s2" and fields(form)["autoStart"]["defaultValue"] is True
        form = press(port, session, form, "Open Web Terminal", sandboxId="s1", autoStart=True, expiresInSeconds="86401")
        assert wrong(form, "expiresInSeconds")
        form = press(port, session, form, "Open Web Terminal", sandboxId="s1", autoStart=False, expiresInSeconds="60")
        assert "not running" in toast(form, "failure") and site.writes == []
        form = press(port, session, form, "Open Web Terminal", sandboxId="s1", autoStart=True, expiresInSeconds="60")
        toast(form)
        assert [w[1] for w in site.writes] == ["sandbox/s1/start"]
        assert ("host.shell.open", {"target": f"{DT_LINK}?for=60"}) == port.calls[-1]
        assert copied(port, session, form, "Copy Last Link") == f"{DT_LINK}?for=60"
        site.boxes.clear()
        _, empty = port.open("web-terminal", preferences=DT)
        assert "No Sandboxes" in json.dumps(empty["root"])


def test_daytona_quick_commands(data):
    site = daytona()
    with drive(data, "daytona", site, [DT_KEY]) as port:
        port.open("instant-sandbox", error="API key")
        assert site.writes == []
        _, reply = port.open("instant-sandbox", preferences=DT)
        assert reply["mode"] == "no-view" and "ready" in json.dumps(reply), reply
        assert port.calls[-1] == ("host.clipboard.write", {"text": "s3"}) and len(site.writes) == 1
        port.open("read-documentation")
        assert port.calls[-1] == ("host.shell.open", {"target": "https://www.daytona.io/docs"})
        port.open("open-dashboard", preferences={"apiUrl": "https://daytona.example.com/api/"})
        assert port.calls[-1] == ("host.shell.open", {"target": "https://daytona.example.com/dashboard"})


# --- alwaysdata -----------------------------------------------------------------------------

AD_TOKEN, AD_KEY = "ad-secret-0451", "listed-key-77"
AD_LOGIN = base64.b64encode(f"{AD_TOKEN}:".encode()).decode()
AD = {"api_token": AD_TOKEN}


def alwaysdata():
    domains = [{"id": 5, "name": "пример.example", "date_expiration": "2027-03-01"}, {"id": 6, "name": "extern.example", "date_expiration": None}]
    records = [{"id": 50, "type": "MX", "name": "", "value": "mx.example.com", "priority": 10, "ttl": 300, "annotation": "Post", "is_user_defined": True},
               {"id": 51, "type": "NS", "name": "www", "value": "`dns1`", "priority": None, "ttl": 300, "annotation": "", "is_user_defined": False}]
    boxes = [{"id": 1, "name": "paul", "domain": {"href": "/v1/domain/5/"}, "annotation": "Основной"},
             {"id": 2, "name": "me", "domain": {"href": "/v1/domain/1/"}, "annotation": ""},
             {"id": 3, "name": "lost", "domain": {"href": "/v1/domain/99/"}, "annotation": ""}]

    def of_domain(query, _):
        assert query == {"domain": "5"}, query
        return records

    table = {"GET domain/": lambda *_: domains, "GET record/": of_domain, "GET mailbox/": boxes,
             "GET site/": [{"id": 7, "type": "ruby_on_rails", "addresses": ["www.example.com", "example.com"]}, {"id": 8, "type": "php", "addresses": []}],
             "GET token/": [{"id": 9, "app_name": "CI", "key": AD_KEY, "is_disabled": False, "allowed_ips": None},
                            {"id": 10, "app_name": "Old", "key": None, "is_disabled": True, "allowed_ips": "192.0.2.1"}],
             "POST domain/": (201, ""), "POST record/": (201, ""),
             "DELETE domain/6/": (204, ""), "DELETE record/50/": (204, ""), "DELETE token/9/": (204, "")}
    return Site("api.alwaysdata.com/v1/", table, lambda _, headers: headers.get("authorization") == f"Basic {AD_LOGIN}")


def test_alwaysdata_domains_and_records(data):
    site = alwaysdata()
    with drive(data, "alwaysdata", site, [AD_TOKEN, AD_LOGIN]) as port:
        needs_setup(port, "domains", "API token")
        fails_and_recovers(port, site, "domains", AD, "extern.example")
        session, view = port.open("domains", preferences=AD)
        assert row(view, "пример.example")["accessories"] == [{"text": "Expires 2027-03-01"}]
        assert opened(port, session, view, "Open in alwaysdata", "extern.example") == "https://admin.alwaysdata.com/domain/6/"
        form = press(port, session, view, "Add Domain", "extern.example")
        form = press(port, session, form, "Add Domain", name="no domain")
        assert wrong(form, "name") and site.writes == []
        site.table["POST domain/"] = (400, {"name": ["Déjà pris."]})
        form = press(port, session, form, "Add Domain", name="Neu.example")
        assert "name: Déjà pris." in toast(form, "failure"), form["effects"]
        site.table["POST domain/"] = (201, "")
        view = press(port, session, form, "Add Domain", name="Neu.example")
        toast(view)
        assert site.writes[-1] == ("POST", "domain/", {"name": "neu.example"})
        view, sent = guarded(port, site, session, view, "Delete Domain", "extern.example", named=["extern.example", "mailboxes"])
        assert sent[:2] == ("DELETE", "domain/6/")

        records = press(port, session, view, "Show DNS Records", "пример.example")
        assert titles(records) == ["пример.example", "www.пример.example"]
        assert panel(records, "пример.example")["Priority"] == "10"
        assert beside(records, "www.пример.example") == "```\n`dns1`\n```"
        offered = [a["title"] for a in records["actions"] if a["id"] in row(records, "www.пример.example")["actionIds"]]
        assert "Delete DNS Record" not in offered, "alwaysdata keeps this record itself"
        form = press(port, session, records, "Add DNS Record", "пример.example")
        form = press(port, session, form, "Add DNS Record", name="mail", type="MX", value="mx2.example.com", priority="много", annotation="")
        assert wrong(form, "priority")
        records = press(port, session, form, "Add DNS Record", name="mail", type="MX", value="mx2.example.com", priority="20", annotation="")
        assert site.writes[-1][2] == {"domain": 5, "name": "mail", "type": "MX", "value": "mx2.example.com", "priority": 20, "annotation": ""}
        _, sent = guarded(port, site, session, records, "Delete DNS Record", "пример.example", named=["MX", "mx.example.com"])
        assert sent[:2] == ("DELETE", "record/50/")


def test_alwaysdata_emails_sites_tokens(data):
    site = alwaysdata()
    with drive(data, "alwaysdata", site, [AD_TOKEN, AD_LOGIN]) as port:
        session, view = port.open("emails", preferences=AD)
        assert titles(view) == ["me@alwaysdata.net", "paul@пример.example", "lost"], titles(view)
        assert [n["props"]["title"] for n in view["root"]["children"]] == ["alwaysdata.net", "пример.example", "Other Domains"]
        assert copied(port, session, view, "Copy Address", "paul@пример.example") == "paul@пример.example"

        session, view = port.open("sites", preferences=AD)
        assert titles(view) == ["www.example.com", "Site 8"] and tags(view, "www.example.com") == ["Ruby On Rails"]
        assert opened(port, session, view, "Visit Site", "www.example.com") == "https://www.example.com/"
        assert opened(port, session, view, "Open in alwaysdata", "Site 8") == "https://admin.alwaysdata.com/site/8/"

        session, view = port.open("tokens", preferences=AD)
        assert AD_KEY not in json.dumps(view) and (tags(view, "CI"), tags(view, "Old")) == (["Active"], ["Paused"])
        assert copied(port, session, view, "Copy Key", "CI") == AD_KEY
        _, sent = guarded(port, site, session, view, "Delete Token", "CI", named=["CI"])
        assert sent[:2] == ("DELETE", "token/9/")


# --- VirtFusion -----------------------------------------------------------------------------

VF_TOKEN = "vf-secret-0451"


def virtfusion():
    server = {"id": "u-1", "name": "vps-мир", "bootOrder": ["hd", "cdrom"], "memory": "2 GB", "cpu": "2 Core",
              "storage": [{"capacity": "40 GB", "enabled": True, "primary": True}, {"capacity": "10 GB", "enabled": True, "primary": False}],
              "network": {"primary": {"limit": "1 TB", "ipv4": [{"address": "192.0.2.9", "gateway": "192.0.2.1", "netmask": "255.255.255.0"}],
                                      "ipv6": [{"addresses": ["2001:db8::9"]}]}}}
    keys = [{"id": 4, "name": "ноутбук", "publicKey": "ssh-ed25519 AAAA", "type": "ED25519", "enabled": True, "created": "2026-01-02T03:04:05Z"}]

    def servers(query, _):
        if query["page"] == "2":
            return {"data": [{**server, "id": 2, "name": "second", "network": None}], "next_page_url": None}
        return {"data": [server], "next_page_url": "https://cp.example.com/api/server?page=2"}

    table = {"GET connect": (200, "<html>ok</html>"), "GET server": servers,
             "GET server/u-1/tasks/": {"data": [{"action": "server_boot", "started": "2026-01-02T03:04:05Z", "status": "complete"}], "next_page_url": None},
             "GET account/sshKeys": lambda *_: {"data": keys, "next_page_url": None},
             "POST server/u-1/bootOrder": {"data": {"task": {"id": 1}}}, "DELETE account/sshKeys/4": (204, "")}
    return Site("cp.example.com/panel/api/", table, lambda _, headers: headers.get("authorization") == f"Bearer {VF_TOKEN}")


def test_virtfusion_panels(data):
    site = virtfusion()
    with drive(data, "virtfusion", site, [VF_TOKEN], saved=True) as port:
        session, view = port.open("manage-panels")
        form = press(port, session, view, "Add Panel")
        form = press(port, session, form, "Add Panel", title="", virtfusion_url="cp.example.com", api_token="")
        assert wrong(form, "virtfusion_url") and fields(form)["api_token"]["error"] and site.asked == []
        form = press(port, session, form, "Add Panel", title="", virtfusion_url="https://cp.example.com/panel/", api_token="other")
        assert "refused" in toast(form, "failure")
        view = press(port, session, form, "Add Panel", title="", virtfusion_url="https://cp.example.com/panel/", api_token=VF_TOKEN)
        assert titles(view) == ["cp.example.com/panel"] and opened(port, session, view, "Open Panel") == "https://cp.example.com/panel"

        view = press(port, session, view, "Show Servers")
        assert titles(view) == ["vps-мир"] and props(view)["pagination"] == {"hasMore": True}
        view = more(port, session)
        assert titles(view) == ["vps-мир", "second"] and props(view)["pagination"] == {"hasMore": False}
        assert copied(port, session, view, "Copy IP Address", "vps-мир") == "192.0.2.9"
        details = press(port, session, view, "Show Details", "vps-мир")
        assert titles(details) == ["Boot Order", "Drive A", "Drive B", "192.0.2.9", "2001:db8::9", "Server Boot"], titles(details)
        assert row(details, "192.0.2.9")["accessories"] == [{"text": "Gateway 192.0.2.1"}, {"text": "Netmask 255.255.255.0"}]
        details, sent = guarded(port, site, session, details, "Flip Boot Order", "Boot Order", named=["vps-мир"])
        assert sent == ("POST", "server/u-1/bootOrder", {"order": "cdrom,hdd"}), sent
        assert row(details, "Boot Order")["accessories"] == [{"text": "cdrom, hd"}]

        session, view = port.open("manage-panels")
        keys = press(port, session, view, "Show SSH Keys")
        assert copied(port, session, keys, "Copy Public Key", "ноутбук") == "ssh-ed25519 AAAA"
        _, sent = guarded(port, site, session, keys, "Delete SSH Key", "ноутбук", named=["ноутбук"])
        assert sent == ("DELETE", "account/sshKeys/4", None), sent

        session, view = port.open("manage-panels")
        refuses(port, session, view, "Remove Panel")
        view = press(port, session, view, "Remove Panel")
        assert "No Panels" in json.dumps(view["root"])


def test_virtfusion_recovers(data):
    site = virtfusion()
    with drive(data, "virtfusion", site, [VF_TOKEN], saved=True) as port:
        session, view = port.open("manage-panels")
        form = press(port, session, view, "Add Panel")
        # A server at home may have no encryption.
        view = press(port, session, form, "Add Panel", title="Дом 🏠", virtfusion_url="http://cp.example.com/panel", api_token=VF_TOKEN)
        site.down, before = 503, len(site.asked)
        view = press(port, session, view, "Show Servers", "Дом 🏠")
        assert "503" in json.dumps(view["root"]) and len(site.asked) - before == 3
        site.down = 401
        view = press(port, session, view, "Try Again")
        assert "Token Refused" in json.dumps(view["root"])
        site.down = None
        assert titles(press(port, session, view, "Try Again")) == ["vps-мир"]


# --- FreeDNS --------------------------------------------------------------------------------

FD_PASSWORD, FD_LINK = "fd-пароль-0451", "update-key-77"
FD_SHA = hashlib.sha1(f"anna|{FD_PASSWORD}".encode()).hexdigest()
FD = {"username": "anna", "password": FD_PASSWORD}


def freedns():
    lines = [f"home.example.org|192.0.2.1|http://freedns.afraid.org/dynamic/update.php?{FD_LINK}",
             f"home.example.org|2001:db8::1|https://sync.afraid.org/u/{FD_LINK}/", "odd.example.org|192.0.2.3|https://evil.example/u"]

    def listed(query, _):
        assert query["action"] == "getdyndns" and query["v"] == "2", query
        return (200, "\n".join(lines)) if query["sha"] == FD_SHA else (200, "ERROR: Could not authenticate.")

    table = {"GET freedns.afraid.org/api/": listed, "GET freedns.afraid.org/dynamic/update.php": (200, "Updated home.example.org to 192.0.2.7"),
             "GET sync.afraid.org/u/" + FD_LINK + "/": (200, "ERROR: Address 2001:db8::1 has not changed.")}
    site = Site("", table, lambda *_: True)
    site.lines = lines
    return site


def test_freedns_records(data):
    site = freedns()
    with drive(data, "freedns", site, [FD_PASSWORD, FD_SHA, FD_LINK]) as port:
        needs_setup(port, "dns-records", "user name and password")
        assert site.asked == []
        fails_and_recovers(port, site, "dns-records", FD, "home.example.org")
        session, view = port.open("dns-records", preferences={**FD, "password": "wrong"})
        assert "Login Refused" in json.dumps(view["root"])
        press(port, session, view, "Open Settings")

        session, view = port.open("dns-records", preferences=FD)
        assert [i["subtitle"] for i in items(view)] == ["192.0.2.1", "2001:db8::1", "192.0.2.3"]
        odd = next(i for i in items(view) if i["title"] == "odd.example.org")
        assert "Update Record" not in [a["title"] for a in view["actions"] if a["id"] in odd["actionIds"]], "A foreign address gets no key"
        form = press(port, session, view, "Update Record", "home.example.org")
        assert fields(form)["address"]["defaultValue"] == "192.0.2.1"
        count = len(site.asked)
        form = press(port, session, form, "Update Record", address="мой адрес")
        assert wrong(form, "address") and len(site.asked) == count
        view = press(port, session, form, "Update Record", address="192.0.2.7")
        assert toast(view) == "Record Updated: home.example.org"
        sent = [q for _, key, q, _ in site.asked if key.endswith("update.php")]
        assert sent == [{FD_LINK: "", "address": "192.0.2.7"}], sent

        second = items(view)[1]
        form = port.act(session, action(view, "Update Record", second))
        form = press(port, session, form, "Update Record", address="")
        assert "has not changed" in toast(form, "failure")
        assert site.asked[-1][2] == {}, "Without an address FreeDNS takes the one of the caller"
        site.lines.clear()
        _, view = port.open("dns-records", preferences=FD)
        assert "No Dynamic Records" in json.dumps(view["root"])


# --- Infisical ------------------------------------------------------------------------------

IN_SECRET, IN_VALUE = "in-secret-0451", "зна`чение-77"
IN = {"siteUrl": "https://vault.example.com/", "organizationId": "org1", "clientId": "cid", "clientSecret": IN_SECRET}


def infisical():
    project = {"id": "p1", "name": "My Shop", "slug": "my-shop", "environments": [{"name": "Development", "slug": "dev"}, {"name": "Production", "slug": "production"}]}
    secrets = [{"id": "x1", "secretKey": "TOKEN", "secretValue": IN_VALUE, "tags": [{"name": "важно"}], "secretComment": ""},
               {"id": "x2", "secretKey": "TEXT", "secretValue": "two words", "tags": []},
               {"id": "x3", "secretKey": "LOCKED", "secretValue": "<hidden-by-infisical>", "secretValueHidden": True, "tags": []}]
    login = "POST v1/auth/universal-auth/login"

    def log_in(_, body):
        if json.loads(body) != {"clientId": "cid", "clientSecret": IN_SECRET}:
            return 401, {"message": "Invalid credentials"}
        site.logins += 1
        return {"accessToken": f"at-{site.logins}"}

    def listed(query, _):
        assert query["workspaceId"] == "p1", query
        return {"secrets": secrets if (query["environment"], query["secretPath"]) == ("dev", "/") else []}

    table = {login: log_in, "GET v2/organizations/org1/workspaces": {"workspaces": [project]},
             "GET v2/workspace/my-shop": {**project, "description": "Всё *важное*", "secretSharing": True, "pitVersionLimit": 10},
             "GET v1/folders": lambda query, _: {"folders": [{"id": "f1", "name": "api"}] if query["path"] == "/" else []},
             "GET v3/secrets/raw": listed, "POST v3/secrets/raw/NEW": {"secret": {}}, "PATCH v3/secrets/raw/TOKEN": {"secret": {}},
             "DELETE v3/secrets/raw/TEXT": {"approval": {"id": "a1"}}}
    reads = ("v1/auth/universal-auth/login",)
    site = Site("vault.example.com/api/", table, lambda key, headers: key in reads or headers.get("authorization") == f"Bearer at-{site.logins}", reads=reads)
    site.logins = 0
    return site


def test_infisical_secrets(data):
    site, folder = infisical(), Path(data) / "downloads"
    folder.mkdir()
    with drive(data, "infisical", site, [IN_SECRET, "at-1", "at-2"], env={"TEZBAR_W14_DOWNLOADS": str(folder)}) as port:
        needs_setup(port, "manage-projects", "client ID")
        assert site.asked == []
        fails_and_recovers(port, site, "manage-projects", IN, "My Shop")
        session, view = port.open("manage-projects", preferences=IN)
        assert site.logins == 1, "One login is enough"
        details = press(port, session, view, "Show Details")
        assert labels(details["root"])["Environments"] == "Development, Production" and "\\*важное\\*" in props(details)["markdown"]
        assert opened(port, session, details, "Open in Infisical") == "https://vault.example.com/projects/secret-management/p1/overview"
        view = back(port, session, details)

        view = press(port, session, view, "Show Secrets")
        assert titles(view) == ["api", "TOKEN", "TEXT", "LOCKED"], titles(view)
        assert IN_VALUE not in json.dumps(view, ensure_ascii=False), "Values are hidden at first"
        assert copied(port, session, view, "Copy Secret", "TOKEN") == IN_VALUE
        shown = press(port, session, view, "Reveal Values", "TOKEN")
        assert IN_VALUE in beside(shown, "TOKEN") and "may not read" in beside(shown, "LOCKED")
        view = press(port, session, shown, "Hide Values", "TOKEN")
        assert IN_VALUE not in json.dumps(view, ensure_ascii=False)

        wanted = f"TOKEN='{IN_VALUE}'\nTEXT='two words'\n"
        reply = press(port, session, view, "Copy All as .env", "TOKEN")
        assert port.calls[-1] == ("host.clipboard.write", {"text": wanted}) and "1 unreadable" in toast(reply)
        view = press(port, session, reply, "Save All as .env", "TOKEN")
        (file,) = folder.iterdir()
        assert file.name.startswith("My-Shop-") and file.name.endswith(".env.dev") and file.name in toast(view)
        assert file.read_bytes().decode() == wanted

        inner = press(port, session, view, "Open Folder", "api")
        assert site.asked[-1][2]["secretPath"] == "/api" and "Nothing Here" in json.dumps(inner["root"])
        view = back(port, session, inner)
        view = choose(port, session, view, "production")
        assert site.asked[-1][2]["environment"] == "production" and titles(view) == ["api"]


def test_infisical_changes(data):
    site = infisical()
    with drive(data, "infisical", site, [IN_SECRET, "neu-geheim"]) as port:
        session, view = port.open("manage-projects", preferences=IN)
        view = press(port, session, view, "Show Secrets")
        form = press(port, session, view, "Add Secret", "TOKEN")
        assert wrong(press(port, session, form, "Create Secret", key="два слова", secretValue="neu-geheim"), "key")
        session, view = port.open("manage-projects", preferences=IN)
        view = press(port, session, view, "Show Secrets")
        form = press(port, session, view, "Add Secret", "TOKEN")
        site.stuck = 503
        form = press(port, session, form, "Create Secret", key="NEW", secretValue="neu-geheim")
        toast(form, "failure")
        assert fields(form)["key"]["defaultValue"] == "NEW" and len(site.writes) == 1
        site.stuck, site.logins = None, 5  # the token has expired by now
        view = press(port, session, form, "Create Secret", key="NEW", secretValue="neu-geheim")
        assert toast(view) == "Secret Created: NEW" and site.logins == 6
        place = {"workspaceId": "p1", "environment": "dev", "secretPath": "/", "type": "shared"}
        assert site.writes[-1] == ("POST", "v3/secrets/raw/NEW", {**place, "secretValue": "neu-geheim"}), site.writes[-1]

        form = press(port, session, view, "Edit Secret", "TOKEN")
        assert IN_VALUE not in json.dumps(form, ensure_ascii=False), "The form does not show the value"
        form = press(port, session, form, "Save Secret", key="TOKEN", secretValue="", clear=False)
        assert "Nothing Changed" in toast(form, "failure")
        view = press(port, session, form, "Save Secret", key="TOKEN_2", secretValue="", clear=False)
        assert site.writes[-1] == ("PATCH", "v3/secrets/raw/TOKEN", {**place, "newSecretName": "TOKEN_2"}), site.writes[-1]
        form = press(port, session, view, "Edit Secret", "TOKEN")
        view = press(port, session, form, "Save Secret", key="TOKEN", secretValue="", clear=True)
        assert site.writes[-1][2] == {**place, "secretValue": ""}
        view, sent = guarded(port, site, session, view, "Delete Secret", "TEXT", named=["TEXT", "dev", "My Shop"])
        assert sent == ("DELETE", "v3/secrets/raw/TEXT", place), sent
        assert toast(view) == "Waiting for Approval: TEXT"


# --- Prisma Postgres ------------------------------------------------------------------------

PP_PASSWORD = "pp-secret-0451"


def prisma():
    def create(_, body):
        site.count += 1
        url = f"postgres://user:{PP_PASSWORD}@db.prisma.io:5432/postgres?sslmode=require"
        return {"data": {"id": f"proj_{site.count}", "database": {"name": json.loads(body)["name"], "region": {"id": "eu-west-3"},
                                                                  "connections": [{"endpoints": {"direct": {"connectionString": url}}}]}}}

    site = Site("create-db-temp.prisma.io/", {"POST create": create}, lambda *_: True)
    site.count = 0
    return site


def test_prisma_postgres(data):
    site = prisma()
    make = "create-prisma-postgres-database"
    with drive(data, "prisma-postgres", site, []) as port:
        session, view = port.open("list-databases")
        assert "No Databases" in json.dumps(view["root"])
        site.down = 429
        session, view = port.open(make, preferences={"defaultRegion": "eu-west-3"})
        assert "Too Many Databases" in json.dumps(view["root"]) and len(site.writes) == 1, "Never repeated on its own"
        site.down = None
        view = press(port, session, view, "Try Again")
        assert len(site.writes) == 2 and site.writes[-1][2]["region"] == "eu-west-3" and site.writes[-1][2]["ttlMs"] == 72 * 3600 * 1000
        assert PP_PASSWORD not in json.dumps(view) and labels(view["root"])["Region"] == "Paris (eu-west-3)"
        address = copied(port, session, view, "Copy Connection String")
        assert PP_PASSWORD in address
        assert address in props(press(port, session, view, "Show Password"))["markdown"]
        session, view = port.open(make)
        assert opened(port, session, view, "Claim Database") == "https://create-db.prisma.io/claim?projectID=proj_2"
        listed = press(port, session, view, "Show All Databases")
        assert len(titles(listed)) == 2
        back(port, session, listed)
        assert site.count == 2, "Going back creates nothing"

        session, view = port.open("list-databases")
        first = items(view)[0]
        assert first["accessories"][0]["tag"]["value"] in ("2 days left", "3 days left"), first
        view = port.act(session, action(view, "Copy Connection String", first))
        assert port.calls[-1] == ("host.clipboard.write", {"text": address})
        first = items(view)[0]
        refuses(port, session, view, "Remove From List")
        view = port.act(session, action(view, "Remove From List", first))
        assert len(titles(view)) == 1
        made = press(port, session, view, "Create Database")
        assert site.count == 3 and len(titles(back(port, session, made))) == 2, "The new one is in the list"
        session, view = port.open("list-databases")
        view = press(port, session, view, "Clear List")
        assert "No Databases" in json.dumps(view["root"])


def test_prisma_postgres_keeps_its_secrets(data):
    site = prisma()
    with drive(data, "prisma-postgres", site, [PP_PASSWORD], saved=True) as port:
        port.open("create-prisma-postgres-database")
        port.open("list-databases")
        site.table["POST create"] = {"error": {"message": "Регион закрыт"}}
        _, view = port.open("create-prisma-postgres-database")
        assert "Регион закрыт" in markdown(view)
    # Three days later.
    for file in (f for f in Path(data).rglob("*") if f.is_file()):
        old = file.read_bytes()
        file.write_bytes(re.sub(rb'("expires":\s*)"[^"]+"', rb'\1"2020-01-01T00:00:00Z"', old))
    with drive(data, "prisma-postgres", site, [PP_PASSWORD], saved=True) as port:
        _, view = port.open("list-databases")
        assert items(view)[0]["accessories"][0]["tag"]["value"] == "Expired"
        assert "Copy Connection String" not in [a["title"] for a in view["actions"]]


# --- Spaceship ------------------------------------------------------------------------------

SP_SECRET = "sp-secret-0451"
SP = {"apiKey": "sp-key", "apiSecret": SP_SECRET}


def spaceship():
    def domain(name, status, **time):
        return {"name": name, "unicodeName": name, "lifecycleStatus": status, "expirationDate": ahead(**time), "registrationDate": "2020-01-01T00:00:00Z",
                "autoRenew": True, "privacyProtection": {"level": "high"}, "eppStatuses": ["clientTransferProhibited"],
                "nameservers": {"provider": "basic", "hosts": ["launch1.spaceship.net", "launch2.spaceship.net"]}}

    domains = [domain("shop.example", "registered", days=10, hours=1), domain("late.example", "redemption", days=-50)]
    records = [{"type": "A", "name": "@", "address": "192.0.2.1", "ttl": 1800, "group": {"type": "custom"}},
               {"type": "MX", "name": "mail", "exchange": "mx.example.com", "preference": 10, "ttl": 90, "group": {"type": "product"}}]

    def listed(query, _):
        start = int(query["skip"])
        return {"items": domains[start:start + 1], "total": 2}

    table = {"GET domains": listed, "GET dns/records/shop.example": lambda *_: {"items": records, "total": 2},
             "GET domains/shop.example/transfer/auth-code": {"authCode": "au`th", "expires": None},
             "PUT domains/shop.example/transfer/lock": (200, ""), "PUT domains/shop.example/nameservers": (200, {}),
             "PUT dns/records/shop.example": (204, ""), "DELETE dns/records/shop.example": (204, ""),
             "GET domains/xn--e1afmkfd.example/available": {"result": "available"}, "GET domains/taken.example/available": {"result": "taken"},
             "GET domains/a.nope/available": {"result": "tldNotSupported"}}
    return Site("spaceship.dev/api/v1/", table, lambda _, h: (h.get("x-api-key"), h.get("x-api-secret")) == ("sp-key", SP_SECRET))


def test_spaceship_checks_a_domain(data):
    site = spaceship()
    check = "check-domain-availability"
    with drive(data, "spaceship", site, [SP_SECRET]) as port:
        port.open(check, arguments={"domain": "a.example"}, error="API key")
        for text, said in [(" Пример.example ", "is available"), ("taken.example", "taken.example is taken")]:
            _, reply = port.open(check, preferences=SP, arguments={"domain": text})
            assert reply["mode"] == "no-view" and said in json.dumps(reply), reply
        port.open(check, preferences=SP, arguments={"domain": "a.nope"}, error="does not offer")
        count = len(site.asked)
        for bad in ("", "no domain", "../../account", "я" * 5000):
            port.open(check, preferences=SP, arguments={"domain": bad}, error="Enter a domain")
        assert len(site.asked) == count
        site.down = 503
        port.open(check, preferences=SP, arguments={"domain": "taken.example"}, error="503")


def test_spaceship_domains(data):
    site = spaceship()
    with drive(data, "spaceship", site, [SP_SECRET]) as port:
        needs_setup(port, "manage-domains", "API key")
        fails_and_recovers(port, site, "manage-domains", SP, "shop.example")
        session, view = port.open("manage-domains", preferences=SP)
        assert titles(view) == ["shop.example"] and props(view)["pagination"] == {"hasMore": True}
        view = more(port, session)
        assert titles(view) == ["shop.example", "late.example"]
        assert tags(view, "shop.example") == ["Expiring", "Private", "Locked"] and "Redemption" in tags(view, "late.example")
        late = [a["title"] for a in view["actions"] if a["id"] in row(view, "late.example")["actionIds"]]
        assert "Manage DNS Records" not in late and "Change Nameservers" not in late
        view = press(port, session, view, "Show Details", "shop.example")
        assert panel(view, "shop.example")["Nameservers"] == "launch1.spaceship.net, launch2.spaceship.net"
        assert beside(view, "shop.example") == "It expires in 10 days."
        view = press(port, session, view, "Hide Details", "shop.example")
        code = press(port, session, view, "Get Auth Code", "shop.example")
        assert "au`th" in props(code)["markdown"] and copied(port, session, code, "Copy Auth Code") == "au`th"
        view = back(port, session, code)
        view, sent = guarded(port, site, session, view, "Unlock Domain", "shop.example", named=["shop.example"])
        assert sent == ("PUT", "domains/shop.example/transfer/lock", {"isLocked": False}), sent

        form = press(port, session, view, "Change Nameservers", "shop.example")
        assert fields(form)["provider"]["defaultValue"] == "basic"
        form = press(port, session, form, "Save Nameservers", provider="custom", hosts="ns1.example.com")
        assert wrong(form, "hosts")
        view, sent = guarded(port, site, session, form, "Save Nameservers", named=["shop.example", "ns2.example.com"],
                             provider="custom", hosts="ns1.example.com\n NS2.example.com ")
        assert sent[2] == {"provider": "custom", "hosts": ["ns1.example.com", "ns2.example.com"]}, sent
        form = press(port, session, view, "Change Nameservers", "shop.example")
        press(port, session, form, "Save Nameservers", provider="basic", hosts="ignored")
        assert site.writes[-1][2] == {"provider": "basic"}


def test_spaceship_records(data):
    site = spaceship()
    with drive(data, "spaceship", site, [SP_SECRET]) as port:
        session, view = port.open("manage-domains", preferences=SP)
        view = press(port, session, view, "Manage DNS Records", "shop.example")
        assert titles(view) == ["@", "mail"] and copied(port, session, view, "Copy Value", "mail") == "10 mx.example.com"
        assert row(view, "@")["accessories"][1] == {"text": "30 min"} and row(view, "mail")["accessories"][1] == {"text": "90 s"}
        form = press(port, session, view, "Add DNS Record", "@")
        good = dict(type="MX", name="@", value="mx.example.com", preference="0", ttl="3600", force=False)
        form = press(port, session, form, "Add DNS Record", **{**good, "preference": "-1"})
        assert wrong(form, "preference") and site.writes == []
        site.table["PUT dns/records/shop.example"] = (422, {"detail": "Conflict.", "data": [{"field": "items", "details": "уже есть"}]})
        form = press(port, session, form, "Add DNS Record", **good)
        assert "Conflict. items: уже есть" in toast(form, "failure")
        site.table["PUT dns/records/shop.example"] = (204, "")
        view, sent = guarded(port, site, session, form, "Add DNS Record", named=["shop.example"], **{**good, "force": True})
        assert sent[2] == {"force": True, "items": [{"type": "MX", "name": "@", "ttl": 3600, "exchange": "mx.example.com", "preference": 0}]}, sent
        view, sent = guarded(port, site, session, view, "Delete DNS Record", "mail", named=["MX", "mail.shop.example", "mx.example.com"])
        assert sent == ("DELETE", "dns/records/shop.example", [{"type": "MX", "name": "mail", "exchange": "mx.example.com", "preference": 10}]), sent


# --- ZeroSSL --------------------------------------------------------------------------------

ZS_KEY = "zs-secret-0451"
ZS = {"access_key": ZS_KEY}


def zerossl():
    def certificate(number, status):
        return {"id": f"c{number}", "type": "1", "common_name": f"n{number}.example", "additional_domains": "", "expires": "2027-01-02 00:00:00", "status": status}

    rows = [certificate(n, "issued" if n else "draft") for n in range(26)]

    def with_key(answer):
        def checked(query, body):
            if query.get("access_key") != ZS_KEY:
                return 200, {"success": False, "error": {"code": 101, "type": "invalid_access_key"}}
            return answer(query, body) if callable(answer) else answer
        return checked

    def listed(query, _):
        start = (int(query["page"]) - 1) * 25
        assert query["limit"] == "25", query
        return {"total_count": 26, "results": rows[start:start + 25]}

    table = {"GET certificates": with_key(listed),
             "GET certificates/c1/download/return": with_key({"certificate.crt": "-----BEGIN CERTIFICATE-----\nAA", "ca_bundle.crt": "-----BEGIN CERTIFICATE-----\nBB"}),
             "GET certificates/c0/download/return": with_key({"success": False, "error": {"code": 2832, "type": "certificate_not_issued"}}),
             "GET certificates/c0/status": with_key({"validation_completed": 0, "details": {"n0.example": {"method": "EMAIL", "status": "pending"}}}),
             "POST validation/csr": with_key(lambda _, body: {"valid": True, "error": None, "csrResponse": ["CommonName: пример"]} if json.loads(body)["csr"] == "good"
                                             else {"valid": False, "error": "Not a *CSR*", "csrResponse": None})}
    return Site("api.zerossl.com/", table, lambda *_: True, reads=("validation/csr",))


def test_zerossl_certificates(data):
    site = zerossl()
    with drive(data, "zerossl", site, [ZS_KEY]) as port:
        needs_setup(port, "manage-certificates", "access key")
        fails_and_recovers(port, site, "manage-certificates", ZS, "n1.example")
        session, view = port.open("manage-certificates", preferences={"access_key": "other"})
        assert "Access Key Refused" in json.dumps(view["root"])

        session, view = port.open("manage-certificates", preferences=ZS)
        assert len(titles(view)) == 25 and props(view)["pagination"] == {"hasMore": True}
        view = more(port, session)
        assert len(titles(view)) == 26 and props(view)["pagination"] == {"hasMore": False}
        assert row(view, "n1.example")["accessories"][0] == {"text": "Expires 2027-01-02"} and tags(view, "n0.example") == ["Draft"]
        shown = press(port, session, view, "Show Certificate", "n1.example")
        assert titles(shown) == ["Issuer Certificates", "Certificate"] or titles(shown) == ["Certificate", "Issuer Certificates"]
        assert copied(port, session, shown, "Copy Content", "Certificate") == "-----BEGIN CERTIFICATE-----\nAA"
        view = back(port, session, shown)
        shown = press(port, session, view, "Show Certificate", "n0.example")
        assert "Certificate Not Issued" in json.dumps(shown["root"])
        view = back(port, session, shown)
        status = press(port, session, view, "Check Domain Verification", "n0.example")
        assert labels(status["root"]) == {"Verified": "No", "n0.example": "Pending, EMAIL"}, status


def test_zerossl_checks_a_request(data):
    site = zerossl()
    with drive(data, "zerossl", site, [ZS_KEY, "MIIprivate"]) as port:
        needs_setup(port, "validate-csr", "access key")
        session, form = port.open("validate-csr", preferences=ZS)
        assert wrong(press(port, session, form, "Check CSR", csr=" "), "csr")
        session, form = port.open("validate-csr", preferences=ZS)
        form = press(port, session, form, "Check CSR", csr="-----BEGIN PRIVATE KEY-----\nMIIprivate")
        assert "private key" in wrong(form, "csr") and site.asked == [], "A private key is never sent"
        site.down = 503
        form = press(port, session, form, "Check CSR", csr="good")
        assert "503" in toast(form, "failure") and fields(form)["csr"]["defaultValue"] == "good"
        site.down = None
        result = press(port, session, form, "Check CSR", csr="good")
        assert "Is Valid" in markdown(result) and "CommonName: пример" in markdown(result)
        form = back(port, session, result)
        result = press(port, session, form, "Check CSR", csr="bad")
        assert "Is Not Valid" in markdown(result) and "Not a \\*CSR\\*" in props(result)["markdown"]


if __name__ == "__main__":
    run(globals())
