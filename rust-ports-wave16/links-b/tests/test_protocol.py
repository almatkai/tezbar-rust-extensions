"""Protocol tests for the links-b lane. Run through tools/verify.py.

Every Port gets the origin of a local server, so nothing here reaches a real service.
"""
import json
from pathlib import Path
import re
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
DEAD = "http://127.0.0.1:9"  # Nothing listens there.
OPEN, COPY, ASK, SETTINGS = "host.shell.open", "host.clipboard.write", "host.dialog.confirm", "host.settings.open"
READ, SELECTION, HIDE = "host.clipboard.read", "host.selection.read", "host.window.visibility"
TEXT = "Привет 🙂 & <b>"


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return [c["text"] for c in calls(port, COPY)]


def opened(port):
    return [c["target"] for c in calls(port, OPEN)]


def asked(port):
    return [c["title"] + " " + c["message"] for c in calls(port, ASK)]


def said(reply):
    """Every notice of a reply, and the message of a command without a view."""
    lines = [e.get("title") or "" for e in reply.get("effects") or []]
    return " ".join([*lines, reply.get("message") or ""])


def markdown(view):
    return view["root"]["props"]["markdown"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def options(view, field):
    node = next(n for n in view["root"]["children"] if n["props"].get("id") == field)
    return [child["props"]["value"] for child in node["children"]]


def shown(view):
    return json.dumps(view, ensure_ascii=False)


def names(view):
    return [a["title"] for a in view["actions"]]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


class Service:
    """Answers through `handler(method, path, query, headers, body)` for one host, and first with
    whatever a test puts in `fail`. `log` has the method and the path of every request."""

    def __init__(self, host, handler):
        self.host, self.handler, self.fail, self.log, self.bodies, self.queries = host, handler, [], [], [], []

    def __call__(self, method, host, path, query, headers, body):
        assert host == self.host, host
        headers = {name.lower(): value for name, value in headers.items()}
        self.log.append((method, path))
        self.queries.append(parse_qs(query))
        if self.fail:
            return self.fail.pop(0)
        if headers.get("content-type", "").startswith("application/json"):
            body = json.loads(body)
        self.bodies.append(body)
        return self.handler(method, path, parse_qs(query), headers, body)


def several(*services):
    """One server for more than one host."""
    def route(method, host, path, query, headers, body):
        service = next((s for s in services if s.host == host), None)
        return service(method, host, path, query, headers, body) if service else (404, "")
    return route


def host(answers=None, effects=None):
    """Synthetic host effects. `answers` are the answers to the questions; the default is yes."""
    ask = (lambda _: answers.pop(0)) if answers is not None else YES
    return {OPEN: True, COPY: True, ASK: ask, SETTINGS: True, HIDE: True, READ: "", SELECTION: "", **(effects or {})}


BAD = [((500, "x"), "HTTP 500"), ((429, {}), "rate limiting"), ((404, {}), "could not find"), ((200, "<html>"), "invalid JSON")]


def recovers(port, service, command, good, key, preferences, bad=BAD, **arguments):
    """Each kind of failure gives a page with Refresh, and Refresh brings the real page."""
    for answer, words in bad:
        service.fail = [answer]
        session, view = port.open(command, preferences=preferences, **arguments)
        assert words in shown(view), view
        view = port.act(session, action(view, "Refresh"))
        assert good(view), view
    if key:
        service.fail = [(401, {"error": "bad " + preferences[key]})]
        session, view = port.open(command, preferences=preferences, **arguments)
        assert preferences[key] not in shown(view), view
        port.act(session, action(view, "Open Settings"))
        assert calls(port, SETTINGS)


def needs_key(port, service, command, preferences, **arguments):
    """Without a key there is a page that says so, and nothing is sent."""
    before = len(service.log)
    session, view = port.open(command, preferences=preferences, **arguments)
    port.act(session, action(view, "Open Settings"))
    assert calls(port, SETTINGS), port.calls
    assert "settings" in shown(view) and len(service.log) == before, "Asked the service without a key"


def unreachable(port, command, preferences=None, **arguments):
    _, view = port.open(command, preferences=preferences, **arguments)
    assert "Could not reach" in shown(view) and "Refresh" in names(view), view


# ---- coda-bookmarks-search ----

CODA = {"apiToken": "coda-key", "docId": "doc 1", "tableId": "grid/я"}


def coda_service(rows):
    def handler(method, path, query, headers, _):
        assert method == "GET" and headers["authorization"] == "Bearer coda-key"
        assert path == "/apis/v1/docs/doc%201/tables/grid%2F%D1%8F/rows", path
        assert (query["limit"], query["useColumnNames"], query["sortBy"]) == (["100"], ["true"], ["natural"])
        start = int(query.get("pageToken", ["0"])[0])
        page = {"items": rows[start:start + 100]}
        if start + 100 < len(rows):
            page["nextPageToken"] = str(start + 100)
        return 200, page
    return Service("coda.io", handler)


def coda_rows(count):
    return [{"id": f"i-{n}", "values": {"Name": f"Site {n}", "URL": f"https://example.com/{n}"}} for n in range(count)]


def test_coda_searches_pages_and_opens(data):
    rows = [{"id": "i", "values": {"name": TEXT, "url": "example.org"}}, {"id": "x", "values": {"name": "bad", "url": "javascript:1"}}, *coda_rows(230)]
    api = coda_service(rows)
    with web(api) as (origin, _), Port(BINS, LANE, "coda-bookmarks-search", data, host(), origin) as port:
        session, view = port.open("index", preferences=CODA)
        assert len(api.log) == 3 and len(titles(view)) == 100 and titles(view)[0] == TEXT, titles(view)[:3]
        assert "bad" not in titles(view)
        first = items(view)[0]
        port.act(session, action(view, "Open in Browser", first))
        port.act(session, action(view, "Copy URL", first))
        assert opened(port) == copied(port) == ["https://example.org/"]
        assert len(titles(more(port, session))) == 200 and len(titles(more(port, session))) == 231
        view = port.search(session, "SITE 22")
        assert titles(view) == ["Site 22", "Site 122", *[f"Site 22{n}" for n in range(10)]], titles(view)
        assert "No Bookmarks Found" in shown(port.search(session, "🙂🙂"))
        assert len(api.log) == 3, "A search must not load everything again"
        port.act(session, action(port.search(session, ""), "Refresh"))
        assert len(api.log) == 6


def test_coda_explains_failures_and_keeps_a_copy(data):
    api = coda_service(coda_rows(2))
    with web(api) as (origin, _), Port(BINS, LANE, "coda-bookmarks-search", data / "a", host(), origin) as port:
        for missing in CODA:
            needs_key(port, api, "index", {**CODA, missing: " "})
        api.fail = [(401, {"message": "coda-key is wrong"})]
        _, view = port.open("index", preferences=CODA)
        assert "Open Settings" in names(view) and "coda-key" not in shown(view)
        api.fail = [(404, {})]
        session, view = port.open("index", preferences=CODA)
        assert "Check both IDs" in shown(view) and "Open Settings" in names(view)
        assert titles(port.act(session, action(view, "Refresh"))) == ["Site 0", "Site 1"]
    # Each failure without a saved copy.
    for answer, words in [b for b in BAD if b[0][0] != 404]:
        api.fail = [answer]
        folder = data / words.split()[-1]
        with web(api) as (origin, _), Port(BINS, LANE, "coda-bookmarks-search", folder, host(), origin) as port:
            session, view = port.open("index", preferences=CODA)
            assert words in shown(view) and not titles(view), view
            assert titles(port.act(session, action(view, "Refresh"))) == ["Site 0", "Site 1"]
    api = coda_service([{"id": "1", "values": {"Titel": "a"}}])
    with web(api) as (origin, _), Port(BINS, LANE, "coda-bookmarks-search", data / "b", host(), origin) as port:
        _, view = port.open("index", preferences=CODA)
        assert "needs the columns" in shown(view), view
    api = coda_service([])
    with web(api) as (origin, _), Port(BINS, LANE, "coda-bookmarks-search", data / "c", host(), origin) as port:
        _, view = port.open("index", preferences=CODA)
        assert "no rows yet" in shown(view), view


def test_coda_shows_the_saved_copy_without_a_network(data):
    api = coda_service(coda_rows(3))
    with web(api) as (origin, _), Port(BINS, LANE, "coda-bookmarks-search", data, host(), origin) as port:
        port.open("index", preferences=CODA)
    with Port(BINS, LANE, "coda-bookmarks-search", data, host(), DEAD) as port:
        session, view = port.open("index", preferences=CODA)
        assert len(titles(view)) == 3 and "Saved copy" in shown(view) and "Could not reach" in shown(view), view
        assert titles(port.search(session, "site 2")) == ["Site 2"]
        unreachable(port, "index", {**CODA, "tableId": "other"})


# ---- doppler-share-secrets ----

DOPPLER = {"access_token": "dp.pt.key"}


def doppler_service(projects=2):
    notes = {"API_KEY": "old note"}

    def handler(method, path, query, headers, body):
        if path == "/v1/share/secrets/plain":
            assert method == "POST" and "authorization" not in headers
            return 200, {"url": "https://share.doppler.com/s/x", "authenticated_url": "https://share.doppler.com/s/x#k", "success": True}
        assert headers["authorization"] == "Bearer dp.pt.key", headers
        if method == "POST":
            assert path == "/v3/configs/config/secrets/note", path
            notes[body["secret"]] = body["note"]
            return 200, {"secret": body["secret"], "note": body["note"]}
        page = int(query.get("page", ["1"])[0])
        if path == "/v3/workplace":
            return 200, {"workplace": {"id": "w1", "name": "W"}}
        if path == "/v3/projects":
            rows = [{"id": f"id{n}", "slug": f"s{n}", "name": f"project {n}", "description": TEXT, "created_at": "2026-01-02T03:04:05.000Z"} for n in range(projects)]
            return 200, {"projects": rows[(page - 1) * 100:page * 100]}
        if path == "/v3/environments":
            return 200, {"environments": [{"id": "dev", "name": "Development"}, {"id": "prd", "name": "Production"}, {"id": "none", "name": "Empty"}]}
        if path == "/v3/configs":
            assert query["project"] == ["project 0"], query
            return 200, {"configs": [{"name": "dev_me", "environment": "dev", "root": False, "locked": False},
                                     {"name": "dev", "environment": "dev", "root": True, "locked": True},
                                     {"name": "prd", "environment": "prd", "root": True}]}
        assert (query["project"], query["config"]) == (["project 0"], ["dev"]), query
        if path == "/v3/configs/config/secrets/download":
            return 200, {"API_KEY": "hunter2", "B": "x"}
        if path == "/v3/configs/config/secrets":
            return 200, {"secrets": {"API_KEY": {"raw": "${B}``` hunter2", "computed": "x hunter2", "note": notes["API_KEY"], "rawVisibility": "masked", "computedValueType": {"type": "string"}},
                                     "SEALED": {"raw": None, "computed": None, "note": ""}}}
        if path == "/v3/configs/config/logs":
            return 200, {"logs": [{"id": "log1", "text": "Changed <b>", "rollback": False, "created_at": "2026-01-02T03:04:05Z", "user": {"username": None, "name": "Аня"}}]}
        return 404, {}
    return Service("api.doppler.com", handler)


def test_doppler_shares_after_a_question(data):
    api, answers = doppler_service(), [NO, YES]
    with web(api) as (origin, _), Port(BINS, LANE, "doppler-share-secrets", data, host(answers), origin) as port:
        session, form = port.open("index")
        values = {"secret": " " + TEXT + "\n", "expireViews": "-1", "expireDays": "14"}
        port.act(session, action(form, "Share Secret"), **values)
        assert not api.log and "Any number" in asked(port)[0] and "2 weeks" in asked(port)[0] and TEXT not in asked(port)[0], asked(port)
        view = port.act(session, action(form, "Share Secret"), **values)
        assert api.log == [("POST", "/v1/share/secrets/plain")]
        assert api.bodies[0] == {"secret": " " + TEXT + "\n", "expire_views": -1, "expire_days": 14}, api.bodies
        assert copied(port) == ["https://share.doppler.com/s/x#k"] and "Link copied" in said(view)
        assert TEXT not in markdown(view) and "2 weeks" in markdown(view), view
        port.act(session, action(view, "Copy Link"))
        assert len(copied(port)) == 2
        form = port.act(session, action(view, "Share Another Secret"))
        assert fields(form)["expireViews"]["defaultValue"] == "-1" and fields(form)["expireDays"]["defaultValue"] == "14"
        assert not fields(form)["secret"].get("defaultValue"), form
        port.act(session, action(form, "Share Secret"), secret=" \n", expireViews="1", expireDays="1", error="Enter the secret")
        saved = "".join(f.read_text(encoding="utf-8") for f in data.rglob("*") if f.is_file())
        assert "Привет" not in saved and "share.doppler.com" not in saved, saved


def test_doppler_shares_the_clipboard_and_explains_failures(data):
    api = doppler_service()
    with web(api) as (origin, _), Port(BINS, LANE, "doppler-share-secrets", data, host(effects={READ: "s3cret"}), origin) as port:
        session, form = port.open("clipboardSecret")
        assert fields(form)["secret"]["defaultValue"] == "s3cret", form
        send = dict(secret="s3cret", expireViews="1", expireDays="1")
        for answer, words in [*BAD, ((400, {"messages": ["s3cret is too long"]}), "*** is too long"), ((200, {}), "did not return a link"),
                              ((200, {"authenticated_url": "javascript:1"}), "did not return a link")]:
            api.fail = [answer]
            port.act(session, action(form, "Share Secret"), **send, error=words)
        assert not copied(port)
        port.act(session, action(form, "Share Secret"), **send)
        assert len(copied(port)) == 1
        port.effects[READ] = ""
        assert "has no text" in shown(port.open("clipboardSecret")[1])
        port.effects[READ] = RuntimeError("denied")
        assert "could not read the clipboard" in shown(port.open("clipboardSecret")[1])


def test_doppler_browses_projects_down_to_secrets(data):
    api = doppler_service()
    with web(api) as (origin, _), Port(BINS, LANE, "doppler-share-secrets", data, host(), origin) as port:
        session, view = port.open("search-projects", preferences=DOPPLER)
        assert titles(view) == ["project 0", "project 1"]
        port.act(session, action(view, "Open in Doppler", items(view)[0]))
        assert opened(port) == ["https://dashboard.doppler.com/workplace/w1/projects/project%200"]
        configs = port.act(session, action(view, "View Configs", items(view)[0]))
        assert titles(configs) == ["dev", "↳ dev_me", "prd"], titles(configs)
        assert titles(configs, "List.Section") == ["Development", "Production"] and "Locked" in shown(items(configs)[0])
        view = port.act(session, action(configs, "View Secrets", items(configs)[0]))
        assert titles(view) == ["API_KEY", "SEALED"] and "hunter2" not in shown(view), view
        assert "Copy Raw Secret" in names(view) and "does not give this value" in shown(view)
        port.act(session, action(view, "Copy Raw Secret", items(view)[0]))
        port.act(session, action(view, "Copy Computed Secret", items(view)[0]))
        port.act(session, action(view, "Copy Secret Name", items(view)[1]))
        assert copied(port) == ["${B}``` hunter2", "x hunter2", "SEALED"]
        view = port.act(session, action(view, "Show Values"))
        assert "````\\n${B}``` hunter2\\n````" in shown(view), view
        port.act(session, action(view, "Copy All Secrets as JSON"))
        assert json.loads(copied(port)[-1]) == {"API_KEY": "hunter2", "B": "x"}
        form = port.act(session, action(view, "Edit Note", items(view)[0]))
        assert fields(form)["note"]["defaultValue"] == "old note"
        view = port.act(session, action(form, "Save Note"), note=TEXT)
        assert "Note saved" in said(view) and "Привет" in shown(view), view
        assert api.bodies[-2] == {"project": "project 0", "config": "dev", "secret": "API_KEY", "note": TEXT}, api.bodies[-2:]
        configs = back(port, session, view)
        logs = port.act(session, action(configs, "View Logs", items(configs)[0]))
        assert titles(logs) == ["Changed <b>"] and "Аня" in shown(logs) and "Changed \\\\<b\\\\>" in shown(logs), logs
        port.act(session, action(logs, "Open in Doppler"))
        assert opened(port)[-1].endswith("/projects/project%200/configs/dev/logs?id=log1")


def test_doppler_pages_projects_and_recovers(data):
    api = doppler_service(130)
    with web(api) as (origin, _), Port(BINS, LANE, "doppler-share-secrets", data, host(), origin) as port:
        session, view = port.open("search-projects", preferences=DOPPLER)
        assert len(titles(view)) == 100 and len(titles(more(port, session))) == 130
        assert more(port, session)["mode"] != "view", "There is no third page"
        needs_key(port, api, "search-projects", {})
    good = doppler_service()

    def flaky(method, path, query, headers, body):
        # The workplace is asked at the same time, so only the projects fail.
        if path == "/v3/projects" and failing:
            return failing.pop(0)
        return good.handler(method, path, query, headers, body)
    failing, api = [], Service("api.doppler.com", flaky)
    with web(api) as (origin, _), Port(BINS, LANE, "doppler-share-secrets", data, host(), origin) as port:
        for answer, words in [*BAD, ((401, {"messages": ["dp.pt.key is wrong"]}), "rejected your key"), ((200, {"projects": 5}), "does not know")]:
            failing.append(answer)
            session, view = port.open("search-projects", preferences=DOPPLER)
            assert words in shown(view) and "dp.pt.key" not in shown(view), view
            assert len(titles(port.act(session, action(view, "Refresh")))) == 2


# ---- dub ----

DUB = {"apiKey": "dub_key"}


def dub_link(n, **extra):
    return {"id": f"link_{n}", "domain": "dub.sh", "key": f"k{n}", "url": f"https://example.com/{n}", "shortLink": f"https://dub.sh/k{n}",
            "tags": [], "comments": None, "clicks": n, "workspaceId": "ws_1", "createdAt": "2026-01-02T03:04:05.000Z", "updatedAt": "2026-01-02T03:04:05.000Z", **extra}


def dub_service(links):
    def handler(method, path, query, headers, body):
        assert headers["authorization"] == "Bearer dub_key"
        if path == "/domains":
            return 200, [{"slug": "go.example.com"}, {"slug": "dub.sh"}]
        if path == "/tags":
            return 200, [{"id": "t1", "name": "новости", "color": "red"}]
        if (method, path) == ("POST", "/links"):
            if body.get("key") == "taken":
                return 409, {"error": {"code": "conflict", "message": "Duplicate key: this short link already exists."}}
            links.insert(0, dub_link(900, shortLink=f"https://{body['domain']}/{body.get('key', 'rand')}", url=body["url"]))
            return 200, links[0]
        if method == "DELETE":
            links[:] = [link for link in links if path != "/links/" + link["id"]]
            return 200, {"id": path.split("/")[-1]}
        assert (method, path) == ("GET", "/links"), (method, path)
        found = [link for link in links if query.get("search", [""])[0] in link["shortLink"] + link["url"]]
        page = int(query["page"][0])
        return 200, found[(page - 1) * 100:page * 100]
    return Service("api.dub.co", handler)


def test_dub_shortens_and_copies(data):
    api = dub_service([dub_link(1)])
    with web(api) as (origin, _), Port(BINS, LANE, "dub", data, host(), origin) as port:
        session, form = port.open("shorten-link", preferences=DUB, arguments={"url": "https://example.com/я", "key": "мой"})
        assert fields(form)["url"]["defaultValue"] == "https://example.com/я" and fields(form)["key"]["defaultValue"] == "мой"
        assert options(form, "domain") == ["dub.sh", "go.example.com"] and options(form, "tagIds") == ["новости"]
        assert not calls(port, SELECTION), "The typed address is enough"
        view = port.act(session, action(form, "Shorten Link"), url="example.com/я", key="мой", domain="go.example.com", tagIds=["новости"], comments=TEXT)
        assert api.bodies[-1] == {"url": "https://example.com/%D1%8F", "domain": "go.example.com", "key": "мой", "comments": TEXT, "tagNames": ["новости"]}, api.bodies[-1]
        assert "Short link copied" in said(view) and copied(port)[0].startswith("https://go.example.com/"), (copied(port), view)
        links = port.act(session, action(view, "Search Links"))
        assert len(titles(links)) == 2, links
        view = back(port, session, links)
        form = port.act(session, action(view, "Shorten Another Address"))
        assert not fields(form)["url"].get("defaultValue"), form
        port.act(session, action(form, "Shorten Link"), url="example.com", key="", domain="dub.sh", comments="")
        assert api.bodies[-1] == {"url": "https://example.com/", "domain": "dub.sh"}


def test_dub_takes_the_address_from_selection_or_clipboard(data):
    api = dub_service([])
    with web(api) as (origin, _), Port(BINS, LANE, "dub", data, host(effects={SELECTION: " https://a.example/x ", READ: "https://b.example"}), origin) as port:
        _, form = port.open("shorten-link", preferences=DUB)
        assert fields(form)["url"]["defaultValue"] == "https://a.example/x"
        assert [c["visible"] for c in calls(port, HIDE)] == [False, True]
        port.effects[SELECTION] = "some words"
        assert fields(port.open("shorten-link", preferences=DUB)[1])["url"]["defaultValue"] == "https://b.example/"
        port.effects[SELECTION], port.effects[READ] = RuntimeError("x"), RuntimeError("x")
        assert not fields(port.open("shorten-link", preferences=DUB)[1])["url"].get("defaultValue")


def test_dub_form_survives_failures(data):
    api = dub_service([])
    with web(api) as (origin, _), Port(BINS, LANE, "dub", data, host(), origin) as port:
        needs_key(port, api, "shorten-link", {})
        api.fail = [(500, ""), (500, "")]
        session, form = port.open("shorten-link", preferences=DUB, arguments={"url": "https://example.com"})
        assert "domains could not be loaded" in shown(form) and options(form, "domain") == ["dub.sh"] and "tagIds" not in fields(form)
        send = dict(url="https://example.com", domain="dub.sh", comments="")
        for answer, words in [*BAD, ((422, {"error": {"code": "x", "message": "dub_key bad url"}}), "*** bad url")]:
            api.fail = [answer]
            port.act(session, action(form, "Shorten Link"), **send, key="", error=words)
        port.act(session, action(form, "Shorten Link"), **send, key="taken", error="already exists")
        for bad in ["", "example", "ftp://example.com", "🙂", "a b.c"]:
            port.act(session, action(form, "Shorten Link"), url=bad, domain="dub.sh", error="full web address")
        assert not copied(port)
        port.act(session, action(form, "Shorten Link"), **send, key="fine")
        assert copied(port) == ["https://dub.sh/fine"]
        api.fail = [(401, {}), (401, {})]
        _, view = port.open("shorten-link", preferences=DUB)
        assert "Open Settings" in names(view), view


def test_dub_searches_and_deletes(data):
    links = [dub_link(1, comments="Лето"), dub_link(2, tags=[{"id": "t", "name": "новости", "color": "red"}]), dub_link(3)]
    api, answers = dub_service(links), [NO, YES]
    with web(api) as (origin, _), Port(BINS, LANE, "dub", data, host(answers), origin) as port:
        session, view = port.open("search-links", preferences=DUB)
        assert titles(view) == ["dub.sh/k1", "dub.sh/k2", "dub.sh/k3"] and "1 click" in shown(view)
        for query, found in [("лето", ["dub.sh/k1"]), ("новости", ["dub.sh/k2"]), ("example.com/3", ["dub.sh/k3"]), ("🙂", [])]:
            assert [t for t in titles(port.search(session, query)) if t.startswith("dub")] == found, query
        assert len(api.log) == 1
        view = port.search(session, "")
        first = items(view)[0]
        for title in ["Copy Link", "Open Link Page", "Open Analytics Page"]:
            port.act(session, action(view, title, first))
        assert copied(port) == ["https://dub.sh/k1"] and opened(port)[0] == "https://app.dub.co/ws_1/links/dub.sh/k1", opened(port)
        view = port.act(session, action(view, "Show Details", first))
        assert view["root"]["props"]["isShowingDetail"] and "Лето" in shown(view)
        assert port.open("search-links", preferences=DUB)[1]["root"]["props"]["isShowingDetail"], "The choice is remembered"
        port.act(session, action(view, "Delete Link", items(view)[1]))
        assert len(links) == 3 and "dub.sh/k2" in asked(port)[0]
        view = port.act(session, action(view, "Delete Link", items(view)[1]))
        assert titles(view) == ["dub.sh/k1", "dub.sh/k3"] and "Link deleted" in said(view)
        assert [entry for entry in api.log if entry[0] == "DELETE"] == [("DELETE", "/links/link_2")]


def test_dub_pages_and_recovers(data):
    api = dub_service([dub_link(n) for n in range(150)])
    with web(api) as (origin, _), Port(BINS, LANE, "dub", data, host(), origin) as port:
        session, view = port.open("search-links", preferences=DUB)
        assert len(titles(view)) == 100 and len(titles(more(port, session))) == 150
        asked_before = len(api.log)
        assert titles(port.search(session, "k149")) == ["dub.sh/k149"] and len(api.log) == asked_before, "Every link is here"
        session, _ = port.open("search-links", preferences=DUB)
        assert titles(port.search(session, "k149")) == ["dub.sh/k149"] and api.queries[-1]["search"] == ["k149"]
        recovers(port, api, "search-links", lambda view: len(titles(view)) == 100, "apiKey", DUB)
        needs_key(port, api, "search-links", {})
    with web(dub_service([])) as (origin, _), Port(BINS, LANE, "dub", data, host(), origin) as port:
        assert "No Links Yet" in shown(port.open("search-links", preferences=DUB)[1])
    with Port(BINS, LANE, "dub", data, host(), DEAD) as port:
        unreachable(port, "search-links", DUB)


# ---- excalidraw ----

CANVAS = "https://excalidraw.com/#json=abc,KEY"


def test_excalidraw_saves_opens_updates_and_removes(data):
    answers = [NO, YES]
    with Port(BINS, LANE, "excalidraw", data, host(answers), DEAD) as port:
        assert "No Saved Canvases" in shown(port.open("open-saved")[1])
        session, form = port.open("import-new")
        view = port.act(session, action(form, "Save Canvas"), title=TEXT, url=f" {CANVAS} ", description="План\n2")
        assert titles(view) == [TEXT] and "Canvas saved" in said(view), view
        session, form = port.open("import-new")
        for url, title, words in [(CANVAS, "Other", "already saved this link"), (CANVAS + "2", TEXT, "already have a canvas"), ("https://example.com", "x", "excalidraw.com"),
                                  ("🙂", "x", "excalidraw.com"), (CANVAS, " ", "title and a description")]:
            port.act(session, action(form, "Save Canvas"), title=title, url=url, description="d", error=words)
        session, view = port.open("open-saved")
        port.act(session, action(view, "Open in Browser"))
        port.act(session, action(view, "Copy Link"))
        assert opened(port) == copied(port) == [CANVAS] and "План 2" in shown(view), view
        # An update keeps the title and takes a new link.
        session, form = port.open("import-new")
        view = port.act(session, action(form, "Update a Saved Canvas"))
        edit = port.act(session, action(view, "Choose Canvas"))
        assert fields(edit)["description"]["defaultValue"] == "План\n2"
        port.act(session, action(edit, "Save Canvas"), url="http://excalidraw.com/#x", description="d", error="https://excalidraw.com")
        view = port.act(session, action(edit, "Save Canvas"), url=CANVAS + "3", description="новое")
        assert "Canvas updated" in said(view)
    with Port(BINS, LANE, "excalidraw", data, host(answers), DEAD) as port:
        session, view = port.open("open-saved")
        assert titles(view) == [TEXT] and CANVAS + "3" in shown(view) and "новое" in shown(view), "Saved for the next start"
        session, view = port.open("remove-saved")
        port.act(session, action(view, "Remove Canvas"))
        assert titles(port.open("remove-saved")[1]) == [TEXT] and "Привет" in asked(port)[0]
        view = port.act(session, action(view, "Remove Canvas"))
        assert "No Saved Canvases" in shown(view) and "Canvas removed" in said(view)


def test_excalidraw_opens_the_website(data):
    with Port(BINS, LANE, "excalidraw", data, host(), DEAD) as port:
        _, reply = port.open("open")
        assert reply["mode"] == "no-view" and opened(port) == ["https://excalidraw.com/"], opened(port)
        port.effects[OPEN] = False
        port.open("open", error="could not open")


# ---- gistly ----

VIDEO = "jNQXAC9IVRw"
WATCH = '<script>{"lengthSeconds":"300","viewCount":"1234567","publishDate":"2005-04-23T20:31:52-07:00"}</script>'
GIST = {"transcript": [{"text": "Hello", "offset": 1200, "duration": 2160}, {"text": TEXT, "offset": 5318}],
        "insights": ["First *point*", "Второй"], "summary": [{"text": "Start", "offset": 0}, {"text": "End", "offset": 125}]}


def gistly_services():
    def handler(method, path, query, headers, _):
        assert (method, path, query["url"]) == ("GET", "/api/v1/public", [VIDEO]), (path, query)
        assert headers.get("authorization") in (None, "Bearer g-key"), headers
        return 200, {"content": GIST[query["type"][0]]}

    def youtube(method, path, query, headers, _):
        if path == "/oembed":
            assert query["url"] == [f"https://www.youtube.com/watch?v={VIDEO}"]
            return 200, {"title": TEXT, "author_name": "jawed", "author_url": "https://www.youtube.com/@jawed"}
        return 200, WATCH
    return Service("gist.ly", handler), Service("www.youtube.com", youtube)


def test_gistly_shows_all_three_texts(data):
    api, tube = gistly_services()
    with web(several(api, tube)) as (origin, _), Port(BINS, LANE, "gistly", data, host(), origin) as port:
        session, view = port.open("get-transcript", arguments={"video": f"https://youtu.be/{VIDEO}?t=5"})
        assert "00:00:01: Hello" in markdown(view) and "00:00:05: Привет" in markdown(view) and "\\<b\\>" in markdown(view), markdown(view)
        assert all(words in shown(view) for words in ["jawed", "Apr 23, 2005", "00:05:00", "1,234,567"]), view
        port.act(session, action(view, "Copy to Clipboard"))
        assert copied(port) == ["00:00:01: Hello\n\n00:00:05: " + TEXT]
        port.act(session, action(view, "Go to Video"))
        port.act(session, action(view, "Go to Channel"))
        assert opened(port) == [f"https://www.youtube.com/watch?v={VIDEO}", "https://www.youtube.com/@jawed"]
        _, view = port.open("get-insights", arguments={"video": VIDEO})
        assert "First \\*point\\*" in markdown(view) and "Второй" in markdown(view), view
        _, view = port.open("get-summary", arguments={"video": VIDEO}, preferences={"apiKey": "g-key"})
        assert "00:02:05: End" in markdown(view), view


def test_gistly_asks_again_for_a_wrong_video(data):
    api, tube = gistly_services()
    with web(several(api, tube)) as (origin, _), Port(BINS, LANE, "gistly", data, host(), origin) as port:
        for wrong in ["", "https://example.com/watch?v=" + VIDEO, "🙂" * 300]:
            session, form = port.open("get-transcript", arguments={"video": wrong})
            assert "video" in fields(form) and not api.log, form
        port.act(session, action(form, "Get Transcript"), video="nope", error="link or the ID")
        view = port.act(session, action(form, "Get Transcript"), video=f"https://www.youtube.com/shorts/{VIDEO}")
        assert "Hello" in markdown(view)
        form = port.act(session, action(view, "Choose Another Video"))
        assert "video" in fields(form)


def test_gistly_explains_failures_and_recovers(data):
    api, tube = gistly_services()
    with web(several(api, tube)) as (origin, _), Port(BINS, LANE, "gistly", data, host(), origin) as port:
        bad = [b for b in BAD if b[0][0] != 429]
        bad += [((206, {"error": "transcript-unavailable"}), "has no transcript"), ((206, {"error": "insights-unavailable"}), "no insights"),
                ((200, {"content": []}), "empty transcript"), ((200, {"content": 5}), "does not know"), ((429, {"error": "Rate limit exceeded"}), "limit of Gistly")]
        recovers(port, api, "get-transcript", lambda view: "Hello" in markdown(view), "apiKey", {"apiKey": "g-key"}, bad, arguments={"video": VIDEO})
        api.fail = [(429, {})]
        session, view = port.open("get-insights", arguments={"video": VIDEO})
        assert "Gistly API key" in shown(view) and "Open Settings" in names(view), view
        # Without YouTube only the details are missing.
        tube.fail = [(500, ""), (500, "")]
        _, view = port.open("get-insights", arguments={"video": VIDEO})
        assert "Второй" in markdown(view) and "Go to Channel" not in names(view) and not view["root"].get("metadata"), view
    with Port(BINS, LANE, "gistly", data, host(), DEAD) as port:
        unreachable(port, "get-summary", arguments={"video": VIDEO})


def test_gistly_cuts_long_texts_only_in_the_view(data):
    api, tube = gistly_services()
    long = "я" * 600_000
    api.handler = lambda *_: (200, {"content": [long]})
    with web(several(api, tube)) as (origin, _), Port(BINS, LANE, "gistly", data, host(), origin) as port:
        session, view = port.open("get-insights", arguments={"video": VIDEO})
        assert "too long to show" in markdown(view) and len(markdown(view)) < 300_000
        port.act(session, action(view, "Copy to Clipboard"))
        assert copied(port) == [long]


# ---- matter ----

MATTER = {"matterToken": "eyKey"}


def article(n, favorite=False):
    return {"id": n, "content": {"id": str(n), "title": f"Article {n} {TEXT}", "url": f"https://example.com/{n}", "photo_thumbnail_url": None,
                                 "publisher": {"domain_photo": "https://example.com/p.png"}, "article": {"word_count": 900, "reading_time_minutes": 4.2},
                                 "library": {"is_favorited": favorite}}}


def matter_service(count=3):
    favorites = {2}

    def handler(method, path, query, headers, body):
        assert headers["authorization"] == "Bearer eyKey", headers
        if method != "GET":
            assert headers["content-type"].startswith("text/plain"), headers
            body = json.loads(body)
            sent.append((method, path, body))
            if path == "/api/library_entries":
                (favorites.add if body["is_favorited"] else favorites.discard)(int(body["content_id"]))
            return 200, {}
        page = int(query["page"][0])
        rows = [article(n, n in favorites) for n in range(count)]
        if path == "/api/library_items/favorites_feed":
            rows = [row for row in rows if row["id"] in favorites]
        else:
            assert path == "/api/library_items/queue_feed", path
        return 200, {"feed": rows[(page - 1) * 50:page * 50], "next": "x" if page * 50 < len(rows) else None}
    sent = []
    service = Service("web.getmatter.com", handler)
    service.sent = sent
    return service


def test_matter_lists_and_marks_favorites(data):
    api = matter_service()
    with web(api) as (origin, _), Port(BINS, LANE, "matter", data, host(), origin) as port:
        session, view = port.open("index", preferences=MATTER)
        assert titles(view)[0] == "Article 0 " + TEXT and "900 words" in shown(view) and "4 min" in shown(view), view
        first = items(view)[0]
        for title in ["Open in Matter", "View Original", "Copy Link"]:
            port.act(session, action(view, title, first))
        assert opened(port) == ["https://web.getmatter.com/entry/0", "https://example.com/0"] and copied(port) == ["https://example.com/0"]
        view = port.act(session, action(view, "Add to Favorites", first))
        assert api.sent == [("PUT", "/api/library_entries", {"content_id": "0", "is_favorited": True})] and "Added" in said(view)
        assert "Remove from Favorites" in names(view)
        view = port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="Favorites")
        assert [title[:9] for title in titles(view)] == ["Article 0", "Article 2"], view
        view = port.act(session, action(view, "Remove from Favorites", items(view)[0]))
        assert api.sent[-1][2] == {"content_id": "0", "is_favorited": False} and len(titles(view)) == 1, view


