"""Protocol tests for the infrastructure lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a real account or machine.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import ssl
import subprocess
import sys
from threading import Thread
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]


def ago(**time):
    return (datetime.now(timezone.utc) - timedelta(**time)).isoformat(timespec="seconds")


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
def drive(data, slug, site, secrets, env=None, effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret
    may be in a view, a host call or a file."""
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


def pump(port, method, count):
    """Serves host calls of background work until `method` was called `count` times."""
    while sum(name == method for name, _ in port.calls) < count:
        frame = port._frame(20)
        if frame["type"] == "request":
            port._serve(frame)


TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}, "host.notifications.show": True}


def menus(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def click(port, title):
    menu = menus(port)[-1]
    entry = next(i for i in menu["items"] if i["title"] == title)
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


# --- Bitbucket ------------------------------------------------------------------------------

BB_TOKEN = "bb-secret-0451"
BB_LOGIN = base64.b64encode(f"me@example.com:{BB_TOKEN}".encode()).decode()
BB = {"workspace": "acme", "email": "me@example.com", "apiToken": BB_TOKEN}
ME = "{me-1}"


def person(uuid, name, state=None, role="REVIEWER"):
    return {"user": {"uuid": uuid, "display_name": name}, "role": role, "state": state, "participated_on": ago(hours=1)}


def pull(number, title, author, people, comments=0, state="OPEN"):
    return {"id": number, "title": title, "state": state, "draft": False, "comment_count": comments,
            "created_on": ago(days=1, minutes=number), "updated_on": ago(hours=2),
            "author": {"uuid": author, "display_name": "Анна"}, "source": {"branch": {"name": "feature/оплата"}},
            "destination": {"repository": {"full_name": "acme/app"}}, "participants": people,
            "summary": {"raw": "Some *text*"}}


def bitbucket():
    def repo(uuid, name):
        full = f"acme/{name.lower()}"
        return {"uuid": uuid, "name": name, "full_name": full, "description": "Магазин 🛒", "is_private": True,
                "language": "rust", "updated_on": ago(days=1),
                "links": {"clone": [{"name": "ssh", "href": f"git@bitbucket.org:{full}.git"}]}}

    def repositories(query, _):
        if query["page"] == "2":
            return {"values": [repo("{r2}", "Lib")]}
        return {"values": [repo("{r1}", "App")], "next": "https://api.bitbucket.org/anywhere"}

    app = "repositories/acme/app"
    pulls = [pull(7, "Fix **login**", "{other}", [person(ME, "Me")]),
             pull(8, "Оплата", ME, [person("{bob}", "Боб", "approved")], comments=1)]
    pipeline = {"uuid": "{p1}", "build_number": 12, "created_on": ago(hours=3), "creator": {"uuid": ME, "display_name": "Me"},
                "state": {"name": "COMPLETED", "result": {"name": "FAILED"}},
                "target": {"ref_name": "main", "commit": {"hash": "abc123", "message": "Broken build\nmore"}}}
    table = {
        "GET user": {"uuid": ME},
        "GET repositories/acme": repositories,
        f"GET {app}/pullrequests": lambda *_: {"values": pulls},
        "GET repositories/acme/lib/pullrequests": (500, "down"),
        f"GET {app}/pullrequests/7": lambda *_: pulls[0],
        f"GET {app}/pullrequests/8/comments": {"values": [
            {"id": 5, "user": {"uuid": "{bob}", "display_name": "Боб"}, "content": {"raw": "Nice"}, "created_on": ago(hours=1),
             "links": {"html": {"href": "https://bitbucket.org/acme/app/pull-requests/8#comment-5"}}}]},
        f"GET {app}/pipelines": {"size": 1, "values": [pipeline]},
        "GET repositories/acme/lib/pipelines": (404, {}),
        f"POST {app}/pullrequests/7/approve": {},
        f"DELETE {app}/pullrequests/7/approve": (204, ""),
        f"POST {app}/pullrequests/7/request-changes": {},
        f"POST {app}/pullrequests/7/comments": {},
        f"POST {app}/pullrequests/7/decline": {},
    }
    site = Site("api.bitbucket.org/2.0/", table, lambda _, headers: headers.get("authorization") == f"Basic {BB_LOGIN}")
    site.pulls = pulls
    return site


def test_bitbucket_repositories(data):
    site = bitbucket()
    with drive(data, "bitbucket", site, [BB_TOKEN, BB_LOGIN]) as port:
        session, view = port.open("searchRepositories", preferences=BB)
        assert titles(view) == ["App"] and row(view, "App")["subtitle"] == "Магазин 🛒", view
        assert props(view)["pagination"] == {"hasMore": True}
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view) == ["App", "Lib"] and props(view)["pagination"] == {"hasMore": False}, titles(view)
        press(port, session, view, "Open Repository", "Lib")
        assert port.calls[-1] == ("host.shell.open", {"target": "https://bitbucket.org/acme/lib"})
        press(port, session, view, "Copy SSH Clone Command", "App")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "git clone git@bitbucket.org:acme/app.git"})

        view = press(port, session, view, "Add to Favourites", "Lib")
        assert [n["props"]["title"] for n in view["root"]["children"]] == ["Favourites", "Repositories"]
        assert titles(view) == ["Lib", "App"], titles(view)
        view = press(port, session, view, "Remove From Favourites", "Lib")
        assert titles(view) == ["App", "Lib"], titles(view)

        for text, sent in [('a" OR name ~ "b', r'"a\" OR name ~ \"b"'), ("привет 🛒", '"привет 🛒"')]:
            port.search(session, text)
            assert site.asked[-1][2]["q"] == f"name ~ {sent} OR description ~ {sent}", site.asked[-1]
        port.search(session, "я🛒" * 500)
        assert len(site.asked[-1][2]["q"].encode()) < 700
        view = port.search(session, "")
        assert "q" not in site.asked[-1][2]

        pipelines = press(port, session, view, "Show Pipelines", "App")
        run_ = row(pipelines, "Broken build")
        assert "#12 main" in run_["subtitle"] and {"tag": {"value": "Failed", "color": "red"}} in run_["accessories"], run_
        press(port, session, pipelines, "Open in Browser")
        assert port.calls[-1][1]["target"] == "https://bitbucket.org/acme/app/pipelines/results/12"
        view = back(port, session, pipelines)
        view = press(port, session, view, "Show Pull Requests", "App")
        assert titles(view) == ["Fix **login**", "Оплата"], titles(view)
        assert site.writes == []


def test_bitbucket_recovers_and_needs_setup(data):
    site = bitbucket()
    with drive(data, "bitbucket", site, [BB_TOKEN, BB_LOGIN]) as port:
        needs_setup(port, "searchRepositories", "Connect Bitbucket")
        assert site.asked == [], "Nothing may be sent without a login"
        # This list keeps its search field, so the error is an empty view with actions.
        fails_and_recovers(port, site, "searchRepositories", BB, "Магазин")
        port.open("notifications", error="Enter your workspace")


