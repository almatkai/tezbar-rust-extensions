"""Protocol tests for the ops-b lane. Run through tools/verify.py.

Every web request goes to a local server. DNS, Redis and Uptime Kuma are small stand-ins on this
computer, so nothing here can reach a real service or account.
"""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import base64
import gzip
import json
from pathlib import Path
from queue import Empty, Queue
import socket
import struct
import sys
from threading import Thread
from urllib.parse import parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


def ago(**time):
    return (datetime.now(timezone.utc) - timedelta(**time)).isoformat(timespec="seconds")


# --- a fake service and helpers ---------------------------------------------------------------

class Site:
    """Canned answers by "METHOD path", with `prefix` left out of the path. An answer is JSON
    data, a finished (status, body), or a function of the query and the body."""

    def __init__(self, prefix, table, allowed=lambda headers: True, changes=()):
        self.prefix, self.table, self.allowed, self.changes = prefix, table, allowed, changes
        self.down = self.stuck = None  # an answer for every request, or only for changes
        self.writes, self.asked, self.headers = [], [], {}  # the headers are those of the last change

    def __call__(self, method, host, path, query, headers, body):
        key = f"{host}{unquote(path)}".removeprefix(self.prefix)
        pairs_, query = parse_qsl(query, keep_blank_values=True), {}
        for name, value in pairs_:
            query[name] = f"{query[name]},{value}" if name in query else value
        change = method != "GET" or key.endswith(self.changes or ("\0",))
        headers = {name.lower(): value for name, value in headers.items()}
        if change:
            self.headers = headers
            self.writes.append((method, key, query, json.loads(body) if body else None))
        else:
            self.asked.append((key, query))
        if self.down or (change and self.stuck):
            return self.down or self.stuck
        if not self.allowed(headers):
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


def empty_view(view):
    return next(n["props"] for n in nodes(view["root"]) if n["type"].endswith("EmptyView"))


# --- Bitrise ------------------------------------------------------------------------------------

BI_TOKEN = "bitrise-secret-1"
BI = {"apiKey": BI_TOKEN}


def bitrise():
    def builds(query, _):
        if query.get("next") == "b/2":
            return {"data": [{"slug": "b9", "build_number": 9, "status": 3, "abort_reason": "Отменено"}], "paging": {}}
        return {"data": [
            {"slug": "b1", "build_number": 11, "status": 0, "commit_message": "Релиз 🚀", "triggered_workflow": "deploy",
             "triggered_at": ago(minutes=3), "repository": {"title": "Магазин"}, "tag": "v1"},
            {"slug": "b2", "build_number": 10, "status": 2, "triggered_workflow": "test", "pull_request_id": 5,
             "pull_request_view_url": "https://git.example/pr/5", "repository": {"title": "Магазин"}}],
            "paging": {"next": "b/2"}}

    apps = [{"slug": "a1", "title": "Магазин", "repo_url": "https://git.example/shop", "owner": {"slug": "o1", "name": "Команда"}},
            {"slug": "a2", "title": "Bot", "repo_url": "git@git.example:bot.git", "owner": {"slug": "o2", "name": "Me"}}]
    return Site("api.bitrise.io/v0.1/", {
        "GET builds": builds,
        "GET apps": lambda query, _: {"data": apps[1:], "paging": {}} if query.get("next") else {"data": apps[:1], "paging": {"next": "n"}},
        "GET apps/a1/builds": {"data": [{"slug": "b5", "build_number": 5, "status": 1}], "paging": {}},
        "GET apps/a1/pipelines/active-pipelineables": {"data": {"active_workflows": [{"name": "deploy"}], "active_pipelines": [{"name": "nightly"}]}},
        "POST apps/a1/builds": (201, {"build_number": 12, "build_url": "https://app.bitrise.io/build/b12", "status": "ok"}),
    }, lambda headers: headers.get("authorization") == BI_TOKEN)


def test_bitrise_trouble(data):
    needs_setup(data / "a", "bitrise", "builds", "personal access token")
    fails_and_recovers(data / "b", "bitrise", bitrise(), "builds", BI, "Релиз", BI_TOKEN)
    fails_and_recovers(data / "c", "bitrise", bitrise(), "apps", BI, "Магазин", BI_TOKEN)


def test_bitrise_builds(data):
    site = bitrise()
    with drive(data, "bitrise", site, [BI_TOKEN]) as port:
        session, view = port.open("builds", preferences=BI)
        assert titles(view) == ["Релиз 🚀", "Build #10"] and titles(view, "List.Section") == ["In Progress", "Completed"]
        assert "Магазин" in notes(row(view, "Build #10")) and "PR 5" in notes(row(view, "Build #10"))
        press(port, session, view, "Open Build in Browser", "Build #10")
        assert opened(port) == "https://app.bitrise.io/build/b2"
        press(port, session, view, "Open Pull Request", "Build #10")
        assert opened(port) == "https://git.example/pr/5"
        press(port, session, view, "Copy Workflow ID", "Build #10")
        assert copied(port) == "test"
        view = more(port, session)
        assert titles(view)[-1] == "Build #9" and row(view, "Build #9")["subtitle"] == "Отменено"
        assert not props(view)["pagination"]["hasMore"]
        assert titles(port.search(session, "релиз")) == ["Релиз 🚀"]
        view = port.search(session, "")
        view = choose(port, session, view, "a1")
        assert titles(view) == ["Build #5"]
        site.down = 503, "down"
        view = press(port, session, view, "Refresh")
        assert "503" in dump(view)
    site.down = None
    with drive(data, "bitrise", site, [BI_TOKEN]) as port:
        assert titles(port.open("builds", preferences=BI)[1]) == ["Build #5"], "The app is remembered"


def test_bitrise_start(data):
    site = bitrise()
    with drive(data, "bitrise", site, [BI_TOKEN]) as port:
        session, view = port.open("start-build", preferences=BI)
        assert titles(view, "List.Section") == ["Команда", "Me"]
        view = press(port, session, view, "Choose Workflow", "Магазин")
        assert options(view, "workflow_or_pipeline") == {"Workflow: deploy": "deploy", "Pipeline: nightly": "pipeline:nightly"}
        form = {"workflow_or_pipeline": "pipeline:nightly", "branch": "main", "message": "Ночь"}
        site.stuck = 503, "down"
        view = press(port, session, view, "Start Build", **form)
        assert "503" in toast(view, "failure")
        assert fields(view)["branch"]["defaultValue"] == "main"
        site.stuck = None
        view = press(port, session, view, "Start Build", **form)
        assert len(site.writes) == 2 and site.writes[-1][3] == {
            "build_params": {"pipeline_id": "nightly", "branch": "main", "commit_message": "Ночь"},
            "hook_info": {"type": "bitrise"}, "triggered_by": "Tezbar"}
        assert "Build #12 started" in markdown(view)
        press(port, session, view, "Open Build")
        assert opened(port) == "https://app.bitrise.io/build/b12"
        session, view = port.open("apps", preferences=BI)
        assert titles(view) == ["Магазин", "Bot"]
        press(port, session, view, "Open App in Browser", "Bot")
        assert opened(port) == "https://app.bitrise.io/app/a2"
        view = press(port, session, view, "Show Builds", "Магазин")
        assert titles(view) == ["Build #5"]
        assert titles(back(port, session, view)) == ["Магазин", "Bot"]


def test_bitrise_steps(data):
    library = {"steps": {
        "git-clone": {"info": {"maintainer": "bitrise"}, "latest_version_number": "2", "versions": {
            "2": {"title": "Git Clone", "summary": "Скачать код", "published_at": ago(days=1), "source_code_url": "https://git.example/clone"}}},
        "old-step": {"info": {"deprecate_notes": "Use another"}, "versions": {"1": {"title": "Old", "published_at": ago(days=900)}}}}}
    packed = gzip.compress(json.dumps(library, ensure_ascii=False).encode())
    asked, down = [], [True]

    def serve(method, host, path, query, headers, body):
        asked.append((host, path, {k.lower() for k in headers}))
        return (500, "x") if down[0] else (200, packed, {"Content-Encoding": "gzip", "Content-Type": "application/json"})

    with drive(data, "bitrise", serve, [BI_TOKEN]) as port:
        session, view = port.open("steps", preferences=BI)
        assert "500" in dump(view), view
        down[0] = False
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Git Clone", "Old"] and notes(row(view, "Old")) == ["Deprecated"]
        press(port, session, view, "Open Step in Browser", "Git Clone")
        assert opened(port) == "https://bitrise.io/integrations/steps/git-clone"
        assert titles(port.search(session, "СКАЧАТЬ")) == ["Git Clone"]
        assert all("authorization" not in names for _, _, names in asked), "The token stays with Bitrise"