def test_matter_pages_and_recovers(data):
    api = matter_service(70)
    with web(api) as (origin, _), Port(BINS, LANE, "matter", data, host(), origin) as port:
        session, view = port.open("index", preferences=MATTER)
        assert len(titles(view)) == 50 and len(titles(more(port, session))) == 70
        recovers(port, api, "index", lambda view: len(titles(view)) == 50, "matterToken", MATTER)
        needs_key(port, api, "index", {"matterToken": "ключ"})
        api.fail = [(500, "")]
        session, view = port.open("index", preferences=MATTER)
        view = port.act(session, action(view, "Refresh"))
        api.fail = [(500, "")]
        port.act(session, action(view, "Add to Favorites", items(view)[0]), error="HTTP 500")
    with web(matter_service(0)) as (origin, _), Port(BINS, LANE, "matter", data, host(), origin) as port:
        assert "No Articles" in shown(port.open("index", preferences=MATTER)[1])


def test_matter_saves_the_copied_address(data):
    api = matter_service()
    with web(api) as (origin, _), Port(BINS, LANE, "matter", data, host(effects={READ: " https://example.com/a?b=я \n"}), origin) as port:
        _, reply = port.open("bookmark-url", preferences=MATTER)
        assert api.sent == [("POST", "/api/save", {"url": "https://example.com/a?b=%D1%8F"})] and "Saved to Matter" in said(reply), api.sent
        for answer, words in [((500, ""), "HTTP 500"), ((401, {"detail": "eyKey"}), "rejected your key"), ((429, {}), "rate limiting")]:
            api.fail = [answer]
            port.open("bookmark-url", preferences=MATTER, error=words)
        before = len(api.log)
        for text in ["", TEXT, "example.com", "file:///etc/passwd", "я" * 9000]:
            port.effects[READ] = text
            port.open("bookmark-url", preferences=MATTER, error="no web address")
        port.open("bookmark-url", error="Matter token")
        assert len(api.log) == before
        port.effects[READ] = "https://example.com"
        port.open("bookmark-url", preferences=MATTER)
        assert len(api.sent) == 2