def test_bitbucket_my_pull_requests_and_review(data):
    site = bitbucket()
    with drive(data, "bitbucket", site, [BB_TOKEN, BB_LOGIN]) as port:
        session, view = port.open("searchMyOpenPullRequests", preferences=BB)
        asked = next(q["q"] for _, key, q, _ in site.asked if key.endswith("app/pullrequests"))
        assert asked == f'state="OPEN" AND (author.uuid="{ME}" OR reviewers.uuid="{ME}")', asked
        assert titles(view) == ["1 repositories could not be read", "Fix **login**", "Оплата"], titles(view)
        view = press(port, session, view, "Show Details", "Fix **login**")
        assert "# Fix **login**" in markdown(view) and "\\*\\*login" in props(view)["markdown"], view
        assert labels(view["root"])["Waiting for"] == "Me", labels(view["root"])

        view, sent = guarded(port, site, session, view, "Approve", named=["#7", "acme/app", "Fix **login**"])
        assert sent == ("POST", "repositories/acme/app/pullrequests/7/approve", None), sent
        site.pulls[0]["participants"] = [person(ME, "Me", "approved")]
        view = press(port, session, view, "Refresh")
        form = press(port, session, view, "Request Changes With Comment")
        count = len(site.writes)
        failed = press(port, session, form, "Request Changes", comment="  ")
        assert fields(failed)["comment"]["error"] == "Write a comment" and len(site.writes) == count
        done = press(port, session, failed, "Request Changes", comment="Нужны тесты 🙏")
        toast(done)
        base = "repositories/acme/app/pullrequests/7"
        assert site.writes[count:] == [
            ("POST", f"{base}/request-changes", None), ("DELETE", f"{base}/approve", None),
            ("POST", f"{base}/comments", {"content": {"raw": "Нужны тесты 🙏"}})], site.writes[count:]
        view, sent = guarded(port, site, session, done, "Decline", named=["#7", "cannot be reopened"])
        assert sent[1].endswith("/7/decline"), sent


def test_bitbucket_all_pull_requests(data):
    site = bitbucket()
    with drive(data, "bitbucket", site, [BB_TOKEN, BB_LOGIN]) as port:
        session, view = port.open("searchAllPullRequests", preferences={**BB, "maxRepoAgeDays": "abc"})
        assert "whole number" in markdown(view) and site.asked == [], view
        port.dispose(session)
        session, view = port.open("searchAllPullRequests", preferences=BB)
        queries = [q["q"] for _, key, q, _ in site.asked if "pullrequests" in key]
        assert queries == ['state="OPEN"'] * 2, queries
        press(port, session, view, "Copy Branch Name", "Оплата")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "feature/оплата"})


def test_bitbucket_notifications(data):
    site = bitbucket()
    with drive(data, "bitbucket", site, [BB_TOKEN, BB_LOGIN], effects=TRAY) as port:
        _, reply = port.open("notifications", preferences=BB)
        assert reply["mode"] == "no-view" and "Notifications is now in the" in reply["message"], reply
        menu = menus(port)[-1]
        names = [i["title"] for i in menu["items"]]
        assert menu["title"] == "4", menu
        for name in ["Review Requests", "Fix **login**", "Reviews", "Боб approved Оплата", "Comments", "Боб commented: Оплата",
                     "Failed Pipelines", "acme/app #12 main", "1 repositories could not be read"]:
            assert name in names, (name, names)
        lease = next(p for m, p in port.calls if m == "host.background.retain")
        assert lease == {"key": "notifications", "durable": True, "data": {}}, lease
        click(port, "Боб commented: Оплата")
        assert port.calls[-1] == ("host.shell.open", {"target": "https://bitbucket.org/acme/app/pull-requests/8#comment-5"})
        pump(port, "host.tray.set", 2)
        assert menus(port)[-1]["title"] == "3" and "Comments" not in [i["title"] for i in menus(port)[-1]["items"]]
    # The app restarts and hands the lease back, without the preferences.
    with drive(data, "bitbucket", site, [BB_TOKEN, BB_LOGIN], effects=TRAY) as port:
        port.request("background.activate", key="notifications", data={})
        pump(port, "host.tray.set", 1)
        menu = menus(port)[-1]
        assert menu["title"] == "3", menu
        click(port, "Mark All as Read")
        pump(port, "host.tray.set", 2)
        assert "No New Notifications" in [i["title"] for i in menus(port)[-1]["items"]], menus(port)[-1]
        click(port, "Remove This Item")
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "notifications"}), port.calls[-1]


# --- Cloudflare -----------------------------------------------------------------------------

CF_TOKEN = "cf-secret-0451"
CF = {"token": CF_TOKEN}
Z1 = {"id": "z1", "name": "ex.com", "status": "active", "account": {"id": "acc", "name": "Acme"}}
Z2 = {"id": "z2", "name": "пример.рф", "status": "pending", "account": {"id": "acc", "name": "Acme"}}
WWW = {"id": "r1", "type": "A", "name": "www.ex.com", "content": "192.0.2.1", "ttl": 1, "proxied": False,
       "comment": "старый", "tags": ["a"]}
SPF = [{"id": f"s{n}", "type": "TXT", "name": "ex.com", "content": f'"v=spf1 {n}"', "ttl": 300, "tags": []} for n in (1, 2)]


def cloudflare(**more):
    def zones(query, _):
        zone = {"1": Z1, "2": Z2}[query["page"]]
        return 200, {"success": True, "errors": [], "result": [zone], "result_info": {"page": 1, "total_pages": 2}}

    table = {
        "GET zones": zones,
        "GET accounts": [{"id": "acc", "name": "Acme"}],
        "GET zones/z1/dns_records": lambda query, _: [r for r in [WWW, *SPF] if query.get("search", "") in r["name"]],
        "GET zones/z2/dns_records": [],
        **{key.replace("__", " "): value for key, value in more.items()},
    }
    wrap = lambda result: {"success": True, "errors": [], "result": result, "result_info": {"total_pages": 1}}  # noqa: E731
    return Site("api.cloudflare.com/client/v4/", table,
                lambda _, headers: headers.get("authorization") == f"Bearer {CF_TOKEN}", wrap, reads=("graphql",))


def cloud(data, site, **options):
    return drive(data, "cloudflare", site, [CF_TOKEN], **options)


def test_cloudflare_recovers_and_needs_setup(data):
    site = cloudflare()
    with cloud(data, site) as port:
        needs_setup(port, "view-sites", "Connect Cloudflare")
        assert site.asked == []
        fails_and_recovers(port, site, "view-sites", CF, "пример.рф")
        # Cloudflare also reports problems with status 200, or answers with something else.
        for answer, said in [((200, {"success": False, "errors": [{"message": "Зона *занята*"}]}), "Зона *занята*"),
                             ((200, "<html>"), "invalid JSON")]:
            site.table["GET accounts"] = answer
            session, view = port.open("view-members", preferences=CF)
            assert said in markdown(view), view
            port.dispose(session)