# --- CircleCI -----------------------------------------------------------------------------------

CC_TOKEN = "circle-secret-1"


def circle():
    def pipelines(query, _):
        if query.get("page-token"):
            return {"items": [{"id": "p3", "number": 1, "project_slug": "gh/a/shop", "created_at": ago(days=3), "vcs": {"branch": "old"}}], "next_page_token": None}
        return {"next_page_token": "t 2", "items": [
            {"id": "p1", "number": 42, "project_slug": "gh/a/shop", "created_at": ago(minutes=9), "trigger": {"actor": {"login": "анна"}},
             "vcs": {"branch": "main", "review_url": "https://github.com/a/shop/pull/3", "target_repository_url": "https://github.com/a/shop"}}]}

    return Site("circleci.com/api/", {
        "GET v1.1/me": {"projects": {"https://github.com/a/shop": {}, "//circleci.com/org/proj": {}, "https://bitbucket.org/b/lib": {}}},
        "GET v2/project/github/a/shop/pipeline": pipelines,
        "GET v2/project/github/a/shop/pipeline/mine": {"items": []},
        "GET v2/pipeline/p1/workflow": {"items": [
            {"id": "w1", "name": "сборка", "status": "failed", "created_at": ago(minutes=8), "stopped_at": ago(minutes=2)},
            {"id": "w2", "name": "deploy", "status": "on_hold", "created_at": ago(minutes=8), "stopped_at": None}]},
        "GET v2/pipeline/p3/workflow": {"items": []},
        "GET v2/workflow/w1/job": {"items": [
            {"id": "j1", "name": "test", "status": "failed", "job_number": 77, "project_slug": "gh/a/shop", "started_at": ago(minutes=8), "stopped_at": ago(minutes=2)},
            {"id": "j2", "name": "approve", "status": "on_hold", "project_slug": "gh/a/shop"}]},
    }, lambda headers: headers.get("circle-token") == CC_TOKEN)


def test_circle_ci(data):
    needs_setup(data / "a", "circle-ci", "command-project-search", "API token")
    fails_and_recovers(data / "b", "circle-ci", circle(), "command-project-search", {"apiKey": CC_TOKEN}, "a/shop", CC_TOKEN)
    site = circle()
    with drive(data / "c", "circle-ci", site, [CC_TOKEN]) as port:
        session, view = port.open("command-project-search", preferences={"apiKey": CC_TOKEN})
        assert sorted(titles(view)) == ["a/shop", "b/lib", "org/proj"]
        press(port, session, view, "Project Settings", "a/shop")
        assert opened(port) == "https://app.circleci.com/settings/project/github/a/shop"
        view = press(port, session, view, "List Pipelines", "a/shop")
        assert titles(view) == ["сборка", "deploy"] and notes(row(view, "сборка"))[:2] == ["анна", "Failed"]
        press(port, session, view, "Open Pull Request", "сборка")
        assert opened(port) == "https://github.com/a/shop/pull/3"
        view = more(port, session)
        assert titles(view) == ["сборка", "deploy", "No Workflow"] and len(titles(view, "List.Section")) == 2
        press(port, session, view, "Open Project Pipelines", "No Workflow")
        assert opened(port) == "https://app.circleci.com/pipelines/github/a/shop"
        view = press(port, session, view, "Show Jobs", "сборка")
        assert titles(view) == ["test", "approve"] and notes(row(view, "approve")) == ["On hold"]
        press(port, session, view, "Open Job in Browser", "test")
        assert opened(port) == "https://app.circleci.com/pipelines/github/a/shop/42/workflows/w1/jobs/77"
        press(port, session, view, "Copy Job URL", "approve")
        assert copied(port) == "https://app.circleci.com/pipelines/workflows/w1"
        site.down = 502, "bad"
        view = press(port, session, view, "Refresh")
        assert "502" in dump(view)
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["test", "approve"]
        session, view = port.open("command-project-search", preferences={"apiKey": CC_TOKEN, "myPipelines": True})
        assert "Only my pipelines" in dump(press(port, session, view, "List Pipelines", "a/shop"))


# --- Dig ----------------------------------------------------------------------------------------

@contextmanager
def dns(answers, code=0):
    """A name server on this computer. `answers` maps (name, type) to a list of (type, data)."""
    server = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    server.bind(("127.0.0.1", 0))
    asked = []

    def serve():
        while True:
            try:
                raw, sender = server.recvfrom(4096)
            except OSError:
                return
            if not raw:
                return
            at, labels = 12, []
            while raw[at]:
                labels.append(raw[at + 1:at + 1 + raw[at]].decode())
                at += raw[at] + 1
            name, kind = ".".join(labels), struct.unpack(">H", raw[at + 1:at + 3])[0]
            asked.append((name, kind))
            found = answers.get((name, kind), [])
            known = any(n == name for n, _ in answers)
            flags = 0x8180 | (code or (0 if known else 3))
            reply = raw[:2] + struct.pack(">HHHHH", flags, 1, len(found), 0, 0) + raw[12:at + 5]
            for t, value in found:
                reply += b"\xc0\x0c" + struct.pack(">HHIH", t, 1, 60, len(value)) + value
            server.sendto(reply, sender)

    Thread(target=serve, daemon=True).start()
    try:
        yield f"127.0.0.1:{server.getsockname()[1]}", asked
    finally:
        server.close()


def test_dig(data):
    here = b"\xc0\x0c"
    answers = {("example.com", 1): [(5, b"\x03www" + here), (1, bytes([192, 0, 2, 1]))],
               ("example.com", 15): [(15, b"\x00\x0a\x02mx" + here)],
               ("example.com", 16): [(16, b"\x0dTEXT=\xd0\xb4\xd0\xb0_*x*")],
               ("1.2.0.192.in-addr.arpa", 12): [(12, b"\x04host\x07example\x00")]}
    with dns({}, code=2) as (broken, _), dns(answers) as (good, asked):
        with drive(data / "a", "dig", Site("", {}), env={"TEZBAR_PORT_FIXTURE_DNS": f"{broken},{good}"}) as port:
            session, view = port.open("index")
            assert empty_view(view)["title"] == "Type a Host Name" and not asked
            port.search(session, "exam")
            assert not asked
            view = port.search(session, "example.com")
            assert titles(view) == ["www.example.com", "192.0.2.1", "10 mx.example.com"], titles(view)
            press(port, session, view, "Copy Destination", "10 mx.example.com")
            assert copied(port) == "mx.example.com"
            press(port, session, view, "Open in Browser", "192.0.2.1")
            assert opened(port) == "https://www.nslookup.io/domains/example.com/dns-records/"
            view = press(port, session, port.search(session, "txt example.com"), "Show Details", "TEXT=да_*x*")
            assert "TEXT=да_*x*" in props(view)["markdown"] and pairs(view["root"]["metadata"])["Type"] == "TXT"
            back(port, session, view)
            assert titles(port.search(session, "192.0.2.1")) == ["host.example"]
            assert empty_view(port.search(session, "gone.example"))["title"] == "Name Not Found"
            assert empty_view(port.search(session, "example.com ns"))["title"] == "No Records"
            view = port.search(session, "example.com nope")
            assert "record type is not known" in dump(view) and props(view)["__hasServerSearch"]
            assert "192.0.2.1" in titles(port.search(session, "example.com"))
        with drive(data / "b", "dig", Site("", {}), env={"TEZBAR_PORT_FIXTURE_DNS": broken}) as port:
            session, _ = port.open("index")
            assert empty_view(port.search(session, "example.com"))["title"] == "Lookup Failed"
    with drive(data / "c", "dig", Site("", {}), env={"TEZBAR_PORT_FIXTURE_DNS": ""}) as port:
        session, _ = port.open("index")
        assert empty_view(port.search(session, "example.com"))["title"] == "No DNS Server"


# --- Grafana ------------------------------------------------------------------------------------

GR_TOKEN = "glsa-secret-1"
GR = {"rootApiUrl": "https://graf.example/sub/", "apikey": GR_TOKEN}