# ---- open-in-json-hero ----

def hero_service(name="jsonhero.io"):
    raw = []

    def handler(method, path, query, headers, body):
        assert (method, path, headers["content-type"]) == ("POST", "/api/create.json", "application/json")
        return 200, {"id": "abc", "title": "t", "location": f"https://{name}/j/abc"}
    service = Service(name, handler)

    def keep(method, host, path, query, headers, body):
        raw.append(body.decode())
        return service(method, host, path, query, headers, body)
    service.raw = raw
    return service, keep


def test_json_hero_uploads_the_text_as_it_is(data):
    api, route = hero_service()
    copied_json = '{"b": 12345678901234567890.10, "a": "Привет 🙂"}'
    answers = [NO, YES, YES]
    with web(route) as (origin, _), Port(BINS, LANE, "open-in-json-hero", data, host(answers, {READ: copied_json}), origin) as port:
        _, reply = port.open("index")
        assert not api.log and "Nothing was uploaded" in said(reply) and "1 day" in asked(port)[0] and "jsonhero.io" in asked(port)[0]
        _, reply = port.open("index", arguments={"title": 'Мой "файл"', "ttl": "0"})
        assert copied_json in api.raw[0], "Numbers and the order of keys must stay"
        assert json.loads(api.raw[0])["title"] == 'Мой "файл"' and json.loads(api.raw[0])["ttl"] is None, api.raw
        assert opened(port) == ["https://jsonhero.io/j/abc"] and "Uploaded" in said(reply)
        port.open("index", preferences={"ttl": "60"})
        assert json.loads(api.raw[1])["ttl"] == 60 and json.loads(api.raw[1])["title"] == "Untitled"