def test_cloudflare_sites(data):
    detail = {**Z1, "plan": {"name": "Free"}, "name_servers": ["ns1.example"], "permissions": ["#zone:read"], "created_on": "2026-01-02T03:04:05Z"}
    site = cloudflare()
    site.table |= {"GET zones/z1": detail, "DELETE zones/z1/dns_records/r1": {"id": "r1"}}
    with cloud(data, site) as port:
        session, view = port.open("view-sites", preferences=CF)
        assert titles(view) == ["ex.com", "пример.рф"], titles(view)
        view = press(port, session, view, "Add to Favourites", "пример.рф")
        assert titles(view) == ["пример.рф", "ex.com"], titles(view)
        press(port, session, view, "Open on Cloudflare", "ex.com")
        assert port.calls[-1] == ("host.shell.open", {"target": "https://dash.cloudflare.com/acc/ex.com"})
        press(port, session, view, "Copy Zone ID", "ex.com")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "z1"})
        view = press(port, session, view, "Show Details", "ex.com")
        assert "- ns1.example" in markdown(view) and labels(view["root"])["Plan"] == "Free", view
        view = press(port, session, view, "Show DNS Records")
        assert titles(view) == ["www.ex.com", "ex.com", "ex.com"], titles(view)
        _, sent = guarded(port, site, session, view, "Delete Record", "www.ex.com", named=["ex.com", "A www.ex.com → 192.0.2.1"])
        assert sent == ("DELETE", "zones/z1/dns_records/r1", None), sent


def test_cloudflare_zone_analytics(data):
    group = {"sum": {"requests": 1234567, "cachedRequests": 617283, "bytes": 2048, "cachedBytes": 1024, "pageViews": 5, "threats": 3}, "uniq": {"uniques": 9}}

    def traffic(_, body):
        asked = json.loads(body)
        assert asked["variables"]["zone"] == "z1"
        part = {**group, "dimensions": {"at": "2026-01-02"}}
        return 200, {"data": {"viewer": {"zones": [{"total": [group], "parts": [part]}]}}, "errors": None}

    site = cloudflare(POST__graphql=traffic)
    with cloud(data, site) as port:
        session, view = port.open("view-zone-analytics", preferences=CF)
        view = press(port, session, view, "Show Traffic", "ex.com")
        assert row(view, "Requests")["accessories"] == [{"text": "1,234,567"}], view
        assert row(view, "Cached Bandwidth")["subtitle"] == "50.0%", view
        assert "httpRequests1hGroups" in json.loads(site.asked[-1][3])["query"]
        view = choose(port, session, view, "7")
        assert "httpRequests1dGroups" in json.loads(site.asked[-1][3])["query"] and row(view, "2026-01-02"), view
        site.table["POST graphql"] = (200, {"data": None, "errors": [{"message": "no", "extensions": {"code": "authz"}}]})
        assert "lacks a permission" in markdown(press(port, session, view, "Refresh"))


def test_cloudflare_zone_settings(data):
    site = cloudflare(**{"GET__zones/z1/settings/ssl": {"value": "full", "modified_on": "2026-01-02T03:04:05Z"},
                         "GET__zones/z1/settings/http3": {"value": "off"}, "GET__zones/z1/settings/browser_cache_ttl": {"value": 0}})
    with cloud(data, site) as port:
        session, view = port.open("view-zone-settings", preferences=CF)
        view = press(port, session, view, "Show Settings", "ex.com")
        shown = {p["title"]: p["accessories"][0]["tag"]["value"] for p in items(view)}
        assert shown == {"SSL/TLS Mode": "Full", "HTTP/3": "Off", "Browser Cache TTL": "Respect Existing Headers"}, shown
        press(port, session, view, "Copy Value", "HTTP/3")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "Off"})


def test_cloudflare_certificates(data):
    soon = (datetime.now(timezone.utc) + timedelta(days=10, hours=1)).isoformat()
    pack = {"id": "c1", "type": "universal", "status": "active", "hosts": ["ex.com", "*.ex.com"],
            "certificates": [{"issuer": "GoogleTrust", "expires_on": soon}]}
    site = cloudflare(**{"GET__zones/z1/ssl/certificate_packs": [pack], "GET__zones/z2/ssl/certificate_packs": []})
    with cloud(data, site) as port:
        session, view = port.open("view-ssl-certificates", preferences=CF)
        certificates = press(port, session, view, "Show Certificates", "ex.com")
        assert row(certificates, "ex.com")["accessories"] == [{"tag": {"value": "Expires in 10 days", "color": "orange"}}], certificates
        press(port, session, certificates, "Copy Hosts")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "ex.com\n*.ex.com"})
        view = back(port, session, certificates)
        view = press(port, session, view, "Show Certificates", "пример.рф")
        assert titles(view, "List.EmptyView") == ["No Certificates"], view


def test_cloudflare_search_dns_records(data):
    site = cloudflare(**{"PATCH__zones/z1/dns_records/r1": {}})
    with cloud(data, site) as port:
        session, view = port.open("search-dns-records", preferences=CF)
        assert titles(view, "List.EmptyView") == ["Search DNS Records"] and site.asked == [], view
        view = port.search(session, "www")
        assert titles(view) == ["www.ex.com"] and {"text": "ex.com"} in items(view)[0]["accessories"], view
        site.table["GET zones/z2/dns_records"] = (500, "down")
        view = port.search(session, "ww")
        assert titles(view) == ["1 zones could not be searched", "www.ex.com"], titles(view)
        form = press(port, session, view, "Edit Record", "www.ex.com")
        assert fields(form)["content"]["defaultValue"] == "192.0.2.1" and fields(form)["comment"]["defaultValue"] == "старый", form
        values = {"host": "www", "content": "::1", "ttl": "300", "proxied": True, "comment": ""}
        form = press(port, session, form, "Save Record", **values)
        assert fields(form)["content"]["error"] == "Enter an IPv4 address" and site.writes == [], form
        assert fields(form)["ttl"]["defaultValue"] == "300", "Typed values must survive"
        values["content"] = "192.0.2.9"
        _, sent = guarded(port, site, session, form, "Save Record", named=["ex.com", "192.0.2.1", "192.0.2.9"], **values)
        assert sent == ("PATCH", "zones/z1/dns_records/r1", {
            "type": "A", "name": "www.ex.com", "content": "192.0.2.9", "ttl": 300, "proxied": True, "comment": None}), sent


def test_cloudflare_quick_create(data):
    site = cloudflare(**{"POST__zones/z2/dns_records": {}})
    with cloud(data, site) as port:
        session, form = port.open("quick-create-dns-record", preferences=CF)
        options = next(n for n in form["root"]["children"] if n["props"].get("id") == "zone")["children"]
        assert [o["props"]["value"] for o in options] == ["z1", "z2"], options
        values = {"zone": "z2", "type": "TXT", "host": "@", "content": 'привет "мир"', "ttl": "1", "proxied": True, "priority": "10", "comment": "🙂"}
        form, sent = guarded(port, site, session, form, "Create Record", named=["пример.рф"], **values)
        assert sent == ("POST", "zones/z2/dns_records", {
            "type": "TXT", "name": "пример.рф", "content": '"привет \\"мир\\""', "ttl": 1, "comment": "🙂"}), sent
        assert fields(form)["content"]["defaultValue"] == "", "The form is empty for the next record"