def grafana():
    notes_ = [{"id": 5, "text": "Выкатка", "userName": "анна", "time": 1767225600000, "tags": ["deploy"], "dashboardUID": "d1"},
              {"id": 6, "text": "", "metric": ""}, {"id": 7, "metric": "cpu", "newState": "alerting", "time": 1767225600000, "tags": None}]

    def boards(query, _):
        assert query["type"] == "dash-db"
        all_ = [{"uid": "d1", "title": "Серверы", "url": "/sub/d/d1/servers", "folderTitle": "Ops", "tags": ["prod"], "isStarred": True},
                {"uid": "d2", "title": "Sales", "url": "/sub/d/d2/sales", "tags": []}]
        return [b for b in all_ if query["query"].lower() in b["title"].lower()] if query["page"] == "1" else []

    return Site("graf.example/sub/api/", {
        "GET search": boards,
        "GET annotations": notes_,
        "POST annotations": {"id": 9, "message": "Annotation added"},
        "PATCH annotations/5": {"message": "Annotation patched"},
        "DELETE annotations/5": {"message": "Annotation deleted"},
        "GET datasources": [{"uid": "p1", "name": "Prom", "type": "prometheus", "isDefault": True}, {"uid": "l1", "name": "Логи", "type": "loki"},
                            {"uid": "m1", "name": "MySQL", "type": "mysql"}],
    }, bearer(GR_TOKEN))


def test_grafana_trouble(data):
    needs_setup(data / "a", "grafana", "searchDashboards", "starting with http")
    needs_setup(data / "b", "grafana", "createAnnotation", "service account token", {"rootApiUrl": "https://graf.example"})
    fails_and_recovers(data / "c", "grafana", grafana(), "searchDashboards", GR, "Серверы", GR_TOKEN, odd=())
    fails_and_recovers(data / "d", "grafana", grafana(), "explore", GR, "Prom", GR_TOKEN, odd=())


def test_grafana_dashboards(data):
    site = grafana()
    with drive(data, "grafana", site, [GR_TOKEN]) as port:
        session, view = port.open("searchDashboards", preferences=GR)
        assert titles(view) == ["Серверы", "Sales"] and notes(row(view, "Серверы")) == ["prod", "Starred"]
        press(port, session, view, "Open Dashboard", "Sales")
        assert opened(port) == "https://graf.example/sub/d/d2/sales"
        assert titles(press(port, session, view, "Refresh")) == ["Sales", "Серверы"], "What was opened comes first"
        assert titles(port.search(session, "сер")) == ["Серверы"]
        assert "No Matches" in dump(port.search(session, "🚀"))
        session, view = port.open("explore", preferences=GR)
        press(port, session, view, "Open in Explore", "Логи")
        url = urlsplit(opened(port))
        assert url.path == "/sub/explore" and json.loads(dict(parse_qsl(url.query))["panes"])["zmo"]["datasource"] == "l1"
        session, view = port.open("pages", preferences=GR)
        assert len(titles(view)) == 20
        press(port, session, view, "Open in Browser", "Alerting")
        assert opened(port) == "https://graf.example/sub/alerting"
        assert titles(port.open("pages", preferences=GR)[1])[0] == "Alerting"


def test_grafana_annotations(data):
    site = grafana()
    with drive(data, "grafana", site, [GR_TOKEN]) as port:
        session, view = port.open("searchAnnotations", preferences=GR)
        assert titles(view) == ["Выкатка", "cpu"] and row(view, "cpu")["subtitle"] == "alerting"
        press(port, session, view, "Open Dashboard", "Выкатка")
        assert opened(port) == "https://graf.example/sub/d/d1"
        form = press(port, session, view, "Update Annotation", "Выкатка")
        assert fields(form)["text"]["defaultValue"] == "Выкатка"
        assert "Enter a text" in toast(press(port, session, form, "Update Annotation", text=" "), "failure") and not site.writes
        view, sent = once(port, site, session, port.replies[-1], "Update Annotation", text="Новое")
        assert sent == ("PATCH", "annotations/5", {}, {"text": "Новое"}) and "Выкатка" in titles(view)
        _, sent = guarded(port, site, session, view, "Delete Annotation", "Выкатка", named=["Выкатка"])
        assert sent[:2] == ("DELETE", "annotations/5")
        session, view = port.open("createAnnotation", preferences=GR)
        view, sent = once(port, site, session, view, "Create Annotation", text="Релиз", tags="a, б, a")
        assert sent == ("POST", "annotations", {}, {"text": "Релиз", "tags": ["a", "б"]})
        assert fields(view)["text"]["defaultValue"] == "", "Ready for the next one"


def test_grafana_queries(data):
    site = grafana()
    with drive(data, "grafana", site, [GR_TOKEN]) as port:
        session, view = port.open("listSavedQueries", preferences=GR)
        view = press(port, session, view, "Create Saved Query")
        assert options(view, "datasource") == {"Prom (prometheus)": "p1", "Логи (loki)": "l1"}
        view = press(port, session, view, "Save Query", query="", datasource="l1")
        assert "Enter a query" in toast(view, "failure")
        query = 'rate({app="магазин"}[5m])'
        view = press(port, session, view, "Save Query", query=query, name="Ошибки", datasource="l1")
        assert toast(view) and titles(view) == ["Ошибки"] and notes(row(view, "Ошибки")) == ["Логи"]
        press(port, session, view, "Open in Explore", "Ошибки")
        pane = json.loads(dict(parse_qsl(urlsplit(opened(port)).query))["panes"])["zmo"]
        assert (pane["datasource"], pane["queries"][0]["expr"]) == ("l1", query)
        press(port, session, view, "Copy Query", "Ошибки")
        assert copied(port) == query
        other, form = port.open("createSavedQuery", preferences=GR)
        toast(press(port, other, form, "Save Query", query="up", name="", datasource="p1"))
        view = press(port, session, view, "Create Saved Query", "Ошибки")
        view = back(port, session, view)
        session, view = port.open("listSavedQueries", preferences=GR)
        assert titles(view) == ["Ошибки", "up"]
        refuses(port, session, view, "Delete Saved Query", "Ошибки", named=["Ошибки"])
        assert titles(press(port, session, view, "Delete Saved Query", "Ошибки")) == ["up"]
        assert not site.writes


# --- Jenkins ------------------------------------------------------------------------------------

JE_TOKEN = "jenkins-secret-1"


def jenkins():
    basic = "Basic " + base64.b64encode(f"анна:{JE_TOKEN}".encode()).decode()
    jobs = {"jobs": [{"_class": "com.cloudbees.hudson.plugins.folder.Folder", "name": "Папка"},
                     {"_class": "hudson.model.FreeStyleProject", "name": "site", "color": "red"},
                     {"_class": "org.jenkinsci.plugins.workflow.multibranch.WorkflowMultiBranchProject", "name": "multi"}]}
    branch = {"jobs": [{"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": "feature%2Fx", "color": "blue_anime"}]}
    site = Site("ci.example/jenkins/", {
        "GET api/json": lambda query, _: (200, {"nodeName": ""}, {"X-Jenkins": "2.500"}) if query["tree"] == "nodeName" else jobs,
        "GET job/Папка/api/json": {"jobs": []},
        "GET job/multi/api/json": branch,
        # The test server decodes one level; the request had feature%252Fx.
        "GET job/multi/job/feature%2Fx/api/json": {"builds": [{"number": 8, "building": True, "timestamp": 1767225600000}, {"number": 7, "result": "SUCCESS"}]},
        "GET job/site/api/json": {"builds": []},
        "POST job/site/build": (201, b""),
        "POST job/multi/job/feature%2Fx/build": (400, "<html>needs parameters"),
        "GET search/suggest": lambda query, _: {"suggestions": [{"name": query["query"], "url": "/jenkins/job/site/"}, {"name": "б/7"}]},
    }, lambda headers: headers.get("authorization") == basic)
    return site


JE_FORM = {"name": "Главный", "url": "https://ci.example/jenkins/", "username": "анна", "token": JE_TOKEN, "unsafeHttps": False}