def test_json_hero_uses_a_server_of_the_user(data):
    api, route = hero_service("localhost")
    with web(route) as (origin, _), Port(BINS, LANE, "open-in-json-hero", data, host(effects={READ: "[1]"}), origin) as port:
        port.open("index", preferences={"domain": "http://localhost:8787"})
        assert api.log == [("POST", "/api/create.json")] and "localhost" in asked(port)[0]
        port.open("index", preferences={"domain": "🙂"}, error="not a web address")


def test_json_hero_explains_failures_and_recovers(data):
    api, route = hero_service()
    with web(route) as (origin, _), Port(BINS, LANE, "open-in-json-hero", data, host(), origin) as port:
        for text, words in [("", "no text"), ("{", "valid JSON"), (TEXT, "valid JSON"), ("null", "empty value"), ("[" * 9000, "valid JSON")]:
            port.effects[READ] = text
            port.open("index", error=words)
        port.effects[READ] = "[1]"
        port.open("index", arguments={"ttl": "5"}, error="how long")
        assert not api.log and not asked(port)
        for answer, words in [*BAD, ((200, {}), "did not return the address")]:
            api.fail = [answer]
            port.open("index", error=words)
        assert not opened(port)
        port.effects[OPEN] = False
        port.open("index", error="https://jsonhero.io/j/abc")
        port.effects[OPEN] = True
        port.open("index")
    with Port(BINS, LANE, "open-in-json-hero", data, host(effects={READ: "[1]"}), DEAD) as port:
        port.open("index", error="Could not reach")


