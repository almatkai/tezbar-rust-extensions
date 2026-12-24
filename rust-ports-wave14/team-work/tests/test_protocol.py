"""Protocol tests for the team-work lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a real account.
"""
import base64
from contextlib import contextmanager
from datetime import date, datetime, timedelta, timezone
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "synthetic-s3cret"


def ago(**time):
    return (datetime.now(timezone.utc) - timedelta(**time)).isoformat(timespec="seconds")


# --- a fake service -------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD path", with `prefix` left out. An answer is JSON data, a
    finished (status, body), or a function of the query and the body."""

    def __init__(self, prefix, table, allowed):
        self.prefix, self.table, self.allowed = prefix, table, allowed
        self.down = None  # a status for every request
        self.writes, self.asked = [], []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{host}{unquote(path)}".removeprefix(self.prefix)
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        sent = None
        if body:
            form = "form" in headers.get("content-type", "")
            sent = dict(parse_qsl(body.decode())) if form else json.loads(body)
        (self.asked if method == "GET" else self.writes).append((method, key, query if method == "GET" else sent))
        if self.down:
            return self.down if isinstance(self.down, tuple) else (self.down, "down")
        if not self.allowed(key, headers):
            return 401, {"message": f"bad key {SECRET}"}
        answer = self.table.get(f"{method} {key}")
        if callable(answer):
            answer = answer(query, sent)
        if answer is None:
            return 404, {"message": f"no {method} {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)


def bearer(key, headers):
    return headers.get("authorization") == f"Bearer {SECRET}"


def basic(login):
    return "Basic " + base64.b64encode(login.encode()).decode()


@contextmanager
def drive(data, slug, site, effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret
    may be in a view, a host call or a file."""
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
        for secret in (SECRET, basic(f"{SECRET}:x")[6:]):
            assert secret not in shown, "A secret is visible"
            assert secret.encode() not in stored, "A secret is stored in plain text"


def props(view):
    return view["root"]["props"]


def markdown(view):
    return props(view)["markdown"].replace("\\", "")


def panel(view, title):
    """Markdown and labels at the side of a row."""
    found = next(n for s in [view["root"], *view["root"]["children"]] for n in s["children"]
                 if n["type"] == "List.Item" and n["props"]["title"] == title)["children"][0]
    labels = {n["props"]["title"]: n["props"]["text"] for n in found["metadata"]["children"]}
    return found["props"]["markdown"].replace("\\", ""), labels


def row(view, title, kind="List.Item"):
    return next((p for p in items(view, kind) if p["title"] == title), None) or \
        (_ for _ in ()).throw(AssertionError(f"No {title!r} in {titles(view, kind)}"))


def notes(entry):
    return [a.get("text") or a["tag"]["value"] for a in entry["accessories"]]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def options(view, field):
    node = next(n for n in view["root"]["children"] if n["props"].get("id") == field)
    return [o["props"]["value"] for o in node["children"]]


def toast(view, style="success"):
    effect = view["effects"][0]
    assert effect["style"] == style, effect
    return f"{effect['title']}: {effect['message']}"


def press(port, session, view, title, item=None, /, kind="List.Item", **values):
    return port.act(session, action(view, title, row(view, item, kind) if item else None), **values)