def test_cloudflare_dns_toolkit(data):
    downloads, zone_file = data / "downloads", data / "in.txt"
    zone_file.write_text("www 300 IN A 192.0.2.7\n", encoding="utf-8")
    site = cloudflare(**{
        "GET__zones/z1/dnssec": {"status": "disabled"}, "PATCH__zones/z1/dnssec": {"status": "pending"},
        "POST__zones/z1/dns_records/batch": {"deletes": [{}]}, "POST__zones/z2/dns_records/batch": {"posts": [{}]},
        "POST__zones/z1/dns_records/import": {"recs_added": 1, "total_records_parsed": 2},
        "GET__zones/z1/dns_records/export": (200, "exported zone")})
    env = {"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(downloads)}
    with cloud(data / "store", site, env=env, effects={"host.shell.reveal": True}) as port:
        session, view = port.open("dns-toolkit", preferences=CF)
        health = press(port, session, view, "Check DNS Health", "ex.com")
        found = titles(health)
        assert "More than one SPF record" in found and "DNSSEC is not active" in found, found
        view = back(port, session, health)

        dnssec = press(port, session, view, "Manage DNSSEC", "ex.com")
        dnssec, sent = guarded(port, site, session, dnssec, "Turn On DNSSEC", named=["ex.com"])
        assert sent == ("PATCH", "zones/z1/dnssec", {"status": "active"}), sent
        view = back(port, session, dnssec)

        base = {"ttl": "300", "proxied": True, "tag": "", "target": ""}
        bulk = press(port, session, view, "Change Many Records", "ex.com")
        view, sent = guarded(port, site, session, bulk, "Apply", named=["Delete 1 record from ex.com", "www.ex.com"], records=["r1"], action="delete", **base)
        assert sent == ("POST", "zones/z1/dns_records/batch", {"deletes": [{"id": "r1"}]}), sent
        bulk = press(port, session, view, "Change Many Records", "ex.com")
        view, sent = guarded(port, site, session, bulk, "Apply", named=["from ex.com to пример.рф"], records=["r1"], action="copy", **{**base, "target": "z2"})
        assert sent[1] == "zones/z2/dns_records/batch" and sent[2]["posts"][0]["name"] == "www.пример.рф", sent

        form = press(port, session, view, "Import Zone File", "ex.com")
        # The boundary of a multipart body is random, so the two requests cannot be compared.
        count, port.say["response"] = len(site.writes), 0
        press(port, session, form, "Import Records", file=[str(zone_file)], proxied=False)
        assert len(site.writes) == count
        port.say["response"] = 1
        view = press(port, session, form, "Import Records", file=[str(zone_file)], proxied=False)
        assert "1 of 2 records added" in toast(view) and len(site.writes) == count + 1
        assert b"192.0.2.7" in site.writes[-1][2] and b'name="proxied"' in site.writes[-1][2], site.writes[-1]

        assert "Zone File Saved" in toast(press(port, session, view, "Export Zone File", "ex.com"))
        exported = list(downloads.iterdir())
        assert [f.read_text() for f in exported] == ["exported zone"] and exported[0].name.startswith("ex.com-"), exported
        assert port.calls[-1] == ("host.shell.reveal", {"path": str(exported[0])}), port.calls[-1]


def test_cloudflare_purge_cache(data):
    site = cloudflare(**{"POST__zones/z1/purge_cache": {"id": "z1"}})
    with cloud(data, site) as port:
        session, view = port.open("purge-cache", preferences=CF)
        form = press(port, session, view, "Choose What to Purge", "ex.com")
        form = press(port, session, form, "Purge", type="url", entries="ex.com/a.css")
        assert "Not a full address" in fields(form)["entries"]["error"] and site.writes == [], form
        urls = ["https://ex.com/a.css", "https://ex.com/б,в.png"]
        view, sent = guarded(port, site, session, form, "Purge", named=["Purge 2 URLs of ex.com", *urls], type="url", entries="\n".join(urls))
        assert sent == ("POST", "zones/z1/purge_cache", {"files": urls}), sent
        view, sent = guarded(port, site, session, view, "Purge Last Entries Again", "ex.com", named=["ex.com"])
        assert sent[2] == {"files": urls}, sent
        view, sent = guarded(port, site, session, view, "Purge Everything", "ex.com", named=["everything cached for ex.com"])
        assert sent[2] == {"purge_everything": True}, sent
        history = press(port, session, view, "Show History", "ex.com")
        assert titles(history) == ["Everything", ", ".join(urls)], titles(history)
        history = choose(port, session, history, "count")
        assert titles(history)[0] == ", ".join(urls), "It was purged twice"
        history = press(port, session, history, "Remove From History", "Everything")
        assert titles(history) == [", ".join(urls)], titles(history)


PAGE = {"name": "blog", "subdomain": "blog.pages.dev", "domains": ["blog.ex.com"], "production_branch": "main",
        "source": {"type": "github", "config": {"owner": "acme", "repo_name": "blog"}}, "latest_deployment": {"latest_stage": {"status": "success"}}}
DEPLOYMENT = {"id": "d1234567890", "url": "https://d1.blog.pages.dev", "created_on": "2026-01-02T00:00:00Z", "environment": "production",
              "latest_stage": {"status": "failure"}, "source": PAGE["source"], "stages": [
                  {"name": "build", "status": "failure", "started_on": "2026-01-02T00:00:00Z", "ended_on": "2026-01-02T00:01:05Z"}],
              "deployment_trigger": {"type": "push", "metadata": {"branch": "main", "commit_hash": "abc", "commit_message": "Новый пост\nmore"}}}
WORKER = {"id": "api", "modified_on": "2026-01-03T00:00:00Z", "created_on": "2025-01-01T00:00:00Z", "handlers": ["fetch"]}
PROJECT, SCRIPT = "accounts/acc/pages/projects", "accounts/acc/workers/scripts"


def account_site():
    version = lambda number, namespace: {  # noqa: E731
        "id": f"v{number}", "number": number, "metadata": {"author_email": "a@b.c"},
        "resources": {"script": {"handlers": ["fetch"]}, "script_runtime": {"compatibility_date": f"2026-01-0{number}"},
                      "bindings": [{"name": "KV", "type": "kv_namespace", "namespace_id": namespace},
                                   {"name": "MODE", "type": "plain_text", "text": "hidden-value"}]}}
    return cloudflare(**{
        f"GET__{PROJECT}": [PAGE], f"GET__{PROJECT}/blog": PAGE, f"GET__{PROJECT}/blog/deployments": [DEPLOYMENT],
        f"GET__{PROJECT}/blog/deployments/d1234567890": DEPLOYMENT,
        f"GET__{PROJECT}/blog/deployments/d1234567890/history/logs": {"data": [{"line": "npm run build"}, {"line": "```\nошибка"}]},
        f"GET__{PROJECT}/blog/domains": [{"name": "blog.ex.com", "status": "active"}],
        f"GET__{SCRIPT}": [WORKER, {"id": "zeta", "modified_on": "2026-01-01T00:00:00Z", "created_on": "2026-01-01T00:00:00Z"}],
        f"GET__{SCRIPT}/api/deployments": {"deployments": [{"id": "w1", "created_on": "2026-01-03T00:00:00Z", "versions": [{"version_id": "v2", "percentage": 100}]}]},
        f"GET__{SCRIPT}/api/versions": {"items": [version(2, "n2"), version(1, "n1")]},
        f"GET__{SCRIPT}/api/versions/v2": version(2, "n2"), f"GET__{SCRIPT}/api/versions/v1": version(1, "n1")})


def test_cloudflare_pages(data):
    with cloud(data, account_site()) as port:
        session, view = port.open("view-pages", preferences=CF)
        press(port, session, view, "Open Repository", "blog")
        assert port.calls[-1] == ("host.shell.open", {"target": "https://github.com/acme/blog"})
        view = press(port, session, view, "Show Details", "blog")
        assert "- blog.ex.com" in markdown(view), view
        domains = press(port, session, view, "Show Domains")
        assert titles(domains) == ["blog.ex.com"], domains
        view = press(port, session, back(port, session, domains), "Show Deployments")
        view = press(port, session, view, "Show Details", "Новый пост")
        assert "- Build: failure (1 min 5 s)" in markdown(view) and labels(view["root"])["Status"] == "Failure", view
        view = press(port, session, view, "Show Build Log")
        assert props(view)["markdown"].startswith("````\nnpm run build"), props(view)["markdown"]


def test_cloudflare_deployments(data):
    with cloud(data, account_site()) as port:
        session, view = port.open("view-deployments", preferences=CF)
        assert titles(view) == ["1 sources could not be read", "Deployment w1", "Новый пост"], titles(view)
        view = choose(port, session, view, "Pages")
        assert titles(view)[1:] == ["Новый пост"], titles(view)
        press(port, session, view, "Open Site", "Новый пост")
        assert port.calls[-1] == ("host.shell.open", {"target": "https://d1.blog.pages.dev/"})


def test_cloudflare_members_and_audit_log(data):
    member = {"status": "accepted", "user": {"email": "анна@ex.com", "first_name": "Анна", "last_name": "К"}, "roles": [{"name": "Admin"}]}
    log = lambda name, result: {"id": name, "action": {"type": "create", "description": name, "result": result, "time": "2026-01-02T00:00:00Z"},  # noqa: E731
                                "actor": {"email": "a@b.c", "ip_address": "192.0.2.4"}, "account": {"id": "acc", "name": "Acme"}}
    site = cloudflare(**{"GET__accounts/acc/members": [member], "GET__accounts/acc/logs/audit": [log("Added a record", "success"), log("Tried a thing", "failure")]})
    with cloud(data, site) as port:
        session, view = port.open("view-members", preferences=CF)
        assert row(view, "анна@ex.com")["subtitle"] == "Анна К", view
        press(port, session, view, "Copy Email")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "анна@ex.com"})
        session, view = port.open("view-audit-logs", preferences=CF)
        assert titles(view) == ["Added a record", "Tried a thing"], titles(view)
        view = choose(port, session, view, "failure")
        assert titles(view) == ["Tried a thing"], titles(view)
        press(port, session, view, "Copy IP Address")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "192.0.2.4"})