# ---- pinboard ----

PIN = {"apiToken": "user:ABC123"}


def pin(n, tags, **extra):
    return {"href": f"https://example.com/{n}", "description": f"Pin {n}", "tags": tags, "shared": "yes", "toread": "no", "hash": str(n), **extra}


def pinboard_service(posts):
    def handler(method, path, query, headers, _):
        assert query["auth_token"] == ["user:ABC123"] and query["format"] == ["json"], query
        if path == "/v1/posts/recent":
            return 200, {"date": "x", "user": "user", "posts": posts[:15]}
        if path == "/v1/posts/all":
            return 200, posts
        assert (method, path) == ("POST", "/v1/posts/add"), (method, path)
        if query["url"] == ["https://example.com/odd"]:
            return 200, {"result_code": "something went wrong"}
        known = [p for p in posts if p["href"] == query["url"][0]]
        if known and query["replace"] == ["no"]:
            return 200, {"result_code": "item already exists"}
        for post in known:
            posts.remove(post)
        posts.insert(0, {"href": query["url"][0], "description": query["description"][0], "tags": query.get("tags", [""])[0], "shared": query["shared"][0], "toread": query["toread"][0]})
        return 200, {"result_code": "done"}
    return Service("api.pinboard.in", handler)


def test_pinboard_searches_by_tags_with_one_download(data):
    posts = [pin(0, "rust книги"), pin(1, "rust web", shared="no", toread="yes"), pin(2, "")] + [pin(n, "many") for n in range(3, 153)]
    api = pinboard_service(posts)
    with web(api) as (origin, _), Port(BINS, LANE, "pinboard", data, host(), origin) as port:
        session, view = port.open("searchBookmarks", preferences=PIN)
        assert api.log == [("GET", "/v1/posts/recent")] and len(titles(view)) == 15 and "Recent Bookmarks" in shown(view)
        assert "Private" in shown(items(view)[1]) and "Read later" in shown(items(view)[1])
        port.act(session, action(view, "Open in Browser", items(view)[0]))
        port.act(session, action(view, "Copy URL", items(view)[0]))
        assert opened(port) == copied(port) == ["https://example.com/0"]
        for query, found in [("ru", ["Pin 0", "Pin 1"]), ("RUST кни", ["Pin 0"]), ("rust, web", ["Pin 1"]), ("web ru", ["Pin 1"]), ("we rust", []), ("ust", [])]:
            assert [t for t in titles(port.search(session, query)) if t.startswith("Pin")] == found, query
        assert len(titles(port.search(session, "many"))) == 100 and len(titles(more(port, session))) == 150
        assert api.log.count(("GET", "/v1/posts/all")) == 1, "Pinboard allows this once in five minutes"
        _, view = port.open("searchBookmarksWithConstantTags", preferences={**PIN, "constantTags": "RUST, web"})
        assert titles(view) == ["Pin 1"] and api.log.count(("GET", "/v1/posts/all")) == 1, view
        _, view = port.open("searchBookmarksWithConstantTags", preferences=PIN)
        assert len(titles(view)) == 15, "Without constant tags it is the normal search"


