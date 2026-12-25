"""Protocol tests for the developer-tools-04 lane. Run through tools/verify.py.

Every request goes to a local server and every link, copy, menu and question to this file, so nothing
here can reach an account, a browser, an editor or the clipboard. Keys are made for the test and
forgotten with it. Tests whose name starts with `test_encrypted_` save such a key and need the
encryption of the system to work.
"""
import base64
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SLASH = chr(92)


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body.decode(errors="replace")
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


def service(root, table):
    """A table whose keys leave out the address they all share: "GET /path"."""
    return Site({f"{key.split(' ', 1)[0]} {root}{key.split(' ', 1)[1]}": answer for key, answer in table.items()})


@contextmanager
def drive(data, slug, site, secrets=(), effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    store = data / "ext"
    with web(site) as (origin, _), Port(BINS, LANE, slug, store, host, origin) as port:
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            return reply
        port.request = request
        try:
            yield port
        except AssertionError as error:
            last = replies[-1] if replies and isinstance(replies[-1], dict) else {}
            error.args = (f"{error} | last answer: {notice(last)} | {says(last) if 'root' in last else ''} {titles(last) if 'root' in last else ''}",)
            raise
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in store.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def refuse(port, session, view, title, row=None):
    """Presses an action and answers its question with Cancel."""
    port.say["response"], before = 0, len(asked(port))
    press(port, session, view, title, row)
    port.say["response"] = 1
    assert len(asked(port)) == before + 1, f"{title} did not ask"


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def pick(port, session, view, field, value):
    """Changes a field that changes the form."""
    return port.act(session, fields(view)[field]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    """What a reply tells the user: "Title: message"."""
    return " ".join(f"{e.get('title') or ''} {e.get('message') or ''}" for e in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def offers(view, row):
    ids = item(view, row)["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def facts(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def beside(view, title):
    """The facts at the side of one row."""
    row = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return facts(row)


def headings(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace(SLASH, "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", (view["root"]["type"], says(view))
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def filled(view, **changes):
    """What Tezbar sends for a form in which only `changes` were typed."""
    return {**{key: props.get("value", props.get("defaultValue")) for key, props in fields(view).items()}, **changes}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return calls(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] for params in calls(port, "host.shell.open")]


def copied(port):
    return calls(port, "host.clipboard.write")[-1]["text"]


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


# --- Netlify ----------------------------------------------------------------------------------

TOKEN = "nf-secret-token"
NETLIFY = {"token": TOKEN}
ACCOUNTS = [
    {"id": "acc1", "name": "Студия", "slug": "studio", "role": "Owner", "roles_allowed": ["Owner", "Developer", "Reviewer"]},
    {"id": "acc2", "name": "Acme", "slug": "acme", "role": "Collaborator", "roles_allowed": ["Collaborator"]},
]


def site_of(number, name, live="d2", **extra):
    return {"id": number, "name": name, "ssl_url": f"https://{name}.example", "account_id": "acc1", "account_name": "Студия",
            "build_settings": {"repo_url": f"https://github.com/me/{name}", "repo_branch": "main"},
            "published_deploy": {"id": live, "published_at": "2026-12-01T10:00:00Z", "framework": "astro"}, **extra}


def netlify(table):
    return service("api.netlify.com/api/v1", {"GET /accounts": ACCOUNTS, "GET /user": {"favorite_sites": ["s2"]}, **table})


def test_netlify_sites(data):
    live = ["d2"]

    def page(query, _):
        rows = [site_of("s1", "shop"), site_of("s2", "docs-site")] if query["page"] == "1" else [site_of("s3", "третий")]
        rows = [row for row in rows if query.get("name", "") in row["name"]]
        return 200, rows, {"Link": '<https://api.netlify.com/x?page=2>; rel="next"'} if query["page"] == "1" and not query.get("name") else {}
    site = netlify({
        "GET /acme/sites": [], "GET /studio/sites": page, "PUT /user": {}, "POST /sites/s1/builds": {"id": "b"},
        "GET /sites/s1": lambda *_: site_of("s1", "shop", live[0]), "PUT /sites/s1/rollback": lambda *_: (204, ""),
    })
    with drive(data, "netlify", site, [TOKEN]) as port:
        session, view = fails_then_recovers(port, site, "search-sites", preferences=NETLIFY)
        assert "No Sites" in says(view)
        view = choose(port, session, view, "studio")
        assert titles(view) == ["docs-site", "shop"] and headings(view) == ["Favorites", "Sites"]
        assert beside(view, "shop")["Repository"] == "github.com/me/shop" and beside(view, "shop")["Framework"] == "astro"
        assert site.calls[-1][3]["authorization"] == f"Bearer {TOKEN}"
        view = more(port, session)
        assert titles(view) == ["docs-site", "shop", "третий"] and not view["root"]["props"]["pagination"]["hasMore"]
        view = port.search(session, "shop")
        assert titles(view) == ["shop"] and site.calls[-1][1]["name"] == "shop"

        view = press(port, session, view, "Add to Favorites", "shop")
        assert site.sent("PUT")[-1][2] == {"favorite_sites": ["s2", "s1"]} and headings(view) == ["Favorites"]
        assert "shop is being built" in notice(press(port, session, view, "Trigger Deploy", "shop"))
        view = press(port, session, port.search(session, "shop"), "Clear Cache and Deploy", "shop")
        assert [call[1] for call in site.sent("/builds")] == [{}, {"clear_cache": "true"}]

        refuse(port, session, view, "Roll Back to Previous Deploy", "shop")
        assert not site.sent("rollback")
        view = press(port, session, view, "Roll Back to Previous Deploy", "shop")
        assert "Not Rolled Back" in notice(view), "Nothing changed, so it must not say that it did"

        def rolled(*_):
            live[0] = "d1"
            return 204, ""
        site.table["PUT api.netlify.com/api/v1/sites/s1/rollback"] = rolled
        view = press(port, session, view, "Roll Back to Previous Deploy", "shop")
        assert "Rolled Back: The previous" in notice(view) and len(site.sent("rollback")) == 2
        press(port, session, view, "Open in Netlify", "shop")
        press(port, session, view, "Open Repository", "shop")
        assert opened(port) == ["https://app.netlify.com/sites/shop", "https://github.com/me/shop"]
        press(port, session, view, "Copy Site ID", "shop")
        assert copied(port) == "s1"
        # The team is remembered.
        _, view = port.open("search-sites", preferences=NETLIFY)
        assert "shop" in titles(view)


def test_netlify_needs_a_token(data):
    site = netlify({})
    with drive(data, "netlify", site, [TOKEN]) as port:
        session, view = port.open("search-sites", preferences={"token": " "})
        assert "personal access token" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        assert len(calls(port, "host.settings.open")) == 1
        site.down = 401, {"message": "Access Denied"}
        session, view = port.open("search-team-members", preferences=NETLIFY)
        assert "Token Not Accepted" in says(view) and "Open Settings" in [a["title"] for a in view["actions"]]


def test_netlify_deploys_branches_and_hooks(data):
    def deploy(number, title, state, context="production", **extra):
        return {"id": number, "title": title, "state": state, "context": context, "branch": "main", "created_at": "2026-12-01T10:00:00Z", "deploy_ssl_url": f"https://{number}--shop.netlify.app", **extra}
    hook = {"id": "h1", "title": "Контент", "branch": "main", "url": "https://api.netlify.com/build_hooks/h1", "created_at": "2026-12-01T10:00:00Z"}
    root = "api.netlify.com/api/v1"
    site = netlify({
        "GET /acme/sites": [site_of("s1", "shop")], "GET /sites/s1": site_of("s1", "shop"),
        "GET /sites/s1/deploys": [deploy("d3", "Новая 🚀", "building"), deploy("d2", "Шапка", "ready"), deploy("d1", "Первая", "ready"),
                                  deploy("p1", "", "error", "deploy-preview", error_message="Canceled build", review_id=12, review_url="https://github.com/me/shop/pull/12")],
        "POST /sites/s1/deploys/d1/restore": {}, "POST /deploys/d3/cancel": {}, "POST /deploys/d2/lock": {},
        "GET /sites/s1/deployed-branches": [{"id": "b1", "name": "ветка", "ssl_url": "https://b--shop.netlify.app"}],
        "GET /sites/s1/build_hooks": [hook], "POST /sites/s1/build_hooks": hook, "DELETE /sites/s1/build_hooks/h1": (204, ""),
    })
    site.table["POST api.netlify.com/build_hooks/h1"] = (200, "")
    with drive(data, "netlify", site, [TOKEN]) as port:
        session, view = port.open("search-sites", preferences=NETLIFY)
        view = press(port, session, view, "Show Deploys", "shop")
        assert titles(view) == ["Новая 🚀", "Шапка", "Первая", "Canceled build"]
        assert extras(item(view, "Шапка"))[-2:] == ["Live", "Ready"] and extras(item(view, "Canceled build"))[-1] == "Canceled"
        assert "Publish This Deploy" not in offers(view, "Шапка") and "Publish This Deploy" not in offers(view, "Canceled build")
        assert titles(port.search(session, "#12")) == ["Canceled build"] and titles(port.search(session, "нет такого")) == []
        view = choose(port, session, port.search(session, ""), "deploy-preview")
        assert titles(view) == ["Canceled build"]
        view = choose(port, session, view, "")

        refuse(port, session, view, "Publish This Deploy", "Первая")
        assert not site.sent("restore")
        view = press(port, session, view, "Publish This Deploy", "Первая")
        assert "Published the Deploy" in notice(view) and len(site.sent("restore")) == 1
        view = press(port, session, view, "Cancel Deploy", "Новая 🚀")
        assert "Новая 🚀" in asked(port)[-1]["message"] and len(site.sent("d3/cancel")) == 1
        view = press(port, session, view, "Lock to Stop Automatic Publishing", "Шапка")
        assert "Locked the Deploy" in notice(view)
        site.table[f"GET {root}/sites/s1"] = site_of("s1", "shop", "d9")
        assert "Not Locked" in notice(press(port, session, view, "Lock to Stop Automatic Publishing", "Шапка"))
        assert len(site.sent("d2/lock")) == 1
        site.table[f"GET {root}/sites/s1"] = site_of("s1", "shop")

        view = back(port, session, port.search(session, ""))
        view = press(port, session, view, "Show Deployed Branches", "shop")
        press(port, session, view, "Open Branch", "ветка")
        assert opened(port) == ["https://b--shop.netlify.app/"] or opened(port) == ["https://b--shop.netlify.app"]
        view = back(port, session, view)

        view = press(port, session, view, "Show Build Hooks", "shop")
        view = press(port, session, view, "Trigger Build", "Контент")
        assert "Build Started" in notice(view) and "authorization" not in site.sent("/build_hooks/h1")[-1][3], "A hook does not get the token"
        view = press(port, session, view, "New Build Hook", "Контент")
        assert fields(view)["branch"]["defaultValue"] == "main"
        view = press(port, session, view, "Create Build Hook", title=" ", branch="dev")
        assert fields(view)["title"]["error"] and fields(view)["branch"]["defaultValue"] == "dev"
        view = press(port, session, view, "Create Build Hook", title="Ночь", branch="dev")
        assert "Created the Build Hook: Ночь" in notice(view)
        assert [call[2] for call in site.sent("POST " + root + "/sites/s1/build_hooks")] == [{"title": "Ночь", "branch": "dev"}]
        refuse(port, session, view, "Delete Build Hook", "Контент")
        assert "Deleted" in notice(press(port, session, view, "Delete Build Hook", "Контент")) and len(site.sent("DELETE")) == 1


def test_netlify_environment(data):
    hidden = "s3cr3t-typed"
    url = {"key": "API_URL", "scopes": ["builds", "functions", "runtime", "post-processing"], "is_secret": False, "updated_at": "2026-12-01T10:00:00Z",
           "values": [{"id": "v1", "context": "production", "value": "https://п.example"}, {"id": "v2", "context": "branch", "context_parameter": "test", "value": "t"}]}
    key = {"key": "KEY", "scopes": ["builds"], "is_secret": True, "values": [{"id": "v3", "context": "production", "value": "ab**"}]}
    root = "api.netlify.com/api/v1"
    site = netlify({
        "GET /acme/sites": [site_of("s1", "shop")], "GET /accounts/acc1/env": [url, key], "GET /accounts/acc1/env/API_URL": url,
        "PUT /accounts/acc1/env/API_URL": {}, "POST /accounts/acc1/env": (201, []), "DELETE /accounts/acc1/env/KEY": (204, ""),
    })
    with drive(data, "netlify", site, [TOKEN, hidden]) as port:
        session, view = port.open("search-sites", preferences=NETLIFY)
        view = press(port, session, view, "Show Environment Variables", "shop")
        assert titles(view) == ["API_URL", "KEY"] and site.calls[-1][1] == {"site_id": "s1"}
        assert beside(view, "API_URL")["Production"] == "https://п.example" and beside(view, "KEY")["Production"] == "Hidden"
        assert "Edit Variable" not in offers(view, "KEY") and "Copy Value" not in offers(view, "KEY")

        view = press(port, session, view, "Edit Variable", "API_URL")
        assert fields(view)["mode"]["value"] == "each" and fields(view)["value-production"]["defaultValue"] == "https://п.example"
        view = press(port, session, view, "Save Variable", **filled(view, **{"value-dev": "http://localhost"}))
        assert "Saved the Variable" in notice(view)
        sent = site.sent("PUT")[-1]
        assert sent[1] == {"site_id": "s1"} and sent[2] == {"key": "API_URL", "is_secret": False, "values": [
            {"context": "production", "value": "https://п.example"}, {"context": "dev", "value": "http://localhost"}, {"context": "branch", "context_parameter": "test", "value": "t"}]}

        # One value for all contexts loses the others: it asks. Somebody else's change is not overwritten.
        view = press(port, session, view, "Edit Variable", "API_URL")
        view = pick(port, session, view, "mode", "all")
        values = filled(view, **{"value-all": "one"})
        port.say["response"] = 0
        press(port, session, view, "Save Variable", **values)
        assert "Production, Branch: test" in asked(port)[-1]["message"] and len(site.sent("PUT")) == 1
        port.say["response"] = 1
        site.table[f"GET {root}/accounts/acc1/env/API_URL"] = {**url, "values": []}
        view = press(port, session, view, "Save Variable", **values)
        assert "Changed Elsewhere" in notice(view) and len(site.sent("PUT")) == 1
        view = back(port, session, view)

        view = press(port, session, view, "New Variable", "KEY")
        view = press(port, session, view, "Create Variable", **filled(view, key="1bad", scopes=[]))
        assert fields(view)["key"]["error"] and fields(view)["scopes"]["error"]
        view = pick(port, session, view, "is_secret", True)
        view = press(port, session, view, "Create Variable", **filled(view, key="NEW_KEY", **{"secret-production": hidden}))
        assert "Created the Variable" in notice(view)
        assert site.sent(f"POST {root}/accounts")[-1][2] == [{"key": "NEW_KEY", "is_secret": True, "scopes": ["builds", "functions", "runtime"], "values": [{"context": "production", "value": hidden}]}]
        refuse(port, session, view, "Delete Variable", "KEY")
        assert not site.sent("DELETE")
        assert "Deleted the Variable: KEY" in notice(press(port, session, view, "Delete Variable", "KEY")) and len(site.sent("DELETE")) == 1


def test_netlify_agent_runs(data):
    run_1 = {"id": "r1", "title": "Исправить шапку", "state": "running", "current_task": "Читает код", "branch": "main", "result_branch": "agent-1", "pr_url": "https://github.com/me/shop/pull/3",
             "user": {"full_name": "Анна"}, "created_at": "2026-12-01T10:00:00Z", "updated_at": "2026-12-01T10:05:00Z"}
    site = netlify({
        "GET /sites": [site_of("s1", "shop"), site_of("s2", "docs-site")],
        "GET /agent_runners": lambda query, _: [{"id": "r0", "title": "", "state": "done"}, run_1] if query["site_id"] == "s2" else [],
        "GET /agent_runners/r1": run_1, "GET /agent_runners/r1/sessions": [{"result": "Сделал **шапку**", "agent_config": {"agent": "claude", "model": "m"}, "usage": {"total_credits_cost": 1.256}}],
        "GET /agent_runners/r1/diff": (200, "+ новая ``` строка"), "POST /agent_runners/r1/stop": {},
    })
    with drive(data, "netlify", site, [TOKEN]) as port:
        session, view = port.open("agent-runs", preferences=NETLIFY)
        assert titles(view) == ["Исправить шапку", "Agent Run"] and headings(view) == ["Active", "Recent"], "The favorite site comes first"
        view = press(port, session, view, "Show Details", "Исправить шапку")
        assert "Читает код" in says(view) and "Сделал **шапку**" in says(view) and "````diff" in says(view)
        assert facts(view["root"])["Credits"] == "1.26" and facts(view["root"])["Started By"] == "Анна"
        view = press(port, session, view, "Copy Changes")
        assert copied(port) == "+ новая ``` строка"
        refuse(port, session, view, "Stop Run")
        assert not site.sent("stop")
        assert "Stopping the Run" in notice(press(port, session, view, "Stop Run")) and len(site.sent("stop")) == 1
        session, view = port.open("agent-runs", preferences=NETLIFY)
        assert "No agent has worked on shop" in says(choose(port, session, view, "s1"))
        _, view = port.open("agent-runs", preferences=NETLIFY)
        assert "No Agent Runs" in says(view), "The site is remembered"


def test_netlify_team(data):
    now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    refused = ["b@a.example"]
    site = netlify({
        "GET /acc2/builds/status": [{"active": 1, "enqueued": 0, "minutes": {"current": 30, "included_minutes": 300, "period_end_date": "2026-12-31T00:00:00Z"}}],
        "GET /acme/members": [{"id": "m1", "full_name": "Анна", "email": "anna@a.example", "role": "Controller", "connected_accounts": {"github": "anna"}},
                              {"id": "m2", "full_name": "", "email": "new@a.example", "role": "Developer", "pending": True, "site_access": "selected"}],
        "GET /acme/committers": [{"id": "c1", "provider": "github", "provider_slug": "bob", "last_seen": now}, {"id": "c2", "provider_slug": "old", "last_seen": "2020-01-01T00:00:00Z"}],
        "GET /acme/audit": None, "GET /studio/sites": [site_of("s1", "shop")], "GET /acme/sites": [],
        "GET /accounts/acme/audit": [{"id": "a1", "payload": {"action": "site_deleted", "actor_name": "Анна", "log_type": "sites", "timestamp": now, "traits": {"name": "```старый"}}}],
        "POST /studio/members": lambda _, body: (422, {"message": "Already a member"}) if body["email"] in refused else {},
    })
    with drive(data, "netlify", site, [TOKEN]) as port:
        session, view = port.open("build-status", preferences=NETLIFY)
        assert extras(item(view, "Running")) == ["1"] and extras(item(view, "Used")) == ["30 of 300 min (10%)"] and "Last Counted" not in titles(view)
        press(port, session, view, "Open Team in Netlify", "Used")
        assert opened(port)[-1] == "https://app.netlify.com/teams/acme"

        session, view = port.open("search-team-members", preferences=NETLIFY)
        assert titles(view) == ["new@a.example", "Анна", "bob"] and headings(view) == ["Team Members", "Git Contributors"], "The missing reviewers are not an error"
        assert extras(item(view, "Анна")) == ["Billing Admin"] and extras(item(view, "new@a.example")) == ["Some sites", "Invited"]
        press(port, session, view, "Open GitHub Profile", "bob")
        assert opened(port)[-1] == "https://github.com/bob"
        press(port, session, view, "Copy Email Address", "Анна")
        assert copied(port) == "anna@a.example" and titles(port.search(session, "billing")) == ["Анна"]

        session, view = fails_then_recovers(port, site, "search-audit-log", preferences=NETLIFY)
        assert titles(view) == ["Site Deleted"]
        view = press(port, session, view, "Show Details", "Site Deleted")
        assert "````json" in says(view) and facts(view["root"])["Person"] == "Анна"

        session, view = port.open("invite-team-members", preferences=NETLIFY)
        form = fields(view)
        assert form["team"]["value"] == "studio" and form["role"]["value"] == "Reviewer", "Only owned teams, the most modest role"
        view = press(port, session, view, "Send Invitations", **filled(view, emails0="a@a.example, nobody"))
        assert "nobody" in fields(view)["emails0"]["error"] and not site.sent("POST")
        view = pick(port, session, view, "everywhere", False)
        view = press(port, session, view, "Send Invitations", **filled(view, emails0="a@a.example"))
        assert fields(view)["sites"]["error"] and not site.sent("POST")
        view = press(port, session, view, "Send Invitations", **filled(view, emails0="a@a.example\nb@a.example", sites=["s1"]))
        assert "Not Everybody Was Invited: 1 of 2 invitations were sent. Already a member" in notice(view)
        assert fields(view)["emails1"]["defaultValue"] == "b@a.example", "Only the failed address is left"
        refused.clear()
        view = press(port, session, view, "Send Invitations", **filled(view, sites=["s1"]))
        assert "Invitation Sent" in notice(view) and fields(view)["emails2"]["defaultValue"] == ""
        assert sorted(call[2]["email"] for call in site.sent("POST")) == ["a@a.example", "b@a.example", "b@a.example"]
        assert site.sent("POST")[-1][2] == {"email": "b@a.example", "role": "Reviewer", "site_access": "selected", "site_ids": ["s1"]}


def test_netlify_domains(data):
    zone = {"id": "z1", "name": "магазин.рф", "account_name": "Студия", "account_slug": "studio", "domain": {"auto_renew": True, "auto_renew_at": "2027-05-01T12:00:00Z", "renewal_price": "14.99"}}
    records = [{"id": "r1", "hostname": "www.магазин.рф", "type": "CNAME", "value": "shop.netlify.app", "ttl": 3600, "managed": True}, {"id": "r2", "hostname": "магазин.рф", "type": "TXT", "value": "проверка"}]
    site = netlify({
        "GET /dns_zones": lambda query, _: [zone] if query["account_slug"] == "studio" else [],
        "GET /domains-next/search": lambda query, _: {"available": query["domain"].endswith(".com"), "price": "12.00", "renewal_price": 14.5},
        "POST /domains-next": {}, "GET /dns_zones/z1/dns_records": records, "POST /dns_zones/z1/dns_records": (201, {}), "DELETE /dns_zones/z1/dns_records/r2": (204, ""),
    })
    with drive(data, "netlify", site, [TOKEN]) as port:
        session, view = port.open("search-domains", preferences=NETLIFY)
        assert "No Domains" in says(view)
        view = port.search(session, "newshop")
        assert titles(view) == [f"newshop.{end}" for end in ["com", "org", "net", "dev", "io"]]
        assert "Register Domain" not in offers(view, "newshop.com"), "Only some roles may buy"
        view = choose(port, session, view, "studio")
        assert extras(item(view, "newshop.com")) == ["Renews for $14.50 a year", "$12"] and extras(item(view, "newshop.org")) == ["Taken"]
        refuse(port, session, view, "Register Domain", "newshop.com")
        assert "charges $12" in asked(port)[-1]["message"] and "14.50" in asked(port)[-1]["message"] and not site.sent("POST")
        view = press(port, session, view, "Register Domain", "newshop.com")
        assert "Registered the Domain" in notice(view) and [call[2] for call in site.sent("POST")] == [{"domain": "newshop.com", "account_id": "studio"}]

        view = port.search(session, "")
        assert extras(item(view, "магазин.рф"))[0].endswith("for $14.99")
        view = press(port, session, view, "Manage DNS Records", "магазин.рф")
        assert titles(view) == ["www.магазин.рф", "магазин.рф"] and beside(view, "www.магазин.рф")["Managed by Netlify"] == "Yes"
        assert titles(choose(port, session, view, "TXT")) == ["магазин.рф"]
        view = choose(port, session, port.search(session, ""), "")
        view = press(port, session, view, "New DNS Record", "магазин.рф")
        view = press(port, session, view, "Create Record", **filled(view, content="ten"))
        assert "IPv4" in fields(view)["content"]["error"]
        view = pick(port, session, view, "type", "MX")
        view = press(port, session, view, "Create Record", **filled(view, content="mail.a.example", priority="10", ttl="60"))
        assert "Created the Record" in notice(view)
        assert site.sent("POST")[-1][2] == {"type": "MX", "hostname": "", "value": "mail.a.example", "ttl": 60, "priority": 10, "weight": None, "port": None, "flag": None, "tag": None}
        refuse(port, session, view, "Delete Record", "магазин.рф")
        assert not site.sent("DELETE")
        assert "Deleted the Record" in notice(press(port, session, view, "Delete Record", "магазин.рф")) and len(site.sent("DELETE")) == 1


def test_netlify_local_sites(data):
    projects = data / "projects"
    shop, plain = projects / "shop" / "apps" / "сайт", projects / "plain"
    for folder in [shop, plain]:
        (folder / ".netlify").mkdir(parents=True)
    (shop / ".netlify" / "state.json").write_text('{"siteId": "abc-1"}', encoding="utf-8")
    (projects / "shop" / ".git").mkdir()
    (projects / "shop" / ".git" / "config").write_text('[remote "origin"]\nurl = https://me:p4ss@github.com/me/shop.git\n', encoding="utf-8")
    apps = {"host.apps.list": [{"name": "Notes", "path": "/x"}, {"name": "Visual Studio Code", "path": "/code"}], "host.shell.openWithApp": True, "host.shell.reveal": True}
    with drive(data, "netlify", Site({}), ["p4ss"], apps) as port:
        session, view = port.open("find-local-sites", preferences={**NETLIFY, "scanPath": ""})
        assert "Choose Where to Look" in says(view) and "Open Settings" in [a["title"] for a in view["actions"]]
        session, view = port.open("find-local-sites", preferences={**NETLIFY, "scanPath": f"{projects}:{data / 'gone'}"})
        assert titles(view) == ["Folder Not Found", "shop", "plain"] and headings(view) == ["Search Folders", "Linked", "Not Linked"]
        press(port, session, view, "Open in Visual Studio Code", "shop")
        assert calls(port, "host.shell.openWithApp") == [{"path": str(shop), "appPath": "/code"}]
        press(port, session, view, "Show in Folder", "plain")
        assert calls(port, "host.shell.reveal") == [{"path": str(plain)}]
        press(port, session, view, "Open Folder", "plain")
        press(port, session, view, "Open in Netlify", "shop")
        press(port, session, view, "Open Repository on github.com", "shop")
        assert opened(port) == [str(plain), "https://app.netlify.com/site-redirect/abc-1", "https://github.com/me/shop"]
        (plain / ".netlify").rmdir()
        plain.rmdir()
        view = press(port, session, view, "Open Folder", "plain")
        assert "It was moved or deleted" in notice(view) and len(opened(port)) == 3
        assert titles(press(port, session, view, "Refresh")) == ["Folder Not Found", "shop"]


def test_netlify_docs(data):
    pages = ["", "deploy/overview/", "deploy/manage/", "build/functions/get-started/"]
    root = "GET docs.netlify.com/"
    site = Site({
        root + "llms.txt": (200, "- [Deploys overview](https://docs.netlify.com/deploy/overview.md): How deploys work"),
        root + "sitemap-0.xml": (200, "<urlset>" + "".join(f"<url><loc>https://docs.netlify.com/{page}</loc></url>" for page in pages) + "</urlset>"),
        root + "deploy/overview.md": (200, "---\ntitle: Deploys overview\n---\nHow a site goes live.", {"ETag": '"1"'}),
        root + "deploy/manage.md": (200, "---\ntitle: Manage deploys\n---\nIntro.\n\n## Rollbacks\n\nReturn to an earlier version с помощью кнопки, see [more](/deploy/overview).\n"),
        root + "build/functions/get-started.md": (200, "Write a function."),
    })
    site.down = 503, "<h1>down</h1>"
    with drive(data, "netlify", site, [TOKEN]) as port:
        # The documentation needs no account.
        session, view = port.open("search-docs", preferences={"token": ""})
        assert "HTTP 503" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Start", "Build: Functions", "Deploy"] and headings(view) == ["Browse"]
        for _ in range(100):
            view = port.search(session, "earlier version")
            if titles(view) and "Still Reading the Docs" not in titles(view):
                break
            time.sleep(0.05)
        assert titles(view) == ["Manage deploys"] and item(view, "Manage deploys")["subtitle"].startswith("Rollbacks: Return to an earlier version с помощью")
        press(port, session, view, "Open in Browser", "Manage deploys")
        assert opened(port) == ["https://docs.netlify.com/deploy/manage/#rollbacks"]
        view = press(port, session, view, "Add Bookmark", "Manage deploys")
        view = press(port, session, view, "Read Here", "Manage deploys")
        assert says(view).startswith("# Manage deploys") and "(https://docs.netlify.com/deploy/overview)" in says(view)
        view = press(port, session, view, "Copy as Markdown")
        assert copied(port).startswith("# Manage deploys")
        back(port, session, view)
        view = port.search(session, "")
        assert headings(view) == ["Bookmarks", "Browse"] and titles(view)[0] == "Manage deploys"
        view = press(port, session, view, "Show Pages", "Deploy")
        assert titles(view) == ["Deploys overview", "Manage deploys"]
        view = press(port, session, view, "Remove Bookmark", "Manage deploys")
        assert "Removed the Bookmark" in notice(view)
        time.sleep(0.6)
        port.refresh(session)
        assert any("invalidate" in json.dumps(event) for event in port.events), "New text must show without a key press"
    reads = len(site.sent("deploy/manage.md"))
    with drive(data, "netlify", site) as port:
        session, _ = port.open("search-docs", preferences={"token": ""})
        assert titles(port.search(session, "earlier version")) == ["Manage deploys"] and len(site.sent("deploy/manage.md")) == reads, "The text is kept"


# --- App Store Connect ------------------------------------------------------------------------

APPLE = "api.appstoreconnect.apple.com/v1"
ISSUER = "57246542-96fe-1a63-e053-0824d011072a"
P = 2**256 - 2**224 + 2**192 + 2**96 - 1
N = 0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
G = (0x6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296, 0x4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5)


def plus(a, b):
    """Adds two points of the curve P-256."""
    if a is None or b is None:
        return a or b
    if a[0] == b[0]:
        if (a[1] + b[1]) % P == 0:
            return None
        slope = (3 * a[0] ** 2 - 3) * pow(2 * a[1], -1, P)
    else:
        slope = (b[1] - a[1]) * pow(b[0] - a[0], -1, P)
    x = (slope * slope - a[0] - b[0]) % P
    return x, (slope * (a[0] - x) - a[1]) % P


def times(count, point):
    total = None
    while count:
        if count & 1:
            total = plus(total, point)
        point, count = plus(point, point), count >> 1
    return total


def der(tag, body):
    return bytes([tag, len(body)] if len(body) < 128 else [tag, 0x81, len(body)]) + body


def make_key(folder, seed, curve_twice=False):
    """Writes the file of a key made only for this test, in one of the two forms Apple uses.
    Returns its path, its public point and the text that must stay private."""
    number = int.from_bytes(hashlib.sha256(seed.encode()).digest(), "big") % N
    public = times(number, G)
    curve = bytes.fromhex("06082a8648ce3d030107")
    point = b"\0\4" + public[0].to_bytes(32, "big") + public[1].to_bytes(32, "big")
    inner = der(0x30, der(2, b"\1") + der(4, number.to_bytes(32, "big")) + (der(0xA0, curve) if curve_twice else b"") + der(0xA1, der(3, point)))
    text = base64.b64encode(der(0x30, der(2, b"\0") + der(0x30, bytes.fromhex("06072a8648ce3d0201") + curve) + der(4, inner))).decode()
    path = folder / f"AuthKey_{seed}.p8"
    path.write_text("-----BEGIN PRIVATE KEY-----\n" + "\n".join(text[at:at + 64] for at in range(0, len(text), 64)) + "\n-----END PRIVATE KEY-----", encoding="ascii")
    return path, public, text[64:120]


def claims(call, public):
    """The contents of the token of a request, after its signature was checked."""
    kind, _, token = call[3]["authorization"].partition(" ")
    head, body, signature = token.split(".")
    parts = [base64.urlsafe_b64decode(part + "=" * (-len(part) % 4)) for part in (head, body, signature)]
    r, s = int.from_bytes(parts[2][:32], "big"), int.from_bytes(parts[2][32:], "big")
    digest = int.from_bytes(hashlib.sha256(f"{head}.{body}".encode()).digest(), "big")
    w = pow(s, -1, N)
    assert kind == "Bearer" and len(parts[2]) == 64 and plus(times(digest * w % N, G), times(r * w % N, public))[0] % N == r, "Bad signature"
    return {**json.loads(parts[0]), **json.loads(parts[1])}


def record(kind, number, relations=None, **attributes):
    return {"type": kind, "id": number, "attributes": attributes,
            "relationships": {name: {"data": {"type": to[0], "id": to[1]} if isinstance(to, tuple) else [{"type": t, "id": i} for t, i in to]} for name, to in (relations or {}).items()}}


SHOP = record("apps", "1", {"appStoreVersions": [("appStoreVersions", "v1"), ("appStoreVersions", "v0")]}, name="Магазин", bundleId="com.a.shop")
NOTES = record("apps", "2", {"appStoreVersions": [("appStoreVersions", "v2")]}, name="Notes", bundleId="com.a.notes")
VERSIONS = [
    record("appStoreVersions", "v0", platform="IOS", versionString="1.0", appStoreState="READY_FOR_SALE", createdDate="2026-01-01T00:00:00Z"),
    record("appStoreVersions", "v1", platform="IOS", versionString="2.0", appStoreState="PENDING_DEVELOPER_RELEASE", createdDate="2026-12-01T00:00:00-08:00", releaseType="MANUAL"),
    record("appStoreVersions", "v2", platform="MAC_OS", versionString="3.1", appStoreState="PENDING_DEVELOPER_RELEASE", createdDate="2026-12-01T00:00:00Z"),
]


def two_pages(query, _):
    if "cursor" in query:
        return {"data": [NOTES], "included": VERSIONS[2:]}
    return {"data": [SHOP], "included": VERSIONS[:2], "links": {"next": f"https://{APPLE}/apps?cursor=x"}}


def apple(table):
    return service(APPLE, {"GET /apps": two_pages, "GET /builds": {"data": []}, **table})


def sign_in(port, data, command, title="Add Key"):
    """Opens a command for the first time and gives it a key."""
    path, public, private = make_key(data, "FIRSTKEY01")
    session, view = port.open(command)
    view = press(port, session, view, title, **filled(view, name="Работа", issuer=ISSUER, key="FIRSTKEY01", file=[str(path)]))
    assert "Added the Key" in notice(view), notice(view)
    return session, view


FIRST = "FIRSTKEY01"


def private_of(data, seed=FIRST):
    return make_key(data, seed)[2]


def test_every_app_store_command_begins_with_a_key(data):
    site = apple({})
    with drive(data, "app-store-connect", site) as port:
        for command in ["appStatus", "testFlightBuilds", "testInformation", "showGroups", "teamMembers", "manageTeams"]:
            session, view = port.open(command)
            assert set(fields(view)) == {"kind", "name", "issuer", "key", "file"}, command
        view = press(port, session, view, "Add Key", **filled(view, issuer="x", key="y"))
        assert all(fields(view)[name]["error"] for name in ["issuer", "key", "file"])
        wrong = data / "photo.p8"
        wrong.write_text("hello", encoding="ascii")
        view = press(port, session, view, "Add Key", **filled(view, issuer=ISSUER, key=FIRST, file=[str(wrong)]))
        assert "no private key" in fields(view)["file"]["error"] and not site.calls
        press(port, session, view, "Open API Keys on the Web")
        assert opened(port) == ["https://appstoreconnect.apple.com/access/integrations/api"]


def test_encrypted_app_store_keys(data):
    site = apple({})
    path, public, private = make_key(data, FIRST)
    second_path, second, other = make_key(data, "SECONDKEY2", curve_twice=True)
    with drive(data, "app-store-connect", site, [private, other]) as port:
        session, view = port.open("manageTeams")
        site.down = 401, {"errors": [{"title": "NOT_AUTHORIZED"}]}
        view = press(port, session, view, "Add Key", **filled(view, issuer=ISSUER, key=FIRST, file=[str(path)]))
        assert "Key Not Accepted" in notice(view) and "Nothing was saved" in notice(view)
        assert "key" in fields(port.open("manageTeams")[1]), "A refused key is not kept"
        site.down = None
        view = press(port, session, view, "Add Key", **filled(view, issuer=ISSUER, key=FIRST, file=[str(path)]))
        assert "Added the Key" in notice(view) and titles(view) == [FIRST] and headings(view) == ["Team Keys"]
        token = claims(site.calls[-1], public)
        assert (token["kid"], token["iss"], token["aud"], token["alg"]) == (FIRST, ISSUER, "appstoreconnect-v1", "ES256") and 0 < token["exp"] - time.time() <= 1200

        # The key of a single person has no issuer.
        view = press(port, session, view, "Add API Key", FIRST)
        view = pick(port, session, view, "kind", "person")
        assert "issuer" not in fields(view)
        view = press(port, session, view, "Add Key", **filled(view, name="Мой 😀", key="SECONDKEY2", file=[str(second_path)]))
        assert titles(view) == ["Мой 😀", FIRST] and extras(item(view, "Мой 😀")) == ["In Use"]
        token = claims(site.calls[-1], second)
        assert token["sub"] == "user" and "iss" not in token

        view = press(port, session, view, "Use This Key", FIRST)
        assert extras(item(view, FIRST)) == ["In Use"]
        port.open("appStatus")
        assert claims(site.calls[-1], public)["kid"] == FIRST
        view = press(port, session, view, "Rename", FIRST)
        view = press(port, session, view, "Save Name", name="Работа")
        assert titles(view) == ["Мой 😀", "Работа"]
        refuse(port, session, view, "Remove from Tezbar", "Работа")
        view = press(port, session, view, "Remove from Tezbar", "Работа")
        assert titles(view) == ["Мой 😀"] and extras(item(view, "Мой 😀")) == ["In Use"]
        view = press(port, session, view, "Remove All Keys from Tezbar", "Мой 😀")
        assert "file" in fields(view) and not list((data / "ext").glob("*.protected"))


def test_encrypted_app_status(data):
    site = apple({"POST /appStoreVersionReleaseRequests": (201, {"data": {}}),
                  "GET /builds": {"data": [record("builds", "b1", {"app": ("apps", "1")}, iconAssetToken={"templateUrl": "https://is1.example/{w}x{h}{c}.{f}"})]}})
    with drive(data, "app-store-connect", site, [private_of(data)]) as port:
        session, view = sign_in(port, data, "appStatus")
        assert titles(view) == ["Notes", "Магазин"], "Both pages of the answer"
        assert extras(item(view, "Магазин")) == ["iOS", "2.0", "Pending Developer Release"] and item(view, "Магазин")["icon"] == {"source": "https://is1.example/128x128bb.png"}
        refuse(port, session, view, "Release This Version", "Магазин")
        assert not site.sent("POST")
        view = press(port, session, view, "Release This Version", "Магазин")
        assert "Release Requested" in notice(view)
        assert [call[2]["data"]["relationships"]["appStoreVersion"]["data"]["id"] for call in site.sent("POST")] == ["v1"]
        view = press(port, session, view, "Release All Pending (2)", "Notes")
        assert "Магазин 2.0 (iOS)" in asked(port)[-1]["message"] and len(site.sent("POST")) == 3

        assert titles(choose(port, session, view, "MAC_OS")) == ["Notes"]
        assert "No Results" in says(port.search(session, "нет"))
        view = choose(port, session, port.search(session, ""), "")
        view = press(port, session, view, "Filter: In Review", "Notes")
        assert "No app has the status In Review" in says(view)
        view = press(port, session, view, "Show All Apps")
        view = press(port, session, view, "Show Details", "Магазин")
        assert "iOS 2.0** · Pending Developer Release · released by hand" in says(view) and "iOS 1.0** · Ready for Sale" in says(view)
        press(port, session, view, "Open in App Store Connect")
        assert opened(port) == ["https://appstoreconnect.apple.com/apps/1"]

        site.table[f"POST {APPLE}/appStoreVersionReleaseRequests"] = 409, {"errors": [{"detail": "It is released already."}]}
        view = press(port, session, view, "Release Магазин 2.0 (iOS)")
        assert "Not Every Version Was Released: 0 of 1 released. Магазин 2.0 (iOS): It is released already." in notice(view)
        session, view = fails_then_recovers(port, site, "appStatus")
        assert titles(view) == ["Notes", "Магазин"]
        site.down = 401, {}
        view = press(port, session, view, "Refresh")
        assert "did not accept the API key" in says(view)
        assert titles(press(port, session, view, "Manage API Keys")) == ["Работа"]


def beta(table):
    """The answers about an app with two builds and three groups."""
    def builds(query, _):
        if query.get("filter[preReleaseVersion.version]") != "2.0":
            return {"data": []}
        return {
            "data": [record("builds", "b1", {"buildBetaDetail": ("buildBetaDetails", "x1"), "betaGroups": [("betaGroups", "g1")]}, version="10", processingState="VALID"),
                     record("builds", "b2", {"buildBetaDetail": ("buildBetaDetails", "x2")}, version="9", processingState="VALID")],
            "included": [record("buildBetaDetails", "x1", externalBuildState="READY_FOR_BETA_SUBMISSION"), record("buildBetaDetails", "x2", externalBuildState="MISSING_EXPORT_COMPLIANCE"), record("betaGroups", "g1", name="Команда")],
        }
    done = lambda *_: (204, "")  # noqa: E731
    return apple({
        "GET /preReleaseVersions": {"data": [record("preReleaseVersions", "p2", platform="IOS", version="2.0"), record("preReleaseVersions", "p1", platform="IOS", version="1.0")]},
        "GET /builds": builds, "GET /builds/b1/metrics/betaBuildUsages": {"data": [{"dataPoints": [{"values": {"installCount": 3, "sessionCount": 5, "crashCount": 0}}]}]},
        "GET /betaGroups": {"data": [record("betaGroups", "g1", name="Команда", isInternalGroup=True, hasAccessToAllBuilds=False), record("betaGroups", "g2", name="Публика", isInternalGroup=False, publicLinkEnabled=True, publicLink="https://testflight.apple.com/join/x"),
                                     record("betaGroups", "g3", name="Все", isInternalGroup=True, hasAccessToAllBuilds=True)], "links": {"next": "https://evil.example/v1/betaGroups"}},
        "GET /builds/b1/betaBuildLocalizations": {"data": [record("betaBuildLocalizations", "n1", locale="ru", whatsNew="Старое")]},
        "PATCH /betaBuildLocalizations/n1": {"data": {}}, "POST /betaAppReviewSubmissions": (201, {"data": {}}),
        "POST /betaGroups/g2/relationships/builds": done, "DELETE /betaGroups/g1/relationships/builds": done,
        "PATCH /builds/b1": {"data": {}}, "PATCH /builds/b2": {"data": {}}, **table,
    })


def test_encrypted_testflight_builds(data):
    anna = record("betaTesters", "t1", firstName="Анна", lastName="", email="anna@a.example", inviteType="EMAIL", state="INSTALLED")
    site = beta({"GET /builds/b1/individualTesters": {"data": []}, "GET /betaTesters": {"data": [anna]}, "POST /builds/b1/relationships/individualTesters": lambda *_: (204, "")})
    with drive(data, "app-store-connect", site, [private_of(data)]) as port:
        session, view = sign_in(port, data, "testFlightBuilds")
        view = press(port, session, view, "Show Builds", "Магазин")
        assert titles(view) == ["Build 10", "Build 9"] and item(view, "Build 10")["subtitle"] == "Команда"
        assert extras(item(view, "Build 10")) == ["3 installs, 5 sessions, 0 crashes", "Ready For Beta Submission"]
        assert "Manage Beta Groups" not in offers(view, "Build 9"), "Not before the declaration"

        view = press(port, session, view, "Manage Beta Groups", "Build 10")
        assert fields(view)["groups"]["defaultValue"] == ["g1"] and fields(view)["note-n1"]["defaultValue"] == "Старое"
        values = filled(view, groups=["g2"], **{"note-n1": "Проверьте вход"})
        port.say["response"] = 0
        press(port, session, view, "Save Groups", **values)
        assert "Команда" in asked(port)[-1]["message"] and not site.sent("PATCH") and not site.sent("POST")
        port.say["response"] = 1
        view = press(port, session, view, "Save Groups", **values)
        assert "saved the test notes, added Публика, removed Команда, sent the build to beta review" in notice(view)
        assert site.sent("PATCH")[-1][2]["data"]["attributes"] == {"whatsNew": "Проверьте вход"}
        assert site.sent("DELETE")[-1][2] == {"data": [{"type": "builds", "id": "b1"}]}
        assert site.sent("betaAppReviewSubmissions")[-1][2]["data"]["relationships"]["build"]["data"]["id"] == "b1"

        refuse(port, session, view, "Declare: No Special Encryption", "Build 9")
        view = press(port, session, view, "Declare: No Special Encryption", "Build 9")
        assert site.sent("PATCH")[-1][2]["data"] == {"type": "builds", "id": "b2", "attributes": {"usesNonExemptEncryption": False}}
        refuse(port, session, view, "Expire Build", "Build 9")
        assert len(site.sent("PATCH")) == 2
        view = press(port, session, view, "Expire Build", "Build 9")
        assert site.sent("PATCH")[-1][2]["data"]["attributes"] == {"expired": True} and "Expired Build 9" in notice(view)

        view = press(port, session, view, "Manage Individual Testers", "Build 10")
        assert "Nobody was invited" in says(view)
        view = press(port, session, view, "Add Testers")
        view = press(port, session, view, "Add Testers", **filled(view, known0=["t1"]))
        assert "added 1 known tester, sent the build to beta review" in notice(view)
        assert site.sent("individualTesters")[-1][0].startswith("GET") and [call[2] for call in site.sent("POST") if "individualTesters" in call[0]] == [{"data": [{"type": "betaTesters", "id": "t1"}]}]
        view = back(port, session, view)
        assert "No Builds" in says(choose(port, session, view, "IOS|1.0"))


def test_encrypted_beta_groups(data):
    refused = ["eve@a.example"]
    anna = record("betaTesters", "t1", firstName="Анна", lastName="", email="anna@a.example", inviteType="EMAIL", state="INSTALLED")
    guest = record("betaTesters", "t2", inviteType="PUBLIC_LINK", state="INSTALLED")
    site = beta({
        "POST /betaGroups": (201, {"data": {}}), "DELETE /betaGroups/g2": lambda *_: (204, ""), "GET /betaTesters": {"data": [guest, anna]},
        "GET /betaGroups/g2/metrics/betaTesterUsages": {"data": [{"dimensions": {"betaTesters": {"data": {"id": "t1"}}}, "dataPoints": [{"values": {"sessionCount": 7, "crashCount": 0}}]}]},
        "GET /users": {"data": [record("users", "u1", firstName="Олег", lastName="К", username="oleg@a.example"), record("users", "u2", firstName="Анна", username="ANNA@a.example")]},
        "POST /betaTesters": lambda _, body: (409, {"errors": [{"detail": "Not possible now."}]}) if body["data"]["attributes"]["email"] in refused else (201, {"data": {}}),
        "DELETE /betaTesters/t1/relationships/betaGroups": lambda *_: (204, ""),
    })
    people = data / "people.csv"
    people.write_text("First,Last,Email\nЕва;Ли;eve@a.example\n", encoding="utf-8")
    with drive(data, "app-store-connect", site, [private_of(data)]) as port:
        session, view = sign_in(port, data, "showGroups")
        view = press(port, session, view, "Show Beta Groups", "Магазин")
        assert titles(view) == ["Все", "Команда", "Публика"] and headings(view) == ["Internal Groups", "External Groups"]
        assert "Manage Builds" not in offers(view, "Все") and all("evil.example" not in call[0] for call in site.calls)
        press(port, session, view, "Copy Public Link", "Публика")
        assert copied(port) == "https://testflight.apple.com/join/x"

        view = press(port, session, view, "New Beta Group", "Все")
        assert "every" in fields(view)
        view = pick(port, session, view, "kind", "external")
        assert "every" not in fields(view)
        view = press(port, session, view, "Create Group", **filled(view))
        assert fields(view)["name"]["error"]
        view = press(port, session, view, "Create Group", **filled(view, name="Друзья"))
        sent = site.sent("POST")
        assert "Created the Group: Друзья" in notice(view) and len(sent) == 1 and sent[0][2]["data"]["attributes"] == {"name": "Друзья", "isInternalGroup": False}

        view = press(port, session, view, "Show Testers", "Публика")
        assert titles(view) == ["Анна", "Anonymous"] and extras(item(view, "Анна")) == ["7 sessions", "Installed"]
        view = press(port, session, view, "Add Testers", "Анна")
        assert [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "Form.TagPicker.Item"] == ["u1"], "Anna is in the group already"
        view = press(port, session, view, "Add Testers", **filled(view, known0=["u1"], people0="Боб,,bob@a.example", file0=[str(people)]))
        assert "Only a Part Was Done: invited 2 people" in notice(view) and "eve@a.example: Not possible now." in notice(view)
        assert fields(view)["people1"]["defaultValue"] == "Ева, Ли, eve@a.example"
        refused.clear()
        view = press(port, session, view, "Add Testers", **filled(view))
        assert "Added the Testers: invited 1 person" in notice(view)
        emails = [call[2]["data"]["attributes"]["email"] for call in site.sent("POST") if call[0].endswith("/betaTesters")]
        assert sorted(emails) == ["bob@a.example", "eve@a.example", "eve@a.example", "oleg@a.example"]
        refuse(port, session, view, "Remove Tester", "Анна")
        view = press(port, session, view, "Remove Tester", "Анна")
        assert [call[2] for call in site.sent("DELETE")] == [{"data": [{"type": "betaGroups", "id": "g2"}]}]
        view = back(port, session, view)

        view = press(port, session, view, "Manage Builds", "Публика")
        view = press(port, session, view, "Save Builds", **filled(view, builds0=["b2"]))
        assert "export compliance" in fields(view)["builds0"]["error"]
        view = pick(port, session, view, "version", "IOS|1.0")
        assert "builds1" in fields(view)
        view = pick(port, session, view, "version", "IOS|2.0")
        site.table[f"POST {APPLE}/betaAppReviewSubmissions"] = 422, {"errors": [{"detail": "Fill in the test information."}]}
        view = press(port, session, view, "Save Builds", **filled(view, builds2=["b1"]))
        assert "Only a Part Was Done: added 1 build. Then: Fill in the test information." in notice(view)
        view = back(port, session, view)
        refuse(port, session, view, "Delete Beta Group", "Публика")
        assert "Deleted the Group" in notice(press(port, session, view, "Delete Beta Group", "Публика")) and len(site.sent("DELETE")) == 2


def test_encrypted_test_information(data):
    site = apple({
        "GET /betaAppLocalizations": {"data": [record("betaAppLocalizations", "l1", locale="ru", description="Старое", feedbackEmail="a@a.example")]},
        "GET /betaAppReviewDetails": {"data": [record("betaAppReviewDetails", "r1", contactFirstName="Анна", contactEmail="a@a.example", demoAccountRequired=True, demoAccountName="demo", demoAccountPassword="hunter2")]},
        "GET /betaLicenseAgreements": {"data": []}, "PATCH /betaAppLocalizations/l1": {"data": {}}, "PATCH /betaAppReviewDetails/r1": {"data": {}},
    })
    with drive(data, "app-store-connect", site, [private_of(data), "hunter2", "n3w-pass"]) as port:
        session, view = sign_in(port, data, "testInformation")
        view = press(port, session, view, "Edit Test Information", "Магазин")
        assert fields(view)["description"]["defaultValue"] == "Старое" and "A password is saved" in fields(view)["demoAccountPassword"]["info"]
        view = press(port, session, view, "Save Test Information", **filled(view))
        assert "Nothing to Change" in notice(view) and not site.sent("PATCH")
        view = pick(port, session, view, "demoAccountRequired", False)
        assert "demoAccountName" not in fields(view)
        view = pick(port, session, view, "demoAccountRequired", True)
        view = press(port, session, view, "Save Test Information", **filled(view, feedbackEmail="wrong", marketingUrl="a.example"))
        assert fields(view)["feedbackEmail"]["error"] and fields(view)["marketingUrl"]["error"]
        view = press(port, session, view, "Save Test Information", **filled(view, description="Новое 🎉", feedbackEmail="a@a.example", marketingUrl="", demoAccountPassword="n3w-pass"))
        assert "saved the texts for testers, saved the review details" in notice(view)
        assert [call[2]["data"]["attributes"] for call in site.sent("PATCH")] == [{"description": "Новое 🎉"}, {"demoAccountPassword": "n3w-pass"}]


def test_encrypted_team_members(data):
    owner = record("users", "u0", firstName="Ольга", lastName="", username="olga@a.example", roles=["ACCOUNT_HOLDER", "ADMIN"], allAppsVisible=True)
    dev = record("users", "u1", {"visibleApps": [("apps", "2")]}, firstName="Олег", lastName="К", username="oleg@a.example", roles=["DEVELOPER", "ACCESS_TO_REPORTS"], allAppsVisible=False, provisioningAllowed=False)
    invited = record("userInvitations", "i1", firstName="Ева", lastName="", email="eve@a.example", roles=["SALES"], expirationDate="2027-01-01T00:00:00Z")
    site = apple({
        "GET /users": {"data": [owner, dev]}, "GET /userInvitations": {"data": [invited]}, "GET /users/u1": {"data": dev, "included": [NOTES]}, "GET /users/u1/visibleApps": {"data": [NOTES]},
        "PATCH /users/u1": {"data": {}}, "POST /userInvitations": (201, {"data": {}}), "DELETE /users/u1": lambda *_: (204, ""), "DELETE /userInvitations/i1": lambda *_: (204, ""),
    })
    with drive(data, "app-store-connect", site, [private_of(data)]) as port:
        session, view = sign_in(port, data, "teamMembers")
        assert titles(view) == ["Ева", "Олег К", "Ольга"] and headings(view) == ["Invited", "Team Members"]
        assert "Remove Team Member" not in offers(view, "Ольга") and titles(port.search(session, "developer")) == ["Олег К"]
        view = press(port, session, port.search(session, ""), "Edit Team Member", "Олег К")
        form = fields(view)
        assert form["roles"]["defaultValue"] == ["DEVELOPER"] and form["all_apps"]["value"] is False and form["apps"]["defaultValue"] == ["2"]
        view = press(port, session, view, "Save Changes", **filled(view, roles=[], apps=[]))
        assert fields(view)["roles"]["error"] and fields(view)["apps"]["error"] and not site.sent("PATCH")
        view = press(port, session, view, "Save Changes", **filled(view, roles=["MARKETING"], create=True, apps=["1", "2"]))
        sent = site.sent("PATCH")[-1][2]["data"]
        assert "Saved the Team Member: Олег К" in notice(view) and sent["attributes"]["roles"] == ["MARKETING", "ACCESS_TO_REPORTS", "CREATE_APPS"], "Roles the form does not know stay"
        assert [one["id"] for one in sent["relationships"]["visibleApps"]["data"]] == ["1", "2"]

        view = press(port, session, view, "Invite Team Member", "Ева")
        view = press(port, session, view, "Send Invitation", **filled(view, email="x"))
        assert all(fields(view)[name]["error"] for name in ["first", "last", "email", "roles"]) and not site.sent("POST")
        view = press(port, session, view, "Send Invitation", **filled(view, first="Иван", last="П", email="ivan@a.example", roles=["DEVELOPER"]))
        assert "Sent the Invitation" in notice(view) and len(site.sent("POST")) == 1
        assert site.sent("POST")[0][2]["data"]["attributes"] == {"firstName": "Иван", "lastName": "П", "email": "ivan@a.example", "roles": ["DEVELOPER"], "allAppsVisible": True, "provisioningAllowed": False}
        refuse(port, session, view, "Remove Team Member", "Олег К")
        assert not site.sent("DELETE")
        view = press(port, session, view, "Remove Team Member", "Олег К")
        view = press(port, session, view, "Revoke Invitation", "Ева")
        assert [call[0].split("/v1")[1] for call in site.sent("DELETE")] == ["/users/u1", "/userInvitations/i1"]


# --- Azure DevOps -----------------------------------------------------------------------------

PAT = "ado-secret-pat"
AZURE = {"organizationName": "https://dev.azure.com/shop/", "projectName": "Веб", "personalAccessToken": PAT, "email": "me@a.example"}
ORG = "dev.azure.com/shop"
HOURS = "Microsoft.VSTS.Scheduling."
WORK = {
    1: {"System.Title": "Оплата", "System.WorkItemType": "User Story", "System.State": "Active", HOURS + "OriginalEstimate": 40},
    2: {"System.Title": "Форма | входа", "System.WorkItemType": "Task", "System.State": "Active", "System.Parent": 1, "System.IterationPath": f"Веб{SLASH}Спринт 2",
        "System.Description": "<div>Читать <b>всё</b></div>", HOURS + "OriginalEstimate": 4, HOURS + "CompletedWork": 1, HOURS + "RemainingWork": 3},
    3: {"System.Title": "Ошибка 😀", "System.WorkItemType": "Bug", "System.State": "New"},
}


def work(number, **extra):
    return {"id": number, "rev": 7, "fields": {"System.TeamProject": "Веб", "System.AssignedTo": {"displayName": "Анна"}, "System.ChangedDate": "2026-12-01T10:00:00Z", **WORK[number]}, **extra}


def names(*all_names, key="name", **extra):
    return {"value": [{key: name, **extra} for name in all_names]}


def sprints():
    def sprint(number, when):
        return {"id": f"i{number}", "name": f"Спринт {number}", "path": f"Веб{SLASH}Спринт {number}", "attributes": {"timeFrame": when, "startDate": "2026-12-01T00:00:00Z", "finishDate": "2026-12-14T00:00:00Z"}}
    return {"value": [sprint(1, "past"), sprint(2, "current"), sprint(3, "future")]}


def azure(table):
    def states(_, __):
        return {"value": [{"name": "New", "category": "Proposed", "color": "b2b2b2"}, {"name": "Active", "category": "InProgress"}, {"name": "Closed", "category": "Completed"}]}

    def found(*numbers):
        return lambda *_: {"workItems": [{"id": number} for number in numbers]}
    task = names(HOURS + "CompletedWork", HOURS + "RemainingWork", HOURS + "OriginalEstimate", key="referenceName")
    return service(ORG, {
        "GET /_apis/wit/fields": names(*[HOURS + name for name in ["CompletedWork", "RemainingWork", "OriginalEstimate"]], key="referenceName"),
        "POST /_apis/wit/workitemsbatch": lambda _, body: {"value": [work(number) for number in body["ids"] if number in WORK]},
        "POST /Веб/_apis/wit/wiql": found(2, 3, 1), "POST /_apis/wit/wiql": found(1),
        "GET /Веб/_apis/wit/workitemtypes": names("Issue", "Task", "User Story", "Bug"),
        **{f"GET /Веб/_apis/wit/workitemtypes/{kind}/states": states for kind in ["Task", "Bug", "User Story", "Issue"]},
        **{f"GET /Веб/_apis/wit/workitemtypes/{kind}/fields": task for kind in ["Task", "Issue"]},
        "GET /Веб/_apis/work/teamsettings/iterations": sprints(), "GET /_apis/projects": names("Веб", "Другой"),
        "GET /_apis/git/repositories": {"value": [
            {"id": "r1", "name": "сайт", "project": {"id": "p1", "name": "Веб"}, "webUrl": f"https://{ORG}/web/_git/site", "sshUrl": "git@ssh.dev.azure.com:v3/shop/web/site", "remoteUrl": f"https://{ORG}/x", "defaultBranch": "refs/heads/main"},
            {"id": "r2", "name": "app", "project": {"id": "p2", "name": "Другой"}, "webUrl": f"https://{ORG}/o/_git/app"}, {"id": "r3", "name": "old", "isDisabled": True, "project": {"name": "Веб"}}]},
        "GET /Веб/_apis/git/repositories/r1/refs": {"value": [{"name": "refs/heads/main", "objectId": "a" * 40}, {"name": "refs/heads/develop", "objectId": "b" * 40}]},
        **table,
    })


def test_azure_repositories_pipelines_and_pull_requests(data):
    site = azure({
        "GET /Веб/_apis/pipelines": {"value": [{"id": 5, "name": "Сборка", "folder": f"{SLASH}Ночь", "_links": {"web": {"href": f"https://{ORG}/web/_build?id=5"}}}]},
        "GET /_apis/connectionData": {"authenticatedUser": {"id": "me-1"}},
        "GET /_apis/git/pullrequests": {"value": [{"pullRequestId": 12, "title": "Шапка 😀", "isDraft": True, "sourceRefName": "refs/heads/a/b", "targetRefName": "refs/heads/main",
                                                   "creationDate": "2026-12-01T10:00:00Z", "repository": {"name": "сайт", "project": {"name": "Веб"}}}]},
    })
    with drive(data, "ado-search", site, [PAT]) as port:
        session, view = fails_then_recovers(port, site, "search-ado-repos", preferences=AZURE)
        assert titles(view) == ["сайт", "app"] and site.calls[-1][3]["authorization"] == "Basic " + base64.b64encode(f":{PAT}".encode()).decode()
        press(port, session, view, "Copy SSH Address", "сайт")
        assert copied(port).startswith("git@")
        press(port, session, view, "Open in Browser", "сайт")
        assert opened(port) == [f"https://{ORG}/web/_git/site"]
        assert titles(choose(port, session, view, "Другой")) == ["app"] and titles(port.search(session, "сайт")) == []

        _, view = port.open("search-ado-pipelines", preferences=AZURE)
        assert titles(view) == ["Сборка"] and item(view, "Сборка")["subtitle"] == "Ночь"
        session, view = port.open("search-my-pull-requests", preferences=AZURE)
        assert site.calls[-1][1]["searchCriteria.creatorId"] == "me-1" and "api-version" not in site.sent("connectionData")[-1][1]
        assert extras(item(view, "Шапка 😀"))[:2] == ["Draft", "сайт"] and item(view, "Шапка 😀")["subtitle"] == "a/b → main"
        press(port, session, view, "Copy Link", "Шапка 😀")
        assert unquote(copied(port)) == f"https://{ORG}/Веб/_git/сайт/pullrequest/12"

        # Azure DevOps answers a bad token with its sign-in page.
        site.down = 203, "<html>Sign in</html>", {"Content-Type": "text/html"}
        session, view = port.open("search-ado-pipelines", preferences=AZURE)
        assert "Token Not Accepted" in says(view)
        press(port, session, view, "Open Settings")
        assert calls(port, "host.settings.open")
        count = len(site.calls)
        _, view = port.open("search-ado-repos", preferences={**AZURE, "organizationName": "https://evil.example/shop"})
        assert "Connect Azure DevOps" in says(view) and len(site.calls) == count


def test_azure_my_work_items(data):
    busy = []

    def change(number):
        def answer(*_):
            return busy.pop(0) if busy else work(number)
        return answer
    site = azure({
        **{f"PATCH /_apis/wit/workitems/{number}": change(number) for number in WORK}, "GET /_apis/wit/workitems/2": work(2),
        "POST /Веб/_apis/wit/workItems/2/comments": {}, "GET /Веб/_apis/wit/workItems/2/comments": {"comments": [{"text": "<p>Готово</p>", "createdBy": {"displayName": "Олег"}, "createdDate": "2026-12-01T10:00:00Z"}]},
        "POST /Веб/_apis/git/repositories/r1/refs": {"value": [{"success": True}]},
    })
    task = "Форма | входа"
    with drive(data, "ado-search", site, [PAT]) as port:
        session, view = port.open("my-work-items", preferences=AZURE)
        assert headings(view) == ["Active", "New"] and titles(view) == [task, "Оплата", "Ошибка 😀"]
        query = site.sent("wiql")[-1][2]["query"]
        assert "[System.TeamProject] = 'Веб'" in query and "@Me" in query
        assert extras(item(view, task)) == ["1 h done, 3 h left, 4 h estimated", "Анна", "Active"]
        press(port, session, view, "Copy as Table Row", task)
        assert copied(port) == f"| 2 | Форма {SLASH}| входа |"
        view = choose(port, session, view, "type:Bug")
        assert titles(view) == ["Ошибка 😀"]
        view = press(port, session, choose(port, session, view, ""), "Show Details at the Side", task)
        assert beside(view, task)["Sprint"] == "Спринт 2" and view["root"]["props"]["isShowingDetail"]

        # A state that ends the work asks first, another one does not.
        view = press(port, session, view, "Change State", task)
        assert titles(view) == ["New", "Active", "Closed"] and "Set State" not in offers(view, "Active")
        refuse(port, session, view, "Set State", "Closed")
        assert not site.sent("PATCH")
        view = press(port, session, view, "Set State", "New")
        assert "Now New" in notice(view) and len(asked(port)) == 1
        assert site.sent("PATCH")[-1][2] == [{"op": "add", "path": "/fields/System.State", "value": "New"}]
        assert site.sent("PATCH")[-1][3]["content-type"] == "application/json-patch+json"

        view = press(port, session, press(port, session, view, "Add to Selection", task), "Add to Selection", "Ошибка 😀")
        view = press(port, session, view, "Change State of 2 Selected Items", task)
        before = len(site.sent("PATCH"))
        busy.append((409, {}))
        view = press(port, session, view, "Set State", "Closed")
        assert "Not Every State Was Changed: 1 of 2 changed" in notice(view) and "2 work items" in asked(port)[-1]["message"]
        view = press(port, session, view, "Set State", "Closed")
        assert "Now Closed" in notice(view) and len(site.sent("PATCH")) == before + 3, "Only the failed one is tried again"

        view = press(port, session, view, "Write Comment", task)
        view = press(port, session, view, "Send Comment", comment=" ")
        assert fields(view)["comment"]["error"]
        view = press(port, session, view, "Send Comment", comment="Привет <b>")
        assert "Sent the Comment" in notice(view) and "Привет &lt;b&gt;" in site.sent("POST " + ORG + "/Веб/_apis/wit/workItems/2/comments")[-1][2]["text"]
        view = press(port, session, view, "Show Comments", task)
        assert "Олег" in says(view) and "Готово" in says(view)
        view = back(port, session, view)

        view = press(port, session, view, "Log Hours", task)
        view = press(port, session, view, "Log Hours", hours="много")
        assert fields(view)["hours"]["error"]
        before = len(site.sent("PATCH"))
        busy.append((412, {}))
        view = press(port, session, view, "Log Hours", hours="1,5")
        assert "Logged 1.5 h" in notice(view) and len(site.sent("PATCH")) == before + 2, "A change by somebody else is read again"
        assert [(one["path"], one["value"]) for one in site.sent("PATCH")[-1][2]] == [("/rev", 7), (f"/fields/{HOURS}CompletedWork", 2.5), (f"/fields/{HOURS}RemainingWork", 1.5)]

        view = press(port, session, view, "Move to Another Sprint", task)
        assert titles(view) == ["Спринт 3", "Спринт 2", "Спринт 1"] and "Move Here" not in offers(view, "Спринт 2")
        view = press(port, session, view, "Move Here", "Спринт 3")
        assert "Moved #2" in notice(view) and site.sent("PATCH")[-1][2][0]["value"] == f"Веб{SLASH}Спринт 3"

        view = press(port, session, view, "Create Branch", task)
        assert fields(view)["base0"]["defaultValue"] == "develop" and fields(view)["name"]["defaultValue"] == "2-форма-входа"
        view = press(port, session, view, "Create Branch", **filled(view, name="a..b"))
        assert "Git does not allow" in fields(view)["name"]["error"]
        view = press(port, session, view, "Create Branch", **filled(view, name="feature/вход"))
        assert "Created the Branch" in notice(view) and copied(port) == "feature/вход"
        sent = site.sent("POST " + ORG + "/Веб/_apis/git/repositories/r1/refs")
        assert [call[2] for call in sent] == [[{"name": "refs/heads/feature/вход", "oldObjectId": "0" * 40, "newObjectId": "b" * 40}]]
        assert unquote(site.sent("PATCH")[-1][2][0]["value"]["url"]) == "vstfs:///Git/Ref/p1/r1/GBfeature/вход"

        view = press(port, session, view, "Change Settings", task)
        view = press(port, session, view, "Save Settings", **filled(view, mine=False))
        assert "choose one project" in fields(view)["mine"]["error"]
        view = press(port, session, view, "Save Settings", **filled(view, mine=False, states0=["New"], types0=["Bug"], order="New, Active"))
        assert "Saved the Settings" in notice(view) and headings(view) == ["New", "Active"]
        query = site.sent("wiql")[-1][2]["query"]
        assert "IN ('New')" in query and "IN ('Bug')" in query and "@Me" not in query


def test_azure_one_work_item(data):
    picture = f"https://{ORG}/p1/_apis/wit/attachments/a1?fileName=x.png"
    full = work(2, relations=[
        {"rel": "System.LinkTypes.Hierarchy-Reverse", "url": f"https://{ORG}/_apis/wit/workItems/1"},
        {"rel": "ArtifactLink", "url": "vstfs:///Git/PullRequestId/p1%2Fr1%2F12", "attributes": {"name": "Pull Request"}},
        {"rel": "Hyperlink", "url": "https://a.example/план", "attributes": {}}])
    full["fields"] = {**full["fields"], "System.Description": f'<div>Смотри <img src="{picture}"><img src="https://evil.example/t.png"></div>', "System.Tags": "ui; вход"}
    site = azure({
        "GET /_apis/wit/workitems/2": full, "GET /p1/_apis/wit/attachments/a1": (200, bytes.fromhex("89504e470d0a1a0a")),
        "GET /p1/_apis/git/repositories/r1/pullrequests/12": {"title": "Шапка", "status": "completed"},
        "POST /_apis/wit/wiql": {"workItems": [{"id": 2}]},
    })
    with drive(data, "ado-search", site, [PAT]) as port:
        session, view = port.open("search-my-pbis", preferences=AZURE)
        assert "Product Backlog Item" in site.sent("wiql")[-1][2]["query"]
        view = press(port, session, view, "Show Details", "Форма | входа")
        assert "data:image/png;base64," in says(view) and facts(view["root"])["Tags"] == "ui; вход"
        assert not site.sent("evil.example"), "A picture elsewhere is not asked for, and never gets the token"
        view = press(port, session, view, "Show Linked Items")
        assert titles(view)[:2] == ["Оплата", "Шапка"] and headings(view) == ["Parent", "Pull Requests", "Links"]
        press(port, session, view, "Open in Browser", "Шапка")
        assert opened(port) == [f"https://{ORG}/p1/_git/r1/pullrequest/12"]
        view = back(port, session, view)
        press(port, session, view, "Copy Description")
        assert "Смотри" in copied(port) and "<" not in copied(port)

        session, view = port.open("search-work-items", preferences=AZURE)
        assert "Type a number" in says(view)
        count = len(site.calls)
        view = port.search(session, "#3 ")
        assert "[System.Id] = 3 " in site.sent("wiql")[-1][2]["query"] and titles(view) == ["Форма | входа", "Ошибка 😀", "Оплата"] and len(site.calls) > count
        port.search(session, "it's")
        assert "'it''s'" in site.sent("wiql")[-1][2]["query"]


def test_azure_sprint(data):
    relations = {"workItemRelations": [{"target": {"id": 2}}, {"target": {"id": 3}}, {"target": {"id": 2}}]}
    site = azure({
        "GET /Веб/_apis/work/teamsettings/iterations/i2/workitems": relations, "GET /Веб/_apis/work/teamsettings/iterations/i1/workitems": {"workItemRelations": []},
        "GET /Веб/_apis/work/backlogconfiguration": {"requirementBacklog": {"workItemTypes": [{"name": "User Story"}]}},
        "POST /Веб/_apis/wit/wiql": {"workItems": [{"id": 2}]},
    })
    with drive(data, "ado-search", site, [PAT]) as port:
        session, view = port.open("sprint-work-items", preferences=AZURE)
        assert titles(view) == ["Форма | входа"] and headings(view) == ["#1 Оплата · Active · 1 h done, 3 h left, 4 h estimated"]
        view = press(port, session, view, "Change Settings", "Форма | входа")
        view = press(port, session, view, "Save Settings", **filled(view, whose="team", group="state"))
        assert headings(view) == ["Active · 1 h done, 3 h left, 4 h estimated", "New"]
        view = choose(port, session, view, "i1")
        assert "Nothing is planned" in says(view)
        _, view = port.open("sprint-work-items", preferences=AZURE)
        assert "Nothing is planned" in says(view), "The chosen sprint is remembered"


def test_azure_create_work_item(data):
    site = azure({
        "GET /Веб/_apis/wit/classificationnodes/Areas": {"name": "Веб", "children": [{"name": "Оплата"}]},
        "POST /Веб/_apis/wit/attachments": {"url": f"https://{ORG}/_apis/wit/attachments/new"}, "GET /_apis/wit/workitems/3": work(3),
        "POST /Веб/_apis/wit/workitems/$Issue": work(3), "POST /Веб/_apis/wit/workitems/$Task": work(3),
    })
    note = data / "заметка.txt"
    note.write_text("содержимое", encoding="utf-8")
    with drive(data, "ado-search", site, [PAT]) as port:
        rules = {"defaultSprint": "ask", "defaultAssignee": "ask", "defaultCreateBranch": "ask"}
        session, view = port.open("create-work-item", preferences={**AZURE, **rules})
        assert fields(view)["project"]["value"] == "Веб" and fields(view)["type0"]["value"] == "Issue"
        view = pick(port, session, view, "type0", "Task")
        assert fields(view)["type0"]["value"] == "Task"
        view = press(port, session, view, "Create Work Item", **filled(view, estimate="x", parent_number="y"))
        assert all(fields(view)[name]["error"] for name in ["title", "estimate", "parent_number"]) and not site.sent("$")
        area = f"Веб{SLASH}Оплата"
        view = press(port, session, view, "Create Work Item", **filled(view, title="Новое 😀", description="a < b", area0=area, sprint0=f"Веб{SLASH}Спринт 2", parent0="1", parent_number="", estimate="4,5", file=[str(note)]))
        assert "Created #3" in notice(view) and view["root"]["type"] == "Detail"
        assert site.sent("attachments")[-1][1]["fileName"] == "заметка.txt" and site.sent("attachments")[-1][2] == "содержимое"
        (call,) = site.sent("$")
        sent = {one["path"].removeprefix("/fields/"): one["value"] for one in call[2] if one["path"] != "/relations/-"}
        assert call[0].endswith("$Task") and "a &lt; b" in sent.pop("System.Description")
        assert sent == {"System.Title": "Новое 😀", "System.AreaPath": area, "System.AssignedTo": "me@a.example", "System.IterationPath": f"Веб{SLASH}Спринт 2", HOURS + "OriginalEstimate": 4.5, HOURS + "RemainingWork": 4.5}
        assert [one["value"]["rel"] for one in call[2] if one["path"] == "/relations/-"] == ["System.LinkTypes.Hierarchy-Reverse", "AttachedFile"]

        # The settings of the command answer most questions, and the branch comes next.
        fixed = {"defaultProject": "Веб", "defaultType": "issue", "defaultArea": area, "defaultSprint": "current", "defaultAssignee": "unassigned", "defaultCreateBranch": "always"}
        session, view = port.open("create-work-item", preferences={**AZURE, **fixed})
        assert {"project", "type0", "area0", "person", "sprint0", "branch"}.isdisjoint(fields(view))
        view = press(port, session, view, "Create Work Item", **filled(view, title="x"))
        sent = {one["path"] for one in site.sent("$")[-1][2]}
        assert "/fields/System.AssignedTo" not in sent and "/fields/System.IterationPath" in sent and "name" in fields(view)
        site.down = 503, ""
        session, view = port.open("create-work-item", preferences={**AZURE, **rules})
        assert "HTTP 503" in says(view)
        site.down = None
        assert "title" in fields(press(port, session, view, "Refresh"))


def test_azure_menu(data):
    pulls = {"value": [{"pullRequestId": 12, "title": "Шапка 😀", "repository": {"name": "сайт", "project": {"name": "Веб"}}}]}
    site = azure({"GET /Веб/_apis/git/pullrequests": pulls, "GET /Другой/_apis/git/pullrequests": {"value": []}})
    effects = {"host.tray.set": {"ok": True}, "host.tray.remove": True, "host.background.retain": lambda params: {"retained": True, "key": params["key"]}, "host.background.release": True}

    def menu(port):
        return [entry["title"] for entry in calls(port, "host.tray.set")[-1]["items"]]

    def click(port, name):
        return port.request("background.event", resourceId="menu-bar", actionId=name)
    with drive(data, "ado-search", site, [PAT], effects) as port:
        _, reply = port.open("menu-bar", preferences=AZURE)
        assert reply["mode"] == "no-view" and menu(port) == ["Веб", "сайт: Шапка 😀", "", "Refresh", "Turn Off Menu"]
        entry = calls(port, "host.tray.set")[-1]
        assert entry["title"] == "1" and entry["tooltip"] == "Azure DevOps: 1 open pull request"
        assert (LANE / "ado-search" / entry["icon"]).is_file()
        click(port, "pull-0")
        assert unquote(opened(port)[0]) == f"https://{ORG}/Веб/_git/сайт/pullrequest/12"
        site.down = 503, ""
        click(port, "refresh")
        assert "HTTP 503" in menu(port)[0], "A failure is said in the menu"
        site.down = None
        click(port, "refresh")
        assert menu(port)[0] == "Веб"
        click(port, "turn-off")
        assert calls(port, "host.background.release") == [{"key": "menu-bar"}] and calls(port, "host.tray.remove") == [{"resourceId": "menu-bar"}]
        port.request("background.event", resourceId="menu-bar", actionId="refresh", error="Unknown menu")
    # After a restart there is no token until a command runs.
    with drive(data, "ado-search", site, [PAT], effects) as port:
        port.request("background.activate", key="menu-bar", data={})
        assert menu(port)[0] == "Open any Azure DevOps command to connect again"
        session, _ = port.open("search-ado-repos", preferences=AZURE)
        for _ in range(100):
            if menu(port)[0] == "Веб":
                break
            time.sleep(0.05)
            port.refresh(session)
        assert menu(port)[0] == "Веб"


if __name__ == "__main__":
    run(globals())