def test_cloudflare_workers_and_routes(data):
    site = account_site()
    site.table["GET zones/z1/workers/routes"] = [{"id": "x", "pattern": "ex.com/*", "script": "api"}, {"id": "y", "pattern": "off.ex.com/*"}]
    with cloud(data, site) as port:
        session, view = port.open("view-workers", preferences=CF)
        assert titles(view) == ["api", "zeta"], titles(view)
        view = choose(port, session, view, "name-desc")
        assert titles(view) == ["zeta", "api"], titles(view)
        versions = press(port, session, view, "Show Versions", "api")
        assert titles(versions) == ["Version 2", "Version 1"], titles(versions)
        view = press(port, session, versions, "Compare With Previous", "Version 2")
        assert "Added: KV: kv_namespace (n2)" in markdown(view) and "2026-01-01 → 2026-01-02" in markdown(view), view
        assert "hidden-value" not in json.dumps(port.replies), "Values of bindings can be secrets"
        session, view = port.open("view-worker-routes", preferences=CF)
        view = press(port, session, view, "Show Worker Routes", "ex.com")
        assert titles(view) == ["ex.com/*", "off.ex.com/*"], titles(view)
        press(port, session, view, "Copy Worker Name", "ex.com/*")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "api"})


# --- Laravel Forge --------------------------------------------------------------------------

LF_TOKEN = "lf-secret-0451"
LF = {"laravel_forge_api_token": LF_TOKEN}
SERVER, SHOP = "orgs/acme/servers/11", "orgs/acme/servers/11/sites/21"


def forge():
    of = lambda number: {"relationships": {"server": {"data": {"id": number}}}}  # noqa: E731
    server = lambda number, name: {"id": number, "attributes": {  # noqa: E731
        "name": name, "ip_address": f"203.0.113.{number}", "ssh_port": 22, "provider": "hetzner", "php_version": "php83", "database_type": "mysql8"}}
    shop = {"id": "21", **of("11"), "attributes": {
        "name": "example.com", "user": "shop", "aliases": ["магазин.рф"], "php_version": "php83", "deployment_status": None,
        "deployment_url": "https://forge.laravel.com/hook/1", "repository": {"url": "https://github.com/a/b", "branch": "main"}}}
    data = lambda rows: {"data": rows, "meta": {"next_cursor": None}}  # noqa: E731

    def servers(query, _):
        if "page[cursor]" in query:
            return data([server("12", "beta")])
        return {"data": [server("11", "alpha")], "meta": {"next_cursor": "c2"}}

    run_ = {"id": "31", "attributes": {"status": "failed", "started_at": "2026-01-02T00:00:00Z", "ended_at": "2026-01-02T00:00:09Z",
                                       "commit": {"message": "Оплата\nmore", "hash": "abc", "author": "Ann"}}}
    text = lambda key, value: {"data": {"id": "1", "attributes": {key: value}}}  # noqa: E731
    site = Site("forge.laravel.com/api/", {
        "GET orgs": data([{"id": "1", "attributes": {"slug": "acme"}}]),
        "GET orgs/acme/servers": servers,
        "GET sites": data([shop]), "GET orgs/acme/sites": lambda *_: data([shop]),
        f"GET {SERVER}/sites": lambda *_: data([shop]),
        f"GET {SHOP}/deployments": data([run_]), f"GET {SHOP}/deployments/31/log": text("output", "step 1\n```\nошибка"),
        f"GET {SHOP}/environment": text("content", "APP_NAME=Shop"),
        f"GET {SERVER}/events": data([{"id": "41", "attributes": {"description": "Installed PHP", "ran_as": "root"}}]),
        f"GET {SERVER}/events/41/output": text("output", ""),
        f"POST {SHOP}/deployments": {}, f"POST {SERVER}/actions": {}, f"POST {SERVER}/services/php/actions": {}, f"POST {SERVER}/services/mysql/actions": {},
        "HEAD example.com/": (200, ""),
    }, lambda key, headers: headers.get("authorization") == (None if key == "example.com/" else f"Bearer {LF_TOKEN}"))
    site.shop = shop["attributes"]
    return site