def test_pinboard_search_recovers(data):
    api = pinboard_service([pin(0, "rust")])
    with web(api) as (origin, _), Port(BINS, LANE, "pinboard", data, host(), origin) as port:
        recovers(port, api, "searchBookmarks", lambda view: titles(view) == ["Pin 0"], "apiToken", PIN)
        needs_key(port, api, "searchBookmarks", {})
        needs_key(port, api, "searchBookmarksWithConstantTags", {"constantTags": "a"})
        constant = {**PIN, "constantTags": "rust"}
        api.fail = [(500, "")]
        session, view = port.open("searchBookmarksWithConstantTags", preferences=constant)
        assert "HTTP 500" in shown(view)
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Pin 0"]
        api.fail = [(429, "")]
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Pin 0"] and "From the last time" in shown(view) and "rate limiting" in shown(view), view
    with web(pinboard_service([])) as (origin, _), Port(BINS, LANE, "pinboard", data, host(), origin) as port:
        assert "No Bookmarks Found" in shown(port.open("searchBookmarks", preferences=PIN)[1])


def test_pinboard_adds_a_selected_page(data):
    posts = []
    api = pinboard_service(posts)
    site = Service("news.example", lambda *_: (200, '<title>Новость &amp; 🙂</title><meta name="description" content="О чём">'))
    answers = [NO, YES]
    with web(several(api, site)) as (origin, _), Port(BINS, LANE, "pinboard", data, host(answers, {SELECTION: "https://news.example/a"}), origin) as port:
        session, form = port.open("addBookmark", preferences=PIN)
        filled = fields(form)
        assert (filled["url"]["defaultValue"], filled["title"]["defaultValue"], filled["description"]["defaultValue"]) == ("https://news.example/a", "Новость & 🙂", "О чём"), form
        assert "auth_token" not in site.queries[0]
        send = dict(url="https://news.example/a", title=TEXT, description="a\nb", tags="один, два  три", private=True, readLater=False)
        view = port.act(session, action(form, "Add Bookmark"), **send)
        assert "Bookmark added" in said(view), view
        assert posts[0] == {"href": "https://news.example/a", "description": TEXT, "tags": "один два три", "shared": "no", "toread": "no"}, posts
        assert api.queries[-1]["extended"] == ["a\nb"]
        form = port.act(session, action(view, "Add Another Bookmark"))
        assert fields(form)["private"]["defaultValue"] is True and not fields(form)["url"].get("defaultValue"), form
        send["title"] = "New"
        port.act(session, action(form, "Add Bookmark"), **send)
        assert posts[0]["description"] == TEXT and "already saved" in asked(port)[0]
        port.act(session, action(form, "Add Bookmark"), **send)
        assert [p["description"] for p in posts] == ["New"]


def test_pinboard_form_explains_problems(data):
    api = pinboard_service([])
    with web(api) as (origin, _), Port(BINS, LANE, "pinboard", data, host(effects={SELECTION: "https://gone.example/a"}), origin) as port:
        needs_key(port, api, "addBookmark", {})
        session, form = port.open("addBookmark", preferences=PIN)
        assert fields(form)["url"]["defaultValue"] == "https://gone.example/a", "A page that does not load is no problem"
        for url, title, words in [("", "x", "full web address"), ("🙂", "x", "full web address"), ("example.com", " ", "Enter a title"), ("example.com/odd", "x", "something went wrong")]:
            port.act(session, action(form, "Add Bookmark"), url=url, title=title, error=words)
        for answer, words in [*BAD, ((401, "user:ABC123"), "rejected your key")]:
            api.fail = [answer]
            port.act(session, action(form, "Add Bookmark"), url="example.com", title="x", error=words)
        port.act(session, action(form, "Add Bookmark"), url="example.com", title="x")
        # A new bookmark makes the list from before out of date.
        _, view = port.open("searchBookmarksWithConstantTags", preferences={**PIN, "constantTags": "a"})
        assert "No Bookmarks Found" in shown(view)


# ---- save-to-cubox ----

CUBOX = {"api": "https://cubox.pro/c/api/save/s3cret"}