def test_jenkins_servers(data):
    site = jenkins()
    with drive(data, "jenkins", site, [JE_TOKEN]) as port:
        session, view = port.open("jenkins")
        view = press(port, session, view, "Add Server")
        view = press(port, session, view, "Add Server", **{**JE_FORM, "name": "", "url": "ci.example"})
        assert set(k for k, f in fields(view).items() if f.get("error")) == {"name", "url"} and not site.asked
        view = press(port, session, view, "Add Server", **{**JE_FORM, "token": "wrong"})
        assert "did not accept your key" in toast(view, "failure") and fields(view)["name"]["defaultValue"] == "Главный"
        site.down = 503, "down"
        assert "503" in toast(press(port, session, view, "Add Server", **JE_FORM), "failure")
        site.down = None
        view = press(port, session, port.replies[-1], "Add Server", **JE_FORM)
        assert toast(view) and titles(view) == ["Главный"] and notes(row(view, "Главный")) == ["Jenkins 2.500"]
        press(port, session, view, "Open in Browser", "Главный")
        assert opened(port) == "https://ci.example/jenkins"

        form = press(port, session, view, "Update Server", "Главный")
        assert fields(form)["token"]["defaultValue"] == "" and fields(form)["username"]["defaultValue"] == "анна"
        asked = len(site.asked)
        view = press(port, session, form, "Update Server", **{**JE_FORM, "token": "", "url": "https://evil.example"})
        assert "token again" in fields(view)["token"]["error"] and len(site.asked) == asked, "The token goes to no other server"
        view = press(port, session, view, "Update Server", **{**JE_FORM, "token": "", "name": "CI", "unsafeHttps": True})
        assert titles(view) == ["CI"] and "Unsafe HTTPS" in notes(row(view, "CI"))

        refuses(port, session, view, "Delete Server", "CI", named=["CI"])
        view = press(port, session, view, "Delete Server", "CI")
        assert empty_view(view)["title"] == "No Jenkins Server"


def test_jenkins_jobs(data):
    site = jenkins()
    with drive(data, "jenkins", site, [JE_TOKEN]) as port:
        session, view = port.open("jenkins")
        view = press(port, session, press(port, session, view, "Add Server"), "Add Server", **JE_FORM)
        site.down = 500, "x"
        jobs = press(port, session, view, "Show Jobs", "Главный")
        assert "500" in dump(jobs)
        site.down = None
        jobs = press(port, session, jobs, "Refresh")
        assert titles(jobs) == ["Папка", "site", "multi"] and notes(row(jobs, "site")) == ["Failed"]
        press(port, session, jobs, "Copy URL", "Папка")
        assert unquote(copied(port)) == "https://ci.example/jenkins/job/Папка/"
        jobs, sent = guarded(port, site, session, jobs, "Build Job", "site", named=["site"])
        assert sent[:2] == ("POST", "job/site/build")
        assert "has not been built" in dump(press(port, session, jobs, "Show Builds", "site"))
        jobs = back(port, session, port.replies[-1])
        view = press(port, session, jobs, "Show Jobs", "multi")
        assert titles(view) == ["feature/x"] and notes(row(view, "feature/x")) == ["Building"]
        assert "needs parameters" in toast(press(port, session, view, "Build Job", "feature/x"), "failure")
        view = press(port, session, port.replies[-1], "Show Builds", "feature/x")
        assert titles(view) == ["#8", "#7"] and notes(row(view, "#7")) == ["Success"]
        press(port, session, view, "Open Console Output", "#8")
        assert opened(port) == "https://ci.example/jenkins/job/multi/job/feature%252Fx/8/console"
        session, view = port.open("jenkins")
        view = press(port, session, view, "Search This Server", "Главный")
        assert empty_view(view)["title"] == "Search Jenkins"
        view = port.search(session, "сайт")
        assert titles(view) == ["сайт", "б/7"]
        press(port, session, view, "Open in Browser", "сайт")
        assert opened(port) == "https://ci.example/jenkins/job/site/"
        press(port, session, view, "Open in Browser", "б/7")
        assert unquote(opened(port)) == "https://ci.example/jenkins/search/?q=б/7"


# --- New Relic ----------------------------------------------------------------------------------

NR_TOKEN = "NRAK-secret-1"


def new_relic(host="api.newrelic.com"):
    shop = {"name": "Магазин", "guid": "g1", "entityType": "APM_APPLICATION_ENTITY", "alertSeverity": "CRITICAL", "reporting": True,
            "permalink": "https://one.newrelic.com/x", "apmSummary": {"errorRate": 0.05, "responseTimeAverage": 0.2, "throughput": 30}}
    board = {"name": "Board", "guid": "g2", "entityType": "DASHBOARD_ENTITY", "permalink": "https://one.newrelic.com/y"}
    odd = {"name": "Key", "guid": "g3", "entityType": "SECURE_CREDENTIAL_ENTITY"}

    def search(_, body):
        assert "$search" in body["query"]
        asked = body["variables"]
        rows = [odd, board, shop] if not asked["cursor"] else [{**board, "guid": "g4", "name": "Last"}]
        if "зз" in asked["search"] or "🚀" in asked["search"]:
            rows = []
        return {"data": {"actor": {"entitySearch": {"results": {"entities": rows, "nextCursor": None if asked["cursor"] else "c1"}}}}}

    return Site(host + "/", {"POST graphql": search}, lambda headers: headers.get("api-key") == NR_TOKEN)


def test_new_relic(data):
    needs_setup(data / "a", "new-relic", "index", "user API key")
    site = new_relic()
    with drive(data / "b", "new-relic", site, [NR_TOKEN]) as port:
        site.down = 503, "x"
        session, view = port.open("index", preferences={"apiKey": NR_TOKEN})
        assert "503" in dump(view)
        for body, said in [({"errors": [{"message": f"Invalid Api-Key {NR_TOKEN}"}]}, "did not accept your key"),
                           ({"errors": [{"message": "Сбой"}], "data": None}, "New Relic said: Сбой"), ("<html>", "could not be read"), ([], "not a list")]:
            site.down = 200, body
            view = press(port, session, view, "Refresh")
            assert said in dump(view), (said, view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view)[-2:] == ["Магазин", "Board"] and "APM & Services" in titles(view)
        assert notes(row(view, "Магазин")) == ["5% errors, 200 ms, 30 rpm", "Critical"]
        press(port, session, view, "Open in New Relic", "Магазин")
        assert opened(port) == "https://one.newrelic.com/x"
        press(port, session, view, "Open in New Relic", "Infrastructure Hosts")
        assert unquote(opened(port)) == "https://one.newrelic.com/nr1-core?filters=(domain='INFRA' AND type='HOST')"
        assert titles(more(port, session))[-1] == "Last"
        view = port.search(session, "it's")
        assert "LIKE 'it\\'s'" in site.writes[-1][3]["variables"]["search"]
        assert empty_view(port.search(session, "зз"))["title"] == "No Matches"
        assert "Logs" in titles(port.search(session, "log"))
    with drive(data / "c", "new-relic", new_relic("api.eu.newrelic.com"), [NR_TOKEN]) as port:
        session, view = port.open("index", preferences={"apiKey": NR_TOKEN, "region": "EU"})
        press(port, session, view, "Open in New Relic", "Logs")
        assert opened(port) == "https://one.eu.newrelic.com/logger" and "Магазин" in titles(view)


# --- Opsgenie -----------------------------------------------------------------------------------

OG_TOKEN = "opsgenie-secret-1"
OG = {"apiKey": OG_TOKEN, "username": "анна", "url": "https://team.app.opsgenie.com/"}


def opsgenie():
    alert = {"id": "x1", "message": "Диск полон", "status": "open", "acknowledged": False, "snoozed": False, "tags": ["db"], "createdAt": ago(hours=1), "priority": "P1"}

    def alerts(query, _):
        if query["query"] not in ("status: open", ""):
            return {"data": [], "paging": {}}
        first = query["offset"] == "0"
        return {"data": [alert if first else {**alert, "id": "x2", "message": "Второй", "status": "closed"}], "paging": {"next": "https://api/x"} if first else {}}

    accepted = 202, {"result": "Request will be processed"}
    return Site("api.eu.opsgenie.com/", {
        "GET v2/alerts": alerts,
        "GET v1/incidents": {"data": [{"id": "i1", "message": "Авария", "status": "open", "tags": [], "createdAt": ago(hours=1), "priority": "P2"}], "paging": {}},
        **{f"POST v2/alerts/x1/{verb}": accepted for verb in ("acknowledge", "unacknowledge", "close", "snooze")},
    }, lambda headers: headers.get("authorization") == f"GenieKey {OG_TOKEN}")


