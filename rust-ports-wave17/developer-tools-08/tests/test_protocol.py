"""Protocol tests for the developer-tools-08 lane. Run through tools/verify.py.

Everything happens in temporary folders with a temporary home folder and a PATH that holds only the
fake git made here. Jira, Confluence, Context7 and QuickSnip are a local server with test data.
"""
from contextlib import contextmanager, redirect_stdout
from datetime import date, datetime, timedelta
import io
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
YES, NO = {"response": 1}, {"response": 0}
ASK = "host.dialog.confirm"
SHOW = "Show in Explorer" if WINDOWS else "Show in Finder"
WORKING = {method: True for method in (
    "host.shell.open", "host.shell.reveal", "host.shell.openWithApp", "host.clipboard.write",
    "host.clipboard.pasteText", "host.settings.open")}
JSON, HTML = {"Content-Type": "application/json"}, {"Content-Type": "text/html;charset=UTF-8"}


class Screen(Port):
    """Remembers what each session shows. The ids of actions hold for one drawing only, so the
    helpers below look them up there, like a person who clicks on what is on screen now."""

    def request(self, method, **params):
        reply = super().request(method, **params)
        if isinstance(reply, dict) and "root" in reply:
            self.shows = {**getattr(self, "shows", {}), params["sessionId"]: reply}
        return reply


@contextmanager
def start(slug, data, effects=None, origin=None):
    data = Path(data).resolve()
    home, programs = data / "home", data / "bin"
    for folder in (home, programs):
        folder.mkdir(parents=True, exist_ok=True)
    port = Screen(BINS, LANE, slug, data / "store", {**WORKING, **(effects or {})})
    port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
    port.env |= {"PATH": str(programs), "HOME": str(home), "USERPROFILE": str(home)}
    if origin:
        port.env["TEZBAR_PORT_FIXTURE_ORIGIN"] = origin
    with port:
        yield port


def scripted(path, skip=0):
    """A program that records its arguments and answers from a table: the first words of the
    arguments, then the output or a list of output, error output and exit code. The longest entry
    that fits is taken."""
    path.parent.mkdir(parents=True, exist_ok=True)
    log, store = path.with_suffix(".log"), path.with_suffix(".json")
    log.mkdir(exist_ok=True)
    store.write_text("{}", encoding="utf-8")
    code = f"""import json, os, sys, time
args = sys.argv[1:]
with open(os.path.join({str(log)!r}, f"{{time.time_ns():020d}}-{{os.getpid()}}"), "w", encoding="utf-8") as file:
    json.dump(dict(args=args, folder=os.getcwd()), file)
with open({str(store)!r}, encoding="utf-8") as file:
    answer = json.load(file)
args = args[{skip}:]
for size in range(len(args), -1, -1):
    found = answer.get(" ".join(args[:size]))
    if found is not None:
        out, err, code = [found, "", 0] if isinstance(found, str) else found
        sys.stdout.buffer.write(out.encode())
        sys.stderr.buffer.write(err.encode())
        sys.exit(code)
sys.stderr.write("no answer for " + ascii(args))
sys.exit(9)"""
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
    path.with_name(path.name + ".exe").write_bytes(stub + f'#!"{python}"\r\n'.encode() + archive.getvalue())
    return path


def edit(path, table):
    path.with_suffix(".json").write_text(json.dumps(table), encoding="utf-8")


def runs(path, *words, skip=0):
    """The arguments of the starts that begin with these words."""
    found = [json.loads(f.read_text(encoding="utf-8")) for f in sorted(path.with_suffix(".log").iterdir())]
    return [r["args"][skip:] for r in found if r["args"][skip:][:len(words)] == list(words)]


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def opened(port):
    return [params["target"] for params in called(port, "host.shell.open")]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def do(port, session, view, title, row=None, /, **values):
    """Runs the action called `title`, of the row called `row` if there is one. `view` tells the
    reader which screen is meant; the ids come from its newest drawing."""
    view = port.shows[session]
    return port.act(session, action(view, title, item(view, row) if row else None), **values)


def fails(expected, port, session, view, title, row=None, /, **values):
    """The same for an action that has to end with this failure notice. Returns the view."""
    with redirect_stdout(io.StringIO()):
        reply = do(port, session, view, title, row, **values)
    notice = reply["effects"][0]
    assert notice["style"] == "failure" and expected in f"{notice['title']}: {notice['message']}", notice
    return reply