def test_forge_recovers_and_needs_setup(data):
    site = forge()
    with drive(data, "laravel-forge", site, [LF_TOKEN]) as port:
        needs_setup(port, "index", "Connect Laravel Forge")
        assert site.asked == []
        port.open("check-deploy-status", error="Create an API token")
        session, view = port.open("index", preferences={**LF, "laravel_forge_api_token_two": "wrong-token"})
        assert titles(view) == ["One account could not be read", "alpha", "beta"], titles(view)
        port.dispose(session)
        site.down = 503
        session, view = port.open("index", preferences={"laravel_forge_api_token_two": LF_TOKEN})
        assert "503" in markdown(view), view
        site.down = 401
        view = press(port, session, view, "Try Again")
        assert "Forge Refused the Token" in markdown(view), view
        site.down = None
        assert "alpha" in titles(press(port, session, view, "Try Again"))


def test_forge_servers_and_sites(data):
    site = forge()
    with drive(data, "laravel-forge", site, [LF_TOKEN]) as port:
        session, view = port.open("index", preferences=LF)
        assert titles(view) == ["alpha", "beta"] and "магазин.рф" in row(view, "alpha")["keywords"], view
        press(port, session, view, "Open SSH Connection", "alpha")
        assert port.calls[-1] == ("host.shell.open", {"target": "ssh://forge@203.0.113.11"}), port.calls[-1]
        view, sent = guarded(port, site, session, view, "Reboot Server", "alpha", named=["alpha (203.0.113.11)"])
        assert sent == ("POST", f"{SERVER}/actions", {"action": "reboot"}), sent

        view = press(port, session, view, "Show Server", "alpha")
        view, sent = guarded(port, site, session, view, "Reload PHP", "PHP", named=["PHP on alpha"])
        assert sent == ("POST", f"{SERVER}/services/php/actions", {"action": "reload", "version": "php83"}), sent
        view, sent = guarded(port, site, session, view, "Stop Database", "Database", named=["Database on alpha"])
        assert sent == ("POST", f"{SERVER}/services/mysql/actions", {"action": "stop"}), sent
        events = press(port, session, view, "Show Events", "Server Events")
        output = press(port, session, events, "Show Output", "Installed PHP")
        assert "It is empty." in markdown(output), output
        view = back(port, session, back(port, session, output))

        view = press(port, session, view, "Show Site", "example.com")
        assert {"text": "Online"} in row(view, "Open Site")["accessories"], view
        view, sent = guarded(port, site, session, view, "Deploy Now", "Deploy Now", named=["example.com on alpha"])
        assert sent == ("POST", f"{SHOP}/deployments", None), sent
        assert "forge.laravel.com/hook" not in json.dumps(view), "The webhook can deploy the site"
        press(port, session, view, "Copy Deployment Webhook")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "https://forge.laravel.com/hook/1"})
        env = press(port, session, view, "Show .env File")
        assert "APP_NAME=Shop" in markdown(env), env
        runs = press(port, session, back(port, session, env), "Show Deployments")
        assert {"text": "9 s"} in row(runs, "Оплата")["accessories"], runs
        log = press(port, session, runs, "Show Log", "Оплата")
        assert props(log)["markdown"].startswith("````\nstep 1"), log


def test_forge_server_argument(data):
    site = forge()
    with drive(data, "laravel-forge", site, [LF_TOKEN]) as port:
        _, view = port.open("index", preferences=LF, arguments={"server": " МАГАЗИН "})
        assert view["title"] == "alpha" and row(view, "example.com"), view
        _, view = port.open("index", preferences=LF, arguments={"server": "none"})
        assert "No Matching Server: none" in toast(view, "failure") and titles(view) == ["alpha", "beta"], view


def test_forge_deploy_status(data):
    site = forge()
    with drive(data, "laravel-forge", site, [LF_TOKEN], effects=TRAY) as port:
        _, reply = port.open("check-deploy-status", preferences=LF)
        assert reply["mode"] == "no-view", reply
        assert menus(port)[-1]["title"] == "" and menus(port)[-1]["items"][0]["title"] == "Nothing Is Being Deployed", menus(port)
        assert any(i.get("commandName") == "index" for i in menus(port)[-1]["items"]), menus(port)
        site.shop["deployment_status"] = "Deploying"
        click(port, "Refresh Now")
        notes = [p["body"] for m, p in port.calls if m == "host.notifications.show"]
        assert notes == ["Deploying example.com"] and menus(port)[-1]["title"] == "1", port.calls
        click(port, "example.com (deploying)")
        assert port.calls[-1] == ("host.shell.open", {"target": "https://forge.laravel.com/servers/11/sites/21"}), port.calls[-1]
        site.shop["deployment_status"] = "failed"
        click(port, "Refresh Now")
        assert "example.com (failed)" in [i["title"] for i in menus(port)[-1]["items"]], menus(port)[-1]
        site.down = 500
        click(port, "Refresh Now")
        assert "having problems" in menus(port)[-1]["items"][0]["title"], menus(port)[-1]
        click(port, "Remove This Item")
        assert ("host.background.release", {"key": "check-deploy-status"}) in port.calls
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "check-deploy-status"}), port.calls[-1]
        assert site.writes == []


# --- Proxmox --------------------------------------------------------------------------------

PVE_SECRET = "pve-secret-0451"
PVE = {"serverUrl": "http://pve.local:8006", "tokenId": "root@pam!t", "tokenSecret": PVE_SECRET}


def proxmox():
    machines = [
        {"id": "qemu/100", "type": "qemu", "vmid": 100, "name": "база", "node": "n1", "status": "running", "cpu": 0.256, "maxcpu": 4, "mem": 1024, "maxmem": 2048, "maxdisk": 4096, "uptime": 3660},
        {"id": "lxc/101", "type": "lxc", "vmid": 101, "name": "web", "node": "n1", "status": "stopped", "maxcpu": 1, "maxmem": 2048, "maxdisk": 4096},
        {"id": "qemu/102", "type": "qemu", "vmid": 102, "name": "template", "node": "n1", "status": "stopped", "template": 1},
    ]
    storage = [{"id": "storage/n1/local", "type": "storage", "storage": "local", "node": "n1", "status": "available", "plugintype": "dir",
                "disk": 512, "maxdisk": 1024, "shared": 0, "content": "iso,backup"}]
    site = Site("pve.local/api2/json/", {
        "GET cluster/resources": lambda query, _: {"data": machines if query["type"] == "vm" else storage},
        "GET version": {"data": {"version": "9.0"}},
        "GET nodes/n1/storage/local/status": {"data": {"total": 1024, "used": 512, "avail": 512, "active": 1, "enabled": 1}},
        "GET nodes/n1/storage/local/content": {"data": [{"volid": "local:iso/дебиан.iso", "content": "iso", "size": 2048, "ctime": 1700000000}]},
        "POST nodes/n1/qemu/100/status/stop": {"data": "UPID"}, "POST nodes/n1/qemu/100/status/reboot": {"data": "UPID"},
        "POST nodes/n1/lxc/101/status/start": {"data": "UPID"},
    }, lambda _, headers: headers.get("authorization", "").startswith("PVEAPIToken=root@pam!t=pve-secret-"))
    site.machines = machines
    return site