def test_opsgenie(data):
    needs_setup(data / "a", "opsgenie", "alerts", "API key", {"url": "https://team.app.opsgenie.com"})
    needs_setup(data / "b", "opsgenie", "incidents", "starting with http", {**OG, "url": "team"})
    fails_and_recovers(data / "c", "opsgenie", opsgenie(), "alerts", OG, "Диск полон", OG_TOKEN)
    site = opsgenie()
    with drive(data / "d", "opsgenie", site, [OG_TOKEN]) as port:
        session, view = port.open("alerts", preferences=OG)
        assert props(view)["searchText"] == "status: open" and row(view, "Диск полон")["subtitle"] == "Open"
        press(port, session, view, "Open in Browser", "Диск полон")
        assert opened(port) == "https://team.app.opsgenie.com/alert/detail/x1/details"
        view, sent = guarded(port, site, session, view, "Acknowledge", "Диск полон", named=["Диск полон"])
        assert sent[1] == "v2/alerts/x1/acknowledge" and sent[3]["user"] == "анна"
        assert row(view, "Диск полон")["subtitle"] == "Acknowledged"
        view, sent = guarded(port, site, session, view, "Unacknowledge", "Диск полон")
        port.say["response"] = 1
        view = press(port, session, view, "Snooze for 1 Day", "Диск полон")
        end = datetime.fromisoformat(site.writes[-1][3]["endTime"].replace("Z", "+00:00"))
        assert timedelta(hours=23) < end - datetime.now(timezone.utc) < timedelta(hours=25)
        assert row(view, "Диск полон")["subtitle"] == "Snoozed"
        view, _ = guarded(port, site, session, view, "Close Alert", "Диск полон")
        assert row(view, "Диск полон")["subtitle"] == "Closed"
        assert titles(more(port, session)) == ["Диск полон", "Второй"]
        view = port.search(session, "tag: нет")
        assert "No Alerts Found" in dump(view)
        assert titles(press(port, session, view, "Show All Alerts")) == ["Диск полон"] and site.asked[-1][1]["query"] == ""
        session, view = port.open("incidents", preferences=OG)
        press(port, session, view, "Open in Browser", "Авария")
        assert opened(port) == "https://team.app.opsgenie.com/incident/detail/i1/details"


# --- PagerDuty ----------------------------------------------------------------------------------

PD_TOKEN = "pagerduty-secret-1"


def pagerduty():
    def incidents(query, _):
        wanted = query["statuses[]"].split(",")
        rows = [{"id": "I1", "incident_number": 41, "title": "База лежит", "status": "triggered", "urgency": "high", "created_at": ago(minutes=5),
                 "html_url": "https://team.pagerduty.com/incidents/I1", "service": {"summary": "db"}},
                {"id": "I2", "incident_number": 40, "title": "Old", "status": "resolved", "created_at": ago(days=1), "html_url": "https://team.pagerduty.com/incidents/I2"}]
        if query["offset"] != "0":
            return {"incidents": [{**rows[1], "id": "I3", "title": "Older", "incident_number": 39}], "more": False}
        return {"incidents": [r for r in rows if r["status"] in wanted], "more": len(wanted) == 3}

    policy = {"id": "E1", "summary": "Дежурные", "html_url": "https://team.pagerduty.com/escalation_policies/E1"}
    shift = {"escalation_policy": policy, "schedule": {"id": "S1", "summary": "Ночь", "html_url": "https://team.pagerduty.com/schedules/S1"}}
    return Site("api.pagerduty.com/", {
        "GET incidents": incidents,
        "GET users/me": {"user": {"id": "U1", "email": "anna@example.com"}},
        "GET oncalls": {"oncalls": [{**shift, "start": ago(hours=1), "end": ago(hours=-2)}, {**shift, "start": ago(days=-3), "end": ago(days=-4)},
                                    {"escalation_policy": {**policy, "id": "E2", "summary": "Всегда"}, "schedule": None, "start": None, "end": None}]},
        "POST incidents/I1/notes": (201, {"note": {}}),
        "PUT incidents/I1": {"incident": {}},
    }, lambda headers: headers.get("authorization") == f"Token token={PD_TOKEN}" and "version=2" in headers.get("accept", ""))


def test_pagerduty(data):
    preferences = {"apiKey": PD_TOKEN}
    needs_setup(data / "a", "pagerduty", "index", "user API token")
    fails_and_recovers(data / "b", "pagerduty", pagerduty(), "index", preferences, "База лежит", PD_TOKEN)
    fails_and_recovers(data / "c", "pagerduty", pagerduty(), "oncall-shifts", preferences, "Ночь", PD_TOKEN)
    site = pagerduty()
    with drive(data / "d", "pagerduty", site, [PD_TOKEN]) as port:
        session, view = port.open("index", preferences=preferences)
        assert titles(view) == ["#41: База лежит", "#40: Old"]
        view = more(port, session)
        assert titles(view)[-1] == "#39: Older"
        press(port, session, view, "Open Incident in Browser", "#40: Old")
        assert opened(port).endswith("/I2")
        view = choose(port, session, view, "resolved")
        assert titles(view) == ["#40: Old"]
        view = choose(port, session, view, "all")
        _, sent = guarded(port, site, session, view, "Acknowledge Incident", "#41: База лежит", named=["База лежит"])
        assert sent == ("PUT", "incidents/I1", {}, {"incident": {"type": "incident", "status": "acknowledged"}})
        assert site.headers["from"] == "anna@example.com"

        form = press(port, session, port.replies[-1], "Resolve Incident", "#41: База лежит")
        put, site.table["PUT incidents/I1"] = site.table["PUT incidents/I1"], (500, "x")
        view = press(port, session, form, "Resolve Incident", note="Починили")
        assert "500" in toast(view, "failure")
        site.table["PUT incidents/I1"] = put
        view = press(port, session, view, "Resolve Incident", note="Починили")
        assert "resolved" in toast(view) and titles(view)[0] == "#41: База лежит"
        notes_ = [w for w in site.writes if w[1].endswith("/notes")]
        assert [n[3] for n in notes_] == [{"note": {"content": "Починили"}}], "The note is sent once"

        session, view = port.open("my-incidents", preferences=preferences)
        assert site.asked[-1][1]["user_ids[]"] == "U1" and "since" in site.asked[-1][1]
        assert titles(view) == ["#41: База лежит", "#40: Old"]
        assert titles(port.search(session, "db")) == ["#41: База лежит"]
        session, view = port.open("oncall-shifts", preferences=preferences)
        assert titles(view, "List.Section") == ["On Call Now", "Next 30 Days"] and titles(view) == ["No Schedule", "Ночь", "Ночь"]
        assert row(view, "No Schedule")["subtitle"] == "Always on call" and "left)" in row(view, "Ночь")["subtitle"]
        press(port, session, view, "Copy Shift Details", "Ночь")
        assert "Escalation policies: Дежурные" in copied(port)
        press(port, session, view, "Open Дежурные", "Ночь")
        assert opened(port).endswith("/E1")


# --- Pagespeed ----------------------------------------------------------------------------------

def test_pagespeed(data):
    site = Site("page-speed.dev/api/run/", {
        "GET example.com": {"performance": 97.4, "accessibility": 71, "bestPractices": 30, "seo": 100},
        "GET other.com": {"performance": 50, "accessibility": 50, "bestPractices": 50, "seo": None},
        "GET bad.com": (422, {"message": "Invalid domain"}), "GET odd.com": {"message": "x"}, "GET html.com": (200, "<html>")})
    with drive(data, "pagespeed", site) as port:
        session, view = port.open("form")
        assert "Enter a domain" in toast(press(port, session, view, "Run Report", domainField="localhost"), "failure") and not site.asked
        for name, said in [("bad.com", "cannot test"), ("odd.com", "no scores"), ("html.com", "could not be read"), ("gone.com", "could not find")]:
            view = press(port, session, port.replies[-1], "Run Report", domainField=name)
            assert said in toast(view, "failure") and fields(view)["domainField"]["defaultValue"] == name
        site.down = 503, "x"
        view = press(port, session, view, "Run Report", domainField="example.com")
        assert "503" in toast(view, "failure") and "settings" not in toast(view, "failure")
        site.down = None
        view = press(port, session, view, "Run Report", domainField="https://Example.com/путь")
        assert notes(row(view, "example.com"))[:4] == ["Performance 97", "Accessibility 71", "Best Practices 30", "SEO 100"]
        press(port, session, view, "Open in Page-Speed.dev", "example.com")
        assert opened(port) == "https://page-speed.dev/example.com"
        press(port, session, view, "Open Website", "example.com")
        assert opened(port) == "https://example.com/"
        session, view = port.open("pagespeed")
        view = press(port, session, press(port, session, view, "Run New Report", "example.com"), "Run Report", domainField="other.com")
        assert titles(view) == ["other.com", "example.com"] and "SEO –" in notes(row(view, "other.com"))
        view = press(port, session, view, "Run Again", "example.com")
        assert titles(view) == ["example.com", "other.com"]
        refuses(port, session, view, "Remove Report", "other.com", named=["other.com"])
        assert titles(press(port, session, view, "Remove Report", "other.com")) == ["example.com"]