def pick(port, session, view, value):
    return port.act(session, port.shows[session]["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def picked(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]["value"]


def choices(view):
    return [n["props"]["title"] for n in view["root"]["props"]["searchBarAccessory"]["children"]]


def back(port, session, view):
    return port.act(session, port.shows[session]["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def has_more(view):
    return view["root"]["props"]["pagination"]["hasMore"]


def message(view):
    empty = items(view, "List.EmptyView")[0]
    return empty["title"], empty["description"]


def page(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def offers(view, title, row=None):
    ids = item(view, row)["actionIds"] if row else None
    return any(a["title"] == title and (ids is None or a["id"] in ids) for a in view["actions"])


def said(reply):
    """The title of a notice. The port kit puts its title and message on one line."""
    return reply["effects"][0]["title"].split(": ")[0] if reply.get("effects") else ""


def notes(props):
    return [a["text"] if "text" in a else a["tag"]["value"] for a in props["accessories"]]


def panel(view, title):
    """Markdown and facts beside a row."""
    row = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    side = row["children"][0]
    facts = {n["props"]["title"]: n["props"]["text"] for n in nodes(side) if n["type"].endswith("Metadata.Label")}
    return side["props"]["markdown"], facts


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def errors(view):
    return {n["props"]["id"]: n["props"]["error"] for n in nodes(view["root"]) if (n.get("props") or {}).get("error")}


def described(view):
    return {n["title"]: n["text"] for n in items(view, "Form.Description")}


# Atlassian

TOKENS = {"wiki.example.com": "c-token-1", "jira.example.com": "j-token-2"}
SERVERS = {"confluenceBaseUrl": "https://wiki.example.com/", "confluencePAT": TOKENS["wiki.example.com"],
           "jiraBaseUrl": "jira.example.com/jira", "jiraPAT": TOKENS["jira.example.com"]}
SEARCH, CONTENT = "/jira/rest/api/2/search", "/rest/api/content/search"
NOTICES = "/jira/plugins/servlet/nfj/"


class Atlassian:
    """A server that answers only to the right token. `table` maps `METHOD path` to data, a tuple
    of status, body and headers, or a function of the query and the body."""

    def __init__(self, table):
        self.table, self.asked = table, []

    def __call__(self, method, host, path, query, headers, body):
        if headers.get("authorization") != f"Bearer {TOKENS.get(host)}":
            return 401, {"message": "bad token"}, JSON
        query, body = {k: v[0] for k, v in parse_qs(query).items()}, json.loads(body) if body else None
        self.asked.append((f"{method} {path}", query, body))
        answer = self.table.get(f"{method} {path}", (404, {"errorMessages": ["No such thing"]}, JSON))
        if callable(answer):
            answer = answer(query, body)
        return answer if isinstance(answer, tuple) else (200, answer, JSON)

    def calls(self, name):
        return [(query, body) for asked, query, body in self.asked if asked == name]


@contextmanager
def atlassian(data, table, effects=None):
    server = Atlassian(table)
    with web(server) as (origin, seen), start("atlassian-data-center", data, effects, origin) as port:
        yield port, server, seen


def content(number, kind="page", star=False):
    return {
        "id": str(number), "type": kind, "title": f"План {number} 🚀", "_links": {"webui": f"/display/DEV/{number}"},
        "space": {"name": "Dev <Team>", "key": "DEV", "_links": {"webui": "/display/DEV"}},
        "history": {"createdDate": "2026-01-02T03:04:05.000+03:00", "createdBy": {"displayName": "Ann", "username": "ann"},
                    "lastUpdated": {"when": "2026-02-03T04:05:06.000+03:00", "by": {"displayName": "Bob"}}},
        "metadata": {"currentuser": {"favourited": {"isFavourite": star, "favouritedDate": 1767323045678}}},
    }


def test_atlassian_content_is_found_and_marked(data):
    def find(query, _):
        first = query["start"] == "0"
        return {"results": [content(1), content(2, "comment")] if first else [content(2, "comment"), content(3, "blogpost", True)],
                "totalSize": 3, "_links": {"next": "/more"} if first else {}}
    star = "/rest/experimental/relation/user/current/favourite/toContent/1"
    table = {f"GET {CONTENT}": find, f"PUT {star}": (200, "", {}), f"DELETE {star}": (204, "", {}),
             "GET /rest/api/user/current": {"username": "ann@example.com", "userKey": "k1"}}
    with atlassian(data, table) as (port, server, seen):
        session, view = port.open("confluence-search-content", preferences={**SERVERS, "paginationSize": "2"})
        week = (date.today() - timedelta(days=7)).isoformat()
        query = server.calls(f"GET {CONTENT}")[0][0]
        assert query["cql"].startswith(f'(type in (page, blogpost, comment)) AND (created >= "{week}"') and query["cql"].endswith("ORDER BY lastmodified DESC, created DESC")
        assert (query["limit"], sections(view), has_more(view)) == ("2", ["Updated Recently (2/3)"], True)
        view = more(port, session)
        assert sections(view) == ["Updated Recently (3/3)"] and not has_more(view)
        assert server.calls(f"GET {CONTENT}")[1][0]["start"] == "2"
        do(port, session, view, "Open in Browser", "План 1 🚀")
        do(port, session, view, "Edit in Browser", "План 3 🚀")
        do(port, session, view, "Open Space Homepage (Dev <Team>)", "План 2 🚀")
        assert opened(port) == ["https://wiki.example.com/display/DEV/1", "https://wiki.example.com/pages/editpage.action?pageId=3", "https://wiki.example.com/display/DEV"]
        assert not offers(view, "Edit in Browser", "План 2 🚀") and not offers(view, "Add to Favourites", "План 2 🚀")
        do(port, session, view, "Copy Link", "План 2 🚀")
        assert copied(port) == "https://wiki.example.com/display/DEV/2"
        view = do(port, session, view, "Add to Favourites", "План 1 🚀")
        assert said(view) == "Added to Favourites" and notes(item(view, "План 1 🚀"))[0] == "★"
        view = do(port, session, view, "Remove from Favourites", "План 1 🚀")
        assert offers(view, "Add to Favourites", "План 1 🚀")
        assert [len(server.calls(f"{method} {star}")) for method in ("PUT", "DELETE")] == [1, 1]
        view = do(port, session, view, "Show Details", "План 1 🚀")
        facts = panel(view, "План 1 🚀")[1]
        assert (facts["Type"], facts["Space"]) == ("Page", "Dev <Team>") and facts["Created"].endswith("by Ann") and facts["Updated"].endswith("by Bob")
        assert {host for _, host, *_ in seen} == {"wiki.example.com"}


def test_atlassian_content_queries(data):
    table = {f"GET {CONTENT}": {"results": [], "_links": {}}, "GET /rest/api/user/current": {"username": "ann@example.com"}}
    with atlassian(data, table) as (port, server, _):
        def last():
            return server.calls(f"GET {CONTENT}")[-1][0]["cql"]
        session, view = port.open("confluence-search-content", preferences=SERVERS)
        view = port.search(session, 'say "hi"')
        assert last() == 'title ~ "say \\"hi\\"" ORDER BY lastmodified DESC, created DESC' and message(view)[0] == "No Results"
        view = pick(port, session, view, "created_by_me")
        assert last() == '(title ~ "say \\"hi\\"") AND (creator = currentUser()) ORDER BY created DESC'
        do(port, session, view, "Copy CQL")
        assert copied(port) == '(title ~ "say \\"hi\\"") AND (creator = "ann@example.com") ORDER BY created DESC'
        do(port, session, view, "Open CQL Documentation")
        assert opened(port)[-1].startswith("https://developer.atlassian.com/")
        view = port.search(session, "space = DEV and creator = currentUser() order by title")
        assert last() == "space = DEV and creator = currentUser() order by title"
        view = pick(port, session, view, "content_type_page")
        asked = len(server.asked)
        view = port.search(session, "a")
        assert message(view)[0] == "Search Contents" and len(server.asked) == asked
        # The filter is still chosen the next time.
        assert picked(port.open("confluence-search-content", preferences=SERVERS)[1]) == "content_type_page"
        session, view = port.open("confluence-search-content", preferences={**SERVERS, "replaceCurrentUser": False})
        view = port.search(session, "creator = currentUser()")
        do(port, session, view, "Copy CQL")
        assert copied(port).startswith("creator = currentUser()")


def test_atlassian_problems_are_explained_and_pass(data):
    good = {"results": [content(1)], "totalSize": 1, "_links": {}}
    table = {}
    with atlassian(data, table) as (port, server, seen):
        def answer(value):
            table[f"GET {CONTENT}"] = value
        answer((500, "oops", HTML))
        session, view = port.open("confluence-search-content", preferences=SERVERS)
        assert message(view)[0] == "Server Problem"
        assert view["root"]["props"]["__hasServerSearch"]
        for value, title, words in [
            ((302, "", {"Location": "https://login.example.org/?os_destination=x"}), "Confluence Has Moved", "redirect"),
            ((200, "<html>Log in</html>", HTML), "Unexpected Answer", "web page"),
            ((400, {"message": f"Could not parse cql near {TOKENS['wiki.example.com']}"}, JSON), "Request Not Accepted", "Confluence says: Could not parse cql near •••"),
            ((403, {"message": "no"}, JSON), "Access Denied", "administrator"),
            ((429, "", {}), "Too Many Requests", "wait"),
            ((200, "{", JSON), "No Answer From Confluence", "does not understand"),
            ((200, {"x": 1}, JSON), "Something Went Wrong", "does not understand"),
        ]:
            answer(value)
            view = do(port, session, view, "Refresh")
            assert message(view)[0] == title and words in message(view)[1], message(view)
        answer(good)
        assert titles(do(port, session, view, "Refresh")) == ["План 1 🚀"]
        # Nobody but the configured server heard anything.
        assert {host for _, host, *_ in seen} == {"wiki.example.com"}
        session, view = port.open("confluence-search-content", preferences={**SERVERS, "confluencePAT": "wrong"})
        assert message(view)[0] == "Token Not Accepted" and offers(view, "Open Settings")
        # A change that fails is sent once and says so.
        session, view = port.open("confluence-search-content", preferences=SERVERS)
        path = "PUT /rest/experimental/relation/user/current/favourite/toContent/1"
        table[path] = (302, "", {"Location": "https://login.example.org/"})
        view = fails("Has Moved", port, session, view, "Add to Favourites", "План 1 🚀")
        assert len(server.calls(path)) == 1 and offers(view, "Add to Favourites", "План 1 🚀")


def test_atlassian_asks_only_for_the_server_a_command_needs(data):
    with atlassian(data, {}) as (port, _, seen):
        session, view = port.open("jira-board-view")
        assert message(view)[0] == "Set Up Jira"
        do(port, session, view, "Open Settings")
        assert called(port, "host.settings.open")
        for command in ("confluence-search-content", "confluence-search-user", "confluence-search-space"):
            only_jira = {name: SERVERS[name] for name in ("jiraBaseUrl", "jiraPAT")}
            assert message(port.open(command, preferences=only_jira)[1])[0] == "Set Up Confluence"
        for bad in ({"jiraBaseUrl": "https://jira.example.com/?a=1"}, {"jiraPAT": "with space"}):
            assert message(port.open("jira-search-issue", preferences={**SERVERS, **bad})[1])[0] == "Set Up Jira"
        assert seen == []


def test_atlassian_people(data):
    def person(key, name, status="current"):
        return {"user": {"userKey": key, "username": name.lower(), "displayName": name, "status": status}, "url": f"/display/~{name.lower()}"}
    results = [person("k1", "Ann"), person("k1", "Ann"), {"space": {}}, person("k2", "Боб", "deactivated")]
    table = {"GET /rest/api/search": {"results": results, "totalSize": 3, "_links": {}}, "GET /rest/api/user/current": {"userKey": "k1"}}
    with atlassian(data, table) as (port, server, _):
        session, view = port.open("confluence-search-user", preferences=SERVERS)
        assert message(view)[0] == "Search Users" and server.asked == []
        view = port.search(session, "an")
        assert server.calls("GET /rest/api/search")[0][0]["cql"].startswith('user.fullname ~ "an" AND type = user ORDER BY ')
        assert titles(view) == ["Ann", "Боб"] and [notes(item(view, name)) for name in ("Ann", "Боб")] == [["You"], ["Deactivated"]]
        do(port, session, view, "Open in Browser", "Ann")
        assert opened(port) == ["https://wiki.example.com/display/~ann"]
        do(port, session, view, "Copy User Key", "Боб")
        assert copied(port) == "k2"


def test_atlassian_spaces(data):
    space = {"key": "DEV", "name": "Develop", "type": "global", "_links": {"webui": "/display/DEV"}, "description": {"plain": {"value": "All\nabout it"}},
             "metadata": {"labels": {"results": [{"prefix": "my", "name": "favourite"}]}}}
    table = {"GET /rest/api/search": {"results": [{"space": space}], "totalSize": 1, "_links": {}}}
    with atlassian(data, table) as (port, server, _):
        session, view = port.open("confluence-search-space", preferences=SERVERS)
        assert message(view)[0] == "Search Spaces" and server.asked == []
        view = pick(port, session, view, "favourite_spaces")
        assert server.calls("GET /rest/api/search")[-1][0]["cql"].startswith("type = space AND space.type = favourite ORDER BY")
        assert item(view, "Develop")["subtitle"] == "All about it" and notes(item(view, "Develop")) == ["★", "Global Space"]
        do(port, session, view, "Copy Space Key", "Develop")
        assert copied(port) == "DEV"
        view = port.search(session, "dev")
        assert '(type = space AND space.title ~ "dev") AND (type = space' in server.calls("GET /rest/api/search")[-1][0]["cql"]
        table["GET /rest/api/search"] = (500, "", {})
        view = do(port, session, view, "Refresh", "Develop")
        assert message(view)[0] == "Server Problem"
        table["GET /rest/api/search"] = {"results": [{"space": space}], "_links": {}}
        assert titles(do(port, session, view, "Refresh")) == ["Develop"]


def issue(number, project="DEV", status="1", **fields):
    names = {"1": "Open", "2": "Doing", "9": "Odd"}
    return {"id": str(number), "key": f"{project}-{number}", "fields": {
        "summary": f"Issue {number}", "issuetype": {"name": "Bug"}, "status": {"id": status, "name": names[status]}, "priority": {"name": "Major"},
        "assignee": {"displayName": "Ann", "key": "ann-key"}, "reporter": {"displayName": "Bob"}, "created": "2026-01-02T03:04:05.000+0300",
        "updated": "2026-02-03T04:05:06.000+0300", "duedate": "2026-03-04",
        "timetracking": {"originalEstimate": "2h", "remainingEstimate": "1h", "remainingEstimateSeconds": 3600, "timeSpent": "1h"}, **fields}}


ME = {"GET /jira/rest/api/2/myself": {"key": "ann-key", "name": "ann"}}


def test_atlassian_issues_are_found(data):
    def find(query, _):
        at = int(query["startAt"])
        return {"startAt": at, "total": 3, "issues": [issue(1), issue(2)] if at == 0 else [issue(3)]}
    table = {**ME, f"GET {SEARCH}": find, "GET /jira/rest/api/2/project": [{"key": "DEV"}, {"key": "OPS"}, {"key": 'X") OR'}]}
    with atlassian(data, table) as (port, server, seen):
        session, view = port.open("jira-search-issue", preferences=SERVERS)
        query = server.calls(f"GET {SEARCH}")[0][0]
        assert (query["jql"], query["validateQuery"], query["maxResults"]) == ("updated >= -1w ORDER BY updated DESC", "false", "20")
        assert query["fields"].startswith("issuetype,summary,status") and sections(view) == ["Updated Recently (2/3)"]
        assert titles(more(port, session)) == ["Issue 1", "Issue 2", "Issue 3"]
        assert item(view, "Issue 1")["subtitle"] == "DEV-1@Ann" and notes(item(view, "Issue 1"))[1:] == ["Major", "Open"]
        # The server without the notifications plugin is asked for it once.
        assert len(server.calls(f"GET {NOTICES}Notification")) == 1
        do(port, session, view, "Open in Browser", "Issue 1")
        do(port, session, view, "Edit in Browser", "Issue 2")
        assert opened(port) == ["https://jira.example.com/jira/browse/DEV-1", "https://jira.example.com/jira/secure/EditIssue!default.jspa?id=2"]
        do(port, session, view, "Copy Key", "Issue 1")
        assert copied(port) == "DEV-1"
        view = port.search(session, "2")
        assert server.calls(f"GET {SEARCH}")[-1][0]["jql"].startswith('(summary ~ "2" OR issuekey in (DEV-2, OPS-2)) ORDER BY')
        # A copied query names only what exists.
        do(port, session, view, "Copy JQL", "Issue 1")
        assert copied(port) == '(summary ~ "2" OR issuekey in (DEV-2)) ORDER BY updated DESC, created DESC'
        view = pick(port, session, port.search(session, "ops-7"), "my_open_issues")
        assert server.calls(f"GET {SEARCH}")[-1][0]["jql"].startswith('((summary ~ "ops-7" OR issuekey in (OPS-7))) AND (assignee = currentUser() AND') or \
            server.calls(f"GET {SEARCH}")[-1][0]["jql"].startswith('(summary ~ "ops-7" OR issuekey in (OPS-7)) AND (assignee = currentUser() AND')
        do(port, session, view, "Copy JQL", "Issue 1")
        assert "assignee = ann AND" in copied(port)
        facts = panel(do(port, session, view, "Show Details", "Issue 1"), "Issue 1")[1]
        assert {name: facts[name] for name in ("Reporter", "Due", "Estimated", "Logged")} == {"Reporter": "Bob", "Due": "2026-03-04", "Estimated": "2h", "Logged": "1h"}
        assert len(server.calls("GET /jira/rest/api/2/project")) == 1 and {host for _, host, *_ in seen} == {"jira.example.com"}
        assert len(server.calls(f"GET {NOTICES}Notification")) == 1


def test_atlassian_status_is_changed_once(data):
    path = "/jira/rest/api/2/issue/DEV-1"
    steps = {"transitions": [{"id": "11", "name": "Stay", "to": {"id": "1", "name": "Open"}}, {"id": "21", "name": "Начать", "to": {"id": "2", "name": "Doing"}}]}
    table = {**ME, f"GET {SEARCH}": {"issues": [issue(1)], "total": 1}, f"GET {path}": issue(1), f"GET {path}/transitions": steps,
             f"POST {path}/transitions": (500, {"errorMessages": ["Busy"]}, JSON)}
    with atlassian(data, table) as (port, server, _):
        session, view = port.open("jira-search-issue", preferences=SERVERS)
        form = do(port, session, view, "Transition Status", "Issue 1")
        assert described(form) == {"Issue Key": "DEV-1", "Summary": "Issue 1", "Assignee": "Ann", "Status": "Open"}
        assert [n["title"] for n in items(form, "Form.Dropdown.Item")] == ["Choose what happens", "Начать (Open → Doing)"]
        form = fails("Choose what should happen", port, session, form, "Change Status", step="")
        assert list(errors(form)) == ["step"] and server.calls(f"POST {path}/transitions") == []
        form = fails("Busy", port, session, form, "Change Status", step="21")
        assert items(form, "Form.Dropdown")[0]["defaultValue"] == "21" and len(server.calls(f"POST {path}/transitions")) == 1
        table[f"POST {path}/transitions"] = (204, "", {})
        view = do(port, session, form, "Change Status", step="21")
        assert said(view) == "Status Changed" and titles(view) == ["Issue 1"]
        assert [body for _, body in server.calls(f"POST {path}/transitions")] == [{"transition": {"id": "21"}}] * 2
        table[f"GET {path}/transitions"] = {"transitions": []}
        form = do(port, session, view, "Transition Status", "Issue 1")
        assert "not allowed" in described(form)["Note"] and not offers(form, "Change Status")
        table[f"GET {path}"] = (404, {"errorMessages": ["Issue Does Not Exist"]}, JSON)
        assert "Issue Does Not Exist" in page(do(port, session, back(port, session, form), "Transition Status", "Issue 1"))


WORKLOGS = "/jira/rest/tempo-timesheets/4/worklogs"


def test_atlassian_work_is_logged_once(data):
    table = {**ME, f"GET {SEARCH}": {"issues": [issue(1)], "total": 1}, "GET /jira/rest/api/2/issue/DEV-1": issue(1), f"POST {WORKLOGS}": (404, "", {})}
    with atlassian(data, table) as (port, server, _):
        session, view = port.open("jira-search-issue", preferences=SERVERS)
        form = do(port, session, view, "Create Worklog", "Issue 1")
        assert described(form)["Remaining Now"] == "1h" and items(form, "Form.DatePicker")[0]["defaultValue"] == date.today().isoformat()
        form = fails("Choose a date", port, session, form, "Create Worklog", day="", spent="1 30", remaining="soon")
        assert set(errors(form)) == {"day", "spent", "remaining"}
        fails("longer than 0", port, session, form, "Create Worklog", day="2026-01-05", spent="0m")
        assert server.calls(f"POST {WORKLOGS}") == []
        form = fails("Tempo Timesheets", port, session, form, "Create Worklog", day="2026-01-05", spent="45m", comment="Тест 🚀")
        assert items(form, "Form.TextArea")[0]["defaultValue"] == "Тест 🚀" and len(server.calls(f"POST {WORKLOGS}")) == 1
        table[f"POST {WORKLOGS}"] = [{"tempoWorklogId": 5}]
        view = do(port, session, form, "Create Worklog", day="2026-01-05", spent="45m", comment="Тест 🚀", remaining="")
        assert said(view) == "Worklog Created" and titles(view) == ["Issue 1"]
        calls = [body for _, body in server.calls(f"POST {WORKLOGS}")]
        assert len(calls) == 2 and calls[1] == {
            "originTaskId": "1", "started": "2026-01-05", "comment": "Тест 🚀", "timeSpentSeconds": 2700, "remainingEstimate": 900,
            "endDate": None, "includeNonWorkingDays": False, "worker": "ann-key"}


def test_atlassian_worklogs_are_shown_and_edited(data):
    today = date.today()
    def log(number, day, seconds, key="DEV-1"):
        return {"tempoWorklogId": number, "originId": 100 + number, "started": f"{day} 00:00:00.000", "timeSpentSeconds": seconds, "comment": "Meeting",
                "issue": {"key": key, "summary": f"Work {number}", "issueType": "Task", "estimatedRemainingSeconds": 1800}}
    yesterday = today - timedelta(days=1)
    table = {**ME, "GET /jira/rest/api/2/issue/DEV-1": issue(1), f"GET {WORKLOGS}/101": log(1, today, 3600), f"PUT {WORKLOGS}/101/": {},
             f"POST {WORKLOGS}/search": [log(3, yesterday, 1800, "OPS-2"), log(1, today, 3600), log(2, today, 5400)]}
    with atlassian(data, table) as (port, server, _):
        session, view = port.open("jira-worklog-view", preferences={**SERVERS, "jiraWorkingHoursPerDay": "7.5"})
        sunday = today - timedelta(days=(today.weekday() + 1) % 7)
        assert server.calls(f"POST {WORKLOGS}/search")[0][1] == {"from": sunday.isoformat(), "to": today.isoformat(), "worker": ["ann-key"]}
        names = [f"{day.day}/{day:%b/%Y}" for day in (today, yesterday)]
        assert sections(view) == [f"{names[0]} · 2h 30m of 7.5h", f"{names[1]} · 30m of 7.5h"] and titles(view) == ["Work 1", "Work 2", "Work 3"]
        do(port, session, view, "Copy JQL", "Work 3")
        assert copied(port) == "issuekey in (DEV-1, OPS-2)"
        assert titles(port.search(session, "ops-2")) == ["Work 3"]
        view = pick(port, session, port.search(session, ""), "monthly")
        assert server.calls(f"POST {WORKLOGS}/search")[-1][1]["from"] == today.replace(day=1).isoformat()
        form = do(port, session, view, "Edit Worklog", "Work 1")
        assert (items(form, "Form.TextField")[0]["defaultValue"], items(form, "Form.TextArea")[0]["defaultValue"]) == ("1h", "Meeting")
        view = do(port, session, form, "Save Worklog", day=today.isoformat(), spent="1.5", comment="Longer", remaining="")
        body = server.calls(f"PUT {WORKLOGS}/101/")[0][1]
        assert said(view) == "Worklog Saved" and (body["originId"], body["timeSpentSeconds"], body["remainingEstimate"]) == (101, 5400, 0) and "worker" not in body
        assert len(server.calls(f"PUT {WORKLOGS}/101/")) == 1
        # The range is kept, a missing plugin is named, and the list comes back.
        table[f"POST {WORKLOGS}/search"] = (404, "", {})
        session, view = port.open("jira-worklog-view", preferences=SERVERS)
        assert message(view)[0] == "Worklogs Not Available"
        table[f"POST {WORKLOGS}/search"] = []
        view = do(port, session, view, "Refresh")
        assert message(view)[0] == "No Worklogs" and picked(view) == "monthly"


def test_atlassian_boards(data):
    board = "/jira/rest/agile/1.0/board"
    boards = [{"id": 7, "name": "Scrum", "type": "scrum"}, {"id": 8, "name": "Канбан", "type": "kanban"}, {"id": 9, "name": "Empty", "type": "scrum"}]
    columns = {"columnConfig": {"columns": [{"name": "To Do", "statuses": [{"id": "1"}]}, {"name": "In Work", "statuses": [{"id": "2"}]}]}}
    table = {
        # This server gives two boards at a time.
        f"GET {board}": lambda q, _: {"values": boards[int(q["startAt"]):][:2], "isLast": int(q["startAt"]) + 2 >= len(boards)},
        f"GET {board}/7/configuration": columns, f"GET {board}/9/configuration": columns,
        f"GET {board}/7/sprint": {"values": [{"id": 70, "name": "Sprint 5"}]}, f"GET {board}/9/sprint": {"values": []},
        f"GET {board}/7/sprint/70/issue": {"total": 3, "issues": [issue(1, epic={"name": "Launch"}), issue(2, status="2"), issue(3, status="9")]},
        f"GET {board}/8/issue": lambda q, _: {"startAt": int(q["startAt"]), "total": 2, "issues": [issue(4 + int(q["startAt"]))]},
    }
    with atlassian(data, table) as (port, server, _):
        session, view = port.open("jira-board-view", preferences=SERVERS)
        assert choices(view) == ["Scrum", "Канбан", "Empty"]
        assert sections(view) == ["To Do (1)", "In Work (1)", "Unmapped (1)"] and titles(view) == ["Issue 1", "Issue 2", "Issue 3"]
        assert notes(item(view, "Issue 1"))[0] == "Launch" and notes(item(view, "Issue 2"))[0] == "No Epic"
        assert server.calls(f"GET {board}/7/sprint")[0][0] == {"state": "active"}
        assert titles(port.search(session, "launch")) == ["Issue 1"] and titles(port.search(session, "in work")) == ["Issue 2"]
        view = port.search(session, "")
        do(port, session, view, "Copy URL", "Issue 1")
        assert copied(port) == "https://jira.example.com/jira/browse/DEV-1" and offers(view, "Transition Status", "Issue 1")
        view = pick(port, session, view, "8")
        assert sections(view) == ["Results (1/2)"] and has_more(view)
        assert titles(more(port, session)) == ["Issue 4", "Issue 5"]
        view = pick(port, session, view, "9")
        assert message(view)[0] == "No Active Sprint"
        # A board that cannot be read does not lock the others away, also the next time.
        table[f"GET {board}/7/configuration"] = (403, {"errorMessages": ["No"]}, JSON)
        pick(port, session, view, "7")
        session, view = port.open("jira-board-view", preferences=SERVERS)
        assert message(view)[0] == "Access Denied" and picked(view) == "7" and choices(view) == ["Scrum", "Канбан", "Empty"]
        view = pick(port, session, view, "9")
        assert message(view)[0] == "No Active Sprint"
        # The board is kept; a failure leaves a way back.
        table[f"GET {board}"] = (500, "", {})
        session, view = port.open("jira-board-view", preferences=SERVERS)
        assert message(view)[0] == "Server Problem"
        table[f"GET {board}"] = {"values": boards, "isLast": True}
        assert picked(do(port, session, view, "Refresh")) == "9"
        table[f"GET {board}"] = {"values": [], "isLast": True}
        assert message(port.open("jira-board-view", preferences=SERVERS)[1])[0] == "No Boards"


def test_atlassian_notifications(data):
    now = datetime.now()
    noon = now.replace(hour=0, minute=0, second=1)
    def notice(number, when, state):
        return {"notificationId": number, "title": f"DEV-{number} changed", "issueKey": f"DEV-{number}", "actionUser": "Боб", "content": "He *did* it",
                "date": "some time ago", "longDate": int(when.timestamp() * 1000), "state": state, "notificationsChildList": [{"content": "First"}]}
    rows = [notice(1, noon, 0), notice(2, noon - timedelta(days=1), 1), notice(3, noon - timedelta(days=9), 0)]
    def find(query, _):
        at, size = int(query["offSet"]), int(query["limit"])
        return {"notificationsList": rows[at:at + size], "count": 3, "unreadNotificationsCount": 2}
    done = (200, "<html></html>", HTML)
    table = {f"GET {NOTICES}Notification": find, f"POST {NOTICES}NotificationsCounter": done, f"POST {NOTICES}MarkNotificationsAsRead": done,
             f"POST {NOTICES}NotificationState": done, f"GET {SEARCH}": {"issues": [issue(1)], "total": 1}}
    with atlassian(data, table, {ASK: NO}) as (port, server, _):
        session, view = port.open("jira-notification-view", preferences={**SERVERS, "paginationSize": "2"})
        assert sections(view) == ["Today (1)", "Yesterday (1)"] and has_more(view)
        view = more(port, session)
        assert sections(view)[2] == "Earlier (1)" and notes(item(view, "DEV-1 changed")) == ["some time ago", "Unread"]
        assert titles(port.search(session, "unread")) == ["DEV-1 changed", "DEV-3 changed"] and titles(port.search(session, "read")) == ["DEV-2 changed"]
        view = do(port, session, port.search(session, ""), "Show Details", "DEV-1 changed")
        assert "First" in panel(view, "DEV-1 changed")[0] and panel(view, "DEV-1 changed")[1]["From"] == "Боб"
        marks = f"POST {NOTICES}MarkNotificationsAsRead"
        view = do(port, session, view, "Open in Browser", "DEV-1 changed")
        assert opened(port) == ["https://jira.example.com/jira/browse/DEV-1"] and server.calls(marks) == [({}, {"isRead": 1, "notificationId": 1})]
        do(port, session, view, "Open in Browser", "DEV-2 changed")
        assert len(server.calls(marks)) == 1
        view = do(port, session, view, "Mark as Unread", "DEV-2 changed")
        assert said(view) == "Marked as Unread" and server.calls(f"POST {NOTICES}NotificationState")[0][1] == {"state": True, "notificationId": 2}
        do(port, session, view, "Mark All as Read", "DEV-1 changed")
        assert len(called(port, ASK)) == 1 and len(server.calls(marks)) == 1
        port.effects[ASK] = YES
        view = do(port, session, view, "Mark All as Read", "DEV-1 changed")
        assert said(view) == "Marked All as Read" and [body for _, body in server.calls(marks)][1:] == [{}]
        # From the issue search.
        session, view = port.open("jira-search-issue", preferences=SERVERS)
        assert sections(view)[0] == "Notifications"
        view = do(port, session, view, "View More", "You have 2 unread notifications")
        assert titles(view)[0] == "DEV-1 changed" and len(server.calls(f"POST {NOTICES}NotificationsCounter")) == 1
        assert titles(back(port, session, view)) == ["Issue 1"]


def test_atlassian_without_the_notifications_plugin(data):
    path = f"GET {NOTICES}Notification"
    table = {path: (500, "", {})}
    with atlassian(data, table) as (port, server, _):
        session, view = port.open("jira-notification-view", preferences=SERVERS)
        assert message(view)[0] == "Server Problem"
        table[path] = (404, "<html></html>", HTML)
        view = do(port, session, view, "Refresh")
        assert message(view)[0] == "Notifications Not Available"
        do(port, session, view, "View the Plugin")
        assert opened(port)[0].startswith("https://marketplace.atlassian.com/apps/1217434/")
        asked = len(server.asked)
        session, view = port.open("jira-notification-view", preferences=SERVERS)
        assert message(view)[0] == "Notifications Not Available" and len(server.asked) == asked
        table[path] = {"notificationsList": [], "count": 0}
        assert message(do(port, session, view, "Check Again"))[0] == "No Notifications"
        assert message(port.open("jira-notification-view", preferences=SERVERS)[1])[0] == "No Notifications"


def test_atlassian_fields_join_the_search(data):
    fields = [{"id": "summary", "name": "Summary", "custom": False, "schema": {"type": "string"}}, {"id": "customfield_1", "name": "Tester", "custom": True, "schema": {"type": "user"}},
              {"id": "customfield_2", "name": "Очки", "custom": True, "schema": {"type": "number"}}, {"id": "assignee", "name": "Assignee", "custom": False, "schema": {"type": "user"}}]
    table = {"GET /jira/rest/api/2/field": (500, "", {}),
             f"GET {SEARCH}": {"names": {"customfield_1": "Tester"}, "total": 1, "issues": [issue(1, customfield_1={"displayName": "Eve"})]}}
    with atlassian(data, table) as (port, server, _):
        session, view = port.open("jira-manage-field", preferences=SERVERS)
        assert message(view)[0] == "Server Problem"
        table["GET /jira/rest/api/2/field"] = fields
        view = do(port, session, view, "Refresh")
        assert sections(view) == ["Custom Fields (2)", "System Fields (2)"] and notes(item(view, "Tester")) == ["user", "Custom"]
        assert not offers(view, "Add to Search", "Очки") and not offers(view, "Add to Search", "Assignee")
        do(port, session, view, "Copy Field ID", "Tester")
        assert copied(port) == "customfield_1"
        view = do(port, session, view, "Add to Search", "Tester")
        assert sections(view)[0] == "Added Fields (1)" and titles(port.search(session, "number")) == ["Очки"]
        session, issues = port.open("jira-search-issue", preferences=SERVERS)
        assert server.calls(f"GET {SEARCH}")[-1][0]["fields"].endswith(",customfield_1")
        assert panel(do(port, session, issues, "Show Details", "Issue 1"), "Issue 1")[1]["Tester"] == "Eve"
        session, view = port.open("jira-manage-field", preferences=SERVERS)
        assert sections(do(port, session, view, "Remove from Search", "Tester")) == ["Custom Fields (2)", "System Fields (2)"]


# Context7


SNIPPETS = {"snippets": [
    {"codeTitle": "Basic Page", "codeDescription": "Shows a page", "codeId": "https://nextjs.org/docs/page#1", "codeList": [{"language": "tsx", "code": "export default 1 // 🚀"}]},
    {"codeTitle": "Роутер", "codeDescription": "Links", "codeId": "", "codeList": [{"language": "js", "code": "router.push()"}]}]}
LIBRARY = {"id": "/vercel/next.js", "title": "Next.js", "trustScore": 10, "totalSnippets": 2500, "stars": 5}


class Context7:
    def __init__(self):
        self.trouble, self.asked = None, []

    def __call__(self, method, host, path, query, headers, body):
        query = {k: v[0] for k, v in parse_qs(query).items()}
        self.asked.append((path, query, headers.get("authorization")))
        assert (method, host) == ("GET", "context7.com")
        if self.trouble:
            return self.trouble
        if path == "/api/v1/search":
            other = {"id": "/a/small", "title": "Small", "trustScore": 3, "totalSnippets": 1, "stars": 99}
            return 200, {"results": [LIBRARY, other] if query["query"] != "nothing" else []}
        if path == "/api/v2/libs/search":
            return 200, {"results": []}
        if path == "/api/v1/vercel/next.js":
            return 200, SNIPPETS
        if path == "/api/v2/context":
            return 200, {"codeSnippets": [{"codeTitle": "Found by Context7", "codeList": [{"code": query["query"]}]}],
                         "infoSnippets": [{"breadcrumb": "Guide > Links", "content": "Text", "pageId": "nextjs.org/docs/links"}]}
        return 404, {"message": "unknown"}


@contextmanager
def context7(data, effects=None):
    server = Context7()
    with web(server) as (origin, _), start("context7", data, effects, origin) as port:
        yield port, server


def test_context7_libraries_are_found_and_kept(data):
    with context7(data, {ASK: NO, "host.quicklinks.create": {"status": "created"}}) as (port, server):
        session, view = port.open("search-libraries", preferences={"apiKey": "key-1"})
        assert sections(view) == ["Suggested Searches"] and server.asked == []
        view = port.search(session, "next")
        assert titles(view) == ["Next.js", "Small"] and server.asked[0] == ("/api/v1/search", {"query": "next"}, "Bearer key-1")
        assert notes(item(view, "Next.js"))[:2] == ["Trust 10.0", "2.5K snippets"]
        assert titles(pick(port, session, view, "popularity")) == ["Small", "Next.js"]
        do(port, session, view, "Copy Library ID", "Next.js")
        assert copied(port) == "/vercel/next.js"
        assert said(do(port, session, view, "Create Quicklink", "Next.js")) == "Quicklink Created"
        assert called(port, "host.quicklinks.create") == [{"link": "https://context7.com/vercel/next.js", "name": "Next.js Documentation"}]
        view = do(port, session, view, "Add to My Libraries", "Next.js")
        assert said(view) == "Added to My Libraries" and offers(view, "Remove from My Libraries", "Next.js")
        assert message(port.search(session, "nothing"))[0] == "No Matching Library"

        session, view = port.open("my-libraries")
        assert titles(view) == ["Next.js"]
        asked = len(server.asked)
        docs = do(port, session, view, "Search Documentation", "Next.js")
        assert titles(docs) == ["Basic Page", "Роутер"] and len(server.asked) == asked
        view = back(port, session, docs)
        assert said(do(port, session, view, "Refresh Library", "Next.js")) == "Refreshed" and len(server.asked) == asked + 1
        view = do(port, session, view, "Refresh All Libraries", "Next.js")
        assert said(view) == "Refreshed All Libraries"
        do(port, session, view, "Remove All Libraries", "Next.js")
        assert titles(port.open("my-libraries")[1]) == ["Next.js"]
        port.effects[ASK] = YES
        assert message(do(port, session, view, "Remove All Libraries", "Next.js"))[0] == "No Saved Libraries" and len(called(port, ASK)) == 2


def test_context7_documentation_and_snippets(data):
    effects = {ASK: YES, "host.ai.ask": lambda params: {"text": f"Explained {'Basic Page' in params['prompt']}"}}
    with context7(data, effects) as (port, server):
        session, view = port.open("search-documentation", arguments={"libraryId": "vercel/next.js"})
        assert titles(view) == ["Basic Page", "Роутер"] and server.asked[0][1] == {"type": "json", "tokens": "25000"} and server.asked[0][2] is None
        assert "export default 1 // 🚀" in panel(view, "Basic Page")[0]
        do(port, session, view, "Copy to Clipboard", "Basic Page")
        assert copied(port).startswith("# Basic Page\n\nShows a page")
        do(port, session, view, "Paste to Current App", "Роутер")
        assert "router.push()" in called(port, "host.clipboard.pasteText")[0]["text"]
        do(port, session, view, "Open in Browser", "Basic Page")
        assert opened(port) == ["https://nextjs.org/docs/page#1"]
        answer = do(port, session, view, "Ask AI", "Basic Page")
        assert page(answer) == "Explained True"
        view = back(port, session, answer)
        view = port.search(session, "роутер")
        assert titles(view) == ["Роутер", "Guide > Links", "Found by Context7"]
        assert server.asked[-1][1] == {"libraryId": "/vercel/next.js", "query": "роутер", "type": "json"}
        assert said(do(port, session, view, "Add to My Snippets", "Роутер")) == "Added to My Snippets"
        do(port, session, view, "Add to My Libraries", "Роутер")

        session, view = port.open("my-snippets")
        assert titles(view) == ["Роутер"] and "router.push()" in panel(view, "Роутер")[0]
        assert message(port.search(session, "absent"))[0] == "No Matching Snippet"
        view = do(port, session, port.search(session, ""), "Remove All Snippets", "Роутер")
        assert message(view)[0] == "No Saved Snippets" and len(called(port, ASK)) == 1

        # Without a library it searches what is kept here, and asks nobody.
        asked = len(server.asked)
        session, view = port.open("search-documentation")
        assert picked(view) == "all" and titles(port.search(session, "basic")) == ["Basic Page"] and len(server.asked) == asked


def test_context7_problems_are_explained_and_pass(data):
    with context7(data) as (port, server):
        server.trouble = (429, {"message": "limit"}, {"context7-quota-tier": "anonymous"})
        session, view = port.open("search-libraries")
        view = port.search(session, "next")
        assert message(view)[0] == "Request Limit Reached" and offers(view, "Open Settings")
        server.trouble = None
        assert titles(do(port, session, view, "Refresh")) == ["Next.js", "Small"]
        server.trouble = (401, {"message": "Invalid key secret-9"})
        session, view = port.open("search-documentation", arguments={"libraryId": "/vercel/next.js"}, preferences={"apiKey": "secret-9"})
        assert message(view)[0] == "API Key Refused" and "secret-9" not in json.dumps(view)
        # A redirect to another site is not followed.
        server.trouble = (301, {"redirectUrl": "https://other.example/x"})
        assert message(do(port, session, view, "Refresh"))[0] == "Library Moved"
        server.trouble = None
        assert titles(do(port, session, view, "Refresh")) == ["Basic Page", "Роутер"]
        assert titles(port.open("my-snippets")[1]) == [] and titles(port.open("my-libraries")[1]) == []


# Quick Git


SKIP = 6
HASH = "1" * 40


def status(*files, head="main", upstream="origin/main", counts="+0 -0"):
    lines = [f"# branch.oid {HASH}", f"# branch.head {head}"] + ([f"# branch.upstream {upstream}", f"# branch.ab {counts}"] if upstream else [])
    return "\0".join([*lines, *files, ""])


def changed(code, path, module="N..."):
    return f"1 {code} {module} 100644 100644 100644 {HASH} {HASH} {path}"


@contextmanager
def repository(data, table, effects=None, name="app"):
    """A folder that the fake git takes for a repository, already chosen."""
    folder = data.resolve() / "home" / "work" / name
    (folder / ".git").mkdir(parents=True)
    git = scripted(data.resolve() / "bin" / "git", SKIP)
    table = {"rev-parse --show-toplevel": f"{folder.as_posix()}\n", "--no-optional-locks status": status(), **table}
    edit(git, table)
    with start("quick-git", data, effects) as port:
        session, view = port.open("set-repo")
        do(port, session, view, "Update Repo", str(Path("work") / name))
        yield port, git, table, folder


def git_runs(git, *words):
    return runs(git, *words, skip=SKIP)


def test_quick_git_sets_the_repository(data):
    home = data.resolve() / "home"
    for name in ("work/one", "work/два 🚀", "node_modules/x"):
        (home / name / ".git").mkdir(parents=True)
    git = scripted(data.resolve() / "bin" / "git", SKIP)
    one, two = home / "work" / "one", home / "work" / "два 🚀"
    edit(git, {"rev-parse --show-toplevel": f"{two.as_posix()}\n", "--no-optional-locks status": status()})
    with start("quick-git", data) as port:
        session, view = port.open("quick-git")
        assert message(view)[0] == "Please Select a Repo"
        view = do(port, session, view, "Set Repo")
        labels = [str(Path("work") / "one"), str(Path("work") / "два 🚀")]
        assert titles(view) == labels
        do(port, session, view, SHOW, labels[0])
        assert called(port, "host.shell.reveal") == [{"path": str(one)}]
        view = do(port, session, view, "Update Repo", labels[1])
        assert said(view) == "Repo Set" and message(view) == ("On Branch main", "Up to date with origin/main.")
        view = port.open("set-repo")[1]
        # What was used comes first.
        assert titles(view) == labels[::-1] and notes(item(view, labels[1])) == ["Current Repo"]
        session, view = port.open("set-repo", preferences={"repo-locations": str(home / "missing")})
        assert "Folder Not Found" in message(view)[0] and offers(view, "Open Settings")
        form = do(port, session, view, "Choose Specific Repo")
        fails("There is no folder", port, session, form, "Set Repo", newRepo=str(home / "missing"))
        edit(git, {"rev-parse": ["", "fatal: not a git repository", 128]})
        fails("not a git repository", port, session, form, "Set Repo", newRepo=str(one))
        assert said(do(port, session, form, "Unset Repo")) == "Repo Unset"
        assert message(port.open("quick-git")[1])[0] == "Please Select a Repo"


def test_quick_git_stages_and_commits(data):
    files = [changed(".M", "src/план 🚀.txt"), changed("M.", "ready.txt"), f"2 R. N... 100644 100644 100644 {HASH} {HASH} R090 new name.txt\0old name.txt", "? notes/"]
    table = {"--no-optional-locks status": status(*files, counts="+2 -1"), "diff --no-ext-diff --histogram HEAD --": "+добавлено\n```\n", "add": "", "restore": "", "commit": "", "stash": "No local changes to save\n"}
    effects = {ASK: NO, "host.apps.list": [{"name": "Editor", "path": "/apps/editor"}, {"name": "Broken"}]}
    with repository(data, table, effects) as (port, git, table, folder):
        (folder / "ready.txt").write_text("x")
        session, view = port.open("quick-git")
        plan, renamed = "src/план 🚀.txt", "old name.txt → new name.txt"
        assert titles(view) == [plan, "ready.txt", renamed, "notes/"]
        facts = panel(view, renamed)[1]
        assert (facts["Status"], facts["Similarity to Original"], facts["Ahead"], facts["Behind"]) == ("Staged: Renamed", "90%", "2 commits", "1 commit")
        assert titles(port.search(session, "untracked")) == ["notes/"]
        view = do(port, session, port.search(session, ""), "Show Diff", plan)
        assert "````diff\n+добавлено" in panel(view, plan)[0] and git_runs(git, "diff")[0][-3:] == ["HEAD", "--", plan]
        view = do(port, session, view, "Add File", plan)
        view = do(port, session, view, "Unstage File", renamed)
        assert git_runs(git, "add") == [["add", "--", plan]] and git_runs(git, "restore") == [["restore", "--staged", "--", "new name.txt", "old name.txt"]]
        do(port, session, view, "Reset File", plan)
        do(port, session, view, "Reset All Unstaged Files", plan)
        questions = called(port, ASK)
        assert plan in questions[0]["message"] and "in app" in questions[1]["message"] and "1 file" in questions[1]["message"] and len(git_runs(git, "restore")) == 1
        port.effects[ASK] = YES
        view = do(port, session, view, "Reset File", plan)
        view = do(port, session, view, "Reset All Unstaged Files", plan)
        view = do(port, session, view, "Unstage All Files", plan)
        view = do(port, session, view, "Add All Files", plan)
        view = do(port, session, view, "Stash All Files", plan)
        assert git_runs(git, "restore")[1:] == [["restore", "--", plan], ["restore", "--", "."], ["restore", "--staged", "--", "."]]
        assert git_runs(git, "add")[1:] == [["add", "--", "."]] and git_runs(git, "stash") == [["stash"]]
        assert not offers(view, "Reset File", "notes/") and not offers(view, "Reset File", "ready.txt")
        form = do(port, session, view, "Commit Message", plan)
        fails("Enter a message", port, session, form, "Commit", commitMsg=" ")
        words = "Fix \"quotes\" & $(touch x); `ls` %PATH%\n\nПодробно 🚀"
        view = do(port, session, form, "Commit", commitMsg=words)
        assert said(view) == "Changes Committed" and git_runs(git, "commit") == [["commit", "-m", words]]
        do(port, session, view, "Copy Filename", "ready.txt")
        assert copied(port) == "ready.txt"
        do(port, session, view, "Open File", "ready.txt")
        assert opened(port) == [str(folder / "ready.txt")]
        apps = do(port, session, view, "Open With…", "ready.txt")
        assert titles(apps) == ["Editor"]
        do(port, session, apps, "Open", "Editor")
        assert called(port, "host.shell.openWithApp") == [{"path": str(folder / "ready.txt"), "appPath": "/apps/editor"}]
        # Every call is for the chosen folder, and names are never patterns.
        starts = [json.loads(f.read_text(encoding="utf-8")) for f in git.with_suffix(".log").iterdir()]
        assert all("--literal-pathspecs" in s["args"][:SKIP] and Path(s["folder"]).resolve() == folder for s in starts)


def test_quick_git_failures_keep_the_work(data):
    table = {"--no-optional-locks status": status(changed("M.", "a.txt")), "commit": ["", "hook said no\n", 1], "pull": ["", "fatal: could not read from remote\n", 1], "fetch": ""}
    with repository(data, table) as (port, git, table, folder):
        session, view = port.open("quick-git")
        form = do(port, session, view, "Commit Message", "a.txt")
        form = fails("hook said no", port, session, form, "Commit", commitMsg="Привет")
        assert items(form, "Form.TextArea")[0]["defaultValue"] == "Привет" and len(git_runs(git, "commit")) == 1
        view = fails("could not read from remote", port, session, back(port, session, form), "Pull", "a.txt")
        assert said(do(port, session, view, "Fetch", "a.txt")) == "Fetched"
        table["--no-optional-locks status"] = ["", "fatal: index file corrupt\n", 128]
        edit(git, table)
        view = do(port, session, view, "Refresh", "a.txt")
        assert "index file corrupt" in message(view)[1] and offers(view, "Change Current Repo")
        table["--no-optional-locks status"] = status(upstream="")
        edit(git, table)
        assert message(do(port, session, view, "Refresh")) == ("On Branch main", "Nothing to commit, the working tree is clean.")


def test_quick_git_force_push_names_its_target_and_asks(data):
    where = "refs/heads/ветка\torigin\trefs/heads/dev\torigin\trefs/heads/dev\n"
    table = {"--no-optional-locks status": status(head="ветка", upstream="origin/dev", counts="+1 -1"), "for-each-ref --format=": "", "push": ["", " ! [rejected] ветка -> dev (non-fast-forward)\n", 1],
             "push --force-with-lease": ""}
    with repository(data, table, {ASK: NO}) as (port, git, table, folder):
        table[" ".join(["for-each-ref", "--format=%(refname)%09%(push:remotename)%09%(push:remoteref)%09%(upstream:remotename)%09%(upstream:remoteref)"])] = where
        edit(git, table)
        session, view = port.open("quick-git")
        assert not offers(view, "Force Push…")
        view = fails("rejected", port, session, view, "Push")
        do(port, session, view, "Force Push…")
        question = called(port, ASK)[0]
        assert question["title"] == "Force-Push to origin/dev?" and "“ветка” of app" in question["message"]
        assert git_runs(git, "push") == [["push"]]
        port.effects[ASK] = YES
        view = do(port, session, view, "Force Push…")
        assert said(view) == "Force-Pushed" and not offers(view, "Force Push…")
        assert git_runs(git, "push")[1:] == [["push", "--force-with-lease", "origin", "refs/heads/ветка:refs/heads/dev"]]


def test_quick_git_branches_and_worktrees(data):
    beside = (data.resolve() / "home" / "work" / "fix it")
    listing = f"*\trefs/heads/main\t/x\n \trefs/heads/fix\t{beside.as_posix()}\n \trefs/heads/ж/🚀\t\n"
    table = {"for-each-ref --sort=-committerdate": listing, "switch": "", "worktree": "", "branch -d": ["", "error: the branch 'x' is not fully merged\n", 1], "branch -D": ""}
    with repository(data, table, {ASK: NO}) as (port, git, table, folder):
        session, view = port.open("quick-git")
        view = do(port, session, view, "Change Current Branch")
        assert titles(view) == ["main", "fix", "ж/🚀"] and notes(item(view, "main")) == ["Current"]
        assert not offers(view, "Delete This Branch", "main") and not offers(view, "Delete This Branch", "fix")
        view = do(port, session, view, "Switch to This Branch", "ж/🚀")
        view = do(port, session, view, "Switch to Last Branch", "main")
        assert git_runs(git, "switch") == [["switch", "--no-guess", "ж/🚀"], ["switch", "-"]]
        do(port, session, view, "Delete This Branch", "ж/🚀")
        assert "ж/🚀" in called(port, ASK)[0]["title"] and git_runs(git, "branch") == []
        # Commits that only this branch has take a second question.
        answers = iter([YES, NO, YES, YES])
        port.effects[ASK] = lambda _: next(answers)
        do(port, session, view, "Delete This Branch", "ж/🚀")
        assert "They will be lost" in called(port, ASK)[2]["message"] and git_runs(git, "branch") == [["branch", "-d", "--", "ж/🚀"]]
        view = do(port, session, view, "Delete This Branch", "ж/🚀")
        assert said(view) == "Deleted the branch" and git_runs(git, "branch")[-1] == ["branch", "-D", "--", "ж/🚀"]
        port.effects[ASK] = YES
        view = do(port, session, view, "Delete This Worktree", "fix")
        assert "fix it" in called(port, ASK)[-1]["message"] and git_runs(git, "worktree") == [["worktree", "remove", "--", beside.as_posix()]]
        form = do(port, session, view, "Create New Branch", "main")
        for bad in ("", "--force", "a b", "../up"):
            fails("The name", port, session, form, "Create Branch", newBranch=bad)
        view = do(port, session, form, "Create Branch", newBranch="feature/ё")
        assert said(view) == "Created the branch" and git_runs(git, "switch")[-1] == ["switch", "-c", "feature/ё"]
        form = do(port, session, view, "Create New Worktree", "main")
        assert said(do(port, session, form, "Create Worktree", newWorktree="side")) == "Created the worktree"
        assert git_runs(git, "worktree")[-1] == ["worktree", "add", "../side"]


def test_quick_git_submodules(data):
    modules = "submodule.lib.path\nlibs/lib\0submodule.lib.url\ngit@example.com:a/lib.git\0"
    with repository(data, {"config --file .gitmodules": modules}) as (port, git, table, folder):
        (folder / ".gitmodules").write_text("x")
        module = folder / "libs" / "lib"
        module.mkdir(parents=True)
        session, view = port.open("quick-git")
        view = do(port, session, view, "View Submodules")
        assert titles(view) == ["lib"]
        do(port, session, view, "View Remote Repo", "lib")
        assert opened(port) == ["https://example.com/a/lib"]
        # git answers with the repository around a submodule that is not there yet.
        fails("Not Checked Out Yet", port, session, view, "Switch to Submodule", "lib")
        table["rev-parse --show-toplevel"] = f"{module.as_posix()}\n"
        edit(git, table)
        assert said(do(port, session, view, "Switch to Submodule", "lib")) == "Repo Set"
        assert view and port.open("quick-git")[1]["title"] == "Git Status: lib"


def test_quick_git_without_git(data):
    (data / "home" / "work" / "app" / ".git").mkdir(parents=True)
    with start("quick-git", data) as port:
        session, view = port.open("set-repo")
        fails("Git Is Not Installed", port, session, view, "Update Repo", str(Path("work") / "app"))


# Project Companion


def test_project_companion_keeps_projects(data):
    with start("project-companion", data, {ASK: NO}) as port:
        session, view = port.open("index")
        assert message(view)[0] == "No Projects Yet"
        form = do(port, session, view, "Create Project")
        form = fails("Enter a title", port, session, form, "Create Project", title=" ", website="example.com")
        assert list(errors(form)) == ["title"]
        view = do(port, session, form, "Create Project", title="Сайт 🚀", description="**Big** plan", status="In Review", website="example.com", design="https://figma.com/x", favorite="design")
        assert said(view) == "Project Created" and notes(item(view, "Сайт 🚀")) == ["In Review"]
        markdown, facts = panel(view, "Сайт 🚀")
        assert markdown == "**Big** plan" and facts == {"Status": "In Review", "Website": "example.com", "Design Files": "https://figma.com/x"}
        # The favourite link is what Return opens.
        first = item(view, "Сайт 🚀")["actionIds"][0]
        port.act(session, first)
        do(port, session, view, "Open Website in Browser", "Сайт 🚀")
        assert opened(port) == ["https://figma.com/x", "https://example.com/"]
        form = do(port, session, view, "Edit Project", "Сайт 🚀")
        assert items(form, "Form.TextField")[0]["defaultValue"] == "Сайт 🚀"
        view = do(port, session, form, "Edit Project", title="Shop", description="", status="Blocked", website="", design="", favorite="website")
        assert titles(view) == ["Shop"] and titles(port.search(session, "blocked")) == ["Shop"]
        assert message(port.search(session, "сайт"))[0] == "No Matching Project"
        view = port.search(session, "")
        do(port, session, view, "Delete Project", "Shop")
        assert "Shop" in called(port, ASK)[0]["message"] and titles(port.open("index")[1]) == ["Shop"]
        port.effects[ASK] = YES
        assert message(do(port, session, view, "Delete Project", "Shop"))[0] == "No Projects Yet"
    with start("project-companion", data) as port:
        assert message(port.open("index")[1])[0] == "No Projects Yet"


# QuickSnip


def test_quicksnip_finds_and_keeps_snippets(data):
    index = [{"category": "strings", "slug": "slugify", "title": "Slugify", "description": "Makes a slug", "tags": ["text"], "contributors": ["someone"], "languages": ["js", "py"]},
             {"category": "arrays", "slug": "flatten", "title": "Flatten", "description": "Плоский 🚀", "tags": [], "contributors": [], "languages": ["js"]}]
    codes = {"strings/slugify": {"js": "slug() // `x`", "py": "slug"}, "arrays/flatten": {"js": "flat()"}}
    state = {"down": True}

    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "www.quicksnip.app")
        if state["down"]:
            return 503, "down"
        name = path.removeprefix("/data/snippets/").removesuffix(".json")
        if name == "index":
            return 200, index
        return (200, {"code": codes[name]}) if name in codes else (404, "")

    with web(routes) as (origin, seen), start("quicksnip", data, origin=origin) as port:
        session, view = port.open("find-snippet")
        assert message(view)[0] == "Could Not Load the Snippets"
        state["down"] = False
        view = do(port, session, view, "Refresh")
        assert titles(view) == ["JavaScript", "Python"] and notes(item(view, "JavaScript")) == ["2 snippets"]
        view = do(port, session, view, "Snippets", "JavaScript")
        assert titles(view) == ["Slugify", "Flatten"]
        markdown = panel(view, "Slugify")[0].replace("\\", "")
        assert "```javascript\nslug() // `x`\n```" in markdown and "[someone](https://github.com/someone)" in markdown and "MIT License" in markdown
        assert titles(port.search(session, "text")) == ["Slugify"]
        view = port.search(session, "")
        do(port, session, view, "Copy Snippet", "Flatten")
        do(port, session, view, "Paste Snippet", "Slugify")
        assert copied(port) == "flat()" and called(port, "host.clipboard.pasteText") == [{"text": "slug() // `x`"}]
        do(port, session, view, "Open QuickSnip", "Flatten")
        assert opened(port) == ["https://www.quicksnip.app/snippets/arrays/flatten"]
        # For a day the copies on this computer are enough, also without a connection.
        state["down"], asked = True, len(seen)
        session, view = port.open("find-snippet")
        assert titles(do(port, session, view, "Snippets", "JavaScript")) == ["Slugify", "Flatten"] and len(seen) == asked
        # The code of a language that was never opened is not here yet.
        session, view = port.open("find-snippet")
        view = do(port, session, view, "Snippets", "Python")
        assert message(view)[0] == "Could Not Load the Snippets"
        state["down"] = False
        assert titles(do(port, session, view, "Refresh")) == ["Slugify"]


if __name__ == "__main__":
    run(globals())
