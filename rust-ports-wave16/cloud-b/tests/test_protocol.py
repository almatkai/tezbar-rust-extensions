"""Protocol tests for the cloud-b lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a real account.
"""
import base64
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler
import json
from pathlib import Path
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = sys.platform == "win32"

# The shared server answers only the usual methods. Nextcloud also uses those of WebDAV.
BaseHTTPRequestHandler.do_SEARCH = BaseHTTPRequestHandler.do_REPORT = lambda self: self._any()
READS = ("GET", "SEARCH", "REPORT")


# --- a fake service -------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD path", with `prefix` left out. An answer is JSON data for `wrap`,
    a finished (status, body[, headers]), or a function of the query and what was sent.
    `reads(key)` names the POST requests that change nothing."""

    def __init__(self, prefix, table, allowed, wrap=lambda data: data, reads=lambda _: False):
        self.prefix, self.table, self.allowed, self.wrap, self.reads = prefix, table, allowed, wrap, reads
        self.down = self.stuck = None  # a status for every request, or only for changes
        self.writes, self.asked = [], []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{host}{unquote(path)}".removeprefix(self.prefix)
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        sent = json.loads(body) if "json" in headers.get("content-type", "") else body.decode()
        change = method not in READS and not self.reads(key)
        if change:
            self.writes.append((method, key, query, sent))
        else:
            self.asked.append((key, query, sent))
        status = self.down or (self.stuck if change else None)
        if status:
            return status, "down"
        if not self.allowed(key, headers, sent):
            return 401, {"message": "who are you"}
        answer = self.table.get(f"{method} {key}")
        if callable(answer):
            answer = answer(query, sent)
        if answer is None:
            return 404, {"message": f"no {method} {key}"}
        return answer if isinstance(answer, tuple) else (200, self.wrap(answer))


def bearer(token):
    return lambda _, headers, __: headers.get("authorization") == f"Bearer {token}"


def nothing(*_):
    """What many services answer to a change."""
    return 204, ""


@contextmanager
def drive(data, slug, site, secrets, *, saved=False, effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret
    may be in a view, a host call or a file. `saved`: the extension keeps them in its private
    store, which is a plain file in tests on a Mac only."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": say, **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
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
            assert (saved and not WINDOWS) or secret.encode() not in stored, "A secret is stored in plain text"


def props(view):
    return view["root"]["props"]


def whole(view):
    return json.dumps(view["root"], ensure_ascii=False)


def labels(root):
    return {n["props"]["title"]: n["props"]["text"] for n in root["metadata"]["children"]}


def node_of(view, title):
    found = [n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title]
    assert found, f"No {title!r} in {titles(view)}"
    return found[0]


def row(view, title):
    return node_of(view, title)["props"]


def panel(view, title):
    """The rows beside the list item called `title`."""
    return labels(node_of(view, title)["children"][0])


def beside(view, title):
    return node_of(view, title)["children"][0]["props"]["markdown"]


def marks(view, title):
    return [a["tag"]["value"] if "tag" in a else a["text"] for a in row(view, title)["accessories"]]


def offered(view, title):
    ids = row(view, title)["actionIds"]
    return [next(a["title"] for a in view["actions"] if a["id"] == i) for i in ids]


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def toast(view, style="success"):
    """The notice: "Title: message", in one line because the app shows nothing else."""
    effect = view["effects"][0]
    assert effect["style"] == style, effect
    return effect["title"]


def press(port, session, view, title, item=None, /, **values):
    return port.act(session, action(view, title, row(view, item) if item else None), **values)


def choose(port, session, view, title):
    """Picks the option called `title` in the dropdown of the search bar."""
    dropdown = props(view)["searchBarAccessory"]
    options = {o["props"]["title"]: o["props"]["value"] for o in dropdown["children"]}
    return port.act(session, dropdown["props"]["actionId"], value=options[title])


def switch(port, session, view, name, value):
    """Picks an option of a form field that changes the form."""
    return port.act(session, fields(view)[name]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def once(port, site, session, view, title, item=None, /, **values):
    """A change without a question: one request, also when the server fails; then again with success."""
    count = len(site.writes)
    site.stuck = 503
    view = press(port, session, view, title, item, **values)
    toast(view, "failure")
    assert len(site.writes) == count + 1, site.writes[count:]
    site.stuck = None
    view = press(port, session, view, title, item, **values)
    toast(view)
    assert len(site.writes) == count + 2 and site.writes[-1] == site.writes[-2], site.writes[count:]
    return view, site.writes[-1]


def guarded(port, site, session, view, title, item=None, /, *, named=(), **values):
    """As `once`, but refusing first sends nothing. Returns the last view and the request."""
    count = len(site.writes)
    port.say["response"] = 0
    reply = press(port, session, view, title, item, **values)
    assert reply["mode"] == "unchanged", reply
    assert len(site.writes) == count, site.writes
    question = port.calls[-1]
    assert question[0] == "host.dialog.confirm", question
    for name in named:
        assert name in question[1]["title"] + question[1]["message"], (name, question)
    port.say["response"] = 1
    return once(port, site, session, view, title, item, **values)


def fails_and_recovers(port, site, command, preferences, good, tries=3, **extra):
    """Server trouble is retried, then shown; so is a refused key. "Refresh" recovers."""
    site.down, before = 503, len(site.asked)
    session, view = port.open(command, preferences=preferences, **extra)
    assert "503" in whole(view), view
    assert len(site.asked) - before == tries, site.asked[before:]
    site.down = 401
    view = press(port, session, view, "Refresh")
    press(port, session, view, "Open Settings")
    assert port.calls[-1][0] == "host.settings.open", port.calls[-1]
    site.down = None
    view = press(port, session, view, "Refresh")
    assert good in whole(view), view
    port.dispose(session)


def needs_setup(port, command, said, preferences=None, **extra):
    session, view = port.open(command, preferences=preferences, **extra)
    assert said in whole(view), view
    press(port, session, view, "Open Settings")
    assert port.calls[-1][0] == "host.settings.open"
    port.dispose(session)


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


def wrong(view, name):
    """The complaint at the form field `name`."""
    toast(view, "failure")
    return fields(view)[name]["error"]


def called(port, method):
    return [params for name, params in port.calls if name == method]


# --- Bitbucket Search (self hosted) ---------------------------------------------------------

BITBUCKET = {"baseURL": "https://git.example/bb/", "token": "bb-token-777"}


def bitbucket():
    web_page = "https://git.example/bb/projects/WEB/repos"

    def repo(n, name, **extra):
        return {"id": n, "name": name, "slug": f"repo-{n}", "project": {"key": "WEB", "name": "Сайты"},
                "links": {"self": [{"href": f"{web_page}/repo-{n}/browse"}]}, **extra}

    def pull(n, title, **extra):
        return {"id": n, "title": title, "author": {"user": {"name": "ann", "displayName": "Анна"}}, "properties": {"commentCount": 2},
                "toRef": {"repository": {"name": "Магазин"}}, "links": {"self": [{"href": f"{web_page}/repo-1/pull-requests/{n}"}]}, **extra}

    def repos(query, _):
        if query["start"] == "0":
            return {"values": [repo(1, "Магазин", description="Shop 😀")], "isLastPage": False, "nextPageStart": 200}
        assert query["start"] == "200", query
        return {"values": [repo(2, "blog")], "isLastPage": True}

    def pulls(query, _):
        assert query["state"] == "OPEN", query
        return {"values": [pull(7, "Fix cart"), pull(8, "Draft", links={}, draft=True, properties={})], "isLastPage": True}

    return Site("git.example/bb/rest/api/latest", {
        "GET /repos": repos,
        "GET /projects/WEB/repos/repo-1/pull-requests": pulls,
        "GET /projects/WEB/repos/repo-2/pull-requests": {"values": [], "isLastPage": True},
        "GET /dashboard/pull-requests": {"values": [pull(7, "Fix cart")], "isLastPage": True},
    }, bearer("bb-token-777"))


def test_bitbucket_repositories(data):
    site = bitbucket()
    with drive(data, "bitbucket-search-self-hosted", site, ["bb-token-777"]) as port:
        needs_setup(port, "searchRepositories", "Bitbucket URL", {"baseURL": "", "token": ""})
        needs_setup(port, "searchRepositories", "full address", {**BITBUCKET, "baseURL": "git.example"})
        needs_setup(port, "searchRepositories", "Bitbucket token", {**BITBUCKET, "token": ""})
        session, view = port.open("searchRepositories", preferences=BITBUCKET)
        assert titles(view) == ["Магазин", "blog"] and marks(view, "blog") == ["Сайты"], view
        address = "https://git.example/bb/projects/WEB/repos/repo-1"
        assert opened(port, session, view, "Open Repository", "Магазин") == address
        assert opened(port, session, view, "Open Branches", "Магазин") == f"{address}/branches"
        assert opened(port, session, view, "Open Pull Requests", "Магазин") == f"{address}/pull-requests"
        view = port.search(session, "МАГ")
        assert titles(view) == ["Магазин"]
        assert "No Matches" in whole(port.search(session, "x" * 5000))
        view = press(port, session, port.search(session, "маг"), "Show Pull Requests", "Магазин")
        assert marks(view, "Fix cart") == ["2 comments", "Анна"] and marks(view, "Draft") == ["Draft", "Анна"]
        assert opened(port, session, view, "Open Pull Request", "Draft") == f"{address}/pull-requests/8"
        view = back(port, session, view)
        assert titles(view) == ["Магазин"]
        view = press(port, session, port.search(session, "blog"), "Show Pull Requests", "blog")
        assert "No Open Pull Requests" in whole(view)
        fails_and_recovers(port, site, "searchRepositories", BITBUCKET, "blog")


def test_bitbucket_my_pull_requests(data):
    site = bitbucket()
    with drive(data, "bitbucket-search-self-hosted", site, ["bb-token-777"]) as port:
        session, view = port.open("searchMyOpenPullRequests", preferences=BITBUCKET)
        assert marks(view, "Fix cart") == ["Магазин", "2 comments", "Анна"]
        assert opened(port, session, view, "Open Pull Request", "Fix cart").endswith("/repo-1/pull-requests/7")
        site.table["GET /dashboard/pull-requests"] = (200, "<html>")
        assert "right server" in whole(press(port, session, view, "Refresh"))
        site.table["GET /dashboard/pull-requests"] = {"values": []}
        assert "No Open Pull Requests" in whole(press(port, session, port.replies[-1], "Refresh"))
        fails_and_recovers(port, site, "searchMyOpenPullRequests", BITBUCKET, "No Open Pull Requests")


# --- DigitalOcean ---------------------------------------------------------------------------

OCEAN = {"token": "dop_v1_secret_42"}
CONSOLE = "https://cloud.digitalocean.com"


def ocean():
    def paged(key, *pages):
        def answer(query, _):
            page = int(query["page"])
            links = {"pages": {"next": "https://api.digitalocean.com/x"}} if page < len(pages) else {}
            return {key: pages[page - 1], "links": links}
        return answer

    records = [{"id": 1, "type": "A", "name": "@", "data": "192.0.2.1", "ttl": 1800, "priority": None},
               {"id": 2, "type": "MX", "name": "mail", "data": "mx.example.com", "ttl": 60, "priority": 10}]

    def create(_, sent):
        records.append({"id": 3, **sent})
        return 201, {"domain_record": sent}

    app = {"id": "app-1", "spec": {"name": "сайт", "envs": [{"key": "MODE", "value": "hidden-mode-value", "scope": "RUN_TIME"}],
                                   "services": [{"name": "web", "envs": [{"key": "KEY", "value": "EV[1:abc]", "type": "SECRET"}]}]},
           "live_url": "https://site.example", "active_deployment": {"phase": "ACTIVE", "cause": "commit"}, "region": {"label": "Frankfurt"}}
    return Site("api.digitalocean.com/v2", {
        "GET /registry": {"registry": {"name": "образы"}},
        "GET /registry/образы/repositoriesV2": paged("repositories", [{"name": "team/api", "tag_count": 2, "latest_manifest": {"updated_at": "2026-01-02T03:04:05Z"}}]),
        "GET /registry/образы/repositories/team/api/tags": paged("tags", [{"tag": "v1", "manifest_digest": "sha256:aa", "compressed_size_bytes": 2_500_000}]),
        "GET /databases": paged("databases", [{"id": "db-1", "name": "main", "engine": "pg", "version": "16", "status": "online", "region": "fra1",
                                               "connection": {"uri": "postgresql://doadmin:db-pass-1@db.example:25060/x", "host": "db.example", "port": 25060},
                                               "private_connection": {"uri": "postgresql://doadmin:db-pass-1@private.db.example:25060/x"}}]),
        "GET /domains": paged("domains", [{"name": "example.com", "ttl": 1800}], [{"name": "второй.example", "ttl": None}]),
        "GET /domains/example.com/records": lambda *_: {"domain_records": records},
        "POST /domains/example.com/records": create,
        "GET /droplets": paged("droplets", [{"id": 316, "name": "веб-1", "status": "active", "memory": 1024, "vcpus": 1, "disk": 25, "region": {"name": "New York 3", "slug": "nyc3"},
                                             "image": {"distribution": "Ubuntu", "name": "22.04"}, "tags": ["shop"],
                                             "networks": {"v4": [{"ip_address": "10.0.0.2", "type": "private"}, {"ip_address": "192.0.2.7", "type": "public"}]}},
                                            {"id": 317, "name": "old", "status": "off"}]),
        "GET /kubernetes/clusters": paged("kubernetes_clusters", [{"id": "k8s-1", "name": "prod", "version": "1.31", "status": {"state": "running"}, "region": "fra1",
                                                                   "node_pools": [{"name": "pool", "count": 3, "size": "s-2vcpu"}]}]),
        "GET /projects": paged("projects", [{"id": "p-1", "name": "Shop", "description": "Магазин", "environment": "Production", "is_default": True}]),
        "GET /apps": paged("apps", [app]),
        "GET /apps/app-1/deployments": {"deployments": [{"id": "d-1", "cause": "commit abc", "phase": "ACTIVE", "spec": {}}]},
    }, bearer("dop_v1_secret_42"))


def test_ocean_registry(data):
    site = ocean()
    with drive(data, "digitalocean", site, ["dop_v1_secret_42"]) as port:
        needs_setup(port, "search-container-registry", "DigitalOcean token")
        session, view = port.open("search-container-registry", preferences=OCEAN)
        assert "2 tags" in marks(view, "team/api")
        assert opened(port, session, view, "Open in DigitalOcean", "team/api") == f"{CONSOLE}/registry/team%2Fapi"
        view = press(port, session, view, "Show Tags", "team/api")
        assert marks(view, "v1") == ["2.5 MB"], marks(view, "v1")
        assert copied(port, session, view, "Copy Tag", "v1") == "v1"
        assert copied(port, session, view, "Copy Image Address", "v1") == "registry.digitalocean.com/образы/team/api:v1"
        site.table["GET /registry"] = None
        _, view = port.open("search-container-registry", preferences=OCEAN)
        assert "No Container Registry" in whole(view)
        fails_and_recovers(port, site, "search-container-registry", OCEAN, "No Container Registry")


def test_ocean_databases(data):
    site = ocean()
    with drive(data, "digitalocean", site, ["dop_v1_secret_42"]) as port:
        session, view = port.open("search-databases", preferences=OCEAN)
        assert row(view, "main")["subtitle"] == "pg 16" and marks(view, "main") == ["fra1", "Online"]
        detail = press(port, session, view, "Show Details", "main")
        assert labels(detail["root"])["Public Address"] == "postgresql://doadmin:hidden@db.example:25060/x", detail
        assert "db-pass-1" not in json.dumps([view, detail])
        assert copied(port, session, detail, "Copy Private Connection Address").startswith("postgresql://doadmin:db-pass-1@private")


def test_ocean_domains(data):
    site = ocean()
    with drive(data, "digitalocean", site, ["dop_v1_secret_42"]) as port:
        session, view = port.open("search-domains", preferences=OCEAN)
        assert titles(view) == ["example.com", "второй.example"], titles(view)
        view = press(port, session, view, "Show DNS Records", "example.com")
        assert titles(view) == ["example.com", "mail.example.com"] and "Priority 10" in marks(view, "mail.example.com")
        assert copied(port, session, view, "Copy Value", "example.com") == "192.0.2.1"
        form = press(port, session, view, "Create DNS Record", "example.com")
        assert "priority" not in fields(form)
        form = press(port, session, form, "Create DNS Record", name="", data="нет", ttl="1")
        assert "IPv4" in wrong(form, "data") and "error" in fields(form)["ttl"] and not site.writes
        form = switch(port, session, form, "type", "MX")
        assert {"priority", "data", "name", "ttl"} <= set(fields(form)), fields(form)
        site.stuck = 403
        form = press(port, session, form, "Create DNS Record", type="MX", name="new", data="mx.example.com", ttl="600", priority="5")
        assert "Token May Not Write" in toast(form, "failure") and fields(form)["name"]["defaultValue"] == "new"
        site.stuck = None
        view, sent = once(port, site, session, form, "Create DNS Record", type="MX", name="new", data="mx.example.com", ttl="600", priority="5")
        assert sent[3] == {"type": "MX", "name": "new", "data": "mx.example.com.", "ttl": 600, "priority": 5}, sent
        assert "new.example.com" in titles(view)
        assert titles(back(port, session, view)) == ["example.com", "второй.example"]


def test_ocean_droplets(data):
    site = ocean()
    with drive(data, "digitalocean", site, ["dop_v1_secret_42"]) as port:
        session, view = port.open("search-droplets", preferences=OCEAN)
        assert row(view, "веб-1")["subtitle"] == "192.0.2.7" and marks(view, "old") == ["Off"]
        assert opened(port, session, view, "Open in DigitalOcean", "веб-1") == f"{CONSOLE}/droplets/316"
        assert copied(port, session, view, "Copy Public IPv4", "веб-1") == "192.0.2.7"
        assert titles(port.search(session, "SHOP 10.0")) == ["веб-1"]
        info = labels(press(port, session, port.search(session, ""), "Show Details", "веб-1")["root"])
        assert (info["Memory"], info["Image"], info["Private IPv4"]) == ("1 GB", "Ubuntu 22.04", "10.0.0.2"), info
        site.table["GET /droplets"] = {"droplets": None}
        _, view = port.open("search-droplets", preferences=OCEAN)
        assert "No Droplets" in whole(view)
        assert opened(port, _, view, "Create Droplet") == f"{CONSOLE}/droplets/new"


def test_ocean_clusters_projects_apps(data):
    site = ocean()
    with drive(data, "digitalocean", site, ["dop_v1_secret_42"]) as port:
        session, view = port.open("search-kubernetes-clusters", preferences=OCEAN)
        assert copied(port, session, view, "Copy Connect Command", "prod") == "doctl kubernetes cluster kubeconfig save k8s-1"
        assert labels(press(port, session, view, "Show Details", "prod")["root"])["Node Pools"] == "pool (3 × s-2vcpu)"

        session, view = port.open("search-projects", preferences=OCEAN)
        assert marks(view, "Shop") == ["Production", "Default"] and row(view, "Shop")["subtitle"] == "Магазин"
        assert opened(port, session, view, "Open in DigitalOcean", "Shop") == f"{CONSOLE}/projects/p-1/resources"

        session, view = port.open("search-app-platform", preferences=OCEAN)
        assert marks(view, "сайт") == ["Active"] and opened(port, session, view, "Open App", "сайт") == "https://site.example/"
        deployments = press(port, session, view, "Show Deployments", "сайт")
        assert opened(port, session, deployments, "Open in DigitalOcean", "commit abc") == f"{CONSOLE}/apps/app-1/deployments/d-1"
        view = back(port, session, deployments)
        variables = press(port, session, view, "Show Environment Variables", "сайт")
        assert "hidden-mode-value" not in json.dumps(variables) and marks(variables, "KEY") == ["Encrypted"]
        assert "Copy Value" not in offered(variables, "KEY")
        assert copied(port, session, variables, "Copy Value", "MODE") == "hidden-mode-value"


# --- E2B ------------------------------------------------------------------------------------

E2B = {"apiKey": "e2b_secret_99"}


def e2b(lines, sandbox=None):
    def allowed(key, headers, _):
        if key.startswith("api.e2b.app"):
            return headers.get("x-api-key") == "e2b_secret_99"
        return "x-api-key" not in headers and headers.get("x-access-token") == "envd-secret-5"

    return Site("", {
        "POST api.e2b.app/sandboxes": lambda *_: (201, sandbox or {"sandboxID": "ibx1", "envdAccessToken": "envd-secret-5"}),
        "POST 49999-ibx1.e2b.app/execute": lambda *_: (200, "\n".join(map(json.dumps, lines))),
        "DELETE api.e2b.app/sandboxes/ibx1": nothing,
    }, allowed)


def test_e2b_run(data):
    site = e2b([{"type": "stdout", "text": "привет\n"}, {"type": "result", "text": "4", "png": "iVBO"}])
    with drive(data, "e2b", site, ["e2b_secret_99", "envd-secret-5"]) as port:
        port.open("run-code", arguments={"code": "2+2"}, error="E2B API key")
        port.open("run-code", preferences=E2B, arguments={"code": " "}, error="Enter the Python code")
        assert not site.writes
        _, reply = port.open("run-code", preferences=E2B, arguments={"code": "print('привет'); 2+2"})
        assert reply["mode"] == "no-view" and "Copied: привет 4" in json.dumps(reply, ensure_ascii=False), reply
        assert "Pictures" in json.dumps(reply)
        assert called(port, "host.clipboard.write")[-1]["text"] == "привет\n4"
        assert [w[:2] for w in site.writes] == [("POST", "api.e2b.app/sandboxes"), ("POST", "49999-ibx1.e2b.app/execute"), ("DELETE", "api.e2b.app/sandboxes/ibx1")]
        assert site.writes[0][3]["templateID"] == "code-interpreter-v1" and site.writes[1][3] == {"code": "print('привет'); 2+2"}


def test_e2b_failures(data):
    site = e2b([{"type": "stdout", "text": "first"}, {"type": "error", "name": "ZeroDivisionError", "value": "division by zero"}])
    with drive(data, "e2b", site, ["e2b_secret_99", "envd-secret-5"]) as port:
        port.open("run-code", preferences=E2B, arguments={"code": "1/0"}, error="ZeroDivisionError: division by zero")
        assert site.writes[-1][0] == "DELETE" and called(port, "host.clipboard.write")[-1]["text"] == "first"
        site.down = 503
        port.open("run-code", preferences=E2B, arguments={"code": "1"}, error="503")
        assert len(site.writes) == 4, "A sandbox is asked for once"
        site.down, execute = None, site.table.pop("POST 49999-ibx1.e2b.app/execute")
        port.open("run-code", preferences=E2B, arguments={"code": "1"}, error="The code did not run")
        assert site.writes[-1][0] == "DELETE", "The sandbox goes in every case"
        site.table["POST 49999-ibx1.e2b.app/execute"] = execute
        site.table["DELETE api.e2b.app/sandboxes/ibx1"] = (500, "")
        port.open("run-code", preferences=E2B, arguments={"code": "1"}, error="ends by itself")
        # An address that leads elsewhere is not used.
        site.table["POST api.e2b.app/sandboxes"] = (201, {"sandboxID": "x", "domain": "evil.example/path"})
        port.open("run-code", preferences=E2B, arguments={"code": "1"}, error="no usable address")
        assert not any("evil" in w[1] for w in site.writes)


# --- GitHub Codespaces ----------------------------------------------------------------------

GITHUB = {"personalAccessToken": "ghp_secret_1"}
TRAY = {"host.tray.set": {"ok": True}, "host.tray.remove": True, "host.background.release": True,
        "host.background.retain": lambda params: {"retained": True, "key": params["key"]}}


def github():
    def space(name, title, state, used, **extra):
        return {"name": name, "display_name": title, "state": state, "web_url": f"https://{name}.github.dev", "last_used_at": used,
                "repository": {"full_name": "acme/shop", "owner": {"login": "acme"}}, "machine": {"name": "basic", "display_name": "2 cores", "cpus": 2},
                "git_status": {"ref": "main", "ahead": 1, "has_uncommitted_changes": True}, **extra}

    spaces = [space("old-1", "Старый", "Shutdown", "2026-01-01T00:00:00Z", repository={"full_name": "acme/blog", "owner": {"login": "acme"}}),
              space("fuzzy-2", "Fuzzy", "Available", "2026-02-01T00:00:00Z"),
              space("busy-3", "Busy", "ShuttingDown", "2025-02-01T00:00:00Z", pending_operation=True)]

    def change(name, **values):
        def apply(_, sent):
            next(s for s in spaces if s["name"] == name).update(values or sent)
            return {}
        return apply

    def delete(*_):
        spaces[:] = [s for s in spaces if s["name"] != "old-1"]
        return 202, {}

    return Site("api.github.com", {
        "GET /user/codespaces": lambda *_: {"codespaces": spaces},
        "GET /user/codespaces/fuzzy-2/machines": {"machines": [{"name": "basic", "display_name": "2 cores"}, {"name": "large", "display_name": "8 cores"}]},
        "POST /user/codespaces/fuzzy-2/stop": change("fuzzy-2", state="Shutdown"),
        "PATCH /user/codespaces/fuzzy-2": change("fuzzy-2"),
        "DELETE /user/codespaces/old-1": delete,
    }, bearer("ghp_secret_1"))


def test_codespaces_list(data):
    site = github()
    with drive(data, "github-codespaces", site, ["ghp_secret_1"], effects=TRAY) as port:
        needs_setup(port, "open-codespace", "GitHub token")
        session, view = port.open("open-codespace", preferences=GITHUB)
        assert titles(view) == ["Fuzzy", "Старый", "Busy"], titles(view)
        assert marks(view, "Fuzzy") == ["1 ahead", "Uncommitted changes", "2 cores", "Active"] and "Changing" in marks(view, "Busy")
        assert "Delete Codespace" not in offered(view, "Busy")
        assert opened(port, session, view, "Open in Visual Studio Code", "Fuzzy") == "vscode://github.codespaces/connect?name=fuzzy-2&windowId=_blank"
        assert opened(port, session, view, "Open in Browser", "Fuzzy") == "https://fuzzy-2.github.dev/"
        assert copied(port, session, view, "Copy SSH Command", "Fuzzy") == "gh codespace ssh -c fuzzy-2"
        grouped = choose(port, session, port.replies[-1], "By Repository")
        assert sections(grouped) == ["acme/blog", "acme/shop"], sections(grouped)
        view = choose(port, session, grouped, "Last Used")

        _, sent = guarded(port, site, session, view, "Delete Codespace", "Старый", named=["Старый", "not committed"])
        assert sent[:2] == ("DELETE", "/user/codespaces/old-1")
        form = press(port, session, port.search(session, "fuzzy"), "Rename Codespace", "Fuzzy")
        form = press(port, session, form, "Rename Codespace", name="ы" * 49)
        assert "48" in wrong(form, "name")
        view, sent = once(port, site, session, form, "Rename Codespace", name="Новый 😀")
        assert sent[3] == {"display_name": "Новый 😀"} and titles(view) == ["Новый 😀"], titles(view)
        view = port.search(session, "")
        machines = press(port, session, view, "Change Machine", "Новый 😀")
        assert marks(machines, "2 cores") == ["Current"] and "Use This Machine" not in offered(machines, "2 cores")
        view, sent = guarded(port, site, session, machines, "Use This Machine", "8 cores", named=["Новый 😀", "8 cores", "costs more"])
        assert sent[3] == {"machine": "large"}
        view, sent = guarded(port, site, session, view, "Stop Codespace", "Новый 😀", named=["Новый 😀"])
        assert "Stop Codespace" not in offered(view, "Новый 😀")
        fails_and_recovers(port, site, "open-codespace", GITHUB, "Новый 😀")


def test_codespaces_editor_preference(data):
    site = github()
    with drive(data, "github-codespaces", site, ["ghp_secret_1"], effects=TRAY) as port:
        for editor, first in [("ssh", "Copy SSH Command"), ("web", "Open in Browser"), ("vscode", "Open in Visual Studio Code Insiders")]:
            session, view = port.open("open-codespace", preferences={**GITHUB, "preferredEditor": editor, "useInsiders": True})
            assert offered(view, "Fuzzy")[0] == first, offered(view, "Fuzzy")
        assert opened(port, session, view, "Open in Visual Studio Code Insiders", "Fuzzy").startswith("vscode-insiders://")


def menu(port):
    entries, ids = called(port, "host.tray.set")[-1]["items"], set()
    for entry in entries:
        assert entry["title"] and entry["id"].isascii() and entry["id"] not in ids, entry
        assert entry.get("kind") in (None, "section", "separator"), entry
        ids.add(entry["id"])
    assert len(ids) <= 128
    return entries


def click(port, title):
    key = next(e["id"] for e in menu(port) if e["title"].startswith(title))
    port.request("background.event", resourceId="active-codespaces", actionId=key)
    return key


def test_codespaces_menu(data):
    site = github()
    with drive(data, "github-codespaces", site, ["ghp_secret_1"], saved=True, effects=TRAY) as port:
        port.open("active-codespaces", preferences={}, error="GitHub token")
        assert not called(port, "host.tray.set")
        _, reply = port.open("active-codespaces", preferences=GITHUB)
        assert reply["mode"] == "no-view" and "Codespaces is now" in json.dumps(reply), reply
        assert called(port, "host.tray.set")[-1]["title"] == "1 active"
        assert called(port, "host.background.retain")[-1]["durable"] is True
        shown = [e["title"] for e in menu(port)]
        assert "Fuzzy • acme/shop" in shown and "Старый • acme/blog" in shown and not any("Busy" in t for t in shown), shown
        assert next(e for e in menu(port) if e["title"] == "All Codespaces")["commandName"] == "open-codespace"
        click(port, "Fuzzy")
        assert called(port, "host.shell.open")[-1]["target"].startswith("vscode://github.codespaces/connect?name=fuzzy-2")
        site.down = 503
        old = click(port, "Refresh Now")
        assert "503" in called(port, "host.tray.set")[-1]["tooltip"]
        port.request("background.event", resourceId="active-codespaces", actionId=old, error="no longer available")
        site.down = None
        site.table["GET /user/codespaces"] = {"codespaces": []}
        click(port, "Refresh Now")
        assert "No active codespaces" in [e["title"] for e in menu(port)] and called(port, "host.tray.set")[-1]["title"] == ""
        click(port, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        click(port, "Remove This Item")
        assert called(port, "host.background.release") and called(port, "host.tray.remove")
        port.request("background.activate", key="other", error="Unknown background key")


# --- Heroku ---------------------------------------------------------------------------------

HEROKU = {"apiKey": "heroku-secret-3"}


def heroku():
    values = {"LOG_LEVEL": "old-config-value", "DATABASE_URL": "postgres://u:db-config-pw@h/x"}
    builds = [{"id": "b-1", "status": "succeeded", "created_at": "2026-01-05T10:00:00Z", "user": {"email": "ann@example.com"},
               "source_blob": {"version": "abcdef1234567890"}, "output_stream_url": "https://logs.example/build"},
              {"id": "b-2", "status": "pending", "created_at": "2026-03-05T10:00:00Z", "user": {"email": "bob@example.com"},
               "output_stream_url": "https://logs.example/build"}]
    log = ["line 1", "строка 2 ``` end"]

    def apps(_, __):
        if not apps.asked:
            apps.asked = True
            return 206, [{"id": "a-1", "name": "shop", "web_url": "https://shop.example/", "region": {"name": "eu"}, "updated_at": "2026-01-01T00:00:00Z"}], {"Next-Range": "id ]a-1.."}
        return 206, [{"id": "a-2", "name": "blog", "maintenance": True, "updated_at": "2026-02-01T00:00:00Z", "team": {"name": "Команда"}}]
    apps.asked = False

    def change(_, sent):
        for key, value in sent.items():
            values.pop(key, None) if value is None else values.update({key: value})
        return values

    def allowed(key, headers, _):
        if key.startswith("logs.example"):
            return "authorization" not in headers
        return headers.get("authorization") == "Bearer heroku-secret-3" and "version=3" in headers.get("accept", "")

    site = Site("api.heroku.com", {
        "GET /apps": apps,
        "GET /apps/a-1/builds": lambda *_: builds,
        "GET /apps/a-1/builds/b-1": lambda *_: builds[0],
        "GET /apps/a-1/builds/b-2": lambda *_: builds[1],
        "GET logs.example/build": (200, "-----> Building\nDone"),
        "GET logs.example/app": lambda *_: (200, "\n".join(log)),
        "POST /apps/a-1/log-sessions": lambda *_: (201, {"logplex_url": "https://logs.example/app"}),
        "GET /apps/a-1/config-vars": lambda *_: values,
        "PATCH /apps/a-1/config-vars": change,
        "GET /apps/a-2/builds": [],
        "GET /apps/a-2/config-vars": {},
    }, allowed, reads=lambda key: key.endswith("/log-sessions"))
    site.apps, site.log, site.builds, site.values = apps, log, builds, values
    return site


def test_heroku_apps_and_builds(data):
    site = heroku()
    with drive(data, "heroku", site, ["heroku-secret-3"]) as port:
        needs_setup(port, "apps", "Heroku API key")
        session, view = port.open("apps", preferences=HEROKU)
        assert titles(view) == ["blog", "shop"] and "Maintenance" in marks(view, "blog"), view
        assert opened(port, session, view, "Open Dashboard", "shop") == "https://dashboard.heroku.com/apps/shop"
        assert opened(port, session, view, "Open App", "shop") == "https://shop.example/"
        assert port.refresh(session)["mode"] == "unchanged"
        assert "never built" in whole(press(port, session, view, "Show Builds", "blog"))

        session, view = port.open("apps", preferences=HEROKU)
        site.apps.asked = False
        view = press(port, session, press(port, session, view, "Refresh"), "Show Builds", "shop")
        assert titles(view) == ["bob@example.com", "ann@example.com"] and len(sections(view)) == 2, view
        assert row(view, "ann@example.com")["subtitle"] == "abcdef123456"
        log = press(port, session, view, "Show Build Log", "ann@example.com")
        assert "-----> Building\nDone" in props(log)["markdown"] and labels(log["root"])["Status"] == "Succeeded" and not log.get("refreshMs")
        view = back(port, session, log)
        log = press(port, session, view, "Show Build Log", "bob@example.com")
        assert "still running" in whole(log) and log["refreshMs"] == 10_000
        assert port.refresh(session)["mode"] == "unchanged"
        site.builds[1]["status"] = "failed"
        log = port.refresh(session)
        assert "Building" in whole(log) and not log["refreshMs"] and port.refresh(session)["mode"] == "unchanged"
        site.apps.asked = False
        fails_and_recovers(port, site, "apps", HEROKU, "blog")


def test_heroku_logs(data):
    site = heroku()
    with drive(data, "heroku", site, ["heroku-secret-3"]) as port:
        session, view = port.open("apps", preferences=HEROKU)
        view = press(port, session, view, "Show Logs", "shop")
        assert props(view)["markdown"] == "````\nline 1\nстрока 2 ``` end\n````" and view["refreshMs"] == 10_000, view
        assert port.refresh(session)["mode"] == "unchanged"
        site.log.append("line 3")
        view = port.refresh(session)
        assert "line 3" in whole(view) and copied(port, session, view, "Copy Log").endswith("line 3")
        site.down = 503
        assert port.refresh(session)["mode"] == "unchanged", "A failed refresh leaves the log alone"
        site.down = None
        site.log.clear()
        assert "written nothing" in whole(press(port, session, view, "Refresh"))


def test_heroku_config(data):
    site = heroku()
    with drive(data, "heroku", site, ["heroku-secret-3"]) as port:
        session, view = port.open("apps", preferences=HEROKU)
        view = press(port, session, view, "Show Config Vars", "shop")
        assert titles(view) == ["DATABASE_URL", "LOG_LEVEL"] and "db-config-pw" not in json.dumps(view)
        assert copied(port, session, view, "Copy as NAME=value", "LOG_LEVEL") == "LOG_LEVEL=old-config-value"
        form = press(port, session, view, "Change Value", "LOG_LEVEL")
        view, sent = guarded(port, site, session, form, "Save", named=["LOG_LEVEL", "shop", "restarts"], secretValue="new-config-value")
        assert sent[3] == {"LOG_LEVEL": "new-config-value"} and "new-config-value" not in json.dumps(view)
        assert copied(port, session, view, "Copy Value", "LOG_LEVEL") == "new-config-value"
        form = press(port, session, view, "New Config Var", "LOG_LEVEL")
        form = press(port, session, form, "Save", key="A B", secretValue="x")
        assert "without spaces" in wrong(form, "key")
        count = len(site.writes)
        form = press(port, session, form, "Save", key="LOG_LEVEL", secretValue="typed-config-value")
        assert "already" in wrong(form, "key") and len(site.writes) == count and "typed-config-value" not in json.dumps(form)
        view, sent = once(port, site, session, form, "Save", key="НОВЫЙ", secretValue=" a=b ")
        assert sent[3] == {"НОВЫЙ": " a=b "} and "НОВЫЙ" in titles(view)
        view, sent = guarded(port, site, session, view, "Delete Config Var", "НОВЫЙ", named=["НОВЫЙ", "shop"])
        assert sent[3] == {"НОВЫЙ": None} and "НОВЫЙ" not in titles(view)


# --- Hugging Face ---------------------------------------------------------------------------

def hugging():
    def search(query, _):
        assert query["limit"] == "7", query
        if "ничего" in query["search"]:
            return []
        return [{"id": "meta/Llama-3", "pipeline_tag": "text-generation", "downloads": 1234567, "likes": 999, "tags": ["pytorch"], "lastModified": "2026-01-01T00:00:00Z"},
                {"id": "gpt2", "downloads": 5, "likes": 0}, {"id": "../../evil"}]

    return Site("huggingface.co", {
        "GET /api/models": search,
        "GET /api/datasets": lambda *_: [{"id": "squad", "likes": 1}],
        "GET /meta/Llama-3/raw/main/README.md": (200, "---\nlicense: x\n---\n# Лама\ntext"),
        "GET /datasets/squad/raw/main/README.md": (403, "gated"),
    }, lambda *_: True)


def test_hugging_models(data):
    site, few = hugging(), {"modelsResultsCount": "7", "historyCount": "3"}
    with drive(data, "hugging-face", site, []) as port:
        session, view = port.open("searchModels", preferences=few)
        assert "Search Models" in whole(view) and not site.asked
        view = port.search(session, "Llama 😀")
        assert titles(view) == ['Search for "Llama 😀" at huggingface.co', "meta/Llama-3", "gpt2"], titles(view)
        assert site.asked[-1][1]["search"] == "Llama 😀"
        assert marks(view, "meta/Llama-3")[:2] == ["999 likes", "1.2M downloads"] and row(view, "meta/Llama-3")["subtitle"] == "Text generation"
        assert opened(port, session, view, "Open Search at Hugging Face").startswith("https://huggingface.co/models?sort=trending&search=Llama%20")
        assert opened(port, session, view, "Open Files", "meta/Llama-3") == "https://huggingface.co/meta/Llama-3/tree/main"
        readme = press(port, session, view, "View Readme", "meta/Llama-3")
        assert props(readme)["markdown"] == "# Лама\ntext", readme
        view = back(port, session, readme)
        assert "There is no readme" in whole(press(port, session, view, "View Readme", "gpt2"))
        view = back(port, session, port.replies[-1])
        view = press(port, session, view, "Add to Favorites", "gpt2")
        assert marks(view, "gpt2")[0] == "★"
        favorites = press(port, session, view, "Show Favorites", "gpt2")
        assert titles(favorites) == ["gpt2"]
        port.say["response"] = 0
        assert press(port, session, favorites, "Remove All Favorites")["mode"] == "unchanged"
        port.say["response"] = 1
        assert "No Favorites" in whole(press(port, session, favorites, "Remove All Favorites"))
        port.dispose(session)

        # The history survives, newest first, without what was typed on the way.
        session, view = port.open("searchModels", preferences=few)
        assert titles(view) == ["meta/Llama-3", "Llama 😀"], titles(view)
        for typed in ["ber", "bert", "ничего"]:
            view = port.search(session, typed)
        assert "found nothing" in whole(view)
        view = port.search(session, "")
        assert titles(view) == ["ничего", "bert", "meta/Llama-3"], titles(view)
        assert titles(press(port, session, view, "Remove from History", "ничего")) == ["bert", "meta/Llama-3"]
        view = press(port, session, port.replies[-1], "Search Again", "bert")
        assert props(view)["searchText"] == "bert" and "gpt2" in titles(view)
        view = press(port, session, port.search(session, ""), "Clear History", "bert")
        assert "Search Models" in whole(view)


def test_hugging_datasets_fail_and_recover(data):
    site = hugging()
    with drive(data, "hugging-face", site, []) as port:
        session, _ = port.open("searchDatasets", preferences={"showLinkToSearchResultsInListView": False, "modelsResultsCount": "abc"})
        site.down = 503
        view = port.search(session, "squad")
        assert "503" in whole(view) and len(site.asked) == 3
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["squad"] and site.asked[-1][1]["limit"] == "30"
        assert opened(port, session, view, "Open Page", "squad") == "https://huggingface.co/datasets/squad"
        readme = press(port, session, view, "View Readme", "squad")
        assert "signed in" in whole(readme)
        back(port, session, readme)
        site.table["GET /api/datasets"] = (200, "not json")
        view = port.search(session, "x")
        assert "Something Went Wrong" in whole(view), view


# --- Nextcloud ------------------------------------------------------------------------------

CLOUD = {"hostname": "cloud.example/nc", "username": "анна", "password": "app-pass-55", "scope": "/Docs & more/"}
CLOUD_PAIR = base64.b64encode("анна:app-pass-55".encode()).decode()
CLOUD_SECRETS = ["app-pass-55", CLOUD_PAIR]
CLOUD_WEB = "https://cloud.example/nc/index.php/apps"


def dav(*entries):
    responses = "".join(
        f"<d:response><d:href>/nc/remote.php/dav/files/%D0%B0%D0%BD%D0%BD%D0%B0/{path}</d:href><d:propstat><d:prop><oc:fileid>{n}</oc:fileid>"
        f"<d:getcontenttype>{kind}</d:getcontenttype><oc:size>{size}</oc:size></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
        for path, n, kind, size in entries)
    return 207, f'<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">{responses}</d:multistatus>'


def cloud():
    def activity(query, _):
        entry = {"activity_id": 5, "subject": "Вы создали a.txt", "type": "file_created", "link": "https://cloud.example/nc/f/7", "datetime": "2026-01-02T03:04:05+00:00", "object_name": "/a.txt"}
        assert query["format"] == "json", query
        if query.get("since") == "5":
            return 304, ""
        # The next address names another host; only its query counts.
        return 200, {"ocs": {"meta": {"status": "ok"}, "data": [entry]}}, {"Link": '<https://evil.example/x?since=5&limit=200&format=json>; rel="next"'}

    return Site("cloud.example/nc", {
        "SEARCH /remote.php/dav/": dav(("Docs/%D0%BE%D1%82%D1%87%D1%91%D1%82%201.pdf", 7, "application/pdf", 2_500_000), ("Docs", 8, "", 0)),
        "REPORT /remote.php/dav/files/анна": dav(("a.txt", 9, "text/plain", 12)),
        "GET /ocs/v2.php/apps/activity/api/v2/activity": activity,
        "GET /index.php/apps/deck/api/v1.1/boards": [{"id": 1, "title": "Работа", "deletedAt": 0, "owner": {"displayname": "Анна"}}, {"id": 2, "title": "Gone", "deletedAt": 5}],
        "GET /index.php/apps/deck/api/v1.1/boards/1/stacks": [
            {"title": "To Do", "cards": [{"id": 11, "title": "Late card", "description": "do\nit", "duedate": "2025-01-01T00:00:00+00:00", "overdue": 3, "labels": [{"title": "urgent"}]}]},
            {"title": "Empty"}],
        "GET /index.php/apps/notes/api/v1/notes": lambda query, _: [{"id": 21, "title": "Список", "category": "Дом", "favorite": True, "modified": 1767225600}] if query == {"exclude": "content"} else None,
        "GET /index.php/apps/notes/api/v1/notes/21": {"id": 21, "content": "# Купить\n- хлеб"},
    }, lambda _, headers, __: headers.get("authorization") == f"Basic {CLOUD_PAIR}" and headers.get("ocs-apirequest") == "true")


def test_nextcloud_search(data):
    site = cloud()
    with drive(data, "nextcloud", site, CLOUD_SECRETS) as port:
        needs_setup(port, "search", "Nextcloud address")
        needs_setup(port, "search", "app password", {**CLOUD, "password": ""})
        session, view = port.open("search", preferences=CLOUD)
        assert "Search Your Files" in whole(view) and not site.asked
        view = port.search(session, "100% <отчёт>")
        assert titles(view) == ["отчёт 1.pdf", "Docs"] and marks(view, "отчёт 1.pdf") == ["2.5 MB"], view
        sent = site.asked[-1][2]
        assert "<d:href>/files/анна/Docs &amp; more</d:href>" in sent and "%100\\% &lt;отчёт&gt;%" in sent, sent
        assert opened(port, session, view, "Open in Browser", "отчёт 1.pdf") == f"{CLOUD_WEB}/files/files/7?dir=%2FDocs&editing=false&openfile=true"
        assert opened(port, session, view, "Open in Browser", "Docs") == f"{CLOUD_WEB}/files/?dir=%2FDocs&view=files"
        site.table["SEARCH /remote.php/dav/"] = (400, '<d:error xmlns:d="DAV:" xmlns:s="http://sabredav.org/ns"><s:message>no such folder</s:message></d:error>')
        assert "no such folder" in whole(port.search(session, "x"))
        site.table["SEARCH /remote.php/dav/"] = (200, "<html></html>")
        assert "look like a Nextcloud" in whole(port.search(session, "y"))
        site.table["SEARCH /remote.php/dav/"] = dav()
        assert "No Matches" in whole(port.search(session, "z"))
        port.dispose(session)
        session, _ = port.open("search", preferences={**CLOUD, "files_owner": "боб", "scope": ""})
        port.search(session, "q")
        assert "<d:href>/files/боб/</d:href>" in site.asked[-1][2]


def test_nextcloud_favorites_and_activity(data):
    site = cloud()
    with drive(data, "nextcloud", site, CLOUD_SECRETS) as port:
        session, view = port.open("favorites", preferences=CLOUD)
        assert titles(view) == ["a.txt"] and "oc:favorite" in site.asked[-1][2]
        assert copied(port, session, view, "Copy Path", "a.txt") == "/a.txt"
        fails_and_recovers(port, site, "favorites", CLOUD, "a.txt")

        session, view = port.open("activity", preferences=CLOUD)
        assert titles(view) == ["Вы создали a.txt"] and props(view)["pagination"]["hasMore"]
        assert opened(port, session, view, "Open in Browser", "Вы создали a.txt") == "https://cloud.example/nc/f/7"
        view = more(port, session)
        assert len(titles(view)) == 1 and not props(view)["pagination"]["hasMore"]
        assert site.asked[-1][1]["since"] == "5"
        site.table["GET /ocs/v2.php/apps/activity/api/v2/activity"] = (304, "")
        assert "No Activity" in whole(press(port, session, view, "Refresh"))


def test_nextcloud_deck_and_notes(data):
    site = cloud()
    with drive(data, "nextcloud", site, CLOUD_SECRETS) as port:
        session, view = port.open("deck", preferences=CLOUD)
        assert titles(view) == ["Работа"]
        assert opened(port, session, view, "Open in Browser", "Работа") == f"{CLOUD_WEB}/deck/#/board/1"
        view = press(port, session, view, "Show Tasks", "Работа")
        assert sections(view) == ["To Do"] and marks(view, "Late card")[0] == "urgent" and row(view, "Late card")["subtitle"] == "do it"
        assert opened(port, session, view, "Open in Browser", "Late card") == f"{CLOUD_WEB}/deck/#/board/1/card/11"

        session, view = port.open("notes", preferences=CLOUD)
        assert row(view, "Список")["subtitle"] == "Дом" and "Favorite" in marks(view, "Список")
        note = press(port, session, view, "Show Note", "Список")
        assert props(note)["markdown"] == "# Купить\n- хлеб"
        assert opened(port, session, note, "Open in Browser") == f"{CLOUD_WEB}/notes/note/21"
        # Without the app the address does not exist.
        site.table["GET /index.php/apps/notes/api/v1/notes"] = (404, "<html>")
        assert "Not Found" in whole(port.open("notes", preferences=CLOUD)[1])


# --- NextDNS --------------------------------------------------------------------------------

DNS = {"nextdns_api_key": "dns-secret-8", "nextdns_profile_id": "abc123"}


def nextdns():
    lists = {"allowlist": [{"id": "good.example", "active": True}], "denylist": []}

    def of(name):
        def add(_, sent):
            lists[name].insert(0, sent)
            return nothing()
        return {f"GET /{name}": lambda *_: lists[name], f"POST /{name}": add}

    def toggle(_, sent):
        lists["allowlist"][-1].update(sent)
        return nothing()

    def delete(*_):
        lists["allowlist"].pop()
        return nothing()

    def logs(query, _):
        entry = {"domain": "a.b.tracker.example", "status": "blocked", "device": {"name": "Телефон"}, "timestamp": "2026-01-01T00:00:00Z"}
        if "cursor" in query:
            assert query["cursor"] == "next one", query
            return 200, {"data": [{"domain": "second.example"}], "meta": {"pagination": {"cursor": None}}}
        return 200, {"data": [entry], "meta": {"pagination": {"cursor": "next one"}}}

    key = "good.example".encode().hex()
    site = Site("api.nextdns.io/profiles/abc123", {
        "GET ": {"name": "Дом"}, **of("allowlist"), **of("denylist"),
        f"PATCH /allowlist/hex:{key}": toggle, f"DELETE /allowlist/hex:{key}": delete,
        "GET /logs": logs,
        "GET test.nextdns.io/": (200, {"status": "ok", "protocol": "DOH", "deviceName": "Ноутбук"}),
    }, lambda key, headers, _: key.startswith("test.") or headers.get("x-api-key") == "dns-secret-8", wrap=lambda data: {"data": data})
    site.lists = lists
    return site


def test_nextdns_lists(data):
    site = nextdns()
    with drive(data, "nextdns", site, ["dns-secret-8"]) as port:
        needs_setup(port, "allowlist", "NextDNS API key")
        needs_setup(port, "allowlist", "profile ID", {**DNS, "nextdns_profile_id": ""})
        session, view = port.open("allowlist", preferences=DNS)
        assert view["title"] == "Allowlist of Дом" and marks(view, "*.good.example") == ["Active"], view
        view, sent = once(port, site, session, view, "Deactivate Domain", "*.good.example")
        assert sent[3] == {"active": False} and marks(view, "*.good.example") == ["Inactive"]
        form = press(port, session, view, "Add Domain", "*.good.example")
        form = press(port, session, form, "Add Domain", domain="not a domain")
        assert "such as" in wrong(form, "domain")
        form = press(port, session, form, "Add Domain", domain="Good.example.")
        assert "already" in wrong(form, "domain")
        view, sent = once(port, site, session, form, "Add Domain", domain="пример.рф")
        assert sent[3] == {"id": "xn--e1afmkfd.xn--p1ai", "active": True} and len(titles(view)) == 2
        view, sent = guarded(port, site, session, view, "Delete Domain", "*.good.example", named=["good.example", "allowlist"])
        assert sent[0] == "DELETE" and titles(view) == ["*.xn--e1afmkfd.xn--p1ai"]
        # A refusal may come with a status that says all is well.
        site.table["POST /allowlist"] = (200, {"errors": [{"code": "duplicate"}]})
        form = press(port, session, view, "Add Domain")
        assert "already on the list" in toast(press(port, session, form, "Add Domain", domain="x.example"), "failure")
        fails_and_recovers(port, site, "allowlist", DNS, "xn--e1afmkfd")

        session, view = port.open("denylist", preferences=DNS)
        assert "The denylist is empty" in whole(view)
        _, sent = once(port, site, session, press(port, session, view, "Add Domain"), "Add Domain", domain="bad.example")
        assert sent[1] == "/denylist"


def test_nextdns_logs(data):
    site = nextdns()
    with drive(data, "nextdns", site, ["dns-secret-8"]) as port:
        session, view = port.open("logs", preferences=DNS)
        name = "a.b.tracker.example"
        assert marks(view, name)[:2] == ["Blocked", "Телефон"] and "Deny *.tracker.example" in offered(view, name)
        assert "Allow *.example" not in offered(view, name)
        _, sent = once(port, site, session, view, "Allow *.tracker.example", name)
        assert sent[1] == "/allowlist" and sent[3]["id"] == "tracker.example"
        view = more(port, session)
        assert titles(view) == [name, "second.example"] and not props(view)["pagination"]["hasMore"]
        assert titles(port.search(session, "ТЕЛЕФОН")) == [name]
        _, view = port.open("logs", preferences={**DNS, "hideDeviceNames": True})
        assert "Телефон" not in whole(view)
        site.table["GET /logs"] = (200, {"errors": [{"code": "notFound"}]})
        _, view = port.open("logs", preferences=DNS)
        assert "no profile with this ID" in whole(view)


def test_nextdns_status(data):
    site = nextdns()
    with drive(data, "nextdns", site, ["dns-secret-8"]) as port:
        _, reply = port.open("status", preferences=DNS)
        assert "Ноутбук is using NextDNS over DOH" in json.dumps(reply, ensure_ascii=False), reply
        site.table["GET test.nextdns.io/"] = (200, {"status": "unconfigured"})
        assert "not using NextDNS" in json.dumps(port.open("status", preferences=DNS)[1])
        site.down = 503
        port.open("status", preferences=DNS, error="503")


# --- Porkbun --------------------------------------------------------------------------------

PORK = {"api_key": "pk1_secret_1", "secret_api_key": "sk1_secret_2"}
PORK_SECRETS = list(PORK.values())
PORK_WRITES = ("/dns/create", "/dns/edit", "/dns/delete", "/domain/updateNs", "/domain/addUrlForward", "/domain/deleteUrlForward")


def porkbun():
    records = [{"id": "101", "name": "www.shop.example", "type": "A", "content": "192.0.2.1", "ttl": "600", "prio": None, "notes": "веб"},
               {"id": "102", "name": "shop.example", "type": "MX", "content": "mx.shop.example", "ttl": "600", "prio": "10"}]
    forwards = [{"id": "7", "subdomain": "", "location": "https://target.example", "type": "temporary", "includePath": "no", "wildcard": "yes"}]
    servers = ["ns1.example.net", "ns2.example.net"]

    def drop(rows, key):
        def apply(*_):
            rows[:] = [r for r in rows if r["id"] != key]
            return {}
        return apply

    def domains(_, sent):
        assert sent["start"] == "0", sent
        return {"domains": [{"domain": "shop.example", "status": "ACTIVE", "tld": "example", "autoRenew": "1", "whoisPrivacy": 0, "labels": [{"title": "Магазин"}]},
                            {"domain": "old.test", "status": None, "tld": "test"}]}

    def rename(_, sent):
        servers[:] = sent["ns"]
        return {}

    def allowed(key, _, sent):
        return key == "/pricing/get" or (sent["apikey"], sent["secretapikey"]) == ("pk1_secret_1", "sk1_secret_2")

    site = Site("api.porkbun.com/api/json/v3", {
        "GET /pricing/get": {"pricing": {"com": {"registration": "11.08", "renewal": "1,011.08", "transfer": "11.08", "coupons": []},
                                         "dev": {"registration": "9.99", "renewal": "12", "transfer": "12", "coupons": {"registration": {"code": "DEV_OFF", "max_per_user": 1, "first_year_only": "yes", "type": "amount", "amount": 2}}}}},
        "POST /ping": {"yourIp": "2001:db8::7"},
        "POST api-ipv4.porkbun.com/api/json/v3/ping": {"yourIp": "192.0.2.77"},
        "POST /account/balance": {"display": "$12.34"},
        "POST /domain/listAll": domains,
        "POST /dns/retrieve/shop.example": lambda *_: {"cloudflare": "enabled", "records": records},
        "POST /dns/retrieve/shop.example/101": lambda *_: {"records": records[:1]},
        "POST /dns/retrieveByNameType/shop.example/A/www": lambda *_: {"records": records[:1]},
        "POST /dns/create/shop.example": {"id": 103},
        "POST /dns/edit/shop.example/101": {}, "POST /dns/editByNameType/shop.example/TXT/www": {},
        "POST /dns/delete/shop.example/101": drop(records, "101"), "POST /dns/delete/shop.example/102": drop(records, "102"),
        "POST /dns/deleteByNameType/shop.example/A": {},
        "POST /ssl/retrieve/shop.example": {"certificatechain": "-----BEGIN CERTIFICATE-----\nchain", "privatekey": "private-key-text", "publickey": "public-key-text"},
        "POST /domain/getNs/shop.example": lambda *_: {"ns": servers},
        "POST /domain/updateNs/shop.example": rename,
        "POST /domain/getUrlForwarding/shop.example": lambda *_: {"forwards": forwards},
        "POST /domain/addUrlForward/shop.example": {},
        "POST /domain/deleteUrlForward/shop.example/7": drop(forwards, "7"),
    }, allowed, wrap=lambda data: {"status": "SUCCESS", **data}, reads=lambda key: not key.startswith(PORK_WRITES))
    site.records, site.servers = records, servers
    return site


def said(sent):
    """What was sent, without the keys."""
    return {k: v for k, v in sent[3].items() if k not in ("apikey", "secretapikey")}


def test_porkbun_without_view(data):
    site = porkbun()
    with drive(data, "porkbun", site, PORK_SECRETS) as port:
        port.open("ping", error="Porkbun API key")
        assert "2001:db8::7" in json.dumps(port.open("ping", preferences=PORK)[1])
        assert "192.0.2.77" in json.dumps(port.open("ping", preferences={**PORK, "force_ipv4": True})[1])
        assert "$12.34" in json.dumps(port.open("retrieve-account-balance", preferences=PORK)[1])
        site.table["POST /account/balance"] = (400, {"status": "ERROR", "message": "Invalid API key. (002)"})
        port.open("retrieve-account-balance", preferences=PORK, error="Invalid API key")


def test_porkbun_prices(data):
    site = porkbun()
    with drive(data, "porkbun", site, PORK_SECRETS) as port:
        session, view = port.open("domain-pricing")
        assert titles(view) == [".com", ".dev"] and panel(view, ".com")["Renewal"] == "$1011.08", panel(view, ".com")
        assert "$2\\.00 off with DEV\\_OFF" in beside(view, ".dev"), beside(view, ".dev")
        assert copied(port, session, view, "Copy Coupon DEV_OFF", ".dev") == "DEV_OFF"
        view = choose(port, session, view, "With Coupons")
        assert titles(view) == [".dev"]
        assert titles(choose(port, session, view, "Without Coupons")) == [".com"]
        assert "No Matches" in whole(port.search(session, ".рф"))
        # Prices need no key, so a refusal leads to no setting.
        site.down = 503
        _, view = port.open("domain-pricing")
        assert "503" in whole(view)
        site.down = None
        assert ".dev" in whole(press(port, _, view, "Refresh"))


def test_porkbun_domains(data):
    site = porkbun()
    with drive(data, "porkbun", site, PORK_SECRETS) as port:
        needs_setup(port, "retrieve-all-domains", "Porkbun API key")
        session, view = port.open("retrieve-all-domains", preferences=PORK)
        info = panel(view, "shop.example")
        assert (info["Renews by Itself"], info["WHOIS Privacy"], info["Labels"]) == ("Yes", "No", "Магазин"), info
        view = choose(port, session, view, "Not Active")
        assert titles(view) == ["old.test"]
        view = choose(port, session, view, "Ending .example")
        assert titles(view) == ["shop.example"]
        view = choose(port, session, view, "All Domains")

        # DNS records: change one, delete one.
        records = press(port, session, view, "Show DNS Records", "shop.example")
        assert "Cloudflare on" in records["title"], records["title"]
        assert panel(records, "shop.example")["Priority"] == "10", panel(records, "shop.example")
        form = press(port, session, records, "Edit Record", "www.shop.example")
        assert (fields(form)["name"]["defaultValue"], fields(form)["content"]["defaultValue"]) == ("www", "192.0.2.1")
        records, sent = guarded(port, site, session, form, "Edit DNS Record", named=["101", "shop.example"], type="A", name="www", content="192.0.2.9", ttl="600")
        assert sent[1] == "/dns/edit/shop.example/101" and said(sent) == {"type": "A", "name": "www", "content": "192.0.2.9", "ttl": "600"}, sent
        records, sent = guarded(port, site, session, records, "Delete Record", "shop.example", named=["MX shop.example"])
        assert sent[1] == "/dns/delete/shop.example/102" and titles(records) == ["www.shop.example"]
        view = back(port, session, records)

        # Name servers.
        servers = press(port, session, view, "Show Name Servers", "shop.example")
        assert copied(port, session, servers, "Copy All") == "ns1.example.net\nns2.example.net"
        form = press(port, session, servers, "Change Name Servers")
        form = press(port, session, form, "Change Name Servers", ns="localhost")
        assert "one host name" in wrong(form, "ns")
        servers, sent = guarded(port, site, session, form, "Change Name Servers", named=["shop.example", "new.example.net"], ns="new.example.net\n b.example.net")
        assert said(sent) == {"ns": ["new.example.net", "b.example.net"]} and "new.example.net" in titles(servers)
        view = back(port, session, servers)

        # Forwarding.
        forwards = press(port, session, view, "Show URL Forwarding", "shop.example")
        assert marks(forwards, "shop.example") == ["All Subdomains", "Temporary"]
        form = press(port, session, forwards, "Add URL Forwarding", "shop.example")
        form = press(port, session, form, "Add URL Forwarding", location="javascript:1")
        assert "full address" in wrong(form, "location")
        forwards, sent = once(port, site, session, form, "Add URL Forwarding", subdomain="blog", location="https://b.example/x", type="permanent", includePath=True, wildcard=False)
        assert said(sent) == {"subdomain": "blog", "location": "https://b.example/x", "type": "permanent", "includePath": "yes", "wildcard": "no"}
        forwards, _ = guarded(port, site, session, forwards, "Delete URL Forwarding", "shop.example", named=["shop.example"])
        assert "No URL Forwarding" in whole(forwards)
        fails_and_recovers(port, site, "retrieve-all-domains", PORK, "old.test")


def test_porkbun_forms(data):
    site = porkbun()
    with drive(data, "porkbun", site, PORK_SECRETS) as port:
        session, form = port.open("create-dns-record", preferences=PORK)
        assert [o["props"]["value"] for o in form["root"]["children"][0]["children"]] == ["shop.example", "old.test"]
        assert "prio" not in fields(form)
        form = switch(port, session, form, "type", "MX")
        assert "prio" in fields(form)
        form = press(port, session, form, "Create DNS Record", domain="shop.example", content="", ttl="5", prio="x")
        assert "error" in fields(form)["ttl"] and wrong(form, "content") and wrong(form, "prio") and not site.writes
        form, sent = once(port, site, session, form, "Create DNS Record", domain="shop.example", name="mail.shop.example", content="mx.shop.example", ttl="600", prio="10")
        assert said(sent) == {"type": "MX", "name": "mail", "content": "mx.shop.example", "ttl": "600", "prio": "10"}, sent
        assert fields(form)["content"]["defaultValue"] == "", "The form starts afresh"

        session, form = port.open("edit-dns-record", preferences=PORK)
        form = switch(port, session, form, "type", "TXT")
        _, sent = guarded(port, site, session, form, "Edit DNS Record", named=["every TXT record of www.shop.example"], domain="shop.example", name="www", content="привет", ttl="600")
        assert sent[1] == "/dns/editByNameType/shop.example/TXT/www" and said(sent) == {"content": "привет", "ttl": "600"}

        session, form = port.open("delete-dns-record", preferences=PORK)
        form, sent = guarded(port, site, session, form, "Delete DNS Record", named=["every A record of shop.example"], domain="shop.example", name="@")
        assert sent[1] == "/dns/deleteByNameType/shop.example/A"
        form = switch(port, session, form, "by", "id")
        form = press(port, session, form, "Delete DNS Record", domain="shop.example", id="1/2")
        assert "number" in wrong(form, "id")
        _, sent = guarded(port, site, session, form, "Delete DNS Record", named=["101"], domain="shop.example", id="101")
        assert sent[1] == "/dns/delete/shop.example/101"
        # Without domains to choose from, one can be typed.
        site.table["POST /domain/listAll"] = {"domains": []}
        session, form = port.open("delete-dns-record", preferences=PORK)
        assert "such as example.com" in wrong(press(port, session, form, "Delete DNS Record", domain="a/b", name=""), "domain")


def test_porkbun_find_and_certificate(data):
    site = porkbun()
    with drive(data, "porkbun", site, PORK_SECRETS) as port:
        session, form = port.open("retrieve-dns-records", preferences=PORK)
        found = press(port, session, form, "Find DNS Records", domain="shop.example")
        assert titles(found) == ["www.shop.example", "shop.example"]
        form = switch(port, session, back(port, session, found), "by", "name")
        assert titles(press(port, session, form, "Find DNS Records", domain="shop.example", name="www")) == ["www.shop.example"]
        assert site.asked[-1][0] == "/dns/retrieveByNameType/shop.example/A/www"
        form = switch(port, session, back(port, session, port.replies[-1]), "by", "id")
        assert titles(press(port, session, form, "Find DNS Records", domain="shop.example", id="101")) == ["www.shop.example"]

        session, view = port.open("retrieve-ssl-bundle", preferences=PORK, arguments={"domain": "Shop.example"})
        assert "BEGIN CERTIFICATE" in props(view)["markdown"] and "private-key-text" not in json.dumps(view)
        assert copied(port, session, view, "Copy Private Key") == "private-key-text"
        assert "Check the Domain" in whole(port.open("retrieve-ssl-bundle", preferences=PORK, arguments={"domain": "../x"})[1])
        site.table["POST /ssl/retrieve/shop.example"] = (400, {"status": "ERROR", "message": "The SSL bundle is not ready"})
        assert "not ready" in whole(press(port, session, view, "Refresh"))


# --- Productboard ---------------------------------------------------------------------------

BOARD = {"PUBLIC_API_TOKEN": "pb-secret-6", "USER_EMAIL": "me@example.com", "TAGS_DEFAULT": "inbox, tezbar"}


def productboard():
    def notes(query, _):
        if "pageCursor" in query:
            assert query["pageCursor"] == "a=b", query
            return {"data": [{"id": "n-3", "fields": {"name": "Third", "content": None, "archived": True}}], "links": {"next": None}}
        return {"data": [
            {"id": "n-1", "fields": {"name": "Идея", "content": "<p>Нужен <b>экспорт</b></p>", "processed": False, "tags": [{"name": "csv"}]}, "updatedAt": "2026-01-01T00:00:00Z", "links": {"html": "https://acme.productboard.com/n/1"}},
            {"id": "n-2", "fields": {"name": "Talk", "content": [{"authorName": "Ann", "content": "Hi"}], "processed": True}}],
            "links": {"next": "https://api.productboard.com/v2/notes?pageCursor=a%3Db"}}

    return Site("api.productboard.com/v2", {
        "GET /notes": notes,
        "POST /notes": lambda *_: (201, {"data": {"id": "n-9", "links": {"html": "https://acme.productboard.com/n/9"}}}),
        "GET /entities": lambda query, _: {"data": [{"id": "o-1", "fields": {"name": "Рост", "description": "<p>Больше</p>", "status": {"name": "In Progress"}}, "links": {"html": "https://acme.productboard.com/o/1"}}]}
        if query == {"type[]": "objective"} else None,
    }, bearer("pb-secret-6"))


def test_productboard_notes(data):
    site = productboard()
    with drive(data, "productboard", site, ["pb-secret-6"]) as port:
        needs_setup(port, "notes", "Productboard token")
        session, view = port.open("notes", preferences=BOARD)
        assert marks(view, "Идея")[0] == "Unprocessed" and marks(view, "Talk")[0] == "Processed"
        view = press(port, session, view, "Show Details", "Идея")
        assert beside(view, "Идея") == "Нужен экспорт" and panel(view, "Идея")["Tags"] == "csv" and beside(view, "Talk") == "**Ann**\n\nHi"
        assert opened(port, session, view, "Open in Productboard", "Идея") == "https://acme.productboard.com/n/1"
        view = more(port, session)
        assert titles(view) == ["Идея", "Talk", "Third"] and panel(view, "Third")["State"] == "Archived" and not props(view)["pagination"]["hasMore"]
        assert titles(port.search(session, "CSV")) == ["Идея"]

        form = press(port, session, port.search(session, ""), "Add Note", "Идея")
        assert (fields(form)["tags"]["defaultValue"], fields(form)["saidBy"]["defaultValue"]) == ("inbox, tezbar", "me@example.com")
        form = press(port, session, form, "Add Note", title="", content="", saidBy="me@")
        assert wrong(form, "title") and wrong(form, "content") and "email" in wrong(form, "saidBy")
        view, sent = guarded(port, site, session, form, "Add Note", named=["Новая 😀"], title="Новая 😀", content="**да**", tags="a, a, b", saidBy="me@example.com")
        assert sent[3]["data"]["fields"] == {"name": "Новая 😀", "content": "<p><strong>да</strong></p>\n", "tags": [{"name": "a"}, {"name": "b"}]}, sent
        assert sent[3]["data"]["relationships"][0]["target"] == {"type": "user", "email": "me@example.com"}
        assert called(port, "host.clipboard.write")[-1]["text"] == "https://acme.productboard.com/n/9" and "Идея" in titles(view)
        fails_and_recovers(port, site, "notes", BOARD, "Идея")


def test_productboard_objectives(data):
    site = productboard()
    with drive(data, "productboard", site, ["pb-secret-6"]) as port:
        session, view = port.open("objectives", preferences=BOARD)
        assert marks(view, "Рост") == ["In Progress"] and "Add Note" not in offered(view, "Рост")
        view = press(port, session, view, "Show Details", "Рост")
        assert beside(view, "Рост") == "Больше" and "Hide Details" in offered(view, "Рост")
        site.table["GET /entities"] = (422, {"errors": [{"code": "x", "title": "Validation", "detail": "Wrong type"}]})
        assert "Wrong type" in whole(press(port, session, view, "Refresh"))


# --- Fly.io ---------------------------------------------------------------------------------

FLY = {"authToken": "FlyV1 fm2_secret_4"}


def fly():
    def app(name, state, *machines):
        return {"id": name, "name": name, "state": state, "hostname": f"{name}.fly.dev", "organization": {"name": "Лично"}, "regions": [{"code": "ams"}],
                "vmSize": {"name": "shared-cpu-1x", "memoryMb": 256}, "ipAddresses": {"nodes": [{"address": "192.0.2.5", "type": "v4"}]},
                "currentRelease": {"imageRef": "registry.fly.io/x:1", "status": "succeeded"}, "volumes": {"nodes": [{"name": "data", "sizeGb": 3, "region": "ams"}]},
                "machines": {"nodes": [{"id": m, "state": "started", "region": "ams"} for m in machines]}}

    def graph(_, sent):
        second = sent["variables"]["after"] == "c1"
        found = [app("quiet", "SUSPENDED")] if second else [app("shop", "DEPLOYED", "m1"), app("two", "DEPLOYED", "m2", "m3")]
        return {"data": {"apps": {"nodes": found, "pageInfo": {"hasNextPage": not second, "endCursor": "c1"}}}}

    return Site("", {
        "POST api.fly.io/graphql": graph,
        **{f"POST api.machines.dev/v1/apps/{name}/machines/{m}/restart": {"ok": True} for name, m in [("shop", "m1"), ("two", "m2")]},
    }, lambda _, headers, __: headers.get("authorization") == "FlyV1 fm2_secret_4", reads=lambda key: key.endswith("/graphql"))


def test_fly(data):
    site = fly()
    with drive(data, "raycast-fly", site, ["fm2_secret_4"]) as port:
        needs_setup(port, "index", "Fly.io token")
        session, view = port.open("index", preferences=FLY)
        assert titles(view) == ["shop", "two", "quiet"], titles(view)
        info = panel(view, "shop")
        assert (info["Machines"], info["Machine Size"], info["Volumes"]) == ("m1 (ams, started)", "shared-cpu-1x 256 MB", "data (3 GB, ams)"), info
        assert opened(port, session, view, "Open Monitoring", "shop") == "https://fly.io/apps/shop/monitoring"
        assert copied(port, session, view, "Copy 192.0.2.5", "shop") == "192.0.2.5"
        assert "Restart App" not in offered(view, "quiet")
        view, sent = guarded(port, site, session, view, "Restart App", "shop", named=["shop", "may not answer"])
        assert sent[1] == "api.machines.dev/v1/apps/shop/machines/m1/restart"
        # The second machine cannot be restarted, and the notice says how far it got.
        view = press(port, session, view, "Restart App", "two")
        assert "Restarted 1 of 2" in toast(view, "failure") and "m3" in toast(view, "failure")
        site.table["POST api.fly.io/graphql"] = {"errors": [{"message": "no", "extensions": {"code": "UNAUTHORIZED"}}]}
        assert "does not accept this token" in whole(press(port, session, view, "Refresh"))
        site.table["POST api.fly.io/graphql"] = fly().table["POST api.fly.io/graphql"]
        fails_and_recovers(port, site, "index", FLY, "quiet")


# --- Render ---------------------------------------------------------------------------------

RENDER = {"key": "rnd_secret_7"}


def render():
    deploys = {"srv-1": [{"id": "dep-1", "status": "build_in_progress", "trigger": "new_commit", "createdAt": "2026-01-01T00:00:00Z", "commit": {"id": "abc123", "message": "Исправить вход\n\nbody"}}],
               "srv-2": []}

    def service(key, name, kind, **extra):
        return {"service": {"id": key, "name": name, "type": kind, "ownerId": "own-1", "repo": "https://github.com/acme/shop", "suspended": "not_suspended",
                            "updatedAt": "2026-01-01T00:00:00Z", "serviceDetails": {"url": "https://shop.onrender.com", "region": "frankfurt", "env": "docker"}, **extra}, "cursor": key}

    def of(key):
        return lambda query, _: [{"deploy": d, "cursor": d["id"]} for d in deploys[key]][:int(query["limit"])]

    site = Site("api.render.com/v1", {
        "GET /owners": [{"owner": {"id": "own-1", "name": "Команда"}, "cursor": "x"}],
        "GET /services": [service("srv-1", "shop", "web_service"), service("srv-2", "сайт", "static_site", ownerId="own-9", suspended="suspended", repo="")],
        "GET /services/srv-1/deploys": of("srv-1"), "GET /services/srv-2/deploys": of("srv-2"),
        "GET /services/srv-1/env-vars": [{"envVar": {"key": "KEY", "value": "render-env-value"}, "cursor": "k"}],
        "GET /services/srv-1/custom-domains": [{"customDomain": {"name": "shop.example", "verificationStatus": "verified"}, "cursor": "k"}],
        "GET /services/srv-2/custom-domains": [],
    }, bearer("rnd_secret_7"))
    site.deploys = deploys
    return site


def test_render_services(data):
    site = render()
    with drive(data, "render", site, ["rnd_secret_7"]) as port:
        needs_setup(port, "view-services", "Render API key")
        session, view = port.open("view-services", preferences=RENDER)
        assert sections(view) == ["Команда", "Other"] and marks(view, "shop")[0] == "Building" and marks(view, "сайт")[0] == "Suspended", view
        assert view["refreshMs"] == 5000 and port.refresh(session)["mode"] == "unchanged"
        before = len(site.asked)
        site.deploys["srv-1"][0]["status"] = "live"
        view = port.refresh(session)
        assert marks(view, "shop")[0] == "Live" and not view["refreshMs"] and len(site.asked) == before + 1, site.asked[before:]
        view = press(port, session, view, "Pin Service", "сайт")
        assert sections(view) == ["Pinned", "Команда"]
        assert "Repository" not in " ".join(offered(view, "сайт"))
        _, again = port.open("view-services", preferences={**RENDER, "defaultAction": "openInRender"})
        assert sections(again) == ["Pinned", "Команда"] and offered(again, "shop")[0] == "Open in Render"
        assert opened(port, _, again, "Open in Render", "сайт") == "https://dashboard.render.com/static/srv-2"
        assert sections(press(port, session, view, "Unpin Service", "сайт")) == ["Команда", "Other"]
        fails_and_recovers(port, site, "view-services", RENDER, "shop")


def test_render_details(data):
    site = render()
    with drive(data, "render", site, ["rnd_secret_7"]) as port:
        session, view = port.open("view-services", preferences=RENDER)
        details = press(port, session, view, "Show Details", "shop")
        assert labels(details["root"])["Region"] == "Frankfurt" and labels(details["root"])["Runtime"] == "Docker"
        deploys = press(port, session, details, "Show Deploys")
        assert opened(port, session, deploys, "Open Commit", "Исправить вход") == "https://github.com/acme/shop/commit/abc123"
        deploy = press(port, session, deploys, "Show Details", "Исправить вход")
        assert "body" in props(deploy)["markdown"] and labels(deploy["root"])["Finished"] == "In progress"
        details = back(port, session, back(port, session, deploy))
        variables = press(port, session, details, "Show Environment Variables")
        assert "render-env-value" not in json.dumps(variables)
        assert copied(port, session, variables, "Copy as NAME=value", "KEY") == "KEY=render-env-value"
        details = back(port, session, variables)
        domains = press(port, session, details, "Show Custom Domains")
        assert marks(domains, "shop.example") == ["Verified"]


# --- Shlink ---------------------------------------------------------------------------------

SHLINK = {"hostUrl": "https://s.example/", "apiKey": "shlink-secret-2"}


def shlink():
    def link(n, **extra):
        return {"shortCode": f"c{n}", "shortUrl": f"https://s.example/c{n}", "longUrl": f"https://long.example/{n}", "title": f"Ссылка {n}", "dateCreated": "2026-01-01T00:00:00+00:00",
                "visitsSummary": {"total": n, "nonBots": n, "bots": 0}, "meta": {"maxVisits": None}, "tags": ["a", "b"], "domain": None, "crawlable": False, "forwardQuery": True, **extra}

    links = [link(n) for n in range(1, 26)]
    links[1].update(title=None, domain="other.example", meta={"maxVisits": 9, "validUntil": "2027-01-01T00:00:00+00:00"})

    def listed(query, _):
        found = [x for x in links if query.get("searchTerm", "") in (x["title"] or "")]
        page, size = int(query["page"]), int(query["itemsPerPage"])
        return {"shortUrls": {"data": found[(page - 1) * size:page * size], "pagination": {"currentPage": page, "pagesCount": -(-len(found) // size)}}}

    def delete(query, _):
        assert query == {"domain": "other.example"}, query
        links.pop(1)
        return nothing()

    return Site("s.example/rest/v3", {
        "GET /short-urls": listed,
        "POST /short-urls": lambda _, sent: link(99, longUrl=sent["longUrl"]),
        "DELETE /short-urls/c2": delete,
        "GET /domains": {"domains": {"data": [{"domain": "other.example", "isDefault": False}, {"domain": "s.example", "isDefault": True}]}},
        "GET /tags": {"tags": {"data": ["работа"]}},
    }, lambda _, headers, __: headers.get("x-api-key") == "shlink-secret-2")


def shlink_effects(clipboard=""):
    pictures = []

    def picture(params):
        pictures.append(Path(params["path"]).read_bytes())
        return True

    return pictures, {"host.clipboard.read": lambda _: clipboard, "host.clipboard.writeImage": picture}


def test_shlink_list(data):
    site, (pictures, effects) = shlink(), shlink_effects()
    with drive(data, "shlink", site, ["shlink-secret-2"], effects=effects) as port:
        needs_setup(port, "list-shortened-urls", "Shlink address")
        needs_setup(port, "list-shortened-urls", "Shlink API key", {**SHLINK, "apiKey": ""})
        session, view = port.open("list-shortened-urls", preferences=SHLINK)
        assert len(titles(view)) == 20 and props(view)["pagination"]["hasMore"]
        info = panel(view, "https://long.example/2")
        assert info["Visits"] == "2 of 9" and info["Tags"] == "a, b" and "Valid Until" in info and "Valid Since" not in info, info
        view = more(port, session)
        assert len(titles(view)) == 25 and not props(view)["pagination"]["hasMore"]
        assert copied(port, session, view, "Copy Short URL", "Ссылка 1") == "https://s.example/c1"
        view = press(port, session, view, "Copy QR Code", "Ссылка 1")
        assert pictures[-1].startswith(b"\x89PNG") and not Path(called(port, "host.clipboard.writeImage")[-1]["path"]).exists()
        view = press(port, session, view, "Show QR Codes", "Ссылка 1")
        assert beside(view, "Ссылка 1").startswith("![QR code](data:image/png;base64,")
        view = port.search(session, "Ссылка 25")
        assert titles(view) == ["Ссылка 25"] and site.asked[-1][1]["searchTerm"] == "Ссылка 25"
        view = port.search(session, "")
        view, sent = guarded(port, site, session, view, "Delete Short URL", "https://long.example/2", named=["https://s.example/c2", "visits"])
        assert "https://long.example/2" not in titles(view)
        _, view = port.open("list-shortened-urls", preferences=SHLINK)
        assert "data:image" in beside(view, "Ссылка 1"), "The choice is remembered"
        assert press(port, _, view, "Hide QR Codes", "Ссылка 1")["root"]
        assert "No Matches" in whole(port.search(_, "ничего"))
        fails_and_recovers(port, site, "list-shortened-urls", SHLINK, "Ссылка 1")


def test_shlink_create(data):
    site, (pictures, effects) = shlink(), shlink_effects("https://long.example/из-буфера")
    with drive(data, "shlink", site, ["shlink-secret-2"], effects=effects) as port:
        session, form = port.open("shorten-url", preferences=SHLINK)
        shown = fields(form)
        assert (shown["longUrl"]["defaultValue"], shown["domain"]["defaultValue"], shown["forwardQuery"]["defaultValue"]) == ("https://long.example/из-буфера", "s.example", True), shown
        form = press(port, session, form, "Create and Copy", longUrl="x", shortCodeLength="3", maxVisits="0", validUntil="tomorrow")
        assert "full address" in wrong(form, "longUrl") and wrong(form, "validUntil") and not site.writes
        count, site.stuck = len(site.writes), 400
        values = dict(longUrl="https://long.example/99", title="Т 😀", tags=["работа"], customTags="new tag", domain="other.example", customSlug="", shortCodeLength="6", maxVisits="",
                      validSince="", validUntil="2027-01-01 10:00", crawlable=True, forwardQuery=False)
        form = press(port, session, form, "Create and Copy", **values)
        toast(form, "failure")
        assert fields(form)["title"]["defaultValue"] == "Т 😀" and len(site.writes) == count + 1
        site.stuck = None
        made = press(port, session, form, "Create and Copy", **values)
        assert len(site.writes) == count + 2
        sent = site.writes[-1][3]
        until = sent.pop("validUntil")
        assert until.startswith("2027-01-01T10:00:00") and len(until) == 25, until
        assert sent == {"longUrl": "https://long.example/99", "title": "Т 😀", "tags": ["работа", "new-tag"], "domain": "other.example", "shortCodeLength": 6, "crawlable": True, "forwardQuery": False}, sent
        assert called(port, "host.clipboard.write")[-1]["text"] == "https://s.example/c99" and "in the clipboard" in whole(made)
        made = press(port, session, made, "Copy QR Code")
        assert pictures[-1].startswith(b"\x89PNG")
        form = back(port, session, made)
        assert fields(form)["longUrl"]["defaultValue"] == "", "The same link is not offered twice"
        _, form = port.open("shorten-url", preferences=SHLINK)
        assert (fields(form)["domain"]["defaultValue"], fields(form)["forwardQuery"]["defaultValue"]) == ("other.example", False)
        # Tags are a help only.
        site.table["GET /tags"] = (500, "")
        _, form = port.open("shorten-url", preferences=SHLINK)
        assert "tags" not in fields(form) and "customTags" in fields(form)
        site.table["GET /domains"] = (500, "")
        _, view = port.open("shorten-url", preferences=SHLINK)
        assert "500" in whole(view)


run(globals())
