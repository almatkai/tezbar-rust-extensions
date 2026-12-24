"""Protocol tests for the data-services lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a real account or cluster.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import ssl
import subprocess
import sys
from threading import Thread
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]


def later(**time):
    return datetime.now(timezone.utc) + timedelta(**time)


# --- a fake service -------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path", with `prefix` left out. An answer is JSON data, a
    finished (status, body), or a function of the query and the body."""

    def __init__(self, prefix, table, allowed=lambda key, headers: True, reads=()):
        self.prefix, self.table, self.allowed, self.reads = prefix, table, allowed, reads
        self.down = self.stuck = None  # a status for every request, or only for changes
        self.writes, self.asked = [], []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{host}{unquote(path)}".removeprefix(self.prefix)
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        change = method not in ("GET", "HEAD") and key not in self.reads
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body
        (self.writes if change else self.asked).append((method, key, sent if change else query))
        status = self.down or (self.stuck if change else None)
        if status:
            return status, "down"
        if not self.allowed(key, headers):
            return 401, {"message": "who are you"}
        answer = self.table.get(f"{method} {key}")
        if callable(answer):
            answer = answer(query, sent)
        if answer is None:
            return 404, {"message": f"no {method} {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)


@contextmanager
def drive(data, slug, site, secrets=(), effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret
    may be in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": say, **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
        port.say, port.latest, replies, inner = say, {}, [], port.request

        def request(*args, **params):
            reply = inner(*args, **params)
            replies.append(reply)
            if isinstance(reply, dict) and "root" in reply:
                port.latest[params["sessionId"]] = reply
            return reply

        port.request = request
        yield port
        shown = json.dumps([replies, port.calls, port.events], ensure_ascii=False)
        stored = b"".join(f.read_bytes() for f in Path(data).rglob("*") if f.is_file())
        for secret in secrets:
            assert secret not in shown, "A secret is visible"
            assert secret.encode() not in stored, "A secret is stored in plain text"


def props(view):
    return view["root"]["props"]


def markdown(view):
    return props(view)["markdown"].replace("\\", "")


def shown(view):
    return json.dumps(view["root"], ensure_ascii=False).replace("\\", "")


def row(view, title):
    found = [p for p in items(view) if p["title"] == title]
    assert found, f"No {title!r} in {titles(view)}"
    return found[0]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def aside(view, title):
    """The labels in the side panel of a row."""
    nodes = [view["root"]]
    while nodes:
        node = nodes.pop()
        if node["type"] == "List.Item" and node["props"]["title"] == title:
            labels = node["children"][0]["metadata"]["children"]
            return {n["props"]["title"]: n["props"]["text"] for n in labels}
        nodes.extend(node.get("children") or [])
    raise AssertionError(f"No {title!r}")


def toast(view, style="success"):
    effect = view["effects"][0]
    assert effect["style"] == style, effect
    return f"{effect['title']}: {effect.get('message')}"


def press(port, session, view, title, item=None, /, **values):
    """Runs an action of what the session shows now; the ids of an older `view` are gone."""
    view = port.latest.get(session, view)
    return port.act(session, action(view, title, row(view, item) if item else None), **values)


def choose(port, session, view, value):
    """Picks `value` in the dropdown of the search bar."""
    dropdown = props(port.latest.get(session, view))["searchBarAccessory"]
    assert value in [o["props"]["value"] for o in dropdown["children"]], dropdown
    return port.act(session, dropdown["props"]["actionId"], value=value)


def back(port, session):
    return port.act(session, props(port.latest[session])["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def said(port, method="host.clipboard.write"):
    assert port.calls[-1][0] == method, port.calls[-1]
    return port.calls[-1][1]


def opened(port):
    return said(port, "host.shell.open")["target"]


def refused(port, site, session, view, title, item=None, /, **values):
    """Saying no sends nothing."""
    count, port.say["response"] = len(site.writes), 0
    assert press(port, session, view, title, item, **values)["mode"] == "unchanged"
    said(port, "host.dialog.confirm")
    assert len(site.writes) == count, site.writes
    port.say["response"] = 1


def fails_and_recovers(port, site, command, preferences, good, arguments=None):
    """Server trouble is retried, then shown; so is a refused key. "Try Again" recovers."""
    site.down, before = 503, len(site.asked)
    session, view = port.open(command, preferences=preferences, arguments=arguments)
    assert "503" in shown(view), view
    assert len(site.asked) - before == 3, site.asked[before:]
    site.down, before = 401, len(site.asked)
    view = press(port, session, view, "Try Again")
    assert len(site.asked) - before == 1, "A refused key must not be sent again"
    press(port, session, view, "Open Settings")
    said(port, "host.settings.open")
    site.down = None
    view = press(port, session, view, "Try Again")
    assert good in shown(view), view
    port.dispose(session)


def needs_setup(port, command, words):
    session, view = port.open(command)
    assert words in shown(view), view
    press(port, session, view, "Open Settings")
    said(port, "host.settings.open")
    port.dispose(session)


# --- PostHog --------------------------------------------------------------------------------

PH_KEY = "phx_secret0451"
PH = {"personalAPIKey": PH_KEY, "defaultProjectId": "2"}


def posthog():
    flags = [{"id": 7, "key": "new-cart", "name": "Корзина 🛒", "active": True}, {"id": 8, "key": "old", "name": "", "active": False}]
    second = "https://us.posthog.com/api/projects/2/persons/?page=2"

    def persons(query, _):
        if "page" in query:
            return {"results": [{"id": 2, "name": "Second", "distinct_ids": ["d2"]}], "next": None}
        assert query["search"] in ("ann", "bob"), query
        return {"results": [{"id": 1, "name": "Ann", "distinct_ids": ["x", "ann/1"], "properties": {"email": "ann@example.com"}}], "next": second}

    return Site("us.posthog.com/api/projects/", {
        "GET ": {"results": [{"id": 1, "name": "Main", "slack_incoming_webhook": "https://hooks.example/hook0451"}, {"id": 2, "name": "Side"}], "next": None},
        "GET 1/": {"id": 1, "name": "Main", "timezone": "Asia/Almaty", "slack_incoming_webhook": "https://hooks.example/hook0451"},
        "GET 2/feature_flags/": {"results": flags, "next": None},
        "GET 1/feature_flags/": {"results": [], "next": None},
        "GET 2/cohorts/": {"results": [{"id": 3, "name": "Buyers", "count": 12, "description": "Paid once"}], "next": None},
        "GET 2/dashboards/": {"results": [{"id": 4, "name": "Sales", "pinned": True}], "next": None},
        "GET 2/persons/": persons,
    }, lambda _, headers: headers.get("authorization") == f"Bearer {PH_KEY}")


def test_posthog(data):
    site = posthog()
    with drive(data, "posthog", site, [PH_KEY, "hook0451"]) as port:
        needs_setup(port, "feature-flags", "Add Your PostHog Key")
        _, view = port.open("feature-flags", preferences={"personalAPIKey": "phc_x"})
        assert "This Is a Project Key" in shown(view) and not site.asked, view
        fails_and_recovers(port, site, "feature-flags", PH, "new-cart")

        session, view = port.open("feature-flags", preferences=PH)
        assert titles(view) == ["new-cart", "old"], view
        press(port, session, view, "Open in PostHog", "new-cart")
        assert opened(port) == "https://us.posthog.com/project/2/feature_flags/7"
        press(port, session, view, "Copy Name", "new-cart")
        assert said(port) == {"text": "new-cart"}
        assert titles(port.search(session, "корзина")) == ["new-cart"]
        view = choose(port, session, view, "1")
        assert "No Feature Flags Found" in shown(view), view

        session, view = port.open("cohorts", preferences=PH)
        assert aside(view, "Buyers")["Persons"] == "12", view
        press(port, session, view, "Copy URL", "Buyers")
        assert said(port)["text"] == "https://us.posthog.com/project/2/cohorts/3"
        session, view = port.open("dashboards", preferences=PH)
        press(port, session, view, "Open in PostHog", "Sales")
        assert opened(port) == "https://us.posthog.com/project/2/dashboard/4"

        session, view = port.open("persons", preferences=PH, arguments={"term": "ann"})
        assert props(view)["searchText"] == "ann" and row(view, "Ann")["subtitle"] == "ann@example.com", view
        press(port, session, view, "Open in PostHog", "Ann")
        assert opened(port) == "https://us.posthog.com/project/2/person/ann%2F1"
        assert titles(more(port, session)) == ["Ann", "Second"]

        session, view = port.open("projects", preferences=PH)
        assert aside(view, "Main")["Time Zone"] == "Asia/Almaty" and aside(view, "Main")["Slack"] == "Connected", view
        press(port, session, view, "Copy Project ID", "Side")
        assert said(port) == {"text": "2"}


# --- One Dollar Stats -----------------------------------------------------------------------

def test_one_dollar_stats(data):
    key = "ods_secret0451"
    prefs = {"api_key": key}
    ranges = []

    def figures(_, body):
        if body["site_id"] == "unknown.com":
            return 400, {"message": "Site does not exist"}
        ranges.append(body["date_range"])
        return {"results": [{"metrics": [12345, 20, 15, 75, 40.4]}]}

    site = Site("api.onedollarstats.com", {"POST /api": figures}, lambda _, h: h.get("x-api-key") == key, reads=("/api",))
    with drive(data, "one-dollar-stats", site, [key]) as port:
        needs_setup(port, "search-websites", "Add Your API Key")
        session, view = port.open("search-websites", preferences=prefs)
        form = press(port, session, view, "Add Website")
        for bad, why in [("", "Enter a domain"), ("unknown.com", "Site does not exist")]:
            assert why in toast(press(port, session, form, "Add Website", domain=bad), "failure")
        view = press(port, session, form, "Add Website", domain="https://Example.com/x")
        assert "Website Added" in toast(view) and titles(view) == ["example.com"], view
        assert aside(view, "example.com") == {"Page Views": "12 345", "Visits": "20", "Visitors": "15", "Visit Duration": "1 min 15 s", "Bounce Rate": "40%"}, view
        view = choose(port, session, view, "7d")
        assert ranges[-2] == "day" and len(ranges[-1]) == 2, ranges
        press(port, session, view, "Open Dashboard", "example.com")
        assert opened(port) == "https://onedollarstats.com/analytics/dashboard/example.com"

        site.down = 503
        view = press(port, session, view, "Refresh")
        assert "503" in aside(view, "example.com")["Problem"], view
        site.down = 401
        view = press(port, session, view, "Refresh")
        assert "Access Was Refused" in shown(view), view
        site.down = None
        view = press(port, session, view, "Try Again")
        assert aside(view, "example.com")["Visitors"] == "15", view

        refused(port, site, session, view, "Remove Website", "example.com")
        view = press(port, session, view, "Remove Website", "example.com")
        assert "Website Removed" in toast(view) and titles(view) == [], view


# --- Phaseo ---------------------------------------------------------------------------------

def test_phaseo(data):
    key = "phaseo_v1_sk_secret0451"
    models = [
        {"id": "acme/новая-1", "name": "Новая 🤖", "organization": {"id": "acme", "name": "Acme"}, "lifecycle": {"released_at": "2026-01-02T00:00:00Z"}, "capabilities": {"endpoints": ["chat"]}},
        {"id": "zeta/old", "name": "Alpha", "organization": {"id": "zeta", "name": "Zeta"}, "lifecycle": {"released_at": "2024-01-02"}, "capabilities": {"endpoints": ["images"]}},
    ]
    site = Site("api.phaseo.app/v1", {"GET /models": lambda *_: {"ok": True, "models": models, "total": len(models)}},
                lambda _, h: h.get("authorization") == f"Bearer {key}")
    with drive(data, "phaseo", site, [key]) as port:
        needs_setup(port, "models", "Add Your Phaseo API Key")
        fails_and_recovers(port, site, "models", {"apiKey": key}, "Новая")
        count = len(site.asked)
        session, view = port.open("models", preferences={"apiKey": key})
        assert titles(view) == ["Новая 🤖", "Alpha"] and len(site.asked) == count, "The saved list must be used"
        assert titles(choose(port, session, view, "name")) == ["Alpha", "Новая 🤖"]
        view = port.search(session, "IMAGES")
        assert titles(view) == ["Alpha"], view
        press(port, session, view, "Open Model Page", "Alpha")
        assert opened(port) == "https://phaseo.app/models/zeta/old"
        press(port, session, view, "Copy Model ID", "Alpha")
        assert said(port) == {"text": "zeta/old"}
        assert "No Models Found" in shown(port.search(session, "nothing"))
        models.pop()
        port.search(session, "")
        assert titles(press(port, session, view, "Refresh Models")) == ["Новая 🤖"] and len(site.asked) == count + 1


# --- PDSls ----------------------------------------------------------------------------------

DID = "did:plc:" + "a2" * 12


def pdsls():
    def dns(query, _):
        known = {"_atproto.ann.example.com": f'"did={DID}"', "_lexicon.feed.bsky.app": f'"did={DID}"'}
        found = known.get(query["name"])
        return {"Status": 0, "Answer": [{"type": 16, "data": found}] if found else []}

    doc = {"id": DID, "alsoKnownAs": ["at://ann.example.com"], "verificationMethod": [{"id": f"{DID}#atproto", "publicKeyMultibase": "zKey"}],
           "service": [{"id": "#atproto_pds", "type": "AtprotoPersonalDataServer", "serviceEndpoint": "https://pds.example.com"}]}

    def operation(handle, prev):
        return {"type": "plc_operation", "prev": prev, "alsoKnownAs": [f"at://{handle}"], "rotationKeys": ["did:key:r"], "verificationMethods": {"atproto": "did:key:v"},
                "services": {"atproto_pds": {"type": "AtprotoPersonalDataServer", "endpoint": "https://pds.example.com"}}}

    log = [{"did": DID, "cid": f"cid{i}", "nullified": False, "createdAt": f"2025-0{i + 1}-01T00:00:00Z", "operation": operation(h, None if i == 0 else "cid0")}
           for i, h in enumerate(["old.example.com", "ann.example.com"])]
    schema = {"id": "app.bsky.feed.post", "lexicon": 1, "defs": {"main": {"type": "record", "description": "A post", "record": {"type": "object", "required": ["text"], "properties": {"text": {"type": "string", "maxLength": 3000}}}}}}
    return Site("", {
        "GET public.api.bsky.app/xrpc/app.bsky.actor.searchActorsTypeahead": lambda q, _: {"actors": [{"did": DID, "handle": "ann.example.com", "displayName": "Анна 🌿"}] if q["q"] == "ann" else []},
        "GET cloudflare-dns.com/dns-query": dns,
        "GET ann.example.com/.well-known/atproto-did": (200, DID),
        f"GET plc.directory/{DID}": doc,
        f"GET plc.directory/{DID}/log/audit": log,
        "GET pds.example.com/xrpc/com.atproto.repo.getRecord": lambda q, _: {"value": schema} if q["rkey"] == "app.bsky.feed.post" else (400, {"error": "RecordNotFound"}),
    })


def test_pdsls(data):
    site = pdsls()
    with drive(data, "pdsls", site) as port:
        session, view = port.open("search-users")
        assert "Search for a Profile" in shown(view) and not site.asked, view
        site.down = 503
        view = port.search(session, "ann")
        assert "503" in shown(view), view
        site.down = None
        view = press(port, session, view, "Try Again")
        assert row(view, "Анна 🌿")["subtitle"] == "@ann.example.com", view
        press(port, session, view, "Open in PDSls", "Анна 🌿")
        assert opened(port) == f"https://pdsls.dev/at://{DID}"
        view = press(port, session, view, "Show Identity", "Анна 🌿")
        assert titles(view) == ["@ann.example.com"], view

        session, view = port.open("resolve-identity")
        view = port.search(session, "@Ann.example.com")
        assert aside(view, "@ann.example.com")["Result"] == "DNS and website agree", view
        press(port, session, view, "Copy DID From DNS")
        assert said(port) == {"text": DID}
        assert "Neither DNS" in shown(port.search(session, "nobody.example.com"))
        assert "not a complete" in shown(port.search(session, "nobo"))
        view = port.search(session, DID)
        assert aside(view, "@ann.example.com")["AtprotoPersonalDataServer"] == "https://pds.example.com", view

        session, view = port.open("plc-operation-log")
        view = port.search(session, "ann.example.com")
        assert titles(view) == ["Handle Changed", "Identity Created"], view
        press(port, session, view, "Copy CID", "Handle Changed")
        assert said(port) == {"text": "cid1"}

        session, view = port.open("view-lexicon", arguments={"nsid": "app.bsky.feed.post"})
        assert "A post" in markdown(view) and "max bytes 3000" in markdown(view), view
        press(port, session, view, "Copy JSON")
        assert json.loads(said(port)["text"])["id"] == "app.bsky.feed.post"
        for nsid, why in [("app.bsky.feed.gone", "has not published"), ("com.example.x", "does not say where"), ("nonsense", "Not a Lexicon Name")]:
            _, view = port.open("view-lexicon", arguments={"nsid": nsid})
            assert why in shown(view), view


# --- integrations.sh ------------------------------------------------------------------------

def test_integrations_sh(data):
    doc = {"domain": "stripe.com", "summary": "Payments *now*", "discoveredAt": "2026-01-02T03:04:05Z", "usedLlm": True,
           "credentials": {"key": {"label": "Secret key", "type": "api_key", "generateUrl": "https://dashboard.stripe.com/apikeys"}},
           "surfaces": [
               {"name": "Stripe MCP", "slug": "mcp", "type": "mcp", "url": "https://mcp.stripe.com/", "auth": {"status": "required", "entries": [{"use": [{"id": "key"}]}]}},
               {"name": "CLI", "type": "cli", "packages": [{"registryType": "npm", "identifier": "@stripe/cli"}, {"registryType": "npm", "identifier": "x; rm -rf /"}], "auth": {"status": "none"}}]}
    stream = "event: progress\ndata: {}\n\nevent: done\ndata: " + json.dumps({**doc, "domain": "new.example"}) + "\n\n"
    site = Site("integrations.sh", {
        "GET /api/search": lambda q, _: {"results": [{"domain": "stripe.com", "name": "Stripe", "kinds": ["mcp", "cli"]}] if q["q"] in ("", "str") else []},
        "GET /api/stripe.com/surface": doc,
        "GET /api/new.example/discover/stream": (200, stream),
    })
    with drive(data, "integrations-sh", site) as port:
        site.down = 503
        session, view = port.open("search-integrations")
        assert "503" in shown(view), view
        site.down = None
        view = press(port, session, view, "Try Again")
        assert titles(view) == ["Stripe"], view
        view = choose(port, session, view, "mcp")
        assert site.asked[-1][2]["kind"] == "mcp", site.asked[-1]
        press(port, session, view, "Copy API URL", "Stripe")
        assert said(port)["text"] == "https://integrations.sh/api/stripe.com/surface"
        view = press(port, session, view, "Show Surfaces", "Stripe")
        assert "Payments *now*" in markdown(view) and "Secret key" in markdown(view), view
        press(port, session, view, "Copy MCP URL: Stripe MCP")
        assert said(port) == {"text": "https://mcp.stripe.com/"}
        press(port, session, view, 'Copy "npm install --global @stripe/cli"')
        assert not any("rm -rf" in a["title"] for a in view["actions"]), view
        press(port, session, view, "Get Credential: Secret key")
        assert opened(port) == "https://dashboard.stripe.com/apikeys"
        # The kind is remembered.
        port.open("search-integrations")
        assert site.asked[-1][2]["kind"] == "mcp", site.asked[-1]

        session, view = port.open("inspect-domain", arguments={"domain": "https://New.example/x"})
        assert "no entry for this domain yet" in markdown(view), view
        count = len(site.asked)
        refused(port, site, session, view, "Run Discovery")
        assert len(site.asked) == count
        view = press(port, session, view, "Run Discovery")
        assert "2 surfaces found" in toast(view) and "Stripe MCP" in markdown(view), view
        assert len(site.asked) == count + 1, "A discovery must run once"
        _, view = port.open("inspect-domain", arguments={"domain": "no domain"})
        assert "Not a Domain" in shown(view), view


# --- EdgeStore ------------------------------------------------------------------------------

def test_edgestore(data):
    access, secret = "es-access-0451", "es-secret-0451"
    login = "Basic " + base64.b64encode(f"{access}:{secret}".encode()).decode()
    good, bad = data / "отчёт 📄.txt", data / "bad.bin"
    good.write_text("hello", encoding="utf-8")
    bad.write_bytes(b"\0\1")

    def prepare(_, body):
        if body["extension"] == "bin":
            return 400, {"message": "This type is not allowed"}
        return {"signedUrl": "https://storage.example.com/put?sig=1", "url": "https://files.example.com/a.txt"}

    site = Site("", {"POST api.edgestore.dev/request-upload": prepare, "PUT storage.example.com/put": (200, "")},
                lambda key, h: key.startswith("storage") or h.get("authorization") == login)
    home = data / "store"
    selected = {"files": []}
    with drive(home, "edgestore-raycast", site, [access, secret, login], {"host.selection.read": lambda _: selected["files"]}) as port:
        session, view = port.open("upload-files")
        assert "No Buckets" in shown(view), view
        session, view = port.open("setup-bucket")
        assert "Enter this key" in toast(press(port, session, view, "Set Up Bucket", bucketName="files"), "failure")
        pasted = f"EDGE_STORE_ACCESS_KEY={access} EDGE_STORE_SECRET_KEY={secret}"
        view = press(port, session, view, "Set Up Bucket", accessKey=pasted, secretKey="", bucketName="my-files", temporaryFiles=True)
        assert "Bucket Set Up" in toast(view) and titles(view) == ["my-files"], view

        selected["files"] = [str(good), str(bad), str(data / "gone")]
        session, view = port.open("upload-files")
        form = fields(view)
        assert form["files"]["defaultValue"] == [str(good), str(bad)], form
        values = {"bucketRefId": form["bucketRefId"]["defaultValue"], "files": form["files"]["defaultValue"]}
        assert "at least one" in toast(press(port, session, view, "Upload", **{**values, "files": []}), "failure")
        refused(port, site, session, view, "Upload", **values)
        site.stuck = 503
        assert "Nothing Was Uploaded" in toast(press(port, session, view, "Upload", **values), "failure")
        site.stuck, site.writes = None, []
        view = press(port, session, view, "Upload", **values)
        assert "1 of 2" in toast(view), view
        assert [w[1] for w in site.writes] == ["api.edgestore.dev/request-upload", "storage.example.com/put", "api.edgestore.dev/request-upload"], site.writes
        asked = site.writes[0][2]
        assert (asked["bucketName"], asked["size"], asked["isTemporary"], site.writes[1][2]) == ("my-files", 5, True, b"hello"), site.writes
        assert said(port) == {"text": "https://files.example.com/a.txt"}
        assert row(view, "bad.bin")["subtitle"] == "This type is not allowed", view
        press(port, session, view, "Open File", good.name)
        assert opened(port) == "https://files.example.com/a.txt"

        session, view = port.open("manage-buckets")
        view = press(port, session, view, "Keep Uploads for Good", "my-files")
        action(view, "Make Uploads Temporary")
        refused(port, site, session, view, "Remove Bucket", "my-files")
        view = press(port, session, view, "Remove Bucket", "my-files")
        assert titles(view) == [], view


# --- OpenSearch -----------------------------------------------------------------------------

OS_PASSWORD = "os-secret-0451"
OS_LOGIN = "Basic " + base64.b64encode(f"admin:{OS_PASSWORD}".encode()).decode()


def opensearch():
    return Site("search.example.com", {
        "GET /": {"cluster_name": "prod", "version": {"number": "2.11.0"}},
        "GET /_cluster/health": {"status": "green"},
        "GET /_cat/indices": [{"index": "logs-é"}, {"index": "posts"}],
        "GET /posts/_mapping": {"posts": {"mappings": {"properties": {"title": {"type": "text"}}}}},
        "POST /posts/_search": lambda _, body: {"hits": {"total": body["size"]}},
        "DELETE /posts": {"acknowledged": True},
    }, lambda _, h: h.get("authorization") == OS_LOGIN, reads=("/posts/_search",))


def test_opensearch(data):
    site = opensearch()
    prefs = {"defaultUrl": "https://search.example.com", "username": "admin", "password": OS_PASSWORD}
    with drive(data, "opensearch", site, [OS_PASSWORD, OS_LOGIN]) as port:
        for command in ["console", "api-explorer", "command-palette", "search", "manage-connections"]:
            _, view = port.open(command)
            assert "Connect a Cluster" in shown(view), view

        # The address from the settings works until a connection is saved.
        session, view = port.open("search", preferences=prefs)
        assert titles(view) == ["logs-é", "posts"], view
        site.down = 503
        view = press(port, session, view, "Refresh")
        assert "Could Not Read the Indices" in shown(view) and "503" in shown(view), view
        site.down = None
        view = press(port, session, view, "Refresh")
        form = press(port, session, view, "Search Index", "posts")
        assert "title (text)" in shown(form), form
        assert "JSON object" in toast(press(port, session, form, "Run Search", query="{oops", size="5"), "failure")
        view = press(port, session, form, "Run Search", query='{"match": {"title": "привет"}}', size="5")
        assert '"total": 5' in markdown(view), view
        press(port, session, view, "Copy as curl")
        assert "-u 'admin'" in said(port)["text"] and "привет" in said(port)["text"], port.calls[-1]

        session, view = port.open("manage-connections")
        form = press(port, session, view, "Add Connection")
        good = {"name": "Prod", "url": "https://search.example.com", "auth": "basic", "username": "admin", "password": OS_PASSWORD}
        assert "full address" in toast(press(port, session, form, "Save Connection", **{**good, "url": "search"}), "failure")
        assert "refused the sign-in" in toast(press(port, session, form, "Test Connection", **{**good, "password": "x"}), "failure")
        assert "prod, 2.11.0" in toast(press(port, session, form, "Test Connection", **good))
        view = press(port, session, form, "Save Connection", **good)
        assert "Connection Saved" in toast(view) and titles(view) == ["Prod"], view
        form = press(port, session, view, "Edit Connection", "Prod")
        switched = port.act(session, fields(form)["auth"]["actionId"], value="sigv4")
        assert "awsRegion" in fields(switched) and "password" not in fields(switched), switched
        view = press(port, session, form, "Save Connection", **{**good, "name": "Main", "password": ""})
        assert "prod" in toast(press(port, session, view, "Check Connection", "Main")), "The password must be kept"

        session, view = port.open("console")
        chosen = fields(view)["connectionId"]["defaultValue"]
        assert "Start with" in toast(press(port, session, view, "Send Request", connectionId=chosen, request="FETCH /x"), "failure")
        result = press(port, session, view, "Send Request", connectionId=chosen, request="# note\nGET _cluster/health")
        assert '"status": "green"' in markdown(result), result
        assert '{"status": "green"}' in markdown(press(port, session, result, "Show Raw"))
        press(port, session, result, "Copy for Dev Tools")
        assert said(port) == {"text": "GET /_cluster/health"}
        refused(port, site, session, view := back(port, session), "Send Request", connectionId=chosen, request="DELETE /posts")
        result = press(port, session, view, "Send Request", connectionId=chosen, request="DELETE /posts")
        assert "acknowledged" in markdown(result) and len(site.writes) == 1, site.writes

        session, view = port.open("api-explorer")
        result = press(port, session, view, "Send Request", connectionId=chosen, method="GET", path="/nothing", body="")
        assert "Answered With an Error (404)" in markdown(result), result
        site.down = 503
        result = press(port, session, result, "Run Again")
        assert "(503)" in markdown(result), result
        site.down = None
        assert "(404)" in markdown(press(port, session, result, "Run Again"))

        session, view = port.open("command-palette")
        assert len(items(view)) == 13, view
        assert "green" in markdown(press(port, session, view, "Run", "Cluster Health"))

        session, view = port.open("query-history")
        assert titles(view)[0] == "GET /_cluster/health", view
        view = press(port, session, view, "Add to Favorites", "GET /_cluster/health")
        refused(port, site, session, view, "Clear History")
        view = press(port, session, view, "Clear History")
        assert titles(view) == ["GET /_cluster/health"], view
        assert "green" in markdown(press(port, session, view, "Run Again", "GET /_cluster/health"))
        port.dispose(session)

        session, view = port.open("manage-connections")
        refused(port, site, session, view, "Remove Connection", "Main")
        view = press(port, session, view, "Remove Connection", "Main")
        assert "Connect a Cluster" in shown(view), view


def test_opensearch_checks_certificates(data):
    """Without permission, nothing may be sent to a server with an unknown certificate."""
    pair = Path(sys.base_prefix) / "Lib/test/certdata/keycert.pem"
    if os.name != "nt":  # Python from Homebrew comes without it.
        key, pair = data / "key.pem", data / "pair.pem"
        subprocess.run(["/usr/bin/openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
                        "-subj", "/CN=localhost", "-keyout", str(key), "-out", str(pair)], check=True, capture_output=True)
        pair.write_bytes(key.read_bytes() + pair.read_bytes())
    seen = []

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            seen.append(self.path)
            self.send_response(200)
            self.send_header("Content-Length", "20")
            self.end_headers()
            self.wfile.write(b'[{"index":"secure"}]')

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.handle_error = lambda *_: None
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(pair)
    server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    Thread(target=server.serve_forever, daemon=True).start()
    try:
        prefs = {"defaultUrl": f"https://localhost:{server.server_port}"}
        with Port(BINS, LANE, "opensearch", data / "store", {}) as port:
            _, view = port.open("search", preferences=prefs)
            assert "certificate is trusted" in shown(view) and seen == [], (view, seen)
            _, view = port.open("search", preferences={**prefs, "ignoreCerts": True})
            assert titles(view) == ["secure"] and len(seen) == 1, (view, seen)
    finally:
        server.shutdown()
        server.server_close()


# --- AWX ------------------------------------------------------------------------------------

AWX_TOKEN = "awx-secret-0451"
AWX = {"awxUrl": "https://awx.example.com/", "awxToken": AWX_TOKEN}


def awx():
    job = {"id": 5, "type": "job_template", "name": "Деплой 🚀", "description": "Web", "summary_fields": {"last_job": {"id": 1, "status": "failed", "finished": "2026-01-02T03:04:05Z"}}}
    flow = {"id": 6, "type": "workflow_job_template", "name": "Release", "description": ""}

    def templates(query, _):
        if "id__in" in query:
            return {"results": [job] if "5" in query["id__in"].split(",") else [], "next": None}
        if query.get("page") == "2":
            return {"results": [flow], "next": None}
        found = [t for t in (job, flow) if t["type"] in query["type"].split(",") and query.get("search", "") in t["name"]]
        paged = len(found) > 1
        return {"results": found[:1] if paged else found, "next": "/api/v2/unified_job_templates/?page=2" if paged else None}

    def launch(_, body):
        if json.loads(body.get("extra_vars", "{}")).get("env") == "forbidden":
            return 400, {"variables_needed_to_start": ["'env' is wrong"]}
        return 201, {"id": 77, "job": 77, "type": "job", "status": "pending", "ignored_fields": {"limit": "x"}}

    def run_of(number, status, elapsed):
        return {"id": number, "name": "Release", "status": status, "elapsed": elapsed, "created": later(hours=-number).isoformat(),
                "summary_fields": {"workflow_job_template": {"id": 6}, "created_by": {"username": "ann"}}}

    def history(query, _):
        assert "created__gte" in query, query
        return {"results": [run_of(1, "running", 5), run_of(2, "successful", 60), run_of(3, "failed", 120)], "next": None}

    survey = {"description": "Choose well", "spec": [
        {"question_name": "Environment", "variable": "env", "type": "text", "required": True, "min": 2, "max": 20},
        {"question_name": "Vault", "variable": "vault", "type": "password", "required": True, "default": "$encrypted$"},
        {"question_name": "Count", "variable": "count", "type": "integer", "required": False, "min": 1, "max": 9}]}
    node = lambda number, name, kind, after: {"id": number, "success_nodes": after, "failure_nodes": [], "always_nodes": [], "summary_fields": {"unified_job_template": {"id": 5, "name": name, "unified_job_type": kind}}}  # noqa: E731
    stages = {"results": [{"summary_fields": {"job": {"name": "Build", "status": "successful", "elapsed": 30}}}]}
    running = {"results": [{"id": 9, "type": "job", "name": "Backup", "status": "running", "elapsed": 61.2}, {"id": 10, "type": "workflow_approval", "name": "Approve", "status": "pending", "elapsed": 0}], "next": None}
    return Site("awx.example.com/api/v2", {
        "GET /unified_job_templates/": templates,
        "GET /job_templates/5/launch/": {"ask_limit_on_launch": True, "survey_enabled": True, "defaults": {"limit": "web"}},
        "GET /job_templates/5/survey_spec/": survey,
        "POST /job_templates/5/launch/": launch,
        "GET /jobs/77/": {"id": 77, "status": "successful", "started": "2026-01-02T03:04:05Z", "finished": "2026-01-02T03:05:05Z"},
        "GET /workflow_job_templates/6/workflow_nodes/": {"results": [node(1, "Second", "workflow_approval", []), node(2, "First", "job", [1])], "next": None},
        "GET /unified_jobs/": running,
        "POST /jobs/9/cancel/": lambda *_: running["results"].pop(0) and (202, ""),
        "GET /workflow_jobs/": history,
        **{f"GET /workflow_jobs/{n}/workflow_nodes/": stages for n in (1, 2, 3)},
    }, lambda _, h: h.get("authorization") == f"Bearer {AWX_TOKEN}")


def test_awx(data):
    site = awx()
    with drive(data, "awx-deploy", site, [AWX_TOKEN, "vault-0451"]) as port:
        needs_setup(port, "search-templates", "Connect AWX")
        fails_and_recovers(port, site, "search-templates", AWX, "Деплой")

        session, view = port.open("search-templates", preferences=AWX)
        assert titles(view) == ["Деплой 🚀"], view
        assert titles(more(port, session)) == ["Деплой 🚀", "Release"]
        press(port, session, view, "Open in AWX", "Деплой 🚀")
        assert opened(port) == "https://awx.example.com/#/templates/job_template/5"
        view = press(port, session, view, "Add to Favorites", "Деплой 🚀")
        form = press(port, session, view, "Launch", "Деплой 🚀")
        assert set(fields(form)) == {"prompt:limit", "survey:env", "password:vault", "survey:count"}, form
        values = {"prompt:limit": "db", "survey:env": "prod", "password:vault": "vault-0451", "survey:count": "3"}
        assert "at least 2" in toast(press(port, session, form, "Launch", **{**values, "survey:env": "p"}), "failure")
        assert "largest" in toast(press(port, session, form, "Launch", **{**values, "survey:count": "10"}), "failure")
        refused(port, site, session, form, "Launch", **values)
        site.stuck = 503
        assert "503" in toast(press(port, session, form, "Launch", **values), "failure")
        assert len(site.writes) == 1, "A launch must be sent once"
        site.stuck = None
        assert "is wrong" in toast(press(port, session, form, "Launch", **{**values, "survey:env": "forbidden"}), "failure")
        view = press(port, session, form, "Launch", **values)
        assert "Launched" in toast(view) and "limit" in markdown(view), view
        sent = site.writes[-1][2]
        assert sent["limit"] == "db" and json.loads(sent["extra_vars"]) == {"env": "prod", "vault": "vault-0451", "count": 3}, sent
        press(port, session, view, "Open Job in AWX")
        assert opened(port) == "https://awx.example.com/#/jobs/playbook/77/output"
        assert "Successful" in shown(press(port, session, view, "Refresh"))
        # The vault password was in the request only.
        site.writes.clear()

        session, view = port.open("search-templates", preferences=AWX)
        view = choose(port, session, view, "workflow_job_template")
        assert titles(view) == ["Release"], view
        view = press(port, session, view, "Show Stages", "Release")
        assert titles(view) == ["First", "Second"], view
        action(view, "Launch This Stage", row(view, "First"))
        assert not any(a["title"] == "Launch This Stage" and a["id"] in row(view, "Second")["actionIds"] for a in view["actions"]), view
        _, view = port.open("search-templates", preferences=AWX)
        assert titles(view) == ["Release"], "The type must be remembered"

        session, view = port.open("favorite-templates", preferences=AWX)
        assert titles(view) == ["Деплой 🚀"], view
        view = press(port, session, view, "Remove From Favorites", "Деплой 🚀")
        assert "No Favorites Here" in shown(view), view


def test_awx_jobs(data):
    site = awx()
    with drive(data, "awx-deploy", site, [AWX_TOKEN]) as port:
        session, view = port.open("running-jobs", preferences=AWX)
        assert titles(view) == ["Backup", "Approve"] and row(view, "Backup")["accessories"][0]["text"] == "1m 1s", view
        assert titles(port.refresh(session)) == ["Backup", "Approve"]
        refused(port, site, session, view, "Cancel Job", "Backup")
        view = press(port, session, view, "Cancel Job", "Backup")
        assert "Job Canceled" in toast(view) and titles(view) == ["Approve"], view
        assert [w[:2] for w in site.writes] == [("POST", "/jobs/9/cancel/")], site.writes

        session, view = port.open("workflow-history", preferences=AWX)
        assert row(view, "Release")["subtitle"] == "3 runs", view
        assert row(view, "Release")["accessories"][0]["text"] == "50 % successful", view
        view = press(port, session, view, "Show Figures", "Release")
        text = markdown(view)
        assert "| Median | 1m 30s |" in text and "| Build | 3 | 30s | 30s | 0 |" in text and "| ann | 3 |" in text, text


# --- LaunchDarkly ---------------------------------------------------------------------------

LD_TOKEN = "api-secret-0451"
LD = {"apiToken": LD_TOKEN, "projectKey": "shop"}


def launchdarkly():
    flag = {"key": "new-cart", "name": "Корзина 🛒", "kind": "boolean", "description": "Shows it", "temporary": True, "tags": ["ui"], "creationDate": 1760000000000,
            "_maintainer": {"firstName": "Ann", "lastName": "Lee"}, "defaults": {"onVariation": 0, "offVariation": 1},
            "variations": [{"value": True, "name": "Show"}, {"value": False, "name": "Hide"}]}
    rule = {"variation": 0, "clauses": [{"op": "segmentMatch", "attribute": "", "values": ["beta"], "negate": False}]}
    envs = {"prod": {"on": True, "fallthrough": {"rollout": {"variations": [{"variation": 0, "weight": 25000}, {"variation": 1, "weight": 75000}]}}, "offVariation": 1, "rules": [rule],
                     "targets": [{"values": ["u1"], "variation": 1}], "prerequisites": [{"key": "base", "variation": 0}]},
            "test": {"on": False, "fallthrough": {"variation": 0}, "offVariation": 1}}
    second = {**flag, "key": "second", "name": "Second", "temporary": False}

    def flags(query, _):
        assert query["filter"].startswith("state:"), query
        if query.get("offset") == "20":
            return {"items": [second], "totalCount": 2, "_links": {}}
        found = [] if "query:nothing" in query["filter"] else [flag]
        return {"items": found, "totalCount": 2, "_links": {"next": {"href": "/api/v2/flags/shop?offset=20&filter=state:live"}} if found else {}}

    def audit(query, _):
        start = 0 if "before" not in query else 20
        entry = lambda n: {"_id": f"e{n}", "date": 1760000000000 - n * 1000, "titleVerb": "turned on the flag", "name": f"Flag {n}", "member": {"firstName": "Ann"},  # noqa: E731
                           "target": {"resources": ["proj/shop:env/prod:flag/new-cart"]}, "comment": "go"}
        return {"items": [entry(n) for n in range(start, 20 if start == 0 else 21)]}

    return Site("app.launchdarkly.com/api/v2", {
        "GET /flags/shop": flags,
        "GET /flags/shop/new-cart": {**flag, "environments": envs},
        "GET /flags/shop/base": {**flag, "key": "base", "name": "Base"},
        "GET /flags/other": {"items": [], "totalCount": 0},
        "GET /tags": {"items": ["ui"]},
        "GET /members/me": {"_id": "m1"},
        "GET /projects": {"items": [{"key": "shop", "name": "Shop"}, {"key": "other", "name": "Other"}]},
        "GET /projects/shop/environments": {"items": [{"key": "prod", "name": "Production", "critical": True}, {"key": "test", "name": "Test"}]},
        "GET /flag-status/shop/new-cart": {"environments": {"prod": {"name": "active", "lastRequested": "2026-01-02T03:04:05Z"}}},
        "GET /segments/shop/prod": {"items": [{"key": "beta", "name": "Beta testers"}]},
        "GET /auditlog": audit,
    }, lambda _, h: h.get("authorization") == LD_TOKEN and h.get("ld-api-version") == "20240415")


def test_launchdarkly(data):
    site = launchdarkly()
    with drive(data, "launchdarkly", site, [LD_TOKEN], {"host.quicklinks.create": {"status": "created"}}) as port:
        needs_setup(port, "list-feature-flags", "Add Your LaunchDarkly Token")
        fails_and_recovers(port, site, "list-feature-flags", LD, "Корзина")

        session, view = port.open("list-feature-flags", preferences=LD)
        assert titles(more(port, session)) == ["Корзина 🛒", "Second"]
        port.search(session, "a,b")
        assert site.asked[-1][2]["filter"] == "state:live,query:a b", site.asked[-1]
        assert "No Flags Found" in shown(port.search(session, "nothing"))
        view = port.search(session, "")
        view = choose(port, session, view, "mine")
        assert site.asked[-1][2]["filter"] == "state:live,maintainerId:m1", site.asked[-1]
        view = choose(port, session, view, "state:live")
        view = press(port, session, view, "Show Flag Keys")
        assert titles(view) == ["new-cart"], view
        view = press(port, session, view, "Show Flag Names")
        view = press(port, session, view, "Add to Favorites", "Корзина 🛒")
        assert "Added" in toast(view) and titles(view) == ["Корзина 🛒"] * 2, view
        press(port, session, view, "Copy Flag Key", "Корзина 🛒")
        assert said(port) == {"text": "new-cart"}

        view = press(port, session, view, "Show Details", "Корзина 🛒")
        assert titles(view) == ["About This Flag", "Production", "Test"], view
        facts = aside(view, "Production")
        assert facts["When On"] == "split: 25 % Show, 75 % Hide" and facts["Needs"] == "Base to be Show", facts
        assert "IF context is in segment Beta testers" in shown(view), view
        press(port, session, view, "Open in LaunchDarkly", "Test")
        assert opened(port) == "https://app.launchdarkly.com/projects/shop/flags/new-cart/targeting?env=prod&env=test&selected-env=test"
        view = press(port, session, view, "Move Up", "Test")
        assert titles(view) == ["About This Flag", "Test", "Production"], view
        assert "Quicklink Created" in toast(press(port, session, view, "Create Quicklink", "Test"))
        code = press(port, session, view, "Show Code Samples", "Test")
        press(port, session, code, "Copy Code", "Python")
        assert said(port) == {"text": 'value = client.variation("new-cart", context, False)'}
        back(port, session)
        view = press(port, session, view, "Show Change History", "About This Flag")
        assert site.asked[-1][2]["spec"] == "proj/shop:env/*:flag/new-cart", site.asked[-1]

        session, view = port.open("list-feature-flags", preferences=LD)
        view = press(port, session, view, "Switch Project")
        assert titles(port.search(session, "oth")) == ["Other"]
        view = press(port, session, view, "Use This Project", "Other")
        assert "Project Changed" in toast(view) and "/flags/other" in site.asked[-1][1], view
        view = press(port, session, view, "Switch Project")
        view = press(port, session, view, "Use Project From Settings", "Other")
        assert "Корзина 🛒" in titles(view), view


def test_launchdarkly_changes(data):
    site = launchdarkly()
    with drive(data, "launchdarkly", site, [LD_TOKEN]) as port:
        site.down = 503
        session, view = port.open("recent-changes", preferences=LD)
        assert "503" in shown(view), view
        site.down = None
        view = press(port, session, view, "Try Again")
        first = "turned on the flag Flag 0"
        assert len(items(view)) == 20 and aside(view, first)["Environment"] == "Production", view
        view = more(port, session)
        assert len(items(view)) == 21 and not props(view)["pagination"]["hasMore"], view
        press(port, session, view, "Open History in LaunchDarkly", first)
        assert opened(port) == "https://app.launchdarkly.com/settings/history?spec=proj%2Fshop%3Aenv%2F*%3Aflag%2Fnew-cart", port.calls[-1]
        press(port, session, view, "Copy Summary", first)
        assert "by Ann" in said(port)["text"]
        choose(port, session, view, "prod")
        assert site.asked[-1][2]["spec"] == "proj/shop:env/prod:flag/*", site.asked[-1]


# --- Status Nerd ----------------------------------------------------------------------------

SN_SECRETS = ["xoxp-0451", "glpat-0451", "ghp-0451", "secret-ics"]
SN = {"slackToken": "xoxp-0451", "gitlabToken": "glpat-0451", "githubToken": "ghp-0451", "calendarIcsUrl": "webcal://cal.example.com/secret-ics/basic.ics"}
SLACK, GITLAB, GITHUB = "slack.com/api/users.profile.set", "gitlab.com/api/v4/user/status", "api.github.com/graphql"


def status_site(feed=""):
    def slack(_, body):
        unknown = body["profile"]["status_emoji"] == ":own:"
        return {"ok": False, "error": "profile_status_set_failed_not_valid_emoji"} if unknown else {"ok": True}

    def allowed(key, headers):
        return key.startswith("cal.") or headers.get("private-token") == "glpat-0451" or headers.get("authorization") in ("Bearer xoxp-0451", "Bearer ghp-0451")

    return Site("", {f"POST {SLACK}": slack, f"PUT {GITLAB}": {"message": "x"}, f"POST {GITHUB}": {"data": {"changeUserStatus": {"status": {}}}},
                     "GET cal.example.com/secret-ics/basic.ics": lambda *_: (200, feed)}, allowed)


def sent(site, key):
    return [w[2] for w in site.writes if w[1] == key]


IDEAS = 'Here: [{"emoji": ":fire:", "text": "Горю 🔥"}, {"emoji": "tea", "text": "Tea first"}]'


def test_status_nerd_set(data):
    site, asked = status_site(), []

    def ai(params):
        asked.append(params["prompt"])
        return IDEAS

    with drive(data, "status-nerd", site, SN_SECRETS, {"host.ai.ask": ai}) as port:
        needs_setup(port, "set-status", "Connect a Service")
        session, view = port.open("set-status", preferences=SN)
        view = press(port, session, view, "Save and Start", tone="sarcastic")
        assert fields(view)["services"]["defaultValue"] == ["slack", "gitlab", "github"], view
        form = {"services": ["slack", "gitlab", "github"], "duration": "4h", "notes": "планёрка", "emoji": "", "text": ""}
        assert "Write a status" in toast(press(port, session, view, "Set Status", **form), "failure")
        view = press(port, session, view, "Generate With AI", **form)
        assert "планёрка" in asked[0] and "sarcastic" in asked[0], asked
        assert (fields(view)["emoji"]["value"], fields(view)["text"]["value"]) == (":fire:", "Горю 🔥"), view
        view = press(port, session, view, "Shuffle", **form)
        assert fields(view)["text"]["value"] == "Tea first" and fields(view)["duration"]["defaultValue"] == "4h", view
        form.update(emoji=":tea:", text="Tea first")
        refused(port, site, session, view, "Set Status", **form)
        view = press(port, session, view, "Set Status", **form)
        assert "Slack, GitLab, GitHub" in toast(view) and len(site.writes) == 3, site.writes
        profile = sent(site, SLACK)[0]["profile"]
        left = profile["status_expiration"] - later().timestamp()
        assert (profile["status_text"], profile["status_emoji"]) == ("Tea first", ":tea:") and 14300 < left < 14410, profile
        assert sent(site, GITLAB) == [{"emoji": "tea", "message": "Tea first", "clear_status_after": "3_hours"}], site.writes
        assert sent(site, GITHUB)[0]["variables"]["input"]["emoji"] == ":tea:", site.writes

        # An emoji Slack does not know is replaced there, and only there.
        site.writes.clear()
        press(port, session, view, "Set Status", **{**form, "emoji": ":own:", "services": ["slack"], "duration": "never"})
        assert [p["profile"]["status_emoji"] for p in sent(site, SLACK)] == [":own:", ":speech_balloon:"], site.writes
        assert sent(site, SLACK)[0]["profile"]["status_expiration"] == 0, site.writes

        # One service fails, the others go on.
        site.table[f"POST {GITHUB}"] = {"errors": [{"type": "INSUFFICIENT_SCOPES", "message": "no"}]}
        words = toast(press(port, session, view, "Set Status", **form), "failure")
        assert "Set on Slack, GitLab" in words and "scope user" in words, words
        site.stuck, before = 503, len(site.writes)
        words = toast(press(port, session, view, "Set Status", **{**form, "services": ["gitlab"]}), "failure")
        assert "503" in words and len(site.writes) == before + 1, words
        site.stuck = None
        press(port, session, view, "Save for Later", **form)
        tone = press(port, session, view, "Change Tone", **form)
        assert fields(tone)["tone"]["defaultValue"] == "sarcastic", tone
        view = press(port, session, tone, "Save Tone", tone="")
        assert fields(view)["text"]["value"] == "Tea first", view

        session, view = port.open("select-status", preferences=SN)
        assert titles(view)[0] == "🍵 Tea first" and titles(view).count("🍵 Tea first") == 2, titles(view)
        site.table[f"POST {GITHUB}"] = {"data": {"changeUserStatus": {"status": {}}}}
        site.writes.clear()
        view = press(port, session, view, "Set Status", "☕ Compiling my first coffee")
        assert "Status Set" in toast(view) and len(site.writes) == 3 and titles(view)[0] == "☕ Compiling my first coffee", view
        form = press(port, session, view, "Create New Status")
        view = press(port, session, form, "Save Status", emoji=":rocket:", text="Лечу")
        assert "🚀 Лечу" in titles(view), view
        view = press(port, session, view, "Remove From Saved", "🚀 Лечу")
        assert "🚀 Лечу" not in titles(view), view


def test_status_nerd_quick(data):
    site = status_site()
    with drive(data, "status-nerd", site, SN_SECRETS) as port:
        port.open("random-status", error="Enter a token")
        port.open("random-status", preferences={**SN, "defaultSlack": False, "defaultGitlab": False, "defaultGithub": False}, error="No default service")
        assert not site.writes
        port.say["response"] = 0
        _, reply = port.open("clear-status", preferences=SN)
        assert reply["message"] == "Nothing was changed" and not site.writes, reply
        port.say["response"] = 1
        _, reply = port.open("random-status", preferences={**SN, "defaultGithub": False})
        assert "(Slack, GitLab)" in reply["message"] and len(site.writes) == 2, reply
        site.writes.clear()
        _, reply = port.open("clear-status", preferences=SN)
        assert reply["message"] == "Status cleared on Slack, GitLab, GitHub", reply
        assert sent(site, SLACK)[0]["profile"] == {"status_text": "", "status_emoji": "", "status_expiration": 0}, site.writes
        assert sent(site, GITLAB) == [{"emoji": "", "message": ""}] and sent(site, GITHUB)[0]["variables"] == {"input": {}}, site.writes
        site.stuck = 401
        port.open("clear-status", preferences=SN, error="the token was refused")


def test_status_nerd_meeting(data):
    start, end = later(minutes=-10), later(minutes=20)
    when = "%Y%m%dT%H%M%SZ"
    feed = ("BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Бюджет\r\nDESCRIPTION:Plan\\, numbers\r\n"
            f"DTSTART:{start:{when}}\r\nDTEND:{end:{when}}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")
    site, asked, answers = status_site(feed), [], [IDEAS, RuntimeError("AI is off")]

    def ai(params):
        asked.append(params["prompt"])
        return answers.pop(0)

    with drive(data, "status-nerd", site, SN_SECRETS, {"host.ai.ask": ai}) as port:
        _, view = port.open("meeting-status", preferences={"slackToken": "xoxp-0451"})
        assert "Connect Your Calendar" in shown(view), view
        site.down = 503
        session, view = port.open("meeting-status", preferences=SN)
        assert "503" in shown(view), view
        site.down = 404
        view = press(port, session, view, "Try Again")
        assert "Calendar Not Found" in shown(view), view
        site.down = None
        view = press(port, session, view, "Try Again")
        assert "Now: Бюджет" in shown(view) and "Бюджет\nPlan, numbers" in asked[0], (view, asked)
        assert fields(view)["text"]["value"] == "Горю 🔥", view
        form = {"services": ["slack"], "duration": "meeting", "emoji": ":fire:", "text": "Горю 🔥"}
        press(port, session, view, "Set Status", **form)
        assert sent(site, SLACK)[0]["profile"]["status_expiration"] == int(end.timestamp()), site.writes
        view = press(port, session, view, "Generate Again", **form)
        assert "In a meeting, back soon" in shown(view) and "AI is off" in shown(view), view

        site.table["GET cal.example.com/secret-ics/basic.ics"] = (200, "BEGIN:VCALENDAR\r\nEND:VCALENDAR")
        _, view = port.open("meeting-status", preferences=SN)
        assert "No Meeting Ahead" in shown(view), view
        site.table["GET cal.example.com/secret-ics/basic.ics"] = (200, "<html>")
        _, view = port.open("meeting-status", preferences=SN)
        assert "This Is Not a Calendar" in shown(view), view


if __name__ == "__main__":
    run(globals())