def test_cubox_saves_both_kinds(data):
    api = Service("cubox.pro", lambda *_: (200, {"code": 200, "message": ""}))
    with web(api) as (origin, _), Port(BINS, LANE, "save-to-cubox", data, host(), origin) as port:
        session, form = port.open("save-to-cubox", preferences=CUBOX)
        view = port.act(session, action(form, "Save"), type="url", content=" https://example.com/a ", title=TEXT, description="d", tags="a  б", folder="F")
        assert api.log == [("POST", "/c/api/save/s3cret")]
        assert api.bodies[0] == {"type": "url", "content": "https://example.com/a", "title": TEXT, "description": "d", "tags": ["a", "б"], "folder": "F"}, api.bodies
        assert "Saved to Cubox" in said(view) and "s3cret" not in shown(view)
        form = port.act(session, action(view, "Save Another"))
        port.act(session, action(form, "Save"), type="memo", content=TEXT)
        assert api.bodies[1]["type"] == "memo" and api.bodies[1]["content"] == TEXT


def test_cubox_explains_failures_and_recovers(data):
    api = Service("cubox.pro", lambda *_: (200, {"code": 200}))
    with web(api) as (origin, _), Port(BINS, LANE, "save-to-cubox", data, host(), origin) as port:
        for bad in ["", "http://cubox.pro/c/api/save/x", TEXT]:
            needs_key(port, api, "save-to-cubox", {"api": bad})
        session, form = port.open("save-to-cubox", preferences=CUBOX)
        for kind, content, words in [("url", "example", "full web address"), ("memo", "я" * 3001, "3001"), ("memo", " \n", "Write a note")]:
            port.act(session, action(form, "Save"), type=kind, content=content, error=words)
        assert not api.log
        for answer, words in [*BAD, ((200, {"code": -1, "message": "s3cret has expired"}), "*** has expired"), ((200, {}), "Check the API address")]:
            api.fail = [answer]
            port.act(session, action(form, "Save"), type="memo", content="x", error=words)
        view = port.act(session, action(form, "Save"), type="memo", content="x")
        assert "Saved to Cubox" in said(view)
    with Port(BINS, LANE, "save-to-cubox", data, host(), DEAD) as port:
        session, form = port.open("save-to-cubox", preferences=CUBOX)
        port.act(session, action(form, "Save"), type="memo", content="x", error="Could not reach")


# ---- send-to-flomo ----

FLOMO = {"api": "https://flomoapp.com/iwh/MTI/s3cret/"}


def test_flomo_sends_the_memo_with_tags(data):
    api = Service("flomoapp.com", lambda *_: (200, {"code": 0, "message": "ok"}))
    with web(api) as (origin, _), Port(BINS, LANE, "send-to-flomo", data, host(), origin) as port:
        session, form = port.open("send-to-flomo", preferences=FLOMO)
        assert fields(form)["tags"]["defaultValue"] == "#raycast"
        view = port.act(session, action(form, "Send Memo"), memo=TEXT + "\n2", tags="#raycast #б")
        assert api.log == [("POST", "/iwh/MTI/s3cret/")] and api.bodies == [{"content": TEXT + "\n2\n#raycast #б"}], api.bodies
        assert "Memo sent" in said(view)
        form = port.act(session, action(view, "Send Another Memo"))
        port.act(session, action(form, "Send Memo"), memo="x", tags="")
        assert api.bodies[1] == {"content": "x"}


def test_flomo_explains_failures_and_recovers(data):
    api = Service("flomoapp.com", lambda *_: (200, {"code": 0}))
    with web(api) as (origin, _), Port(BINS, LANE, "send-to-flomo", data, host(), origin) as port:
        for bad in ["", "http://flomoapp.com/iwh/x", TEXT]:
            needs_key(port, api, "send-to-flomo", {"api": bad})
        session, form = port.open("send-to-flomo", preferences=FLOMO)
        port.act(session, action(form, "Send Memo"), memo=" ", tags="#a", error="Write a memo")
        assert not api.log
        for answer, words in [*BAD, ((200, {"code": -1, "message": "s3cret: not a member"}), "***: not a member"), ((200, []), "Check the API address")]:
            api.fail = [answer]
            port.act(session, action(form, "Send Memo"), memo="x", tags="", error=words)
        assert "Memo sent" in said(port.act(session, action(form, "Send Memo"), memo="x", tags=""))


# ---- share-my-code ----

def share_service(pages=None):
    """The rules of the real service: a name without `peek` or `create=0` creates a page."""
    pages = {} if pages is None else pages

    def handler(method, path, query, headers, body):
        if path == "/ajax/code_update.php":
            assert method == "POST" and headers["content-type"] == "application/x-www-form-urlencoded"
            form = parse_qs(body.decode(), keep_blank_values=True)
            slug = form["slug"][0]
            if headers.get("x-admin-token") != "tok-" + slug:
                return 403, {"error": "no"}
            pages[slug] = form["code"][0]
            return 200, {"version": 2}
        assert (method, path) == ("GET", "/ajax/code_check.php"), (method, path)
        slug = query["slug"][0]
        if query.get("peek") == ["1"]:
            return (204 if slug in pages else 404), ""
        if query.get("create") == ["0"]:
            return (200, {"code": pages[slug], "admin": False}) if slug in pages else (404, {})
        assert query.get("create") == ["1"], "This would create a page by accident"
        if slug in pages:
            return 200, {"code": pages[slug], "admin": False}
        pages[slug] = ""
        return 201, {"token": "tok-" + slug, "author": "x", "code": ""}
    service = Service("sharemycode.fr", handler)
    service.pages = pages
    return service


CODE = "fn main() {\n    let mut x = \"Привет ``` 🙂\";\n    println!(\"{x}\");\n}"


def test_share_my_code_creates_after_a_question(data):
    api, answers = share_service(), [NO, YES, YES, YES]
    with web(api) as (origin, _), Port(BINS, LANE, "share-my-code", data, host(answers), origin) as port:
        session, form = port.open("create", arguments={"slug": "MyCode1"})
        assert fields(form)["slug"]["defaultValue"] == "MyCode1" and fields(form)["auto-slug"]["defaultValue"] is False
        send = {"auto-slug": False, "slug": "MyCode1", "content": CODE}
        port.act(session, action(form, "Share"), **send)
        assert not api.log and "sharemycode.fr/mycode1" in asked(port)[0]
        view = port.act(session, action(form, "Share"), **send)
        assert api.pages == {"mycode1": CODE} and copied(port) == ["https://sharemycode.fr/mycode1"] and "Link copied" in said(view), view
        assert "tok-" not in shown(view)
        code = port.act(session, action(view, "View the Shared Code"))
        assert "````\n" + CODE + "\n````" in markdown(code) and "Rust" in shown(code), code
        form = port.act(session, action(back(port, session, code), "Share Something Else"))
        port.act(session, action(form, "Share"), **{"auto-slug": True, "slug": "", "content": "x"})
        slug = next(s for s in api.pages if s != "mycode1")
        assert re.fullmatch("[a-z0-9]{8}", slug) and "random address" in asked(port)[-1]
        # The setting shows the page at once.
        session, form = port.open("create", preferences={"openAfterCreation": True})
        assert fields(form)["auto-slug"]["defaultValue"] is True
        view = port.act(session, action(form, "Share"), **{"auto-slug": True, "content": "Просто текст"})
        assert "Просто текст" in markdown(view) and "Copy Content" in names(view), view


def test_share_my_code_explains_failures(data):
    api = share_service({"taken": "a"})
    with web(api) as (origin, _), Port(BINS, LANE, "share-my-code", data, host(), origin) as port:
        session, form = port.open("create")
        share = action(form, "Share")
        for slug in ["", "ab", "a-b-c", "код", "a" * 33]:
            port.act(session, share, **{"auto-slug": False, "slug": slug, "content": "x"}, error="3 to 32")
        port.act(session, share, **{"auto-slug": True, "content": " \n"}, error="Enter the text")
        assert not api.log and not asked(port)
        port.act(session, share, **{"auto-slug": False, "slug": "taken", "content": "x"}, error="already taken")
        assert api.pages == {"taken": "a"}
        for answer, words in [*BAD, ((403, {}), "refused")]:
            api.fail = [answer]
            port.act(session, share, **{"auto-slug": False, "slug": "mine", "content": "x"}, error=words)
        # The page was made but not written: the next try writes to the same page.
        real, api.handler = api.handler, None

        def no_write(method, path, *rest):
            return (413, "") if path.endswith("update.php") else real(method, path, *rest)
        api.handler = no_write
        port.act(session, share, **{"auto-slug": False, "slug": "mine", "content": "x"}, error="that much text")
        assert api.pages["mine"] == "" and not copied(port)
        api.handler = real
        port.act(session, share, **{"auto-slug": False, "slug": "mine", "content": "y"})
        assert api.pages["mine"] == "y" and len(copied(port)) == 1


