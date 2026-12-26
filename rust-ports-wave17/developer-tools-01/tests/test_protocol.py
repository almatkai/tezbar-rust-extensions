"""Protocol tests for the developer-tools-01 lane. Run through tools/remote.py.

Every request goes to a local server and every link, copy, paste and question to this file, so nothing
here can reach an account, a browser, another app or the clipboard. The home folder is a made-up one.
"""
from contextlib import contextmanager
from datetime import datetime, timedelta
import json
from pathlib import Path
import sys
from urllib.parse import parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode()))
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, home=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    env = {"TEZBAR_W17_HOME": str(home or data / "home")}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        port.say, replies, inner, current = say, [], port.request, {}

        def request(method, **params):
            session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
            # The extension ignores buttons of a view that was replaced, so a test must not press them.
            assert not pressed or f'"{pressed}"' in current[session], "this view was already replaced"
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and reply.get("root"):
                current[session] = json.dumps(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, button, row=None, kind="List.Item", /, **values):
    return port.act(session, action(view, button, row and item(view, row, kind)), **values)


def notice(reply):
    """The headline of a toast, which is "headline: details"."""
    return " ".join((effect.get("title") or "").split(": ")[0] for effect in reply.get("effects") or [] if effect["kind"] == "toast")


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    root = view["root"]
    if row:
        root = next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    kind = "Grid.EmptyView" if root["type"] == "Grid" else "List.EmptyView"
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, kind))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for method, params in port.calls if method == "host.shell.open"]