# --- Redis --------------------------------------------------------------------------------------

@contextmanager
def redis_server(password="redis-secret-1"):
    """Speaks enough of the Redis protocol for one client after the other."""
    server = socket.create_server(("127.0.0.1", 0))
    seen, waiting = [], []

    def talk(client):
        stream, known = client.makefile("rb"), not password
        while head := stream.readline():
            words = []
            for _ in range(int(head[1:])):
                size = int(stream.readline()[1:])
                words.append(stream.read(size + 2)[:-2].decode())
            seen.append(words)
            name = words[0].upper()
            if name == "AUTH":
                known = words[-1] == password
                reply = "+OK\r\n" if known else "-WRONGPASS invalid username-password pair\r\n"
            elif not known:
                reply = "-NOAUTH Authentication required.\r\n"
            elif name == "GET":
                reply = f"${len(words[1].encode())}\r\n{words[1]}\r\n"
            elif name == "KEYS":
                reply = "*2\r\n$1\r\na\r\n*1\r\n:7\r\n"
            elif name == "HANG":
                waiting.append(client)
                return
            elif name == "WHAT":
                reply = f"-ERR unknown command, with args beginning with: '{password}'\r\n"
            else:
                reply = "+OK\r\n"
            client.sendall(reply.encode())
        client.close()

    def serve():
        while True:
            try:
                client, _ = server.accept()
            except OSError:
                return
            Thread(target=talk, args=(client,), daemon=True).start()

    Thread(target=serve, daemon=True).start()
    try:
        yield str(server.getsockname()[1]), seen
    finally:
        server.close()
        for client in waiting:
            client.close()