def test_proxmox_machines(data):
    site = proxmox()
    with drive(data, "proxmox", site, [PVE_SECRET]) as port:
        session, view = port.open("index", preferences=PVE)
        assert titles(view) == ["база", "web"], "Templates are left out"
        assert view["refreshMs"] == 5000
        aside = next(n for n in view["root"]["children"] if n["props"]["title"] == "база")["children"][0]
        assert labels(aside)["CPU"] == "25.6% of 4 cores" and labels(aside)["Uptime"] == "1 h 1 min", labels(aside)
        press(port, session, view, "Open Dashboard", "база")
        assert port.calls[-1][1]["target"] == "http://pve.local:8006/#v1:0:=qemu/100", port.calls[-1]
        view, sent = guarded(port, site, session, view, "Stop", "база", named=["база (100) on pve.local", "power"])
        assert sent == ("POST", "nodes/n1/qemu/100/status/stop", None), sent
        view, sent = guarded(port, site, session, view, "Reboot", "база", named=["база (100) on pve.local"])
        assert sent[1].endswith("/100/status/reboot"), sent
        # Starting needs no question, but it is also sent only once.
        count, questions = len(site.writes), len(port.calls)
        view = press(port, session, view, "Start", "web")
        assert site.writes[count:] == [("POST", "nodes/n1/lxc/101/status/start", None)] and len(port.calls) == questions
        view = choose(port, session, view, "lxc")
        assert titles(view) == ["web"], titles(view)


def test_proxmox_recovers_and_needs_setup(data):
    site = proxmox()
    with drive(data, "proxmox", site, [PVE_SECRET]) as port:
        needs_setup(port, "index", "Connect a Proxmox Server")
        assert site.asked == []
        site.down = 503
        session, view = port.open("index", preferences=PVE)
        assert titles(view) == ["pve.local did not answer"] and "503" in items(view)[0]["subtitle"], view
        site.down = 401
        view = press(port, session, view, "Refresh")
        assert "refused the API token" in items(view)[0]["subtitle"], view
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["база", "web"]


def test_proxmox_storage(data):
    with drive(data, "proxmox", proxmox(), [PVE_SECRET]) as port:
        session, view = port.open("storage", preferences=PVE)
        aside = view["root"]["children"][0]["children"][0]
        assert labels(aside)["Used"] == "512 B of 1.0 KB (50.0%)" and labels(aside)["Content"] == "backup, iso", labels(aside)
        details = press(port, session, view, "Show Details", "local")
        assert labels(details["root"])["Available"] == "512 B", details
        content = press(port, session, details, "Show Content")
        press(port, session, content, "Copy Volume ID", "local:iso/дебиан.iso")
        assert port.calls[-1] == ("host.clipboard.write", {"text": "local:iso/дебиан.iso"})


def test_proxmox_servers(data):
    site, second = proxmox(), "pve-secret-two"
    site.table |= {"GET pve2.local/api2/json/version": {"data": {"version": "8.4"}},
                   "GET pve2.local/api2/json/cluster/resources": (500, {"message": "нет кворума"})}
    with drive(data, "proxmox", site, [PVE_SECRET, second]) as port:
        session, view = port.open("manage-servers", preferences=PVE)
        assert titles(view) == ["pve.local"], view
        assert "Remove Server" not in [a["title"] for a in view["actions"]], "It comes from the settings"
        view = press(port, session, view, "Check Connection", "pve.local")
        assert "runs Proxmox VE 9.0" in toast(view), view
        form = press(port, session, view, "Add Server", "pve.local")
        values = {"url": "pve2.local", "token": "root@pam!t", "tokenSecret": second, "title": "Второй"}
        form = press(port, session, form, "Add Server", **values)
        assert "full address" in fields(form)["url"]["error"] and fields(form)["tokenSecret"]["defaultValue"] == "", form
        values["url"] = "http://pve2.local:8006"
        # A server that cannot be reached now can still be saved, but only on purpose.
        site.down, port.say["response"] = 500, 0
        assert press(port, session, form, "Add Server", **values)["mode"] == "unchanged"
        site.down, port.say["response"] = None, 1
        view = press(port, session, form, "Add Server", **values)
        assert "Server Added: Второй" in toast(view) and titles(view) == ["pve.local", "Второй"], view
        # Editing without a new secret keeps the saved one.
        form = press(port, session, view, "Edit Server", "Второй")
        view = press(port, session, form, "Save Server", **{**values, "tokenSecret": "", "title": "Backup"})
        assert titles(view) == ["pve.local", "Backup"], view
        view = press(port, session, view, "Check Connection", "Backup")
        assert "runs Proxmox VE 8.4" in toast(view), view

        _, machines = port.open("index", preferences=PVE)
        assert titles(machines) == ["Backup did not answer", "база", "web"] and items(machines)[0]["subtitle"] == "нет кворума", machines

        port.say["response"] = 0
        assert press(port, session, view, "Remove Server", "Backup")["mode"] == "unchanged"
        port.say["response"] = 1
        view = press(port, session, view, "Remove Server", "Backup")
        assert titles(view) == ["pve.local"] and site.writes == [], view


def test_proxmox_rejects_unknown_certificates(data):
    """A certificate nobody vouches for: no request, and so no token, may reach the server."""
    pair = Path(sys.base_prefix) / "Lib/test/certdata/keycert.pem"
    if MAC:  # Python from Homebrew comes without it.
        key, pair = data / "key.pem", data / "pair.pem"
        subprocess.run(["/usr/bin/openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
                        "-subj", "/CN=localhost", "-keyout", str(key), "-out", str(pair)], check=True, capture_output=True)
        pair.write_bytes(key.read_bytes() + pair.read_bytes())
    assert pair.is_file(), f"This test needs the certificate that comes with Python: {pair}"
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append(self.path)
            self.send_response(200)
            self.send_header("Content-Length", "2")
            self.end_headers()
            self.wfile.write(b"{}")

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.handle_error = lambda *_: None
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(pair)
    server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        careless = http.client.HTTPSConnection("127.0.0.1", server.server_port, context=ssl._create_unverified_context(), timeout=10)
        careless.request("GET", "/works")
        assert careless.getresponse().read() == b"{}" and seen == ["/works"], "The server itself must work"
        careless.close()
        with Port(BINS, LANE, "proxmox", data, {}) as port:
            _, view = port.open("index", preferences={**PVE, "serverUrl": f"https://localhost:{server.server_port}"})
            assert titles(view) == ["localhost did not answer"], view
            assert "pve-root-ca.pem" in items(view)[0]["subtitle"], view
        assert seen == ["/works"], seen
    finally:
        server.shutdown()
        server.server_close()


# --- UploadThing ----------------------------------------------------------------------------

UT_KEY = "sk_live_secret0451"
UT_TOKEN = base64.b64encode(json.dumps({"apiKey": UT_KEY, "appId": "app", "regions": ["sea1"]}).encode()).decode()
UT = {"token": f"UPLOADTHING_TOKEN='{UT_TOKEN}'"}