def test_share_my_code_reads_pages_without_creating_them(data):
    api = share_service({"abc12": CODE, "empty": ""})
    with web(api) as (origin, _), Port(BINS, LANE, "share-my-code", data, host(), origin) as port:
        session, view = port.open("get", arguments={"slug": "https://sharemycode.fr/ABC12"})
        for title in ["Copy Content", "Copy Link", "Copy Slug", "Open in Browser"]:
            port.act(session, action(view, title))
        assert copied(port) == [CODE, "https://sharemycode.fr/abc12", "abc12"] and opened(port) == ["https://sharemycode.fr/abc12"]
        view = port.act(session, action(view, "Add to Recents"))
        recent = port.act(session, action(view, "View Recent ShareMyCodes"))
        assert titles(recent) == ["abc12"] and "Rust" in shown(recent), recent
        view = back(port, session, recent)
        assert "Added" not in said(view)
        view = port.act(session, action(view, "Remove from Recents"))
        assert "Add to Recents" in names(view)
        for slug in ["nothere", "empty"]:
            session, view = port.open("get", arguments={"slug": slug})
            assert "No code found" in markdown(view), view
        form = port.act(session, action(view, "Create a New ShareMyCode"))
        assert fields(form)["slug"]["defaultValue"] == "empty"
        assert set(api.pages) == {"abc12", "empty"}, "Looking must not create a page"
        session, form = port.open("get", arguments={"slug": "a b"})
        port.act(session, action(form, "Get Code"), slug="🙂", error="3 to 32")
        assert "println" in markdown(port.act(session, action(form, "Get Code"), slug="abc12"))
        bad = [b for b in BAD if b[0][0] != 404] + [((200, {"code": 5}), "does not know")]
        recovers(port, api, "get", lambda view: "println" in markdown(view), None, {}, bad, arguments={"slug": "abc12"})
    with Port(BINS, LANE, "share-my-code", data, host(), DEAD) as port:
        unreachable(port, "get", arguments={"slug": "abc12"})


def test_share_my_code_manages_recents(data):
    api, answers = share_service(), [YES, YES, YES, NO, YES]
    with web(api) as (origin, _), Port(BINS, LANE, "share-my-code", data, host(answers), origin) as port:
        session, view = port.open("recent")
        assert "Nothing Shared Recently" in shown(view)
        for slug, content in [("one1", CODE), ("two2", "Просто\nтекст"), ("three3", '{"a": 1}')]:
            session, form = port.open("create")
            port.act(session, action(form, "Share"), **{"auto-slug": False, "slug": slug, "content": content})
        session, view = port.open("recent")
        assert titles(view) == ["three3", "two2", "one1"] and "Просто текст" in shown(view)
        dropdown = view["root"]["props"]["searchBarAccessory"]
        assert [n["props"]["value"] for n in dropdown["children"]] == ["all", "JSON", "Rust"]
        view = port.act(session, dropdown["props"]["actionId"], value="Rust")
        assert titles(view) == ["one1"]
        port.act(session, action(view, "Copy Content"))
        assert copied(port)[-1] == CODE
        view = port.act(session, action(view, "Remove from Recents"))
        assert titles(view) == ["three3", "two2"], "The filter for a language that is gone ends"
        del api.pages["two2"]
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["three3"], "A page that is gone leaves the list"
        api.fail = [(500, "")]
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["three3"], "A failure is no proof that a page is gone"
        port.act(session, action(view, "Clear All Recents"))
        assert titles(port.open("recent")[1]) == ["three3"]
        view = port.act(session, action(view, "Clear All Recents"))
        assert "Nothing Shared Recently" in shown(view) and "three3" in api.pages
        saved = "".join(f.read_text(encoding="utf-8") for f in data.rglob("*") if f.is_file())
        assert "tok-" not in saved


# ---- tldraw ----

BOARD = "https://www.tldraw.com/f/abc"


def test_tldraw_creates_a_project_and_takes_its_address_later(data):
    with Port(BINS, LANE, "tldraw", data, host(), DEAD) as port:
        _, reply = port.open("create-project", arguments={"name": f" {TEXT} ", "description": "Схема"})
        assert opened(port) == ["https://www.tldraw.com/new"] and "List Projects" in said(reply), reply
        port.open("create-project", arguments={"name": TEXT}, error="already have a project")
        port.open("create-project", arguments={"name": "  "}, error="Enter a name")
        assert len(opened(port)) == 1
        port.effects[OPEN] = False
        port.open("create-project", arguments={"name": "x"}, error="could not open")
        port.effects[OPEN], port.effects[READ] = True, BOARD
        session, view = port.open("list-projects")
        assert titles(view) == [TEXT] and "No address yet" in shown(view), view
        form = port.act(session, action(view, "Add Board Address"))
        assert fields(form)["url"]["defaultValue"] == BOARD and fields(form)["description"]["defaultValue"] == "Схема"
        port.act(session, action(form, "Save"), name=TEXT, url="https://example.com", description="", error="address of a board")
        view = port.act(session, action(form, "Save"), name=TEXT, url=BOARD, description="Схема")
        port.act(session, action(view, "Open in Browser"))
        assert opened(port)[-1] == BOARD and "Project saved" in said(view)


def test_tldraw_adds_edits_and_deletes(data):
    answers = [NO, YES]
    with Port(BINS, LANE, "tldraw", data, host(answers), DEAD) as port:
        assert "No Projects" in shown(port.open("list-projects")[1])
        _, reply = port.open("add-existing-project", arguments={"url": BOARD, "name": "Б"})
        assert "Added" in said(reply)
        port.open("add-existing-project", arguments={"url": BOARD + "2", "name": "A", "description": "d"})
        for arguments, words in [({"url": BOARD, "name": "A"}, "already have"), ({"url": BOARD, "name": ""}, "Enter a name"), ({"url": "https://www.tldraw.com/", "name": "x"}, "address of a board"),
                                 ({"url": "https://www.tldraw.com/new", "name": "x"}, "address of a board"), ({"name": "x"}, "address of a board"), ({"url": "🙂" * 3000, "name": "x"}, "address of a board")]:
            port.open("add-existing-project", arguments=arguments, error=words)
        session, view = port.open("list-projects")
        assert titles(view) == ["A", "Б"]
        port.act(session, action(view, "Copy Project URL", items(view)[0]))
        assert copied(port) == [BOARD + "2"]
        form = port.act(session, action(view, "Edit Project Details", items(view)[0]))
        port.act(session, action(form, "Save"), name="Б", url=BOARD, description="", error="already have")
        view = port.act(session, action(form, "Save"), name="В", url=BOARD + "3", description="n")
        assert titles(view) == ["Б", "В"], view
        port.act(session, action(view, "Delete Project", items(view)[0]))
        assert "stays on tldraw" in asked(port)[0] and titles(port.open("list-projects")[1]) == ["Б", "В"]
        view = port.act(session, action(view, "Delete Project", items(view)[0]))
        assert titles(view) == ["В"] and "Project deleted" in said(view)
    with Port(BINS, LANE, "tldraw", data, host(), DEAD) as port:
        assert titles(port.open("list-projects")[1]) == ["В"], "Saved for the next start"


# ---- whimsical ----

def test_whimsical_says_what_is_missing(data):
    with Port(BINS, LANE, "whimsical", data, host(), DEAD) as port:
        session, view = port.open("info")
        assert "Tezbar has no Raycast AI" in markdown(view), view
        port.act(session, action(view, "Open Whimsical AI"))
        port.act(session, action(view, "Open Whimsical"))
        assert opened(port) == ["https://whimsical.com/ai", "https://whimsical.com/"], opened(port)


if __name__ == "__main__":
    run(globals())