def test_redis_run_command(data):
    with redis_server() as (port_number, seen), drive(data, "redis", Site("", {}), ["redis-secret-1", "new-pass-9"]) as port:
        server = {"host": "127.0.0.1", "port": port_number, "database": "2", "password": "redis-secret-1"}
        session, view = port.open("run-command", preferences=server)
        assert "Enter a command" in toast(press(port, session, view, "Run Command", args=" \n "), "failure") and not seen
        view = press(port, session, port.replies[-1], "Run Command", args='get "мой ключ 🚀"')
        assert seen == [["AUTH", "redis-secret-1"], ["SELECT", "2"], ["get", "мой ключ 🚀"]]
        assert "мой ключ 🚀" in props(view)["markdown"].split("## Result")[1]
        press(port, session, view, "Copy Result")
        assert copied(port) == "мой ключ 🚀"
        form = press(port, session, view, "Edit Command")
        assert fields(form)["args"]["defaultValue"] == 'get "мой ключ 🚀"'
        view = press(port, session, form, "Run Command", args="KEYS\n*")
        assert "1) a\n2) 1) (integer) 7" in props(view)["markdown"]
        form = back(port, session, view)
        count = len(seen)
        refuses(port, session, form, "Run Command", args="flushall", named=["flushall", "127.0.0.1"])
        assert len(seen) == count
        view = press(port, session, form, "Run Command", args="flushall")
        assert [w for w in seen if w[0] == "flushall"] == [["flushall"]]
        view = press(port, session, back(port, session, view), "Run Command", args="CONFIG SET requirepass new-pass-9")
        assert "CONFIG SET ***" in props(view)["markdown"] and fields(back(port, session, view))["args"]["defaultValue"] == ""
        assert "with: '***'" in toast(press(port, session, port.replies[-1], "Run Command", args="WHAT"), "failure")
        assert "within 10 seconds" in toast(press(port, session, port.replies[-1], "Run Command", args="HANG"), "failure")
        session, view = port.open("run-command", preferences={**server, "password": ""})
        assert "NOAUTH" in toast(press(port, session, view, "Run Command", args="GET a"), "failure")
        session, view = port.open("run-command", preferences={**server, "port": "99999"})
        assert "65535" in toast(press(port, session, view, "Run Command", args="GET a"), "failure")
    with socket.create_server(("127.0.0.1", 0)) as closed:
        free = str(closed.getsockname()[1])
    with drive(data, "redis", Site("", {})) as port:
        session, view = port.open("run-command", preferences={"host": "127.0.0.1", "port": free})
        assert "Nothing answers at 127.0.0.1" in toast(press(port, session, view, "Run Command", args="GET a"), "failure")
        press(port, session, port.replies[-1], "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"


def test_redis_reference(data):
    def article(name, group, about):
        return (f'<article data-name="{name}" data-group="{group}" data-deprecated=""><h1>{name}</h1><p> {about} </p>'
                f'<a data-card-link href="/docs/latest/commands/{name.lower()}/"></a></article>')

    page = ('<select><option value="string" data-kind="core">String</option></select>'
            + article("GETDEL", "string", "Удаляет") + article("GET", "string", "Читает") + article("Overview", "", "x"))
    down = [(503, "x")]
    asked = []

    def serve(method, host, path, *_):
        asked.append(path)
        if down:
            return down[0]
        if path.endswith("/get/index.html.md"):
            return 200, "# GET\n\n```json metadata\n{}\n```\n\nGet `key`. See [SET](/docs/set/)."
        return (200, page) if path == "/docs/latest/commands/" else (404, "no")

    with drive(data, "redis", serve) as port:
        session, view = port.open("index")
        assert "503" in dump(view)
        down[0] = 200, "<html>nothing"
        view = press(port, session, view, "Refresh")
        assert "could not be read" in dump(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["GETDEL", "GET"] and notes(row(view, "GET")) == ["String", "Core"]
        assert titles(port.search(session, "get")) == ["GET", "GETDEL"], "The exact name comes first"
        view = port.search(session, "ЧИТАЕТ")
        press(port, session, view, "Open in Browser", "GET")
        assert opened(port) == "https://redis.io/docs/latest/commands/get/"
        doc = press(port, session, view, "Read Documentation", "GET")
        assert "[SET](https://redis.io/docs/set/)" in props(doc)["markdown"] and "metadata" not in props(doc)["markdown"]
        back(port, session, doc)
        view = press(port, session, port.search(session, ""), "Reload Command List")
        assert "2 commands" in toast(view)
        doc = press(port, session, port.search(session, ""), "Read Documentation", "GETDEL")
        assert "could not find" in dump(doc)
    count = len(asked)
    with drive(data, "redis", serve) as port:
        assert titles(port.open("index")[1]) == ["GETDEL", "GET"] and len(asked) == count, "The list is kept"


# --- Sentry -------------------------------------------------------------------------------------

SE_TOKEN = "sentry-secret-1"
SE = {"token": SE_TOKEN, "url": "https://sentry.example/"}


def sentry(host="sentry.example"):
    org = {"slug": "acme", "name": "Acme"}
    issue = {"id": "77", "title": "TypeError: нет *данных*", "shortId": "SHOP-1", "level": "error", "culprit": "cart", "count": "1234", "userCount": 3,
             "lastSeen": ago(minutes=5), "firstSeen": ago(days=2), "permalink": "https://sentry.example/i/77", "project": {"id": "1"},
             "assignedTo": {"name": "Анна"}}

    def link(cursor, results="true"):
        return {"Link": f'<https://evil.example/?cursor={cursor}>; rel="next"; results="{results}"; cursor="{cursor}"'}

    def issues(query, _):
        assert query["query"] == "is:unresolved"
        if query.get("cursor") == "0:100:0":
            return 200, [{**issue, "id": "78", "title": "Last"}], link("x", "false")
        return 200, [issue], link("0:100:0")

    release = {"version": "shop@1.2.0", "shortVersion": "1.2.0", "dateCreated": ago(days=1), "dateReleased": None, "newGroups": 2,
               "projects": [{"slug": "shop", "healthData": {"crashFreeSessions": 97.123}}]}
    event = {"tags": [{"key": "browser", "value": "Firefox"}], "entries": [{"type": "exception", "data": {"values": [
        {"type": "TypeError", "value": "нет", "stacktrace": {"frames": [{"function": "корзина", "filename": "cart.js", "lineNo": 7, "inApp": True}]}}]}}]}
    return Site(host + "/api/0/", {
        "GET projects/": [{"id": "1", "slug": "shop", "organization": org}, {"id": "2", "slug": "api", "organization": org}],
        "GET projects/acme/shop/issues/": issues,
        "GET projects/acme/api/issues/": [],
        "GET issues/77/": issue,
        "GET issues/77/events/latest/": event,
        "GET issues/78/": {**issue, "id": "78"},
        "GET organizations/acme/users/": [{"id": "9", "name": "Борис", "email": "b@example.com", "user": {"id": "90"}}, {"id": "8", "name": "Invited", "user": None}],
        "PUT issues/77/": issue,
        "GET organizations/acme/releases/": lambda query, _: [release] if query["project"] == "1" and query["health"] == "1" else [],
    }, bearer(SE_TOKEN))


def test_sentry_trouble(data):
    needs_setup(data / "a", "sentry", "index", "auth token")
    fails_and_recovers(data / "b", "sentry", sentry(), "index", {**SE}, "acme/shop", SE_TOKEN)
    site = sentry()
    with drive(data / "c", "sentry", site, [SE_TOKEN]) as port:
        site.down = 403, {"detail": "You do not have permission"}
        session, view = port.open("releases", preferences=SE)
        assert "event:write, project:read and org:read" in dump(view)
        press(port, session, view, "Open Token Settings")
        assert opened(port) == "https://sentry.example/settings/account/api/auth-tokens/"


def test_sentry_issues(data):
    site = sentry()
    with drive(data, "sentry", site, [SE_TOKEN]) as port:
        session, view = port.open("index", preferences=SE)
        assert empty_view(view)["title"] == "No Unresolved Issues", "The first project is api"
        view = choose(port, session, view, "https://sentry.example acme/shop")
        title = "TypeError: нет *данных*"
        assert titles(view) == [title] and notes(row(view, title)) == ["Анна", "1.2K events", "3 users", "5 minutes ago"]
        view = more(port, session)
        assert titles(view) == [title, "Last"] and not props(view)["pagination"]["hasMore"]
        assert titles(port.search(session, "shop-1 анна")) == [title, "Last"]
        view = port.search(session, "")
        press(port, session, view, "Copy Short ID", title)
        assert copied(port) == "SHOP-1"
        details = press(port, session, view, "Show Details", title)
        assert "корзина _(cart.js:7)_" in markdown(details) and "\\*данных\\*" in props(details)["markdown"]
        facts = pairs(details["root"]["metadata"])
        assert (facts["Assignee"], facts["browser"], facts["Events"]) == ("Анна", "Firefox", "1.2K")
        view = back(port, session, details)
        assert "Show Details" in [a["title"] for a in view["actions"]]
        assert "Exception" not in markdown(press(port, session, view, "Show Details", "Last")), "No event is left"
        view = back(port, session, port.replies[-1])
        people = press(port, session, view, "Assign To…", title)
        assert titles(people) == ["Борис"]
        view, sent = guarded(port, site, session, people, "Assign Issue", "Борис", named=["Борис", "SHOP-1"])
        assert sent == ("PUT", "issues/77/", {}, {"assignedTo": "90"}) and titles(view) == [title]
        session, view = port.open("releases", preferences=SE)
        assert titles(view) == ["1.2.0"] and notes(row(view, "1.2.0"))[:2] == ["2 new issues", "97.12% crash-free"], "The project is remembered"
        press(port, session, view, "Open in Browser", "1.2.0")
        assert opened(port) == "https://sentry.example/organizations/acme/releases/shop%401.2.0/?project=1"
        press(port, session, view, "Copy Version", "1.2.0")
        assert copied(port) == "shop@1.2.0"


def test_sentry_cloud_asks_both_regions(data):
    eu = sentry("de.sentry.io")
    with drive(data, "sentry", lambda *call: eu(*call) if call[1] == "de.sentry.io" else (401, {"detail": "Invalid token"}), [SE_TOKEN]) as port:
        session, view = port.open("index", preferences={"token": SE_TOKEN})
        choices = [o["props"]["title"] for o in props(view)["searchBarAccessory"]["children"]]
        assert choices == ["acme/api", "acme/shop"]
        assert titles(choose(port, session, view, "https://de.sentry.io acme/shop")) == ["TypeError: нет *данных*"]


# --- Uptime Kuma --------------------------------------------------------------------------------

class Kuma:
    """Socket.IO over long polling, as Uptime Kuma speaks it."""

    def __init__(self, token="kuma-token-1"):
        self.token, self.down, self.refuse, self.open = token, None, False, True
        self.queues, self.emitted, self.count = {}, [], 0
        self.active = {1: True, 2: True}

    def __call__(self, method, host, path, query, headers, body):
        assert (host, path) == ("kuma.example", "/up/socket.io/"), (host, path)
        query = dict(parse_qsl(query))
        assert query["EIO"] == "4" and query["transport"] == "polling"
        if self.down:
            return self.down
        if "sid" not in query:
            self.count += 1
            key = f"s{self.count}"
            self.queues[key] = Queue()
            return 200, "0" + json.dumps({"sid": key, "upgrades": ["websocket"], "pingInterval": 25000, "pingTimeout": 20000})
        queue = self.queues[query["sid"]]
        if method == "POST":
            for packet in body.decode().split("\x1e"):
                self.take(queue, packet)
            return 200, "ok"
        packets = [queue.get(timeout=20)]
        while True:
            try:
                packets.append(queue.get_nowait())
            except Empty:
                return 200, "\x1e".join(packets)

    def take(self, queue, packet):
        if packet == "40":
            queue.put('40{"sid":"x"}')
            queue.put("2")
            queue.put('42["loginRequired"]' if self.open else '42["autoLogin"]')
            if not self.open:
                self.fill(queue)
        elif packet.startswith("42"):
            at = packet.index("[")
            number, (name, *args) = packet[2:at], json.loads(packet[at:])
            self.emitted.append((name, args))
            queue.put(f"43{number}[{json.dumps(self.answer(queue, name, args))}]")

    def answer(self, queue, name, args):
        if name == "login":
            if args[0]["password"] != "kuma-pass-1":
                return {"ok": False, "msg": "authIncorrectCreds", "msgi18n": True}
            if not args[0]["token"]:
                return {"tokenRequired": True}
            return {"ok": True, "token": self.token} if args[0]["token"] == "123456" else {"ok": False, "msg": "authInvalidToken"}
        if name == "loginByToken":
            if args != [self.token] or self.refuse:
                return {"ok": False, "msg": "authInvalidToken", "msgi18n": True}
            self.fill(queue)
            return {"ok": True}
        self.active[args[0]] = name == "resumeMonitor"
        return {"ok": True, "msg": "Paused Successfully."}

    def fill(self, queue):
        def event(*parts):
            queue.put("42" + json.dumps(parts, ensure_ascii=False))

        event("monitorList", {
            "1": {"id": 1, "name": "Сайт", "url": "https://shop.example", "type": "http", "active": self.active[1], "tags": [{"name": "prod", "value": "eu"}]},
            "2": {"id": 2, "name": "db", "url": "https://", "type": "ping", "active": self.active[2], "tags": []}})
        for key, status in [("1", 1), ("2", 0)]:
            event("heartbeatList", key, [{"status": 1, "ping": 10}, {"status": status, "ping": 25, "time": "2026-01-01 10:00:00.000", "msg": "200 - OK"}], True)
            event("avgPing", int(key), 21.6)
            event("uptime", int(key), 24, 1)
            event("uptime", int(key), 720, 0.99556)


KU_FORM = {"kuma_url": "https://kuma.example/up/", "kuma_username": "anna", "kuma_password": "kuma-pass-1", "kuma_2fa": "123456"}


def test_uptime_kuma(data):
    site = Kuma()
    with drive(data, "uptime-kuma", site, ["kuma-token-1", "kuma-pass-1"]) as port:
        session, view = port.open("index")
        view = press(port, session, view, "Log In", kuma_url="kuma", kuma_username="", kuma_password="x", kuma_2fa="")
        assert set(k for k, f in fields(view).items() if f.get("error")) == {"kuma_url", "kuma_username"} and not site.count
        site.down = 404, "nothing"
        view = press(port, session, view, "Log In", **KU_FORM)
        assert "no Uptime Kuma" in fields(view)["kuma_url"]["error"]
        site.down = None
        view = press(port, session, view, "Log In", **{**KU_FORM, "kuma_password": "wrong"})
        assert "password is wrong" in toast(view, "failure")
        view = press(port, session, view, "Log In", **{**KU_FORM, "kuma_2fa": ""})
        assert "authenticator" in fields(view)["kuma_2fa"]["error"] and fields(view)["kuma_username"]["defaultValue"] == "anna"
        view = press(port, session, view, "Log In", **KU_FORM)
        assert titles(view) == ["db", "Сайт"] and view["refreshMs"] == 30000
        assert notes(row(view, "Сайт")) == ["22 ms (average) / 25 ms (last)", "100.00% (24 h) / 99.56% (30 d)", "🟩🟩"]
        assert row(view, "db")["subtitle"] == "Down"
        press(port, session, view, "Open in Uptime Kuma", "db")
        assert opened(port) == "https://kuma.example/up/dashboard/2"
        press(port, session, view, "Open Monitored Page", "Сайт")
        assert opened(port) == "https://shop.example/"
        assert titles(choose(port, session, view, "down")) == ["db"]
        view = choose(port, session, port.replies[-1], "all")

        details = press(port, session, view, "Show Details", "Сайт")
        assert notes(row(details, "Tags")) == ["prod: eu"] and notes(row(details, "Average Response")) == ["22 ms"]
        press(port, session, details, "Copy Message", "Message")
        assert copied(port) == "200 - OK"
        assert port.refresh(session)["mode"] == "unchanged", "Nothing new"
        view = back(port, session, details)

        refuses(port, session, view, "Pause Monitor", "Сайт", named=["Сайт"])
        assert not [e for e in site.emitted if e[0] == "pauseMonitor"]
        view = press(port, session, view, "Pause Monitor", "Сайт")
        assert [e for e in site.emitted if e[0] == "pauseMonitor"] == [("pauseMonitor", [1])]
        assert row(view, "Сайт")["subtitle"] == "Paused" and toast(view)
        site.active[1] = True
        assert row(port.refresh(session), "Сайт")["subtitle"] == "Up"
        site.down = 502, "bad"
        assert port.refresh(session)["mode"] == "unchanged", "A failed refresh keeps the list"
        view = press(port, session, port.replies[-3], "Refresh", "db")
        assert "HTTP 502" in dump(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        site.refuse = True
        view = press(port, session, view, "Refresh", "db")
        assert "no longer valid" in dump(view)
        login = press(port, session, view, "Log In")
        site.refuse = False
        view = press(port, session, login, "Log In", **KU_FORM)
        assert titles(view) == ["db", "Сайт"]
        refuses(port, session, view, "Log Out", "db")
        view = press(port, session, view, "Log Out", "db")
        assert "kuma_url" in fields(view)
        assert "kuma_url" in fields(port.open("index")[1]), "The login is gone"


def test_uptime_kuma_without_login(data):
    site = Kuma()
    empty = {"kuma_url": "http://kuma.example/up", "kuma_username": "", "kuma_password": "", "kuma_2fa": ""}
    with drive(data, "uptime-kuma", site) as port:
        session, view = port.open("index")
        view = press(port, session, view, "Log In", **empty)
        assert "needs a user name" in toast(view, "failure")
        site.open = False
        view = press(port, session, view, "Log In", **empty)
        assert titles(view) == ["db", "Сайт"] and not site.emitted
        view = press(port, session, view, "Pause Monitor", "db")
        assert site.emitted == [("pauseMonitor", [2])]
        assert titles(press(port, session, view, "Resume Monitor", "db")) == ["db", "Сайт"] and site.active[2]


# --- Web Audit ----------------------------------------------------------------------------------

AUDIT = """<!doctype html><html lang="ru"><head><meta charset="utf-8"><title>Магазин &amp; Ко</title>
<meta content="Всё *для* дома" name="description"><meta name="viewport" content="width=device-width">
<meta property="og:image" content="/cover (1).png"></head><body><h1>Один</h1><h3>Три</h3><p>a<p>b<a href=/>c</a>
<img src=a.png><img src=b.png alt=""><script>var x = "<p>";</script></body></html>"""


def test_web_audit(data):
    pages = {"/": (200, AUDIT, {"Content-Type": "text/html"}), "/robots.txt": (200, "User-agent: *\nDisallow: /", {"Content-Type": "text/plain"}),
             "/file": (200, b"%PDF", {"Content-Type": "application/pdf"})}
    down = [(503, "x")]

    def serve(method, host, path, *_):
        assert host == "shop.example" or host == "xn--e1afmkfd.xn--p1ai", host
        return down[0] if down else pages.get(path, (404, "no"))

    with drive(data, "web-audit", serve) as port:
        session, view = port.open("analyze", arguments={"url": "shop.example"})
        assert "HTTP 503" in dump(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        shown = markdown(view)
        # Headings skip a level, one picture has no description, robots.txt closes the site.
        assert "# SEO Score: 50%" in shown and shown.count("✅") == 3, shown
        for line in ["❌ The headings skip a level", "❌ 1 of 2 images", "✅ Title, description and viewport", "❌ robots.txt keeps", "✅ Search engines may list"]:
            assert line in shown, (line, shown)
        facts = pairs(view["root"]["metadata"])
        assert (facts["Page Title"], facts["Description"], facts["Language"]) == ("Магазин & Ко", "Всё *для* дома", "ru")
        view = press(port, session, view, "Show Tips")
        assert "an h3 belongs under an h2" in markdown(view)
        view = press(port, session, view, "Hide Tips")
        assert "h3 belongs" not in markdown(view)
        press(port, session, view, "Open Site")
        assert opened(port) == "https://shop.example/"
        press(port, session, view, "Copy Page Description")
        assert copied(port) == "Всё *для* дома"
        form = press(port, session, view, "Try Another Address")
        assert "Enter the address" in toast(press(port, session, form, "Load Page", url="нет"), "failure")
        view = press(port, session, port.replies[-1], "Load Page", url="https://пример.рф")
        assert "SEO Score" in markdown(view)

        session, view = port.open("info", arguments={"url": "http://shop.example/"})
        assert "![Preview](http://shop.example/cover%20%281%29.png)" in props(view)["markdown"]
        for line in ["**Headings:** 2", "**Paragraphs:** 2", "**Links:** 1", "**Images:** 2", "**Scripts:** 1"]:
            assert line in markdown(view), markdown(view)
        for url, said in [("shop.example/gone", "HTTP 404"), ("shop.example/file", "leads to a file"), ("file:///c", "not the address"), ("", "not the address")]:
            assert said in dump(port.open("info", arguments={"url": url})[1]), url


# --- All together -------------------------------------------------------------------------------

def test_endless_input_is_cut(data):
    """Searches and form fields may hold anything, of any length."""
    long = "🚀жё\n" * 20_000
    for at, (slug, site, command, preferences) in enumerate([
            ("bitrise", bitrise(), "builds", BI), ("circle-ci", circle(), "command-project-search", {"apiKey": CC_TOKEN}),
            ("dig", Site("", {}), "index", None), ("grafana", grafana(), "searchDashboards", GR), ("new-relic", new_relic(), "index", {"apiKey": NR_TOKEN}),
            ("opsgenie", opsgenie(), "alerts", OG), ("pagerduty", pagerduty(), "index", {"apiKey": PD_TOKEN}), ("sentry", sentry(), "index", SE)]):
        with drive(data / str(at), slug, site) as port:
            session, _ = port.open(command, preferences=preferences)
            view = port.search(session, long)
            assert "EmptyView" in dump(view) and len(dump(view)) < 5000, (slug, dump(view)[:500])
            port.search(session, "")
    with drive(data / "form", "pagespeed", Site("", {})) as port:
        session, view = port.open("form")
        assert "Enter a domain" in toast(press(port, session, view, "Run Report", domainField=long), "failure")
    with drive(data / "address", "web-audit", Site("", {})) as port:
        assert "not the address" in dump(port.open("analyze", arguments={"url": long})[1])


if __name__ == "__main__":
    run(globals())