def uploadthing():
    def prepare(_, body):
        name = json.loads(body)["fileName"]
        if "bad" in name:
            return 400, {"error": "File type not allowed"}
        return {"key": f"k-{name}", "url": "https://sea1.ingest.uploadthing.com/put?signature=x"}

    listed = [{"key": "k1", "name": "отчёт 📄.pdf", "status": "Uploaded", "size": 2048, "uploadedAt": 1767225600000},
              {"key": "k2", "name": "broken.png", "status": "Failed", "size": 1, "uploadedAt": 1767225600000}]

    def files(_, body):
        offset = json.loads(body)["offset"]
        return {"hasMore": True, "files": listed} if offset == 0 else {"hasMore": False, "files": [
            {"key": "k3", "name": "third.txt", "status": "Uploaded", "size": 1, "uploadedAt": 1767225600000}]}

    def allowed(key, headers):
        # The signed upload address must not get the API key.
        return headers.get("x-uploadthing-api-key") == (None if key.startswith("sea1.") else UT_KEY)

    site = Site("api.uploadthing.com/", {
        "POST v7/getAppInfo": {"appId": "app", "defaultACL": "private", "allowACLOverride": True},
        "POST v7/prepareUpload": prepare,
        "PUT sea1.ingest.uploadthing.com/put": {},
        "POST v6/listFiles": files,
        "POST v6/requestFileAccess": lambda _, body: {"ufsUrl": f"https://app.ufs.sh/f/{json.loads(body)['fileKey']}?sig=1"},
        "POST v6/deleteFiles": {"success": True, "deletedCount": 1},
    }, allowed, reads=("v7/getAppInfo", "v6/listFiles", "v6/requestFileAccess"))
    return site


def uploads(data, site, **options):
    return drive(data / "store", "uploadthing", site, [UT_KEY, UT_TOKEN], **options)


def test_uploadthing_upload_files(data):
    good, bad = data / "отчёт 📄.txt", data / "bad.exe"
    good.write_text("file body", encoding="utf-8")
    bad.write_text("x")
    site = uploadthing()
    with uploads(data, site) as port:
        session, form = port.open("upload-files", preferences=UT)
        assert [a["title"] for a in form["actions"]] == ["Upload Files (Private)", "Upload Files (Public)"], form["actions"]
        empty = press(port, session, form, "Upload Files (Private)", files=[])
        assert fields(empty)["files"]["error"] == "Choose at least one file" and site.writes == [], empty
        chosen = [str(good), str(bad), str(data / "missing.txt")]
        port.say["response"] = 0
        assert press(port, session, empty, "Upload Files (Public)", files=chosen)["mode"] == "unchanged" and site.writes == []
        question = port.calls[-1][1]
        assert "Upload 3 files" in question["title"] and "public" in question["title"] and good.name in question["message"], question
        port.say["response"] = 1
        view = press(port, session, empty, "Upload Files (Public)", files=chosen)
        assert titles(view, "Grid.Item") == [good.name], view
        said = toast(view, "failure")
        assert "bad.exe: File type not allowed" in said and "missing.txt: the file cannot be read" in said, said
        puts = [w for w in site.writes if w[0] == "PUT"]
        assert len(puts) == 1 and b"file body" in puts[0][2] and b'name="file"' in puts[0][2], puts
        prepared = next(w[2] for w in site.writes if w[0] == "POST" and w[2]["fileName"] == good.name)
        assert (prepared["fileSize"], prepared["fileType"], prepared["acl"]) == (9, "text/plain", "public-read"), prepared
        press(port, session, view, "Copy URL")
        assert port.calls[-1][1]["text"].startswith("https://app.ufs.sh/f/k-"), port.calls[-1]

        # A failed upload is not repeated.
        site.table["PUT sea1.ingest.uploadthing.com/put"] = (503, "down")
        view, count = back(port, session, view), len(site.writes)
        failed = press(port, session, view, "Upload Files (Private)", files=[str(good)])
        assert "Upload Failed" in toast(failed, "failure") and [w[0] for w in site.writes[count:]] == ["POST", "PUT"], site.writes[count:]


def test_uploadthing_clipboard(data):
    copied = data / "копия.txt"
    copied.write_text("copied", encoding="utf-8")
    site = uploadthing()
    with uploads(data, site, env={"TEZBAR_PORT_FIXTURE_CLIPBOARD_FILES": str(copied)}) as port:
        session, form = port.open("upload-from-clipboard", preferences=UT)
        assert fields(form)["files"]["defaultValue"] == [str(copied)] and "1 copied file" in json.dumps(form), form
        view = press(port, session, form, "Upload Files (Private)", files=[str(copied)])
        assert titles(view, "Grid.Item") == ["копия.txt"], view
    with uploads(data, site, env={"TEZBAR_PORT_FIXTURE_CLIPBOARD_FILES": ""}) as port:
        _, form = port.open("upload-from-clipboard", preferences=UT)
        assert "No copied files were found" in json.dumps(form) and not fields(form)["files"]["defaultValue"], form


def test_uploadthing_list_files(data):
    site = uploadthing()
    with uploads(data, site) as port:
        needs_setup(port, "list-files", "Connect UploadThing")
        session, view = port.open("list-files", preferences={"token": "sk_live_old"})
        assert "This Token Cannot Be Used" in markdown(view) and site.asked == [], view
        port.dispose(session)
        fails_and_recovers(port, site, "list-files", UT, "отчёт 📄.pdf")

        session, view = port.open("list-files", preferences=UT)
        name = "отчёт 📄.pdf"
        assert row(view, name)["accessories"][0] == {"text": "2.0 KB"}, view
        press(port, session, view, "Open in Browser", name)
        assert port.calls[-1] == ("host.shell.open", {"target": "https://app.ufs.sh/f/k1?sig=1"})
        assert row(view, name)["actionIds"][0] == action(view, "Open in Browser", row(view, name))
        view = choose(port, session, view, "Failed")
        assert titles(view) == ["broken.png"], titles(view)
        view = choose(port, session, view, "")
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view) == [name, "broken.png", "third.txt"], titles(view)
        view, sent = guarded(port, site, session, view, "Delete File", name, named=[name])
        assert sent == ("POST", "v6/deleteFiles", {"fileKeys": ["k1"]}) and titles(view) == ["broken.png", "third.txt"], sent
        site.table["POST v6/deleteFiles"] = {"success": True, "deletedCount": 0}
        view = press(port, session, view, "Delete File", "third.txt")
        assert "Not Deleted" in toast(view, "failure") and "third.txt" in titles(view), view
        port.dispose(session)
        session, view = port.open("list-files", preferences={**UT, "defaultAction": "copy"})
        assert row(view, name)["actionIds"][0] == action(view, "Copy URL", row(view, name))
        press(port, session, view, "Copy URL", name)
        assert port.calls[-1] == ("host.clipboard.write", {"text": "https://app.ufs.sh/f/k1?sig=1"})


if __name__ == "__main__":
    run(globals())