def copied(port):
    params = [params for method, params in port.calls if method == "host.clipboard.write"][-1]
    return params["text"] if "text" in params else json.dumps(params, ensure_ascii=False)


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "invalid JSON"), ((429, {}, {"Retry-After": "60"}), "rate limiting")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view) and not titles(view, "Grid.Item"), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def trays(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def click(port, title):
    menu = trays(port)[-1]
    entry = next(i for i in menu["items"] if i["title"] == title)
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def pump(port, count):
    """Serves host calls of background work until the menu was drawn `count` times."""
    while len(trays(port)) < count:
        frame = port._frame(20)
        assert frame["type"] == "request", frame
        port._serve(frame)


def bearer(token, answer):
    """An answer for the right token only."""
    def check(query, body, headers):
        if headers.get("authorization") != f"Bearer {token}":
            return 401, {"error": "bad token"}
        return answer(query, body, headers) if callable(answer) else answer
    return check


def said(reply):
    """What a command without a view answers."""
    return json.dumps(reply, ensure_ascii=False)


def graphql(table):
    """Answers a GraphQL request by the first key of `table` that is in the query."""
    def answer(query, body, headers):
        text = " ".join(body["query"].split())
        for part, data in table.items():
            if part in text:
                return data(body["variables"]) if callable(data) else data
        raise AssertionError(f"Unexpected question: {text}")
    return answer


# --- CodeSnap and Mem --------------------------------------------------------------------------

def test_codesnap(data):
    clip = {"host.clipboard.read": lambda _: {"text": "let имя = \"😀\";\r\n"}}
    with drive(data, "codesnap", effects=clip) as port:
        session, view = port.open("index")
        assert fields(view)["code"]["defaultValue"] == "let имя = \"😀\";\n"
        view = press(port, session, view, "Create Snippet", name="", code="  ")
        assert "Enter a name" in fields(view)["name"]["error"] and fields(view)["code"]["error"], view
        press(port, session, view, "Create Snippet", name="My #1", code="a = 1 & 2\n")
        assert opened(port) == ["https://codesnap.dev/editor?code=a%20%3D%201%20%26%202%0A&name=My%20%231&tag=Raycast"]
        view = press(port, session, view, "Create Snippet", name="Long", code="x" * 5000)
        assert opened(port)[-1] == "https://codesnap.dev/editor" and copied(port) == "x" * 5000 and "Paste" in notice(view)


def test_codesnap_without_a_clipboard(data):
    with drive(data, "codesnap", effects={"host.clipboard.read": RuntimeError("no text")}) as port:
        _, view = port.open("index")
        assert fields(view)["code"]["defaultValue"] == ""


def test_mem(data):
    made = []

    def note(query, body, headers):
        assert headers["authorization"] == "Bearer mem-s3cret"
        made.append(body)
        return {"id": "n1", "title": "Покупки 😀"}
    site = Site({"POST api.mem.ai/v2/notes": note})
    with drive(data, "mem", site, ["mem-s3cret"]) as port:
        session, view = port.open("index")
        view = press(port, session, view, "Create Mem", content="text")
        assert "API key" in json.dumps(view["effects"]) and not site.calls
        session, view = port.open("index", preferences={"apiToken": "mem-s3cret"})
        view = press(port, session, view, "Create Mem", content=" ")
        assert fields(view)["content"]["error"]
        site.down = (503, "<h1>down</h1>")
        view = press(port, session, view, "Create Mem", content="# Покупки 😀\n- milk")
        assert "HTTP 503" in json.dumps(view["effects"]) and fields(view)["content"]["defaultValue"].startswith("# Покупки")
        # A note that may have been saved must not be sent a second time by the extension itself.
        assert len(site.calls) == 1
        site.down = (401, {"error": "mem-s3cret is not valid"})
        view = press(port, session, view, "Create Mem", content="x")
        site.down = None
        view = press(port, session, view, "Create Mem", content="# Покупки 😀\n- milk")
        assert made == [{"content": "# Покупки 😀\n- milk"}] and "Покупки 😀" in says(view), says(view)
        press(port, session, view, "Open Mem")
        assert opened(port) == ["https://mem.ai"] or opened(port) == ["https://mem.ai/"]


# --- Prettier ----------------------------------------------------------------------------------

def format_with(data, command, code, home=None, **preferences):
    effects = {"host.clipboard.read": {"text": code}, "host.clipboard.pasteText": True}
    with drive(data, "prettier", effects=effects, home=home) as port:
        session, reply = port.open(command, preferences=preferences)
        writes = [params for method, params in port.calls if method == "host.clipboard.write"]
        pastes = [params["text"] for method, params in port.calls if method == "host.clipboard.pasteText"]
        return said(reply), copied(port) if writes else None, pastes


def test_prettier_formats_every_language(data):
    for command, code, result in [
        ("formatJavaScript", "const имя='😀'\nif(a){b()}", "const имя = \"😀\";\nif (a) {\n  b();\n}\n"),
        ("formatTypeScript", "type A={a:string,b?:number}\nlet x:A={a:'1'}", "type A = { a: string; b?: number };\nlet x: A = { a: \"1\" };\n"),
        ("formatJSON", "{\"a\":[1,2],\"б\":null}", "{ \"a\": [1, 2], \"б\": null }\n"),
        ("formatCSS", "a{color:red;b:c}", "a {\n  color: red;\n  b: c;\n}\n"),
        ("formatHTML", "<div><p>Привет</p></div>", "<div><p>Привет</p></div>\n"),
    ]:
        reply, clip, pastes = format_with(data, command, code, copyImmediately=True, pasteImmediately=False)
        assert clip == result and not pastes, (command, reply, clip)
        assert "copied" in reply


def test_prettier_pastes_and_wraps(data):
    reply, clip, pastes = format_with(data, "formatJavaScript", "a='b'", copyImmediately=False, pasteImmediately=True, formatAsMarkdownCodeBlock=True)
    assert len(pastes) == 1 and pastes[0].startswith("```") and "a = \"b\";" in pastes[0] and "pasted" in reply, (reply, pastes)


def test_prettier_settings_and_problems(data):
    home = data / "own-home"
    home.mkdir()
    (home / ".prettierrc").write_text("semi: false\nsingleQuote: true\n", encoding="utf-8")
    _, clip, _ = format_with(data, "formatJavaScript", "a=\"b\";", home=home, copyImmediately=True, pasteImmediately=False)
    assert clip == "a = 'b'\n"
    for code in ["let = = 1", "  "]:
        effects = {"host.clipboard.read": {"text": code}}
        with drive(data, "prettier", effects=effects, home=home) as port:
            try:
                _, reply = port.open("formatJavaScript")
                words = said(reply)
            except AssertionError as error:
                words = str(error)
            assert "clipboard" in words.lower() or "javascript" in words.lower(), words
            assert not [m for m, _ in port.calls if m in ("host.clipboard.write", "host.clipboard.pasteText")]


# --- zNotch ------------------------------------------------------------------------------------

@mac_only
def test_znotch(data):
    apps = [{"name": "zNotch", "bundleId": "xyz.kondor.znotch"}]
    with drive(data, "znotch", effects={"host.apps.list": lambda _: apps}) as port:
        for command in ["hide", "show", "toggle"]:
            port.open(command)
            assert opened(port)[-1] == f"xyz.kondor.znotch://v1/manage?action={command}"
        apps.clear()
        port.open("toggle", error="not installed")
        assert len(opened(port)) == 3


@windows_only
def test_znotch_is_only_for_the_mac(data):
    with drive(data, "znotch") as port:
        assert port.manifest["platforms"] == ["macOS"]
        assert all(command["platforms"] == ["macOS"] for command in port.manifest["commands"])


# --- GitHub Enterprise -------------------------------------------------------------------------

SERVER = {"graphqlEndpoint": "https://git.corp.example/api/graphql", "username": "ann", "token": "ghe-s3cret"}
ISSUE = {"__typename": "Issue", "id": "I1", "title": "Баг 😀", "number": 7, "url": "https://git.corp.example/a/b/issues/7",
         "createdAt": "2026-01-02T03:04:05Z", "state": "OPEN", "author": {"login": "ann"}, "repository": {"nameWithOwner": "a/b"}}
PULL = {**ISSUE, "__typename": "PullRequest", "id": "P1", "title": "Fix it", "number": 8, "isDraft": False,
        "url": "https://git.corp.example/a/b/pull/8",
        "repository": {"nameWithOwner": "a/b", "mergeCommitAllowed": True, "squashMergeAllowed": True, "rebaseMergeAllowed": False}}
REPO = {"id": "R1", "name": "b", "nameWithOwner": "a/b", "url": "https://git.corp.example/a/b", "description": "Код",
        "updatedAt": "2026-01-02T03:04:05Z", "visibility": "PRIVATE", "isFork": False, "isArchived": True,
        "primaryLanguage": {"name": "Rust", "color": "#dea584"}}
CORP = "POST git.corp.example/api/graphql"


def user_with(field, rows):
    return {"data": {"user": {field: {"nodes": rows}}}}


def test_enterprise_issues(data):
    done = []
    site = Site({CORP: bearer("ghe-s3cret", graphql({
        "closeIssue(": lambda v: done.append(v["input"]) or {"data": {"closeIssue": {"issue": {"closed": True}}}},
        "search(query": lambda v: {"data": {"search": {"nodes": [ISSUE, {}] if v["query"] == "is:issue баг" else []}}},
        "node(id": {"data": {"node": {**ISSUE, "body": "**Hi** <img src=x> ![p](https://x.y/z.png)", "comments": {"totalCount": 3}}}},
        "user(login": user_with("issues", [ISSUE]),
    }))})
    with drive(data, "github-for-enterprise", site, ["ghe-s3cret"]) as port:
        _, view = port.open("issues-open")
        assert "settings" in says(view) and not site.calls
        session, view = fails_then_recovers(port, site, "issues-open", preferences=SERVER)
        assert titles(view) == ["Баг 😀"] and item(view, "Баг 😀")["subtitle"] == "#7 in a/b"
        view = port.search(session, "нет такого")
        assert not titles(view) and "matches" in says(view)
        view = port.search(session, "баг #7")
        detail = press(port, session, view, "Show Details", "Баг 😀")
        assert "![" not in says(detail) and "<img" not in says(detail) and facts(detail)["Comments"] == "3", says(detail)
        view = back(port, session, detail)
        port.say["response"] = 0
        press(port, session, view, "Close Issue", "Баг 😀")
        assert not done and "#7" in asked(port)[-1]["title"]
        port.say["response"] = 1
        view = press(port, session, view, "Close Issue", "Баг 😀")
        assert done == [{"issueId": "I1"}] and notice(view) == "Done"
        session, view = port.open("issues-search", preferences=SERVER)
        assert view["root"]["props"]["__hasServerSearch"]
        assert titles(port.search(session, "баг")) == ["Баг 😀"]
        site.down = (401, {"message": "Bad credentials ghe-s3cret"})
        assert "Access Refused" in says(port.search(session, "x"))


def test_enterprise_pull_requests(data):
    done = []
    merged = {**PULL, "id": "P2", "title": "Old", "state": "MERGED"}
    site = Site({CORP: graphql({
        "mergePullRequest(": lambda v: done.append(v["input"]) or {"data": {"mergePullRequest": None}, "errors": [{"message": "Checks are failing"}]},
        "addPullRequestReview(": lambda v: done.append(v["input"]) or {"data": {"addPullRequestReview": {"pullRequestReview": {"id": "V"}}}},
        "states: OPEN": user_with("pullRequests", [PULL]),
        "user(login": user_with("pullRequests", [PULL, merged]),
    })})
    with drive(data, "github-for-enterprise", site, ["ghe-s3cret"]) as port:
        session, view = port.open("prs", preferences=SERVER)
        assert titles(view, "List.Section") == ["Open", "Recently Closed"] and titles(view) == ["Fix it", "Old"]
        session, view = port.open("prs-open", preferences=SERVER)
        assert titles(view) == ["Fix it"]
        assert "Rebase and Merge" not in [a["title"] for a in view["actions"]]
        view = press(port, session, view, "Squash and Merge", "Fix it")
        assert done == [{"pullRequestId": "P1", "mergeMethod": "SQUASH"}] and "Checks are failing" in json.dumps(view["effects"])
        form = press(port, session, view, "Add Review", "Fix it")
        form = press(port, session, form, "Add Review", body="")
        assert fields(form)["body"]["error"]
        view = press(port, session, form, "Add Review", body="Хорошо")
        assert done[-1] == {"pullRequestId": "P1", "body": "Хорошо", "event": "COMMENT"} and notice(view) == "Review Added", (done[-1], view)


def test_enterprise_repositories_and_new_issues(data):
    made = []
    details = {"id": "R1", "viewerPermission": "WRITE", "assigneeIds": {"nodes": [{"id": "U1", "login": "ann"}]},
               "labelIds": {"nodes": [{"id": "L1", "name": "bug"}, {"id": "L2", "name": "bug"}]},
               "milestones": {"nodes": [{"id": "M1", "title": "v1"}]},
               "object": {"entries": [{"name": "bug.md", "object": {"text": "---\nname: Bug\ntitle: '[Bug] '\n---\nWhat?"}}, {"name": "x.yml", "object": {}}]}}
    site = Site({CORP: graphql({
        "createIssue(": lambda v: made.append(v["input"]) or {"data": {"createIssue": {"issue": {"number": 9, "url": "https://git.corp.example/a/b/issues/9"}}}},
        "projectIds: projects": {"data": None, "errors": [{"message": "Field 'projects' doesn't exist"}]},
        "assigneeIds: assignableUsers": {"data": {"repository": details}},
        "search(query": {"data": {"search": {"nodes": [REPO]}}},
        "user(login": user_with("repositories", []),
    })})
    with drive(data, "github-for-enterprise", site, ["ghe-s3cret"]) as port:
        session, view = port.open("search-repositories", preferences=SERVER)
        assert "No Repositories" in says(view)
        view = port.search(session, "код")
        assert titles(view) == ["b"] and extras(item(view, "b"))[:3] == ["Rust", "Private", "Archived"]
        press(port, session, view, "Open Pull Requests", "b")
        assert opened(port) == ["https://git.corp.example/a/b/pulls"]
        session, view = port.open("issues-create", preferences=SERVER)
        form = press(port, session, port.search(session, "b"), "Create Issue Here", "a/b")
        form = port.act(session, fields(form)["template"]["actionId"], value="0")
        assert fields(form)["title"]["value"] == "[Bug] " and fields(form)["body"]["value"] == "What?"
        form = press(port, session, form, "Create Issue", title="")
        assert fields(form)["title"]["error"]
        view = press(port, session, form, "Create Issue", title="[Bug] Падает 😀", body="What?", assigneeIds=["ann"], labelIds=["bug (2)"], milestoneId="M1")
        assert made == [{"repositoryId": "R1", "title": "[Bug] Падает 😀", "body": "What?", "milestoneId": "M1", "assigneeIds": ["U1"], "labelIds": ["L2"]}], made
        assert "#9" in says(view)


def note(number, kind="Issue", unread=True, title="Баг 😀"):
    return {"id": f"T{number}", "unread": unread, "reason": "mention", "updated_at": "2026-01-02T03:04:05Z",
            "subject": {"title": title, "type": kind, "url": f"https://git.corp.example/api/v3/repos/a/b/issues/{number}", "latest_comment_url": None},
            "repository": {"full_name": "a/b", "html_url": "https://git.corp.example/a/b"}}


API = "git.corp.example/api/v3"


def test_enterprise_notifications(data):
    notes = [note(1), note(2, unread=False, title="Old")]
    site = Site({
        f"GET {API}/notifications": bearer("ghe-s3cret", lambda q, b, h: notes if q["all"] == "true" else [n for n in notes if n["unread"]]),
        CORP: {"data": {"n0": {"issueOrPullRequest": {"state": "OPEN"}}, "n1": {"issueOrPullRequest": {"state": "CLOSED"}}}},
        f"PATCH {API}/notifications/threads/T1": (205, b""),
        f"PUT {API}/notifications": (205, b""),
        f"DELETE {API}/notifications/threads/T2/subscription": (204, b""),
    })
    with drive(data, "github-for-enterprise", site, ["ghe-s3cret"]) as port:
        session, view = fails_then_recovers(port, site, "notifications", preferences=SERVER)
        assert titles(view, "List.Section") == ["Unread", "Read"] and item(view, "Баг 😀")["subtitle"] == "#1 · a/b · Mentioned"
        view = press(port, session, view, "Open in Browser", "Баг 😀")
        assert opened(port) == ["https://git.corp.example/a/b/issues/1"] and titles(view, "List.Section") == ["Read"]
        assert site.sent("PATCH")
        view = press(port, session, view, "Unsubscribe", "Old")
        assert notice(view) == "Unsubscribed" and site.sent("DELETE")
        view = press(port, session, view, "Mark All as Read", "Баг 😀")
        assert site.sent("PUT")[-1][2] == {"read": True} and titles(view, "List.Section") == ["Read"]


def test_enterprise_menu(data):
    notes = [note(1), note(3, title="Second")]
    site = Site({
        f"GET {API}/notifications": bearer("ghe-s3cret", lambda q, b, h: notes),
        f"PATCH {API}/notifications/threads/T1": lambda q, b, h: notes.pop(0) and (205, b""),
        f"PUT {API}/notifications": lambda q, b, h: notes.clear() or (205, b""),
    })
    with drive(data, "github-for-enterprise", site, ["ghe-s3cret"], TRAY) as port:
        port.open("unread-notifications", error="settings")
        assert not trays(port)
        _, reply = port.open("unread-notifications", preferences=SERVER)
        assert "is now in the" in said(reply) and trays(port)[-1]["title"] == "2", reply
        click(port, "Баг 😀 (#1 · a/b · Mentioned)")
        assert opened(port) == ["https://git.corp.example/a/b/issues/1"]
        pump(port, 2)
        assert trays(port)[-1]["title"] == "1"
        click(port, "Mark All as Read")
        pump(port, 3)
        assert trays(port)[-1]["title"] == "" and "No Unread Notifications" in json.dumps(trays(port)[-1]["items"])
        click(port, "Remove This Item")
        assert port.calls[-1][0] == "host.tray.remove"


# --- GitHub Copilot ----------------------------------------------------------------------------

COPILOT = {"accessToken": "ghp-s3cret"}
QL = "POST api.github.com/graphql"
TASKS = "GET api.github.com/agents/tasks"


def task(number, state="completed", pull=None, name=None):
    artifacts = [{"provider": "github", "type": "pull", "data": {"id": 1, "global_id": pull}}] if pull else []
    return {"id": f"task-{number}", "name": name, "state": state, "created_at": "2026-01-02T03:04:05Z", "repository": {"id": 5}, "artifacts": artifacts}


def pulls(variables):
    known = {"PR1": {"title": "Почини 😀", "state": "OPEN", "url": "https://github.com/a/b/pull/1", "repository": {"nameWithOwner": "a/b"}},
             "PR2": {"title": "Old work", "state": "MERGED", "url": "https://github.com/a/b/pull/2", "repository": {"nameWithOwner": "a/b"}}}
    return {"data": {"nodes": [known.get(i) for i in variables["ids"]]}}


def copilot_site(**more):
    return Site({
        TASKS: bearer("ghp-s3cret", {"tasks": [task(1, "in_progress", "PR1"), task(2, pull="PR2"), task(3, "failed", name="Tests"), task(4, pull="GONE")]}),
        QL: bearer("ghp-s3cret", graphql({"nodes(ids": pulls})),
        "GET api.github.com/repositories/5": {"full_name": "a/c"},
        **more,
    })


def stream(*events):
    return 200, "".join(f"data: {json.dumps(event)}\n\n" for event in events) + "data: [DONE]\n\n"


def tool(chunk, name, **arguments):
    return {"id": chunk, "choices": [{"delta": {"tool_calls": [{"id": f"c-{chunk}", "function": {"name": name, "arguments": json.dumps(arguments)}}]}}]}


def test_copilot_tasks(data):
    site = copilot_site()
    with drive(data, "github-copilot", site, ["ghp-s3cret"]) as port:
        _, view = port.open("view-tasks")
        assert "token" in says(view) and not site.calls
        session, view = fails_then_recovers(port, site, "view-tasks", preferences=COPILOT)
        assert titles(view, "List.Section") == ["Open", "Closed"]
        assert titles(view) == ["Почини 😀", "Tests", "Task task-4", "Old work"], titles(view)
        assert item(view, "Tests")["subtitle"] == "a/c" and extras(item(view, "Почини 😀"))[0] == "In Progress"
        press(port, session, view, "Open in Browser", "Tests")
        press(port, session, view, "Open Pull Request", "Почини 😀")
        assert opened(port) == ["https://github.com/a/c/tasks/task-3", "https://github.com/a/b/pull/1"]
        site.down = (403, {"message": "Resource not accessible by personal access token"})
        view = press(port, session, view, "Refresh")
        assert "coding agent" in says(view) and "not accessible" in says(view)


def test_copilot_logs(data):
    log = [{"role": "user", "content": "Почини 😀"}, tool("1", "bash", command="ls", description="List files"),
           tool("2", "edit", path="a.rs"), tool("3", "edit", path="b.rs")]
    state = {"now": "in_progress"}
    sessions = [{"id": "s0", "name": "First", "state": "completed"}, {"id": "s1", "name": "Second", "state": "in_progress"}]

    def detail(query, body, headers):
        sessions[1]["state"] = state["now"]
        return {**task(1), "sessions": sessions}
    site = copilot_site(**{
        "GET api.github.com/agents/tasks/task-1": detail,
        "GET api.githubcopilot.com/agents/sessions/s0/logs": (403, {"message": "No"}),
        "GET api.githubcopilot.com/agents/sessions/s1/logs": bearer("ghp-s3cret", lambda q, b, h: stream(*log)),
    })
    with drive(data, "github-copilot", site, ["ghp-s3cret"]) as port:
        session, tasks = port.open("view-tasks", preferences=COPILOT)
        port.refresh(session)
        assert len(site.sent(TASKS)) == 1, "the list of tasks is not fetched again by itself"
        view = press(port, session, tasks, "View Logs", "Почини 😀")
        assert titles(view, "List.Section") == ["First · Completed", "Second · In Progress"]
        assert titles(view)[1:] == ["Почини 😀", "List files", "Edit 2 files"] and "did not give the log" in titles(view)[0]
        assert "root" not in port.refresh(session), "nothing new"
        log.append({"role": "tool", "tool_call_id": "c-1", "content": "main.rs\n```\n"})
        log.append({"id": "4", "choices": [{"delta": {"content": "Готово"}}]})
        view = port.refresh(session)
        assert titles(view)[-1] == "Готово"
        group = press(port, session, view, "View Details", "Edit 2 files")
        assert titles(group) == ["Edit a.rs", "Edit b.rs"]
        entry = press(port, session, group, "View Details", "Edit b.rs")
        assert "b.rs" in says(entry)
        view = back(port, session, back(port, session, entry))
        entry = press(port, session, view, "View Details", "List files")
        assert "````\nmain.rs" in entry["root"]["props"]["markdown"]
        press(port, session, entry, "Copy Content")
        assert copied(port) == "main.rs\n```\n"
        view = back(port, session, entry)
        site.down = (503, "")
        assert "root" not in port.refresh(session), "a failure keeps what is on screen"
        site.down, state["now"] = None, "completed"
        port.refresh(session)
        calls = len(site.calls)
        port.refresh(session)
        assert len(site.calls) == calls, "a finished task is not fetched again"


REPOSITORY = {"id": "R1", "defaultBranchRef": {"name": "main"}, "refs": {"nodes": [{"name": "dev"}, {"name": "main"}], "pageInfo": {"hasNextPage": True}},
              "suggestedActors": {"nodes": [{"__typename": "User", "login": "x"}, {"__typename": "Bot", "login": "copilot-swe-agent", "id": "BOT"}]}}


def picker(table=None):
    return graphql({
        **(table or {}),
        "repositoriesContributedTo": {"data": {"viewer": {"repositoriesContributedTo": {"nodes": [{"nameWithOwner": "a/b"}, None, {"nameWithOwner": "a/c"}]}}}},
        "organizations(first": {"data": {"viewer": {"organizations": {"nodes": [{"login": "corp"}]}}}},
        "type: REPOSITORY": lambda v: {"data": {"search": {"nodes": [{"nameWithOwner": v["query"]}]}}},
        "type: ISSUE": lambda v: {"data": {"search": {"nodes": [{"id": "I7", "number": 7, "title": "Баг 😀", "url": "https://github.com/a/b/issues/7"}, {}]}}},
        "refs(refPrefix": {"data": {"repository": REPOSITORY}},
    })


def test_copilot_new_task(data):
    made = []

    def create(query, body, headers):
        made.append(body)
        return (403, {"message": "Forbidden"}) if len(made) == 1 else (201, {"id": "task 9"})
    site = Site({
        QL: picker(), "POST api.github.com/agents/repos/a/c/tasks": create,
        "GET api.githubcopilot.com/agents/swe/custom-agents/a/c": {"agents": [{"name": "docs", "display_name": "Docs writer"}]},
    })
    with drive(data, "github-copilot", site, ["ghp-s3cret"]) as port:
        session, view = port.open("create-task", preferences=COPILOT)
        assert titles(view) == ["a/b", "a/c"]
        assert titles(port.search(session, "tez")) == ["tez in:name user:@me org:corp fork:true sort:updated-desc"]
        assert titles(port.search(session, "x/y")) == ["user:x y fork:true sort:updated-desc"]
        form = press(port, session, port.search(session, ""), "Create Task Here", "a/c")
        assert fields(form)["branch"]["defaultValue"] == "main" and "otherBranch" in fields(form)
        choices = [o["title"] for o in items(form, "Form.Dropdown.Item")]
        assert "Docs writer" in choices and "GPT-5.3-Codex" in choices, choices
        assert not {"Claude Sonnet 4.6", "GPT-5.4", "GPT-5.2-Codex"} & set(choices), "GitHub has retired them"
        form = press(port, session, form, "Create Task", prompt=" ", branch="main")
        assert fields(form)["prompt"]["error"] and not made
        given = {"prompt": "Почини 😀", "branch": "main", "otherBranch": "wip", "customAgent": "docs", "model": "gpt-5.3-codex"}
        form = press(port, session, form, "Create Task", **given)
        assert "coding agent" in json.dumps(form["effects"]) and fields(form)["prompt"]["defaultValue"] == "Почини 😀"
        view = press(port, session, form, "Create Task", **given)
        assert made[-1] == {"prompt": "Почини 😀", "create_pull_request": False, "base_ref": "wip", "model": "gpt-5.3-codex", "custom_agent": "docs"}
        press(port, session, view, "Open in Browser")
        assert opened(port) == ["https://github.com/a/c/tasks/task%209"]
        _, view = port.open("create-task", preferences=COPILOT)
        assert titles(view, "List.Section") == ["Used Before", "Repositories"] and titles(view) == ["a/c", "a/b"]


def test_copilot_assign_issue(data):
    done = []
    site = Site({QL: picker({"addAssigneesToAssignable(": lambda v: done.append(v["input"]) or {"data": {"addAssigneesToAssignable": {"assignable": {"id": "I7"}}}}}),
                 "GET api.githubcopilot.com/agents/swe/models": {"data": [{"id": "m1", "name": "Model One"}]}})
    with drive(data, "github-copilot", site, ["ghp-s3cret"]) as port:
        session, view = fails_then_recovers(port, site, "assign-issue", preferences=COPILOT)
        issues = press(port, session, view, "Choose an Issue", "a/b")
        assert titles(issues) == ["Баг 😀"]
        issues = port.search(session, "баг")
        assert site.sent(QL)[-1][2]["variables"]["query"] == "repo:a/b is:issue is:open sort:updated-desc баг"
        form = press(port, session, issues, "Assign to Copilot", "Баг 😀")
        assert "Model One" in [o["title"] for o in items(form, "Form.Dropdown.Item")]
        view = press(port, session, form, "Assign to Copilot", branch="dev", model="", instructions="Быстро")
        assert done == [{"assignableId": "I7", "assigneeIds": ["BOT"], "agentAssignment": {
            "targetRepositoryId": "R1", "baseRef": "dev", "customAgent": None, "model": None, "customInstructions": "Быстро"}}]
        assert "issues_copilot_assignment_api_support" in site.sent(QL)[-1][3]["graphql-features"]
        assert "#7" in says(view)
        REPOSITORY["suggestedActors"] = {"nodes": []}
        session, view = port.open("assign-issue", preferences=COPILOT)
        view = press(port, session, press(port, session, view, "Choose an Issue", "a/b"), "Assign to Copilot", "Баг 😀")
        assert "Not Available" in says(view)


def test_copilot_usage(data):
    quota = {"completions": {"unlimited": True}, "chat": {"percent_remaining": 25}, "premium_interactions": {"percent_remaining": -5, "overage_permitted": True}}
    site = Site({"GET api.github.com/copilot_internal/user": bearer("ghp-s3cret", {"quota_snapshots": quota, "quota_reset_date_utc": "2026-02-01T12:00:00.000Z"})})
    with drive(data, "github-copilot", site, ["ghp-s3cret"]) as port:
        session, view = fails_then_recovers(port, site, "copilot-usage", preferences=COPILOT)
        shown = {row["title"]: extras(row) for row in items(view)}
        assert (shown["Code completions"], shown["Chat messages"], shown["AI credits"]) == (["Unlimited"], ["75.0%"], ["105.0%"])
        assert any("Feb 1, 2026" in title for title in shown) and "Additional paid AI credits enabled." in shown
        press(port, session, view, "Manage Paid AI Credits", "AI credits")
        assert opened(port) == ["https://github.com/settings/billing/budgets"]


def test_copilot_menu(data):
    site = copilot_site()
    with drive(data, "github-copilot", site, ["ghp-s3cret"], TRAY) as port:
        port.open("github-copilot-tasks", error="settings")
        port.open("github-copilot-tasks", preferences=COPILOT)
        names = [entry["title"] for entry in trays(port)[-1]["items"]]
        assert names[:2] == ["Почини 😀 · In Progress (a/b)", "Tests · Failed (a/c)"], names
        assert not any("Old work" in name for name in names)
        click(port, names[1])
        assert opened(port) == ["https://github.com/a/c/tasks/task-3"]
        site.table[TASKS] = {"tasks": []}
        try:
            click(port, "Refresh Now")
        except AssertionError as error:
            # The first click also refreshes in the background, which may hide the item before this one arrives.
            assert "no longer available" in str(error), error
        assert port.calls[-1][0] == "host.tray.remove", "without open tasks the item is hidden"


# --- Hypersonic --------------------------------------------------------------------------------

NOTION = {"accessToken": "ntn-s3cret"}
V1 = "api.notion.com/v1"


def notion_database(ident, title, **properties):
    return {"object": "database", "id": ident, "title": [{"plain_text": title}], "url": f"https://www.notion.so/{ident}", "properties": properties}


STATE = {"type": "status", "status": {
    "options": [{"id": "s1", "name": "To Do", "color": "default"}, {"id": "s2", "name": "Doing", "color": "blue"}, {"id": "s3", "name": "Done", "color": "green"}],
    "groups": [{"name": "To-do", "option_ids": ["s1"]}, {"name": "In progress", "option_ids": ["s2"]}, {"name": "Complete", "option_ids": ["s3"]}]}}
WORK = notion_database("db1", "Дела 😀", Name={"type": "title"}, When={"type": "date"}, State=STATE, Who={"type": "people"},
                       Kind={"type": "select", "select": {"options": [{"id": "t1", "name": "Bug", "color": "red"}, {"id": "t2", "name": "Дом", "color": "pink"}]}},
                       Link={"type": "url"}, Project={"type": "relation", "relation": {"database_id": "db2"}})
PROJECTS = notion_database("db2", "Projects", Title={"type": "title"}, Closed={"type": "checkbox"})


def page(ident, title, status="s1", date=None, tag=None, link=None, project=None):
    return {"object": "page", "id": ident, "url": f"https://www.notion.so/{ident}", "properties": {
        "Name": {"title": [{"plain_text": title[:3]}, {"plain_text": title[3:]}]}, "When": {"date": date and {"start": date}},
        "State": {"status": {"id": status, "name": "x"}}, "Who": {"people": [{"id": "u1", "name": "Анна"}]},
        "Kind": {"select": tag and {"id": tag, "name": "Bug", "color": "red"}}, "Link": {"url": link},
        "Project": {"relation": [{"id": project}] if project else []}}}


def notion_site(pages, **more):
    queries = []

    def tasks(query, body, headers):
        queries.append(body)
        return {"results": list(pages), "has_more": False, "next_cursor": None}
    site = Site({
        f"POST {V1}/search": bearer("ntn-s3cret", {"results": [WORK, PROJECTS], "has_more": False}),
        f"GET {V1}/databases/db1": WORK,
        f"POST {V1}/databases/db1/query": bearer("ntn-s3cret", tasks),
        f"POST {V1}/databases/db2/query": {"results": [{"id": "p1", "properties": {"Title": {"title": [{"plain_text": "Tezbar"}]}}}]},
        f"GET {V1}/users": {"results": [{"id": "u1", "type": "person", "name": "Анна"}, {"id": "b", "type": "bot", "name": "Bot"}]},
        **more,
    })
    site.queries = queries
    return site


def set_up(port, **options):
    """Opens the list and saves the suggested setup."""
    session, form = port.open("index", preferences=NOTION, **options)
    given = {name: props.get("defaultValue") for name, props in fields(form).items()}
    return session, press(port, session, form, "Save", **given)


def test_hypersonic_setup(data):
    site = notion_site([page("k1", "Позвонить")])
    with drive(data, "hypersonic", site, ["ntn-s3cret"]) as port:
        _, view = port.open("index")
        assert "integration" in says(view) and not site.calls
        session, form = fails_then_recovers(port, site, "index", preferences=NOTION)
        given = {name: props["defaultValue"] for name, props in fields(form).items()}
        assert given == {"database": "db1", "title": "Name", "date": "When", "status": "State", "tag": "Kind", "assignee": "Who",
                         "link": "Link", "project": "Project", "projectStatus": "Closed"}, given
        other = port.act(session, fields(form)["database"]["actionId"], value="db2")
        assert fields(other)["title"]["value"] == "Title" and "projectStatus" not in fields(other)
        other = press(port, session, other, "Save", database="db2", title="Title", date="", status="Closed", tag="", assignee="", link="", project="")
        assert "Date property" in fields(other)["date"]["error"]
        form = port.act(session, fields(other)["database"]["actionId"], value="db1")
        form = port.act(session, fields(form)["project"]["actionId"], value="")
        assert "projectStatus" not in fields(form)
        form = port.act(session, fields(form)["project"]["actionId"], value="Project")
        view = press(port, session, form, "Save", **given)
        assert notice(view) == "Ready" and titles(view) == ["Позвонить"], view
        assert not site.sent("ntn-s3cret")
        # The next start goes to the tasks at once.
        _, view = port.open("index", preferences=NOTION)
        assert titles(view) == ["Позвонить"]
        # A property that was renamed in Notion leads back to the setup.
        site.table[f"POST {V1}/databases/db1/query"] = (400, {"object": "error", "message": "Could not find property with name or id: When"})
        _, view = port.open("index", preferences=NOTION)
        assert "Could not find property" in json.dumps(view["root"]) and fields(view)["title"]["defaultValue"] == "Name"


def test_hypersonic_tasks(data):
    changes = []

    def change(query, body, headers):
        changes.append(body)
        return {"id": "k1"}
    today = datetime.now().strftime("%Y-%m-%d")
    pages = [page("k1", "Позвонить Анне 😀", "s2", "2020-01-01", "t1", "https://a.b/x", "p1"), page("k2", "Buy milk", date=today), page("k3", "Lost", "gone")]
    site = notion_site(pages, **{f"PATCH {V1}/pages/k1": change, f"PATCH {V1}/pages/k2": change})
    with drive(data, "hypersonic", site, ["ntn-s3cret"], {"host.apps.list": []}) as port:
        session, view = set_up(port)
        assert titles(view, "List.Section") == ["Doing · 1 task", "To Do · 1 task", "No Status · 1 task"], titles(view, "List.Section")
        first = "Позвонить Анне 😀 ↗"
        assert extras(item(view, first))[1:] == ["Tezbar", "Bug", "Анна"] and extras(item(view, "Buy milk"))[0] == "Today"
        assert site.queries[0]["filter"] == {"and": [{"property": "State", "status": {"does_not_equal": "Done"}}]}
        view = press(port, session, view, "Complete Task", "Buy milk")
        assert changes == [{"properties": {"State": {"status": {"name": "Done"}}, "When": {"date": {"start": today}}}}]
        assert notice(view) == "Marked as Completed"
        for title, choice, sent in [
            ("Set Status", "Done", {"State": {"status": {"id": "s3"}}}), ("Set Label", "None", {"Kind": {"select": None}}),
            ("Set Project", "Tezbar", {"Project": {"relation": [{"id": "p1"}]}}), ("Set Assignee", "Анна", {"Who": {"people": [{"id": "u1"}]}}),
        ]:
            chooser = press(port, session, view, title, first)
            view = press(port, session, chooser, "Choose", choice)
            assert changes[-1] == {"properties": sent} and notice(view) == "Task Changed", changes[-1]
        form = press(port, session, view, "Edit Title", first)
        form = press(port, session, form, "Save", title="")
        assert fields(form)["title"]["error"]
        view = press(port, session, form, "Save", title="Новое 😀")
        assert changes[-1] == {"properties": {"Name": {"title": [{"text": {"content": "Новое 😀"}}]}}}
        form = press(port, session, view, "Set Due Date", first)
        form = press(port, session, form, "Set Date", date="какой-то день")
        assert fields(form)["date"]["error"]
        view = press(port, session, form, "Set Date", date="2030-05-06")
        assert changes[-1] == {"properties": {"When": {"date": {"start": "2030-05-06"}}}}
        view = press(port, session, press(port, session, view, "Set Due Date", first), "Remove Date")
        assert changes[-1] == {"properties": {"When": {"date": None}}}
        press(port, session, view, "Open Link", first)
        press(port, session, view, "Open in Notion", first)
        assert opened(port) == ["https://a.b/x", "https://www.notion.so/k1"]
        port.effects["host.apps.list"] = [{"name": "Notion"}]
        press(port, session, view, "Open in Notion", first)
        assert opened(port)[-1] == "notion://notion.so/k1"
        count = len(changes)
        port.say["response"] = 0
        press(port, session, view, "Delete Task", first)
        assert len(changes) == count
        port.say["response"] = 1
        view = press(port, session, view, "Delete Task", first)
        assert changes[-1] == {"archived": True} and notice(view) == "Task Deleted"
        site.down = (409, {"object": "error", "message": "Conflict occurred while saving"})
        view = press(port, session, view, "Complete Task", "Buy milk")
        assert "Conflict occurred" in json.dumps(view["effects"]) and titles(view)


def test_hypersonic_new_tasks(data):
    made = []

    def create(query, body, headers):
        made.append(body)
        return {"id": "k9", "url": "https://www.notion.so/k9"}
    site = notion_site([page("k1", "Buy bread")], **{f"POST {V1}/pages": create})
    tomorrow = (datetime.now() + timedelta(days=1)).strftime("%Y-%m-%d")
    with drive(data, "hypersonic", site, ["ntn-s3cret"], {"host.apps.list": []}) as port:
        session, view = set_up(port)
        view = port.search(session, "buy")
        assert titles(view) == ["buy", "Buy bread"]
        view = port.search(session, "Купить 😀 tomorrow #tez l:дом /doing")
        assert titles(view) == ["Купить 😀"] and extras(item(view, "Купить 😀")) == ["Tomorrow", "Tezbar", "Дом", "Doing"]
        view = press(port, session, view, "Create Task and Copy URL", "Купить 😀")
        assert made == [{"parent": {"database_id": "db1"}, "properties": {
            "Name": {"title": [{"text": {"content": "Купить 😀"}}]}, "When": {"date": {"start": tomorrow}}, "Kind": {"select": {"id": "t2"}},
            "Project": {"relation": [{"id": "p1"}]}, "State": {"status": {"id": "s2"}}}}], made
        assert copied(port) == "Added to Hypersonic: https://www.notion.so/k9"
        assert {"kind": "clear-search"} in view["effects"] and titles(view) == ["Buy bread"]
        view = port.search(session, "Plan")
        form = press(port, session, view, "Create Task with Details", "Plan")
        assert fields(form)["title"]["defaultValue"] == "Plan" and fields(form)["status"]["defaultValue"] == "s1"
        form = press(port, session, form, "Create Task", title="Plan", date="нет", link="x", note="y" * 2001)
        assert {name for name, props in fields(form).items() if props.get("error")} == {"date", "link", "note"}
        view = press(port, session, form, "Create Task", title="Plan", status="", date="2030-05-06", assignee="u1", tag="", project="", link="https://c.d", note="Раз\n\nhttps://e.f")
        assert made[-1]["properties"] == {"Name": {"title": [{"text": {"content": "Plan"}}]}, "When": {"date": {"start": "2030-05-06"}},
                                          "Who": {"people": [{"id": "u1"}]}, "Link": {"url": made[-1]["properties"]["Link"]["url"]}}
        assert [block["type"] for block in made[-1]["children"]] == ["paragraph", "bookmark"] and notice(view) == "Task Created"


def test_hypersonic_filter_and_done(data):
    site = notion_site([page("k1", "Buy bread", tag="t1")])
    with drive(data, "hypersonic", site, ["ntn-s3cret"]) as port:
        session, view = set_up(port)
        view = press(port, session, press(port, session, view, "Filter", "Buy bread"), "Choose", "Label: Bug")
        assert titles(view) == ["Filtering by", "Buy bread"] and extras(item(view, "Filtering by")) == ["Bug"]
        assert {"property": "Kind", "select": {"equals": "Bug"}} in site.queries[-1]["filter"]["and"]
        view = press(port, session, press(port, session, view, "Filter", "Buy bread"), "Choose", "Status: Doing")
        assert site.queries[-1]["filter"]["and"][-1] == {"property": "State", "status": {"equals": "Doing"}}
        done = press(port, session, view, "What Have I Done Today?", "Buy bread")
        assert "Bug" in says(done) and "- Buy bread" in says(done), says(done)
        assert site.queries[-1]["filter"]["and"][0] == {"property": "State", "status": {"equals": "Done"}}
        press(port, session, done, "Copy to Clipboard")
        assert copied(port) == "Bug\n- Buy bread\n"
        view = press(port, session, back(port, session, done), "Clear Filters", "Filtering by")
        assert titles(view) == ["Buy bread"]


def test_hypersonic_menu(data):
    pages = [page("k1", "Позвонить 😀"), page("k2", "Buy milk")]
    site = notion_site(pages, **{f"PATCH {V1}/pages/k1": lambda q, b, h: pages.pop(0)})
    with drive(data, "hypersonic", site, ["ntn-s3cret"], TRAY) as port:
        port.open("active-todos", preferences=NOTION, error="My Tasks first")
        set_up(port)
        port.open("active-todos", preferences=NOTION)
        assert trays(port)[-1]["title"] == "2"
        click(port, "Позвонить 😀")
        pump(port, 2)
        assert trays(port)[-1]["title"] == "1" and "Позвонить" not in json.dumps(trays(port)[-1], ensure_ascii=False)


# --- what needs the encryption of this computer ------------------------------------------------

def test_menus_come_back_after_a_restart(data):
    """The token is encrypted on Windows, so this needs a Windows account that can encrypt."""
    site = copilot_site()
    with drive(data, "github-copilot", site, ["ghp-s3cret"], TRAY) as port:
        _, reply = port.open("github-copilot-tasks", preferences=COPILOT)
        assert "could not be saved" not in said(reply), said(reply)
    with drive(data, "github-copilot", site, ["ghp-s3cret"], TRAY) as port:
        port.request("background.activate", key="github-copilot-tasks", data={})
        pump(port, 1)
        assert "Почини 😀" in json.dumps(trays(port)[-1], ensure_ascii=False)


if __name__ == "__main__":
    run(globals())