def choose(port, session, view, value):
    """Picks `value` in the dropdown of the search bar."""
    dropdown = props(view)["searchBarAccessory"]
    assert value in [o["props"]["value"] for o in dropdown["children"]], dropdown
    return port.act(session, dropdown["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def called(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return called(port, "host.shell.open")[-1]["target"]


def copied(port):
    return called(port, "host.clipboard.write")[-1]["text"]


def guarded(port, site, session, view, title, item=None, /, kind="List.Item", **values):
    """Says no, then yes. Exactly one change may be sent, and only after the yes."""
    count, port.say["response"] = len(site.writes), 0
    kept = press(port, session, view, title, item, kind=kind, **values)
    assert len(site.writes) == count, "Sent without consent"
    port.say["response"] = 1
    view = kept if kept.get("mode") == "view" else view
    done = press(port, session, view, title, item, kind=kind, **values)
    assert len(site.writes) == count + 1, site.writes[count:]
    return done, site.writes[-1]


def survives(port, site, command, preferences, expected):
    """Missing settings, every kind of failure, and Refresh once the service is back."""
    asked = len(site.asked)
    _, view = port.open(command, preferences={})
    assert "Needed" in view["title"] and len(site.asked) == asked, view
    session = _
    press(port, session, view, "Open Settings")
    assert port.calls[-1][0] == "host.settings.open", port.calls
    for down, said in ((401, "credentials"), (404, ""), (429, "rate limiting"), (503, "having problems"), ((200, "<html>"), ""), ((200, {"x": 1}), "")):
        site.down = down
        session, view = port.open(command, preferences=preferences)
        shown = json.dumps(view["root"], ensure_ascii=False)
        assert said in shown and action(view, "Refresh"), view
        assert (down == 401) == any(a["title"] == "Open Settings" for a in view["actions"]) or down == 404, view
    site.down = None
    view = press(port, session, view, "Refresh")
    assert expected in json.dumps(view, ensure_ascii=False), view
    return session, view


# --- BambooHR -------------------------------------------------------------------------------

BAMBOO = {"bamboo_api_key": SECRET, "bamboo_subdomain": "https://acme.bamboohr.com/", "bamboo_user_id": "12"}
ANNA = {"id": "7", "displayName": "Анна Ли", "firstName": "Anna", "preferredName": "Анна", "lastName": "Ли", "jobTitle": "Engineer",
        "workPhone": "+1 (555) 0100", "workPhoneExtension": "9", "workEmail": "anna@example.com", "department": "R&D",
        "division": None, "location": "Oslo", "linkedIn": "https://linkedin.example/anna", "pronouns": "she/her",
        "supervisor": "Ben", "photoUrl": "https://img.example/a.png"}


def bamboo():
    today = date.today().isoformat()
    crowd = [{"id": str(100 + n), "displayName": f"Person {n:03}", "firstName": "Person", "lastName": f"{n:03}", "linkedIn": "javascript:x"} for n in range(150)]
    return Site("api.bamboohr.com/api/gateway.php/acme/v1/", {
        "GET employees/directory": {"fields": [], "employees": [ANNA, *crowd]},
        "GET time_off/whos_out": [
            {"id": 1, "type": "timeOff", "employeeId": 7, "name": "Анна Ли", "start": today, "end": "2027-01-03"},
            {"id": 2, "type": "holiday", "name": "New Year", "start": today, "end": today}],
        "GET employees/12/time_off/calculator": [
            {"timeOffType": "1", "name": "Vacation", "units": "hours", "balance": "80", "usedYearToDate": "12"},
            {"timeOffType": "2", "name": "Sick", "units": "days", "balance": 5, "usedYearToDate": 1}],
        "GET time_off/requests/": [
            {"id": "5", "employeeId": "7", "name": "Анна Ли", "start": "2026-12-28", "end": "2026-12-29", "status": {"status": "approved"},
             "type": {"name": "Vacation"}, "amount": {"unit": "days", "amount": "2"}, "actions": {"view": True}},
            {"id": "6", "employeeId": "8", "name": "Ben", "start": "2026-12-30", "end": "2026-12-30", "status": {"status": "requested"},
             "type": {"name": "Sick"}, "amount": {"unit": "days", "amount": "1"}, "actions": {"view": False}}],
    }, lambda key, headers: headers.get("authorization") == basic(f"{SECRET}:x") and headers.get("accept") == "application/json")


def test_bamboohr_people(data):
    site = bamboo()
    with drive(data, "bamboohr", site) as port:
        session, view = port.open("index", preferences=BAMBOO)
        assert len(items(view)) == 100 and props(view)["pagination"]["hasMore"], len(items(view))
        text, labels = panel(view, "Анна Ли")
        assert "https://img.example/a.png" in text and labels["Name"] == "Анна Ли, she/her" and "Division" not in labels, labels
        press(port, session, view, "Email Анна Ли", "Анна Ли")
        assert opened(port) == "mailto:anna@example.com"
        press(port, session, view, "Call Анна Ли", "Анна Ли")
        assert opened(port) == "tel:+15550100"
        press(port, session, view, "Open LinkedIn Profile", "Анна Ли")
        assert opened(port) == "https://linkedin.example/anna"
        press(port, session, view, "Copy Email Address", "Анна Ли")
        assert copied(port) == "anna@example.com"
        assert len(row(view, "Person 001")["actionIds"]) == 1, "Unsafe or missing contacts have no action"
        assert len(items(more(port, session))) == 151
        assert titles(port.search(session, "149 person")) == ["Person 149"]
        assert titles(port.search(session, "nobody")) == [] and len(site.asked) == 1

        session, view = port.open("outToday", preferences=BAMBOO)
        query = next(q for _, key, q in site.asked if key == "time_off/whos_out")
        assert query == {"start": date.today().isoformat(), "end": date.today().isoformat()}, query
        assert titles(view) == ["Анна Ли", "New Year"] and notes(row(view, "Анна Ли")) == ["until Jan 3, 2027"], view
        assert panel(view, "New Year")[1]["Kind"] == "Company holiday"
        # Some companies hide the directory. The list must still work.
        site.table["GET employees/directory"] = (403, {"message": "hidden"})
        view = press(port, session, view, "Refresh")
        assert "Not available" in panel(view, "Анна Ли")[1]["Employee details"], view


def test_bamboohr_time_off(data):
    site = bamboo()
    with drive(data, "bamboohr", site) as port:
        session, view = port.open("ptoCalculator", preferences=BAMBOO)
        assert row(view, "Vacation")["subtitle"] == "Balance: 80 hours" and notes(row(view, "Vacation")) == ["Used: 12 hours (1.50 days)"], view
        assert "left in this calendar year" in view["root"]["children"][0]["props"]["title"]
        press(port, session, view, "Request Vacation", "Vacation")
        assert opened(port) == "https://acme.bamboohr.com/app/time_off/requests/create"
        _, view = port.open("ptoCalculator", preferences={**BAMBOO, "bamboo_user_id": ""})
        assert view["title"] == "User ID Needed" and action(view, "Open Settings"), view

        session, view = port.open("upcomingPto", preferences=BAMBOO)
        assert notes(row(view, "Анна Ли")) == ["Vacation", "2 days", "Approved"] and row(view, "Анна Ли")["subtitle"] == "Dec 28, 2026 – Dec 29, 2026", view
        press(port, session, view, "View Request in BambooHR", "Анна Ли")
        assert opened(port) == "https://acme.bamboohr.com/employees/pto/?id=7"
        assert len(row(view, "Ben")["actionIds"]) == 1
        _, view = port.open("upcomingPto", preferences={**BAMBOO, "bamboo_subdomain": "evil.example"})
        assert view["title"] == "Subdomain Not Valid", view


def test_bamboohr_failures(data):
    site = bamboo()
    with drive(data, "bamboohr", site) as port:
        survives(port, site, "index", BAMBOO, "Анна Ли")


# --- Clockodo -------------------------------------------------------------------------------

CLOCKODO = {"accountEmail": "me@example.com", "apiToken": SECRET}


def clockodo():
    entry = {"id": 1, "type": 1, "text": "Старая", "projects_id": 5, "customers_id": 3, "services_id": 9, "billable": 2,
             "time_since": ago(hours=5), "time_until": ago(hours=3), "duration": 7500}
    running = {**entry, "id": 2, "text": "", "projects_id": None, "customers_id": 99, "billable": -1, "time_since": ago(minutes=61), "time_until": None, "duration": None}
    lump = {**entry, "id": 3, "type": 2, "text": "Lump"}
    paging = {"count_pages": 2}
    customers = {"1": [{"id": 3, "name": "Acme"}], "2": [{"id": 4, "name": "Zeta"}]}
    site = Site("my.clockodo.com/api/", {
        "GET v4/users/me": {"data": {"id": 44}},
        "GET v4/projects": {"data": [{"id": 6, "name": "App", "customers_id": 4, "active": True}, {"id": 5, "name": "Сайт", "customers_id": 3, "active": True}]},
        "GET v3/customers": lambda query, _: {"data": customers[query["page"]], "paging": paging},
        "GET v4/services": {"data": [{"id": 9, "name": "Dev"}]},
        "GET v2/entries": {"entries": [entry, running, lump], "paging": {"count_pages": 1}},
        "GET v2/entrygroups": {"groups": [{"group": "2026-03-03", "name": "2026-03-03", "duration": 90000}, {"group": "2026-03-02", "name": "2026-03-02", "duration": 3600}]},
        "GET v2/clock": {"running": {"id": 2, "text": "Старая"}},
        "POST v2/clock": {"running": {"id": 8}},
        "DELETE v2/clock/2": {"stopped": {"id": 2}},
    }, lambda key, headers: headers.get("x-clockodoapikey") == SECRET and headers.get("x-clockodoapiuser") == "me@example.com"
        and headers.get("x-clockodo-external-application") == "Tezbar;me@example.com")
    return site


def test_clockodo_start_a_clock(data):
    site = clockodo()
    with drive(data, "clockodo", site) as port:
        session, view = port.open("start-clock", preferences=CLOCKODO)
        assert [s["props"]["title"] for s in view["root"]["children"]] == ["Acme", "Zeta"] and titles(view) == ["Сайт", "App"], view
        press(port, session, view, "Open Project Report", "Сайт")
        assert opened(port) == "https://my.clockodo.com/projects/5/"
        assert titles(port.search(session, "zeta")) == ["App"]
        view = port.search(session, "")
        services = press(port, session, view, "Select Service", "Сайт")
        form = press(port, session, services, "Continue", "Dev")
        assert "Сайт · Dev" in json.dumps(form["root"], ensure_ascii=False), form
        site.table["POST v2/clock"] = (400, {"error": {"message": f"Not with {SECRET}"}})
        form = press(port, session, form, "Start Clock", text="Привет")
        assert "Not with [hidden]" in toast(form, "failure") and fields(form)["text"]["defaultValue"] == "Привет", form
        site.table["POST v2/clock"] = {"running": {"id": 8}}
        view = press(port, session, form, "Start Clock", text="Привет")
        assert "Clock Started" in toast(view) and titles(view) == ["Сайт", "App"], view
        assert site.writes[1:] == [("POST", "v2/clock", {"projects_id": 5, "customers_id": 3, "services_id": 9, "text": "Привет"})], site.writes

        # The lists are kept until the caches are cleared.
        asked = len(site.asked)
        port.open("start-clock", preferences=CLOCKODO)
        assert len(site.asked) == asked
        _, reply = port.open("clear-caches", preferences=CLOCKODO)
        assert reply["message"] == "Caches cleared", reply
        port.open("start-clock", preferences=CLOCKODO)
        assert len(site.asked) == asked + 3


def test_clockodo_entries_and_week(data):
    site = clockodo()
    with drive(data, "clockodo", site) as port:
        session, view = port.open("get-recent-entries", preferences=CLOCKODO)
        assert titles(view) == ["No description", "Старая"], "Newest first, without lump sums"
        assert notes(row(view, "Старая")) == ["Acme", "02:05"] and notes(row(view, "No description")) == ["Running", "Unknown customer", "01:01"], view
        query = next(q for _, key, q in site.asked if key == "v2/entries")
        assert query["filter[users_id]"] == "44" and query["time_since"].endswith("Z"), query
        view = press(port, session, view, "Start Clock", "Старая")
        assert "Clock Started" in toast(view), view
        press(port, session, view, "Start Clock", "No description")
        assert [w[2] for w in site.writes] == [
            {"projects_id": 5, "customers_id": 3, "services_id": 9, "text": "Старая", "billable": 1}, {"customers_id": 99, "services_id": 9}], site.writes

        session, view = port.open("week-overview", preferences=CLOCKODO)
        assert titles(view) == ["Monday, March 2", "Tuesday, March 3"] and notes(items(view)[1]) == ["25:00"], view
        assert view["root"]["children"][0]["props"]["title"] == "This week: 26:00"
        query = next(q for _, key, q in site.asked if key == "v2/entrygroups")
        assert query["grouping[]"] == "day" and query["filter[users_id]"] == "44", query
        press(port, session, view, "Open My Timetable", "Monday, March 2")
        assert opened(port) == "https://my.clockodo.com/entries/"


def test_clockodo_quick_commands(data):
    site = clockodo()
    with drive(data, "clockodo", site) as port:
        for command, target in (("open-reports", "projects/"), ("open-my-timetable", "entries/"), ("open-my-report", "userreport/userreport/?usersId=44")):
            port.open(command, preferences=CLOCKODO)
            assert opened(port) == f"https://my.clockodo.com/{target}"
        port.say["response"] = 0
        assert port.open("stop-clock", preferences=CLOCKODO)[1]["message"] == "The clock keeps running" and site.writes == []
        port.say["response"] = 1
        assert port.open("stop-clock", preferences=CLOCKODO)[1]["message"] == "Clock stopped"
        assert site.writes == [("DELETE", "v2/clock/2", None)], site.writes
        site.table["GET v2/clock"] = {"running": None}
        assert port.open("stop-clock", preferences=CLOCKODO)[1]["message"] == "No clock is running" and len(site.writes) == 1
        port.open("stop-clock", preferences={}, error="Clockodo needs the email")
        site.down = 500
        port.open("stop-clock", preferences=CLOCKODO, error="having problems")


def test_clockodo_failures(data):
    site = clockodo()
    with drive(data, "clockodo", site) as port:
        survives(port, site, "week-overview", CLOCKODO, "Monday, March 2")


# --- Timely ---------------------------------------------------------------------------------

TIMELY = {"clientId": "app-1", "clientSecret": SECRET}


def timely():
    tokens = {"live": "tok-1"}

    def token(_, sent):
        if sent["client_id"] != "app-1" or sent["client_secret"] != SECRET:
            return 401, {"error": "invalid_client"}
        if sent["grant_type"] == "authorization_code" and sent["code"] == "code-1":
            return {"access_token": "tok-1", "refresh_token": "ref-1", "expires_in": tokens.get("life")}
        if sent["grant_type"] == "refresh_token" and sent["refresh_token"] == "ref-1" and not tokens.get("revoked"):
            tokens["live"] = "tok-2"
            return {"access_token": "tok-2", "expires_in": 7200}
        return 400, {"error": "invalid_grant", "error_description": "The code is not valid"}

    def projects(query, _):
        start = int(query["offset"])
        color = {"name": "Acme", "color": "ff0000"}
        return [{"id": n, "name": f"Проект {n}", "client": color if n else None} for n in range(start, min(start + int(query["limit"]), 130))]

    site = Site("api.timelyapp.com/1.1/", {
        "POST oauth/token": token, "GET accounts": [{"id": 77, "name": "Team"}, {"id": 78}], "GET 77/projects": projects,
        "GET 77/clients": [{"id": 5, "name": "Zeta"}, {"id": 4, "name": "acme"}], "GET 77/users/current": {"id": 12},
        "POST 77/projects": {"id": 900, "name": "Новый"},
    }, lambda key, headers: key == "oauth/token" or headers.get("authorization") == f"Bearer {tokens['live']}")
    site.tokens = tokens
    return site


def connect(port, session, view, code="https://cb.example/done?code=code-1&state={state}"):
    view = press(port, session, view, "Open Sign-In Page", redirect="https://cb.example/done", codeSecret="")
    query = parse_qs(urlsplit(opened(port)).query)
    assert opened(port).startswith("https://api.timelyapp.com/1.1/oauth/authorize?") and query["client_id"] == ["app-1"], opened(port)
    assert query["redirect_uri"] == ["https://cb.example/done"] and query["response_type"] == ["code"] and len(query["state"][0]) == 32, query
    return press(port, session, view, "Finish Connecting", redirect="https://cb.example/done", codeSecret=code.format(state=query["state"][0]))


def no_tokens(port):
    shown = json.dumps([port.replies, port.calls])
    assert not any(secret in shown for secret in ("tok-1", "tok-2", "ref-1")), "A token is visible"
    stored = b"".join(f.read_bytes() for f in port.data.rglob("*") if f.is_file())
    assert not any(secret in stored for secret in (b"tok-1", b"tok-2", b"ref-1")), "A token is stored in plain text"


def test_timely_sign_in_and_projects(data):
    site = timely()
    with drive(data, "timely", site) as port:
        session, view = port.open("timely", preferences=TIMELY)
        assert view["title"] == "Connect Timely" and fields(view)["redirect"]["defaultValue"] == "urn:ietf:wg:oauth:2.0:oob", view
        assert site.asked == [], "Nothing is requested before the sign-in"
        early = press(port, session, view, "Finish Connecting", redirect="", codeSecret="x")
        assert "Open the sign-in page first" in toast(early, "failure")
        wrong = press(port, session, early, "Open Sign-In Page", redirect="nowhere", codeSecret="")
        assert "callback address" in fields(wrong)["redirect"]["error"] and not called(port, "host.shell.open"), wrong
        other = connect(port, session, wrong, "https://cb.example/done?code=code-1&state=other")
        assert "another sign-in" in fields(other)["codeSecret"]["error"] and site.writes == [], other
        refused = connect(port, session, other, "used-code")
        assert "The code is not valid" in toast(refused, "failure") and len(site.writes) == 1, refused
        view = connect(port, session, refused)
        assert "Connected to Timely" in toast(view) and len(items(view)) == 100, view
        assert site.writes[-1][2] == {"grant_type": "authorization_code", "code": "code-1", "redirect_uri": "https://cb.example/done", "client_id": "app-1", "client_secret": SECRET}

        assert row(view, "Проект 0")["subtitle"] == "No client" and row(view, "Проект 1")["icon"]["tintColor"] == "#ff0000", view
        view = more(port, session)
        assert len(items(view)) == 130 and not props(view)["pagination"]["hasMore"], len(items(view))
        press(port, session, view, "Open in Browser", "Проект 129")
        assert opened(port) == "https://app.timelyapp.com/77/projects/129"
        press(port, session, view, "Copy Project Name", "Проект 129")
        assert copied(port) == "Проект 129"

        # The other command uses the same sign-in.
        other, form = port.open("create-project", preferences=TIMELY)
        assert options(form, "client#0") == ["4", "5"], form
        count = len(site.writes)
        bad = press(port, other, form, "Create Project", **{"name#0": " ", "client#0": "4"})
        assert "Enter a project name" in fields(bad)["name#0"]["error"] and len(site.writes) == count, bad
        done = press(port, other, bad, "Create Project", **{"name#0": "Новый", "client#0": "4"})
        assert "# Новый" in markdown(done) and opened(port) == "https://app.timelyapp.com/77/projects/900", done
        assert site.writes[count:] == [("POST", "77/projects", {"project": {"name": "Новый", "client_id": 4, "users": [{"user_id": 12, "hour_rate": 0}], "rate_type": "project", "active": True}})], site.writes
        again = press(port, other, done, "Create Another Project")
        assert fields(again)["name#1"]["defaultValue"] == "", again
        no_tokens(port)

        port.say["response"] = 0
        assert press(port, session, view, "Sign Out", "Проект 129")["mode"] == "unchanged"
        port.say["response"] = 1
        assert press(port, session, view, "Sign Out", "Проект 129")["title"] == "Connect Timely"
        assert port.open("timely", preferences=TIMELY)[1]["title"] == "Connect Timely"


def test_timely_tokens_are_renewed(data):
    site = timely()
    site.tokens["life"] = 30
    with drive(data, "timely", site) as port:
        session, view = port.open("timely", preferences=TIMELY)
        view = connect(port, session, view, " code-1 ")
        assert len(items(view)) == 100 and site.writes[-1][2]["grant_type"] == "refresh_token", site.writes
        # The service forgets the token: one renewal, then the list.
        site.tokens["live"] = "gone"
        view = press(port, session, view, "Refresh")
        assert len(items(view)) == 100 and len(site.writes) == 3, site.writes
        for down, said in ((503, "having problems"), ((200, "<html>"), ""), ((200, {"x": 1}), "")):
            site.down = down
            view = press(port, session, view, "Refresh")
            assert said in markdown(view), view
        site.down = None
        view = press(port, session, view, "Refresh")
        assert len(items(view)) == 100, view
        site.tokens.update(live="gone", revoked=True)
        view = press(port, session, view, "Refresh")
        assert view["title"] == "Connect Timely" and "no longer accepts" in json.dumps(view), view
        no_tokens(port)
        site.tokens.update(live="tok-1", revoked=False, life=None)
        view = connect(port, session, view, "code-1")
        press(port, session, view, "Sign Out", "Проект 1")
        _, view = port.open("timely", preferences={})
        assert view["title"] == "Client ID Needed" and action(view, "Open Settings"), view


# --- Teamwork -------------------------------------------------------------------------------

TEAMWORK = {"siteUrl": "http://acme.teamwork.com/app", "apiToken": SECRET}
MENU = {"host.tray.set": {"ok": True}, "host.tray.remove": True, "host.background.release": True,
        "host.background.retain": lambda params: {"retained": True, "key": params["key"]}}


def teamwork():
    timers = [{"id": 31, "taskId": 1, "projectId": 3, "running": False, "duration": 300},
              {"id": 32, "taskId": 2, "projectId": 3, "running": True, "duration": 60, "lastStartedAt": "2026-01-01T09:00:00Z", "serverTime": "2026-01-01T10:04:00Z"}]
    included = {"projects": {"3": {"id": 3, "name": "Site"}}, "tasklists": {"8": {"id": 8, "name": "Backlog", "projectId": 3}},
                "tasks": {"1": {"id": 1, "name": "Отчёт"}, "2": {"id": 2, "name": "Review"}}}
    tasks = [{"id": 1, "name": "Отчёт", "tasklistId": 8, "status": "new", "dueDate": "2026-05-04T00:00:00Z"}, {"id": 2, "name": "Review", "tasklistId": 8, "status": "new"},
             {"id": 4, "name": "Fresh", "tasklistId": 8, "status": "new"}, {"id": 9, "name": "Old", "tasklistId": 8, "status": "completed"}]

    def change(key, **values):
        def apply(*_):
            timer = next(t for t in timers if t["id"] == key)
            if not values:
                timers.remove(timer)
            timer.update(values)
            return {}
        return apply

    def start(_, sent):
        timers.append({"id": 40, "taskId": sent["timer"]["taskId"], "projectId": 3, "running": True, "duration": 0})
        return 201, {"timer": {"id": 40}}

    def search(query, _):
        found = [t for t in tasks if query.get("searchTerm", "").lower() in t["name"].lower()]
        return {"tasks": found, "included": included, "meta": {"page": {"hasMore": False}}}

    table = {"GET me.json": {"person": {"id": 12}}, "GET tasks.json": search, "POST me/timers.json": start,
             "GET me/timers.json": lambda *_: {"timers": timers, "included": included},
             "GET tasks/4.json": {"task": {**tasks[2], "name": "Fresher"}, "included": included}}
    for key in (31, 32):
        table.update({f"PUT me/timers/{key}/pause.json": change(key, running=False), f"PUT me/timers/{key}/resume.json": change(key, running=True),
                      f"PUT me/timers/{key}/complete.json": change(key)})
    site = Site("acme.teamwork.com/projects/api/v3/", table, lambda key, headers: headers.get("authorization") == basic(f"{SECRET}:x"))
    site.timers = timers
    return site


def sections(view):
    return {s["props"]["title"]: [n["props"]["title"] for n in s["children"]] for s in view["root"]["children"] if s["type"] == "List.Section"}


def test_teamwork_tasks(data):
    site = teamwork()
    with drive(data, "teamwork", site) as port:
        session, view = port.open("search-tasks", preferences=TEAMWORK)
        assert sections(view) == {"Assigned to Me": ["Отчёт", "Review", "Fresh"]}, view
        assert row(view, "Отчёт")["subtitle"] == "Backlog" and notes(row(view, "Отчёт")) == ["Site", "Due May 4, 2026"], view
        asked = next(q for _, key, q in site.asked if key == "tasks.json")
        assert asked["responsiblePartyIds"] == "12" and asked["includeCompletedTasks"] == "false" and "searchTerm" not in asked, asked

        # A paused timer of the task is continued, a new one is started for another task.
        view = press(port, session, view, "Start Timer", "Отчёт")
        assert "Timer Started: Отчёт" in toast(view) and site.writes == [("PUT", "me/timers/31/resume.json", {})], site.writes
        view = press(port, session, view, "Start Timer", "Fresh")
        assert site.writes[1:] == [("POST", "me/timers.json", {"timer": {"projectId": 3, "taskId": 4}})], site.writes
        view = press(port, session, view, "Start Timer", "Fresh")
        assert "already running on this task" in toast(view, "failure") and len(site.writes) == 2, view
        site.timers.pop()
        site.table["POST me/timers.json"] = (403, {"errors": [{"title": "Forbidden", "detail": "You already have a timer running for this task"}]})
        view = press(port, session, view, "Start Timer", "Fresh")
        assert "already running on this task" in toast(view, "failure") and len(site.writes) == 3, view

        assert sections(view)["Recent"] == ["Fresh", "Отчёт"], view
        view = press(port, session, view, "Star Task", "Отчёт")
        view = press(port, session, view, "Open in Teamwork", "Review")
        assert opened(port) == "https://acme.teamwork.com/app/tasks/2"
        assert sections(view) == {"Starred": ["Отчёт"], "Recent": ["Review", "Fresh"], "Assigned to Me": ["Отчёт", "Review", "Fresh"]}, view
        press(port, session, view, "Copy Task Link", "Отчёт")
        assert copied(port) == "https://acme.teamwork.com/app/tasks/1"
        press(port, session, view, "Copy Task Name", "Отчёт")
        assert copied(port) == "Отчёт"
        view = press(port, session, view, "Refresh Task", "Fresh")
        assert sections(view)["Recent"] == ["Review", "Fresher"], view
        view = press(port, session, view, "Remove from Recents", "Fresher")
        view = press(port, session, view, "Remove Star", "Отчёт")
        assert sections(view)["Recent"] == ["Review", "Отчёт"], view
        _, limited = port.open("search-tasks", preferences={**TEAMWORK, "recentLimit": "1"})
        assert sections(limited)["Recent"] == ["Review"], limited

        view = port.search(session, "fre")
        assert sections(view) == {"Assigned to Me": ["Fresh"]} and site.asked[-1][2]["searchTerm"] == "fre", view
        view = choose(port, session, port.search(session, ""), "completed")
        assert sections(view) == {"Completed": ["Old"]}, view


def test_teamwork_timers(data):
    site = teamwork()
    with drive(data, "teamwork", site) as port:
        assert port.open("pause-timer", preferences=TEAMWORK)[1]["message"] == "Paused: Review"
        assert port.open("pause-timer", preferences=TEAMWORK)[1]["message"] == "The timer is already paused"
        assert site.writes == [("PUT", "me/timers/32/pause.json", {})], site.writes
        session, view = port.open("resume-timer", preferences=TEAMWORK)
        assert sections(view) == {"Paused": ["Отчёт", "Review"]} and notes(row(view, "Отчёт")) == ["5m"], view
        view = press(port, session, view, "Resume Timer", "Review")
        assert "Timer Resumed" in toast(view) and titles(view) == ["Отчёт"], view

        session, view = port.open("stop-timer", preferences=TEAMWORK)
        assert sections(view) == {"Running": ["Review"], "Paused": ["Отчёт"]} and notes(row(view, "Review")) == ["1h 05m"], view
        view, sent = guarded(port, site, session, view, "Stop and Log Timer", "Review")
        assert sent[1] == "me/timers/32/complete.json" and "Logged 1h 05m: Review" in toast(view), view
        guarded(port, site, session, view, "Stop and Log Timer", "Отчёт")
        _, view = port.open("stop-timer", preferences=TEAMWORK)
        assert titles(view) == [] and "No Timers" in json.dumps(view), view
        assert port.open("pause-timer", preferences=TEAMWORK)[1]["message"] == "No Teamwork timer found"
        port.open("pause-timer", preferences={}, error="yourcompany.teamwork.com")


def valid_menu(entry):
    ids = []

    def walk(rows):
        for entry in rows:
            assert isinstance(entry["title"], str) and entry["id"].isascii() and entry["id"][0].isalnum(), entry
            assert entry.get("kind") in (None, "section", "separator", "submenu"), entry
            ids.append(entry["id"])
            walk(entry.get("items", []))

    walk(entry["items"])
    assert len(ids) == len(set(ids)) and len(ids) <= 128, ids
    return entry["items"]


def click(port, title, group=None):
    entries = valid_menu(called(port, "host.tray.set")[-1])
    if group:
        entries = next(e for e in entries if e["title"] == group)["items"]
    key = next(e["id"] for e in entries if e["title"] == title)
    port.request("background.event", resourceId="timer-menu-bar", actionId=key)
    return key


def test_teamwork_menu(data):
    site = teamwork()
    with drive(data / "own", "teamwork", site, MENU) as port:
        port.open("timer-menu-bar", preferences={}, error="yourcompany.teamwork.com")
        assert not called(port, "host.tray.set")
        port.open("timer-menu-bar", preferences=TEAMWORK)
        entry = called(port, "host.tray.set")[-1]
        assert entry["title"] == "1h 05m" and entry["tooltip"] == "Review", entry
        assert next(e for e in valid_menu(entry) if e["title"] == "Search Tasks")["commandName"] == "search-tasks"
        assert called(port, "host.background.retain")[0]["durable"] is True
        click(port, "Open Task")
        assert opened(port) == "https://acme.teamwork.com/app/tasks/2"
        port.say["response"] = 0
        click(port, "Stop and Log Timer")
        assert site.writes == []
        port.say["response"] = 1
        old = click(port, "Pause Timer")
        assert site.writes == [("PUT", "me/timers/32/pause.json", {})], site.writes
        click(port, "Refresh Now")
        assert called(port, "host.tray.set")[-1]["title"] == "", called(port, "host.tray.set")[-1]
        port.request("background.event", resourceId="timer-menu-bar", actionId=old, error="no longer available")
        click(port, "Resume", "Отчёт (5m)")
        click(port, "Refresh Now")
        assert site.writes[-1] == ("PUT", "me/timers/31/resume.json", {}) and called(port, "host.tray.set")[-1]["title"] == "5m"
        click(port, "Stop and Log Timer")
        assert site.writes[-1] == ("PUT", "me/timers/31/complete.json", {}) and len(site.writes) == 3, site.writes
        site.down = 503
        click(port, "Refresh Now")
        assert "having problems" in json.dumps(valid_menu(called(port, "host.tray.set")[-1]))
        site.down = None
        click(port, "Refresh Now")
        assert "Search Tasks" in json.dumps(valid_menu(called(port, "host.tray.set")[-1]))
        click(port, "Remove This Item")
        assert called(port, "host.background.release") == [{"key": "timer-menu-bar"}] and called(port, "host.tray.remove")
        port.request("background.activate", key="other", data={}, error="Unknown background key")


def test_teamwork_failures(data):
    site = teamwork()
    with drive(data, "teamwork", site) as port:
        survives(port, site, "search-tasks", TEAMWORK, "Отчёт")
        _, view = port.open("search-tasks", preferences={**TEAMWORK, "siteUrl": "nowhere"})
        assert "Site URL Not Valid" in json.dumps(view), view


# --- Twenty ---------------------------------------------------------------------------------

TWENTY = {"token": SECRET}


def twenty():
    choice = [{"value": "NEW", "label": "Новый"}, {"value": "OLD", "label": "Old"}]
    company = {"id": "o1", "namePlural": "companies", "labelSingular": "Company", "labelPlural": "Companies", "fields": [
        {"name": "id", "type": "UUID", "label": "Id", "isSystem": True}, {"name": "stage", "type": "SELECT", "label": "Stage", "defaultValue": "'NEW'", "options": choice},
        {"name": "tags", "type": "MULTI_SELECT", "label": "Tags", "defaultValue": ["'OLD'"], "options": choice}, {"name": "name", "type": "TEXT", "label": "Name"},
        {"name": "owner", "type": "FULL_NAME", "label": "Owner"}, {"name": "site", "type": "LINKS", "label": "Site"}, {"name": "mail", "type": "EMAILS", "label": "Mail"},
        {"name": "score", "type": "RATING", "label": "Score"}, {"name": "due", "type": "DATE", "label": "Due"}, {"name": "team", "type": "RELATION", "label": "Team"}]}
    first = {"data": [{**company, "isCustom": False, "description": "Firms"}, {"id": "o9", "labelPlural": "Hidden", "isSystem": True}], "pageInfo": {"hasNextPage": True, "endCursor": "c1"}}
    second = {"data": [{"id": "o2", "labelPlural": "Ракеты", "isCustom": True}], "pageInfo": {"hasNextPage": False}}
    return Site("api.twenty.com/rest/", {
        "GET metadata/objects": lambda query, _: second if query.get("starting_after") == "c1" else first,
        "GET metadata/objects/o1": company, "POST companies": (201, {"data": {"createCompany": {"id": "x"}}}),
    }, bearer)


RECORD = {"name#0": "Acme", "stage#0": "NEW", "tags#0": ["OLD"], "owner#0": "Анна Мария Ли", "site#0": "https://a.example", "mail#0": "a@b.co, c@d.co", "score#0": "RATING_4"}
SENT = {"name": "Acme", "stage": "NEW", "tags": ["OLD"], "owner": {"firstName": "Анна", "lastName": "Мария Ли"}, "score": "RATING_4",
        "site": {"primaryLinkUrl": "https://a.example", "primaryLinkLabel": "a.example", "secondaryLinks": []}, "mail": {"primaryEmail": "a@b.co", "additionalEmails": ["c@d.co"]}}


def test_twenty_create_a_record(data):
    site = twenty()
    with drive(data, "twenty", site) as port:
        session, view = port.open("create-object-record", preferences=TWENTY)
        assert sections(view) == {"Standard Objects": ["Companies"], "Custom Objects": ["Ракеты"]}, view
        form = press(port, session, view, "Create Record", "Companies")
        assert list(fields(form)) == ["name#0", "stage#0", "tags#0", "owner#0", "site#0", "mail#0", "score#0"], form
        assert fields(form)["stage#0"]["defaultValue"] == "NEW" and fields(form)["tags#0"]["defaultValue"] == ["OLD"], form
        assert options(form, "stage#0") == ["", "NEW", "OLD"] and "website: Due" in json.dumps(form), form
        bad = press(port, session, form, "Create Record", **{**RECORD, "name#0": "", "mail#0": "nobody"})
        assert fields(bad)["name#0"]["error"] == "Name is required" and "nobody" in fields(bad)["mail#0"]["error"] and site.writes == [], bad
        site.table["POST companies"] = (400, {"messages": ["Duplicate name"]})
        bad = press(port, session, bad, "Create Record", **RECORD)
        assert "Duplicate name" in toast(bad, "failure") and fields(bad)["name#0"]["defaultValue"] == "Acme", bad
        site.table["POST companies"] = (201, {"data": {}})
        view = press(port, session, bad, "Create Record", **RECORD)
        assert "Company Created" in toast(view) and "Companies" in titles(view), view
        assert site.writes == [("POST", "companies", SENT)] * 2, site.writes

        # With the setting the form stays open and is empty.
        session, view = port.open("create-object-record", preferences={**TWENTY, "object_creation_form_behaviour": True})
        form = press(port, session, view, "Create Record", "Companies")
        form = press(port, session, form, "Create Record", **RECORD)
        assert "Company Created" in toast(form) and fields(form)["name#1"]["defaultValue"] == "" and len(site.writes) == 3, form


def test_twenty_failures(data):
    site = twenty()
    with drive(data, "twenty", site) as port:
        survives(port, site, "create-object-record", TWENTY, "Companies")
        asked = len(site.asked)
        _, view = port.open("create-object-record", preferences={**TWENTY, "url": "crm"})
        assert view["title"] == "API URL Not Valid" and len(site.asked) == asked, view


# --- Featurebase ----------------------------------------------------------------------------

FEATUREBASE = {"organization_subdomain": "acme", "api_key": SECRET}


def featurebase():
    def paged(rows):
        def answer(query, _):
            page = int(query["page"])
            chosen = [r for r in rows if query.get("state") in (None, r.get("state")) and query.get("q", "") in r.get("name", "")]
            return {"results": chosen[(page - 1) * 20:page * 20], "page": page, "limit": 20, "totalResults": len(chosen)}
        return answer

    post = {"id": "p1", "slug": "dark-mode", "title": "Тёмная тема", "date": "2026-01-02T00:00:00Z", "commentCount": 2, "authorEmail": "x@example.com",
            "postStatus": {"name": "Planned", "color": "Sky"}, "postCategory": {"category": "Ideas"}}
    comment = {"id": "k1", "author": "Анна", "authorId": "u1", "authorPicture": "https://img.example/u.png", "upvotes": 3, "content": "<p>Да, <b>очень</b></p><script>x()</script>"}
    return Site("do.featurebase.app/v2/", {
        "GET changelog": paged([{"id": "c1", "title": "Release 1", "state": "live", "date": "2026-01-02T00:00:00Z", "featuredImage": "https://img.example/c.png"}, {"id": "c2", "title": "Черновик", "state": "draft"}]),
        "POST changelog": {"changelog": {"title": "N"}}, "DELETE changelog": {"success": True},
        "GET help_center/articles": paged([{"articleId": str(n), "title": f"Article {n}", "state": "live"} for n in range(25)]),
        "POST help_center/articles": {"title": "A"}, "DELETE help_center/articles/3": (204, b""),
        "GET posts": paged([post]), "POST posts": {"submission": {"title": "P"}}, "DELETE posts": {"success": True},
        "GET boards": {"results": [{"id": "b1", "category": "Ideas"}, {"id": "b2", "category": "Bugs"}]},
        "GET comment": paged([comment]), "POST comment": {"comment": {}}, "DELETE comment": {"success": True},
        "GET organization/identifyUser/query": paged([{"id": f"u{n}", "name": f"User {n}", "email": f"u{n}@example.com"} for n in range(30)]),
    }, lambda key, headers: headers.get("x-api-key") == SECRET)


def test_featurebase_changelogs(data):
    site = featurebase()
    with drive(data, "featurebase", site) as port:
        session, view = port.open("manage-changelogs", preferences=FEATUREBASE)
        assert titles(view, "Grid.Item") == ["Release 1"] and row(view, "Release 1", "Grid.Item")["content"] == {"source": "https://img.example/c.png"}, view
        press(port, session, view, "Open in Browser", "Release 1", kind="Grid.Item")
        assert opened(port) == "https://acme.featurebase.app/dashboard/changelog/c1"
        view = choose(port, session, view, "draft")
        assert titles(view, "Grid.Item") == ["Черновик"], view
        session, view = port.open("manage-changelogs", preferences=FEATUREBASE)
        assert titles(view, "Grid.Item") == ["Черновик"], "The chosen state is remembered"
        view, sent = guarded(port, site, session, view, "Delete Changelog", "Черновик", kind="Grid.Item")
        assert sent == ("DELETE", "changelog", {"id": "c2"}) and "Changelog Deleted" in toast(view), sent
        form = press(port, session, view, "New Changelog", "Черновик", kind="Grid.Item")
        form = press(port, session, form, "Create Changelog", title="Новое", markdownContent=" ")
        assert "required" in fields(form)["markdownContent"]["error"] and len(site.writes) == 1, form
        view, sent = guarded(port, site, session, form, "Create Changelog", title="Новое", markdownContent="# Hi")
        assert sent == ("POST", "changelog", {"title": "Новое", "markdownContent": "# Hi"}) and "Changelog Created: Новое" in toast(view), sent


def test_featurebase_help_center_and_users(data):
    site = featurebase()
    with drive(data, "featurebase", site) as port:
        session, view = port.open("manage-help-center", preferences=FEATUREBASE)
        assert len(items(view)) == 20 and len(items(more(port, session))) == 25
        assert more(port, session)["mode"] == "unchanged"
        view = press(port, session, view, "Refresh")
        press(port, session, view, "Open in Browser", "Article 3")
        assert opened(port) == "https://acme.featurebase.app/dashboard/articles/3"
        view, sent = guarded(port, site, session, view, "Delete Article", "Article 3")
        assert sent == ("DELETE", "help_center/articles/3", None), sent
        form = press(port, session, view, "New Article", "Article 3")
        view, sent = guarded(port, site, session, form, "Create Article", title="Как", description="")
        assert sent == ("POST", "help_center/articles", {"title": "Как", "description": ""}), sent
        assert titles(choose(port, session, view, "draft")) == []

        session, view = port.open("manage-users", preferences=FEATUREBASE)
        assert len(items(view)) == 20 and props(view)["__hasServerSearch"], view
        view = port.search(session, "User 29")
        assert titles(view) == ["User 29"] and site.asked[-1][2]["q"] == "User 29", view
        press(port, session, view, "Copy Email Address", "User 29")
        assert copied(port) == "u29@example.com"


def test_featurebase_feedback(data):
    site = featurebase()
    with drive(data, "featurebase", site) as port:
        session, view = port.open("manage-feedback", preferences=FEATUREBASE)
        assert notes(row(view, "Тёмная тема")) == ["2 comments", "Ideas", "Planned"], view
        press(port, session, view, "Open in Browser", "Тёмная тема")
        assert opened(port) == "https://acme.featurebase.app/p/dark-mode"
        comments = press(port, session, view, "View Comments", "Тёмная тема")
        text, labels = panel(comments, "Анна")
        assert "очень" in text and "x()" not in text and labels["Upvotes"] == "3" and labels["Post author email"] == "x@example.com", (text, labels)
        comments, sent = guarded(port, site, session, comments, "Delete Comment", "Анна")
        assert sent == ("DELETE", "comment", {"id": "k1"}), sent
        form = press(port, session, comments, "New Comment", "Анна")
        comments, sent = guarded(port, site, session, form, "Create Comment", content="Спасибо")
        assert sent == ("POST", "comment", {"submissionId": "p1", "content": "Спасибо"}) and titles(comments) == ["Анна"], sent
        view = back(port, session, comments)
        form = press(port, session, view, "Create Post", "Тёмная тема")
        assert options(form, "category") == ["Ideas", "Bugs"], form
        view, sent = guarded(port, site, session, form, "Create Post", category="Bugs", title="Сбой", content="")
        assert sent == ("POST", "posts", {"category": "Bugs", "title": "Сбой", "content": ""}), sent
        site.table["DELETE posts"] = (403, {"error": f"No {SECRET}"})
        view = press(port, session, view, "Delete Post", "Тёмная тема")
        assert "Access Refused" in toast(view, "failure"), view
        site.table["DELETE posts"] = {"success": True}
        view, sent = guarded(port, site, session, view, "Delete Post", "Тёмная тема")
        assert sent == ("DELETE", "posts", {"id": "p1"}), sent


def test_featurebase_failures(data):
    site = featurebase()
    with drive(data, "featurebase", site) as port:
        survives(port, site, "manage-feedback", FEATUREBASE, "Тёмная тема")


# --- Tally ----------------------------------------------------------------------------------

TALLY = {"api_token": SECRET}
HIDDEN = "form-passw0rd"


def tally():
    settings = {"hasProgressBar": True, "hasSelfEmailNotifications": False, "password": HIDDEN, "isClosed": False, "submissionsLimit": 10, "pageAutoJump": False, "saveForLater": True}

    def submissions(query, _):
        page = int(query["page"])
        return {"page": page, "limit": 1, "hasMore": page < 2, "questions": [{"id": "q1", "title": "Имя"}],
                "submissions": [{"id": f"s{page}", "submittedAt": "2026-01-02T03:04:05Z", "responses": [{"questionId": "q1", "answer": ["Анна", "# Ли"]}]}]}

    return Site("api.tally.so/", {
        "GET forms": {"items": [{"id": "f1", "name": "Опрос", "status": "PUBLISHED", "updatedAt": "2026-01-02T03:04:05Z"}, {"id": "f2", "name": None, "status": "DRAFT"}], "hasMore": False},
        "GET forms/f1": {"id": "f1", "name": "Опрос", "status": "PUBLISHED", "settings": settings}, "PATCH forms/f1": {"id": "f1"},
        "GET forms/f1/submissions": submissions,
        "GET workspaces": {"items": [{"id": "w1", "name": None, "members": [{"id": "a"}], "invites": []}], "hasMore": False}, "PATCH workspaces/w1": (204, b""),
    }, bearer)


def test_tally_forms(data):
    site = tally()
    with drive(data, "tally", site) as port:
        session, view = port.open("forms", preferences=TALLY)
        assert titles(view) == ["Опрос", "Untitled"] and notes(row(view, "Untitled")) == ["DRAFT"], view
        press(port, session, view, "Open in Tally", "Опрос")
        assert opened(port) == "https://tally.so/forms/f1"
        found = press(port, session, view, "Submissions", "Опрос")
        assert panel(found, "s1")[0] == "### Имя\n\nАнна, # Ли", panel(found, "s1")
        assert titles(more(port, session)) == ["s1", "s2"]
        view = back(port, session, port.replies[-1])

        form = press(port, session, view, "Update Form", "Опрос")
        shown = fields(form)
        assert shown["name"]["defaultValue"] == "Опрос" and shown["hasProgressBar"]["defaultValue"] is True and shown["submissionsLimit"]["defaultValue"] == "10", shown
        assert HIDDEN not in json.dumps(form) and shown["passwordSecret"]["defaultValue"] == "", "The password is not shown"
        values = {"name": "Опрос 2", "status": "PUBLISHED", "hasProgressBar": False, "hasSelfEmailNotifications": True, "passwordSecret": "", "removePassword": False,
                  "isClosed": False, "submissionsLimit": "x", "pageAutoJump": False, "saveForLater": True}
        form = press(port, session, form, "Save Changes", **values)
        assert "whole number" in fields(form)["submissionsLimit"]["error"] and site.writes == [], form
        view = press(port, session, form, "Save Changes", **{**values, "submissionsLimit": ""})
        assert "Form Updated" in toast(view) and titles(view) == ["Опрос", "Untitled"] and not called(port, "host.dialog.confirm"), view
        assert site.writes == [("PATCH", "forms/f1", {"name": "Опрос 2", "settings": {
            "hasProgressBar": False, "hasSelfEmailNotifications": True, "password": HIDDEN, "isClosed": False, "submissionsLimit": None, "pageAutoJump": False, "saveForLater": True}})], site.writes
        # Taking a form offline is noticed by others.
        form = press(port, session, view, "Update Form", "Опрос")
        _, sent = guarded(port, site, session, form, "Save Changes", **{**values, "submissionsLimit": "5", "status": "DRAFT", "isClosed": True, "removePassword": True})
        assert (sent[2]["status"], sent[2]["settings"]["password"], sent[2]["settings"]["submissionsLimit"], sent[2]["settings"]["isClosed"]) == ("DRAFT", None, 5, True), sent
        assert HIDDEN not in json.dumps([port.replies, port.calls])


def test_tally_workspaces(data):
    site = tally()
    with drive(data, "tally", site) as port:
        session, view = port.open("workspaces", preferences=TALLY)
        assert titles(view) == ["My workspace"] and notes(items(view)[0]) == ["1 member", "0 invites"], view
        press(port, session, view, "Open in Tally", "My workspace")
        assert opened(port) == "https://tally.so/workspaces/w1"
        form = press(port, session, view, "Rename Workspace", "My workspace")
        view = press(port, session, form, "Rename Workspace", name=" Команда ")
        assert "Workspace Renamed" in toast(view) and site.writes == [("PATCH", "workspaces/w1", {"name": "Команда"})], site.writes


def test_tally_failures(data):
    site = tally()
    with drive(data, "tally", site) as port:
        survives(port, site, "forms", TALLY, "Опрос")


# --- Formizee -------------------------------------------------------------------------------

FORMIZEE = {"api_key": SECRET}


def formizee():
    def submissions(query, _):
        rows = [[{"id": "s1", "endpointId": "e1", "isRead": False, "isSpam": True, "location": "NO", "data": {"name": "Анна", "tags": ["a", "b"]}}], [{"id": "s2", "endpointId": "e1", "data": "raw"}]]
        return {"submissions": rows[int(query["page"]) - 1], "_metadata": {"page": int(query["page"]), "totalPages": 2}}

    return Site("api.formizee.com/v1/", {
        "GET endpoints": {"endpoints": [{"id": "e1", "name": "Контакты", "slug": "contact", "color": "indigo", "isEnabled": True}]},
        "POST endpoint": {"id": "e2"}, "DELETE endpoint/e1": {}, "GET submissions/e1": submissions, "DELETE submission/e1/s1": {},
        "GET keys": {"keys": [{"id": "k1", "name": "Website", "lastAccess": None, "expiresAt": "2027-01-02T03:04:05Z"}]}, "POST key": {"id": "k2"}, "DELETE key/k1": {},
    }, bearer)


def test_formizee_forms(data):
    site = formizee()
    with drive(data, "formizee", site) as port:
        session, view = port.open("search-forms", preferences=FORMIZEE)
        assert row(view, "Контакты")["subtitle"] == "contact" and row(view, "Контакты")["icon"]["tintColor"] == "blue", view
        found = press(port, session, view, "Submissions", "Контакты")
        text, labels = panel(found, "s1")
        assert "### name\n\nАнна" in text and "a, b" in text and labels == {"Read": "No", "Spam": "Yes", "Location": "NO"}, (text, labels)
        assert titles(more(port, session)) == ["s1", "s2"]
        found, sent = guarded(port, site, session, port.replies[-1], "Delete Submission", "s1")
        assert sent[1] == "submission/e1/s1", sent
        view = back(port, session, found)
        form = press(port, session, view, "Create New Form", "Контакты")
        form = press(port, session, form, "Create Form", name="abc", slug="Not Valid", targetEmails="nobody")
        assert all("error" in f for f in fields(form).values()) and len(site.writes) == 1, form
        view = press(port, session, form, "Create Form", name="Новая", slug="new-form", targetEmails="a@b.co, c@d.co")
        assert "Form Created" in toast(view) and site.writes[-1] == ("POST", "endpoint", {"name": "Новая", "slug": "new-form", "targetEmails": ["a@b.co", "c@d.co"]}), site.writes
        view, sent = guarded(port, site, session, view, "Delete Form", "Контакты")
        assert sent[:2] == ("DELETE", "endpoint/e1") and "Form Deleted" in toast(view), sent
        site.table["GET submissions/e1"] = {"submissions": [], "_metadata": {"totalPages": 0}}
        empty = press(port, session, view, "Submissions", "Контакты")
        press(port, session, empty, "See Docs")
        assert opened(port) == "https://docs.formizee.com/"


def test_formizee_keys(data):
    site = formizee()
    with drive(data, "formizee", site) as port:
        session, view = port.open("search-keys", preferences=FORMIZEE)
        assert notes(row(view, "Website"))[0] == "Last access: never" and "Jan 2, 2027" in notes(row(view, "Website"))[1], view
        form = press(port, session, view, "New Key", "Website")
        assert options(form, "expiresAt")[-1] == "never" and "does not return" in json.dumps(form), form
        view = press(port, session, form, "Create API Key", name="Server", expiresAt="30-days")
        assert "Key Created" in toast(view) and site.writes == [("POST", "key", {"name": "Server", "expiresAt": "30-days"})], site.writes
        _, sent = guarded(port, site, session, view, "Delete Key", "Website")
        assert sent[:2] == ("DELETE", "key/k1"), sent


def test_formizee_failures(data):
    site = formizee()
    with drive(data, "formizee", site) as port:
        survives(port, site, "search-forms", FORMIZEE, "Контакты")


# --- Youform --------------------------------------------------------------------------------

YOUFORM = {"api_token": SECRET}


def youform():
    form = {"id": 1, "slug": "abc", "name": "Заявка", "description": "О *проекте*", "user_id": 5, "workspace_id": 6, "updated_at": "2026-01-02T03:04:05Z", "submissions_count": 2,
            "published_at": "x", "design": {"font": "Inter", "text-color": "#000000"},
            "fields": {"blocks": [{"id": "b1", "position": 1, "type": "text", "title": "Имя"}]}, "draft_fields": {"blocks": [{"id": "b2", "position": 2, "type": "nps", "question": "Score"}]}}

    def submissions(query, _):
        page = int(query["page"])
        row = {"id": page, "created_at": f"2026-01-0{page}T00:00:00Z", "data": {"b1": f"Анна {page}", "zz": 3}}
        return {"data": {"data": [row], "current_page": page, "last_page": 2}}

    return Site("app.youform.com/api/", {"GET forms": {"data": {"data": [form], "current_page": 1, "last_page": 1}}, "GET forms/abc/submissions": submissions}, bearer)


def test_youform_forms(data):
    site = youform()
    with drive(data, "youform", site) as port:
        session, view = port.open("forms", preferences=YOUFORM)
        assert notes(row(view, "Заявка"))[0] == "2 responses" and row(view, "Заявка")["subtitle"] == "О *проекте*", view
        view = press(port, session, view, "Show Details", "Заявка")
        assert panel(view, "Заявка")[0] == "О *проекте*" and panel(view, "Заявка")[1]["Font"] == "Inter", view
        _, again = port.open("forms", preferences=YOUFORM)
        assert props(again)["isShowingDetail"] is True, "The choice is remembered"
        press(port, session, view, "Open in Dashboard", "Заявка")
        assert opened(port) == "https://app.youform.com/form/abc/build"
        blocks = press(port, session, view, "Blocks", "Заявка")
        assert sections(blocks) == {"Fields": ["1. Имя"], "Draft Fields": ["2. Score"]} and panel(blocks, "2. Score")[1]["type"] == "nps", blocks
        view = back(port, session, blocks)
        found = press(port, session, view, "Submissions", "Заявка")
        assert "### Имя\n\nАнна 1" in panel(found, titles(found)[0])[0], found
        found = more(port, session)
        assert "Анна 2" in panel(found, titles(found)[0])[0] and len(items(found)) == 2, "Newest first"
        press(port, session, found, "Copy Share URL", titles(found)[0])
        assert copied(port) == "https://app.youform.com/forms/abc"
        site.table["GET forms"] = {"data": {"data": []}}
        session, view = port.open("forms", preferences=YOUFORM)
        press(port, session, view, "Create Form")
        assert opened(port) == "https://app.youform.com/dashboard"


def test_youform_failures(data):
    site = youform()
    with drive(data, "youform", site) as port:
        survives(port, site, "forms", YOUFORM, "Заявка")


# --- Apify ----------------------------------------------------------------------------------

APIFY = {"token": SECRET}


def apify():
    actor = {"id": "a1", "name": "crawler", "username": "me", "createdAt": "2026-01-02T03:04:05.000Z", "modifiedAt": "2026-01-03T03:04:05.000Z"}
    run_ = {"id": "r1", "status": "SUCCEEDED", "startedAt": "2026-01-02T03:04:05.000Z", "finishedAt": None, "buildNumber": "0.1.2", "meta": {"origin": "WEB"}}

    def runs(query, _):
        start = int(query["offset"])
        rows = [{**run_, "id": f"r{n}"} for n in range(start, min(start + int(query["limit"]), 120))]
        return {"data": {"items": rows, "total": 120, "offset": start}}

    return Site("api.apify.com/v2/", {
        "GET acts": {"data": {"items": [actor], "total": 1}},
        "GET acts/a1": {"data": {**actor, "title": "Сборщик", "description": "Собирает <b>страницы</b>", "categories": ["AI", "LEAD_GENERATION"]}},
        "GET actor-runs": runs, "GET actor-runs/r1": {"data": {**run_, "statusMessage": "Готово", "containerUrl": "https://c.example/x"}},
    }, bearer)


def test_apify_actors_and_runs(data):
    site = apify()
    with drive(data, "apify", site) as port:
        session, view = port.open("actors", preferences=APIFY)
        assert row(view, "crawler")["subtitle"] == "me" and notes(row(view, "crawler"))[0].startswith("Created Jan"), view
        press(port, session, view, "Open in Apify Console", "crawler")
        assert opened(port) == "https://console.apify.com/actors/a1"
        actor = press(port, session, view, "Show Actor", "crawler")
        labels = {n["props"]["title"]: n["props"]["text"] for n in actor["root"]["metadata"]["children"]}
        assert markdown(actor).startswith("# Сборщик\n\nСобирает") and labels["Categories"] == "Ai, Lead Generation", actor
        press(port, session, actor, "Copy Actor ID")
        assert copied(port) == "a1"
        assert titles(back(port, session, actor)) == ["crawler"]

        session, view = port.open("runs", preferences=APIFY)
        assert site.asked[-1][2]["desc"] == "1" and len(items(view)) == 100 and notes(row(view, "r1"))[1:] == ["0.1.2", "WEB", "Succeeded"], view
        assert len(items(more(port, session))) == 120
        view = port.replies[-1]
        found = press(port, session, view, "Show Run", "r1")
        assert markdown(found) == "Готово", found
        press(port, session, found, "Open Container URL")
        assert opened(port) == "https://c.example/x"


def test_apify_failures(data):
    site = apify()
    with drive(data, "apify", site) as port:
        survives(port, site, "runs", APIFY, "r1")


if __name__ == "__main__":
    run(globals())
