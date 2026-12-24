"""Protocol tests for the accounts lane. Run through tools/verify.py.

Every request goes to a local server and every link, copy and question to this file, so nothing here
can reach an account, a lamp, a browser or the clipboard.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import sys
from urllib.parse import parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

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
def drive(data, slug, site, secrets=(), effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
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


def press(port, session, view, title, row=None, kind="List.Item", **values):
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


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
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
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


# --- setup ------------------------------------------------------------------------------------

def test_a_missing_key_leads_to_settings_and_the_right_page(data):
    pages = {("fastmail-masked-email", "list"): "app.fastmail.com", ("firecrawl", "generate-llms-txt"): "www.firecrawl.dev", ("hubspot", "deals"): None,
             ("lifx", "viewScenes"): "cloud.lifx.com", ("postman", "sendRequest"): "postman.co", ("tana", "quickAddCommand"): "app.tana.inc",
             ("webflow-sites", "index"): "webflow.com", ("oura", "readiness"): "cloud.ouraring.com"}
    for (slug, command), page in pages.items():
        site = Site({})
        with drive(data / slug, slug, site) as port:
            session, view = port.open(command)
            press(port, session, view, "Open Settings")
            assert port.calls[-1][0] == "host.settings.open", slug
            link = next((a["title"] for a in view["actions"] if a["title"].startswith("Open ") and a["title"] != "Open Settings"), None)
            assert (link is None) == (page is None), slug
            if link:
                press(port, session, view, link)
                assert urlsplit(opened(port)[-1]).netloc.endswith(page), opened(port)
            assert not site.calls, slug


# --- Guerrilla Mail ---------------------------------------------------------------------------

SID = "sid77secret"


def guerrilla():
    mails = [{"mail_id": 1, "mail_from": "no-reply@guerrillamail.com", "mail_subject": "Welcome &amp; hello", "mail_excerpt": "Dear", "mail_date": "08:00:51", "mail_read": 0},
             {"mail_id": "2", "mail_from": "a@b.example", "mail_subject": "", "mail_excerpt": "код", "mail_date": "08:10:00", "mail_read": "1"}]
    body = '<p>Your code: <b>4711</b></p><script>evil()</script><a href="https://ok.example/c">Confirm</a><img src="https://track.example/x.gif">'

    def api(query, _, headers):
        inside = headers.get("cookie") == f"PHPSESSID={SID}"
        match query["f"]:
            case "get_email_address":
                return {"email_addr": "xyz123@guerrillamailblock.com", "sid_token": SID}
            case "set_email_user":
                return {"email_addr": f"{query['email_user']}@guerrillamailblock.com", "sid_token": SID}
            case "get_email_list":
                return {"list": mails, "count": "2"} if inside else (200, {"list": []})
            case "fetch_email" if inside:
                found = [m for m in mails if str(m["mail_id"]) == query["email_id"]]
                return {**found[0], "mail_body": body} if found else (200, {})
        return 400, {}
    return Site({"GET api.guerrillamail.com/ajax.php": api}), mails


def test_guerrilla_mail_addresses(data):
    site, _ = guerrilla()
    with drive(data, "guerrilla-mail", site, [SID]) as port:
        _, view = port.open("email_accounts")
        assert "No Addresses Yet" in says(view)
        _, reply = port.open("generate_random_email_address")
        assert reply["mode"] == "no-view" and copied(port) == "xyz123@guerrillamailblock.com" and copied(port) in json.dumps(reply)
        port.open("create_email_address", arguments={"email": " My.Name@else.example "})
        assert copied(port) == "my.name@guerrillamailblock.com" and site.calls[-1][1]["email_user"] == "my.name"
        before = len(site.calls)
        port.open("create_email_address", arguments={"email": "имя 😀"}, error="letters a-z")
        port.open("create_email_address", arguments={"email": " "}, error="Enter a user name")
        assert len(site.calls) == before
        site.down = (503, "x")
        port.open("generate_random_email_address", error="HTTP 503")
        site.down = None
        # The same address moves to the top and is not listed twice.
        port.open("generate_random_email_address")
        session, view = port.open("email_accounts")
        assert titles(view) == ["xyz123@guerrillamailblock.com", "my.name@guerrillamailblock.com"]
        port.say["response"] = 0
        press(port, session, view, "Remove Address", "my.name@guerrillamailblock.com")
        assert "Remove" in asked(port)[-1]["buttons"] and asked(port)[-1]["defaultId"] == 0
        port.say["response"] = 1
        view = press(port, session, view, "Remove Address", "my.name@guerrillamailblock.com")
        assert titles(view) == ["xyz123@guerrillamailblock.com"] and "Address Removed" in notice(view)


def test_guerrilla_mail_inbox(data):
    site, mails = guerrilla()
    with drive(data, "guerrilla-mail", site, [SID]) as port:
        port.open("create_email_address", arguments={"email": "box"})
        session, view = port.open("email_accounts")
        site.down = (200, "no json")
        failed = press(port, session, view, "Open Inbox")
        assert "not valid JSON" in says(failed)
        site.down = None
        view = press(port, session, failed, "Refresh")
        assert titles(view) == ["Welcome & hello", "No Subject"] and extras(item(view, "No Subject")) == ["08:10:00"]
        # New mail arrives by itself, and a short failure keeps the list.
        mails.insert(0, {"mail_id": 3, "mail_subject": "Третье 😀", "mail_from": "c@d.example", "mail_date": "08:20:00"})
        view = port.refresh(session)
        assert titles(view)[0] == "Третье 😀"
        site.down = (503, "x")
        view = port.refresh(session)
        assert len(titles(view)) == 3 and "not updated" in json.dumps(view)
        site.down = None
        view = press(port, session, view, "Read Mail", "Welcome & hello")
        assert "Your code: 4711" in says(view) and "[Confirm](https://ok.example/c)" in says(view)
        assert "evil" not in says(view) and "track.example" not in says(view) and facts(view)["From"] == "no-reply@guerrillamail.com"
        assert port.refresh(session)["mode"] == "unchanged", "an open mail is not loaded again and again"
        view = press(port, session, view, "Copy Mail Text")
        assert "4711" in copied(port) and "\\" not in copied(port)
        view = back(port, session, view)
        mails.clear()
        view = press(port, session, view, "Read Mail", "Третье 😀")
        assert "Mail Not Found" in says(view)


# --- Fastmail ---------------------------------------------------------------------------------

FM_TOKEN = "fmu1-secret-token"
FM = {"api_token": FM_TOKEN, "create_prefix": "Shop"}
MASKED = "https://www.fastmail.com/dev/maskedemail"


def fastmail():
    entries = {f"m{n}": {"id": f"m{n}", "email": f"word{n}@fastmail.example", "state": state, "forDomain": "https://shop.example", "description": about,
                         "createdAt": f"2026-01-0{n}T00:00:00Z", "lastMessageAt": None} for n, state, about in
               [(1, "deleted", "old"), (2, "enabled", "Магазин 😀"), (3, "disabled", ""), (4, "pending", "new"), (5, "enabled", "bank")]}

    def api(query, body, headers):
        assert body["using"] == ["urn:ietf:params:jmap:core", MASKED]
        method, args, key = body["methodCalls"][0]
        assert args["accountId"] == "acc1"
        if method == "MaskedEmail/get":
            return {"methodResponses": [[method, {"list": list(entries.values())}, key]]}
        if "create" in args:
            new = args["create"]["new"]
            if new["description"] == "too many":
                return {"methodResponses": [[method, {"notCreated": {"new": {"type": "rateLimit"}}}, key]]}
            return {"methodResponses": [[method, {"created": {"new": {"id": "m9", "email": f"{new.get('emailPrefix', 'x')}.abc@fastmail.example"}}}, key]]}
        for name, change in args["update"].items():
            entries[name].update(change)
        return {"methodResponses": [[method, {"updated": {name: None for name in args["update"]}}, key]]}
    session = {"apiUrl": "https://api.fastmail.com/jmap/api/", "primaryAccounts": {MASKED: "acc1"}}
    return Site({"GET api.fastmail.com/jmap/session": bearer(FM_TOKEN, session), "POST api.fastmail.com/jmap/api/": bearer(FM_TOKEN, api)}), entries


def test_fastmail_create(data):
    site, _ = fastmail()
    with drive(data, "fastmail-masked-email", site, [FM_TOKEN]) as port:
        _, view = port.open("create")
        assert "Add Your Fastmail Token" in says(view) and not site.calls
        session, view = port.open("create", preferences=FM)
        assert fields(view)["prefix"]["defaultValue"] == "Shop"
        view = press(port, session, view, "Create Masked Email", prefix="a-b", domain="nope", description="Магазин")
        assert fields(view)["prefix"]["error"] and fields(view)["domain"]["error"] and fields(view)["description"]["defaultValue"] == "Магазин"
        assert not site.calls
        view = press(port, session, view, "Create Masked Email", prefix="", domain="", description="too many")
        assert "Too many addresses" in notice(view)
        view = press(port, session, view, "Create Masked Email", prefix="My_1", domain="shop.example/cart", description="Магазин 😀")
        assert site.calls[-1][2]["methodCalls"][0][1]["create"]["new"] == {
            "state": "pending", "description": "Магазин 😀", "forDomain": "https://shop.example", "emailPrefix": "my_1"}
        assert copied(port) == "my_1.abc@fastmail.example" and "my_1.abc@fastmail.example" in says(view) and "24 hours" in says(view)
        view = press(port, session, view, "Create Another")
        assert fields(view)["description"]["defaultValue"] == ""

        _, reply = port.open("create-quick", preferences=FM)
        assert reply["mode"] == "no-view" and copied(port) == "shop.abc@fastmail.example"
        port.open("create-quick", preferences={**FM, "create_prefix": "ä"}, error="Default Prefix")
        port.open("create-quick", preferences={**FM, "api_token": "wrong"}, error="Token Refused")
        port.open("create-quick", error="Add Your Fastmail Token")


def test_fastmail_list(data):
    site, entries = fastmail()
    with drive(data, "fastmail-masked-email", site, [FM_TOKEN]) as port:
        session, view = fails_then_recovers(port, site, "list", preferences=FM)
        assert [t[:5] for t in titles(view)] == ["word5", "word2", "word4", "word3", "word1"]
        before = len(site.calls)
        view = port.search(session, "магазин")
        assert titles(view) == ["word2@fastmail.example"] and len(site.calls) == before
        view = port.search(session, "")
        dropdown = view["root"]["props"]["searchBarAccessory"]["props"]
        view = port.act(session, dropdown["actionId"], value="disabled")
        assert titles(view) == ["word3@fastmail.example"] and extras(items(view)[0]) == ["Blocked"]
        view = press(port, session, view, "Unblock")
        assert "No Masked Emails" in says(view) and entries["m3"]["state"] == "enabled" and "Active" in notice(view)
        view = port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="all")
        port.say["response"] = 0
        press(port, session, view, "Delete", "word5@fastmail.example")
        assert entries["m5"]["state"] == "enabled"
        port.say["response"] = 1
        view = press(port, session, view, "Delete", "word5@fastmail.example")
        assert entries["m5"]["state"] == "deleted" and len(site.sent("jmap/api")) and "word5@" in asked(port)[-1]["message"]
        view = press(port, session, view, "Restore", "word5@fastmail.example")
        view = press(port, session, view, "Block", "word5@fastmail.example")
        assert entries["m5"]["state"] == "disabled"
        press(port, session, view, "Copy Address", "word2@fastmail.example")
        press(port, session, view, "Open in Fastmail", "word2@fastmail.example")
        assert copied(port) == "word2@fastmail.example" and opened(port) == ["https://app.fastmail.com/settings/masked/m2"]


# --- HubSpot ----------------------------------------------------------------------------------

HS_TOKEN = "pat-secret-123"
HS = {"accessToken": HS_TOKEN, "customCompanyProperties": "monthly_tpv, employees", "propertyFormatting": '{"monthly_tpv": "currency", "employees": "number"}'}


def hubspot():
    base = "api.hubapi.com"

    def found(records):
        return bearer(HS_TOKEN, lambda query, body, _: {"results": [r for r in records if not body.get("query") or body["query"].lower() in json.dumps(r, ensure_ascii=False).lower()]})

    def companies(query, body, headers):
        if "filterGroups" in body:
            wanted = body["filterGroups"][0]["filters"][0]
            assert wanted == {"propertyName": "description", "operator": "CONTAINS_TOKEN", "value": "*rockets*"}
            return {"results": [acme, {"id": "12", "properties": {"name": "Orbit", "description": "makes rockets"}}]}
        return {"results": [acme]}
    acme = {"id": "11", "properties": {"name": "Acme", "domain": "acme.example", "industry": "COMPUTER_SOFTWARE", "createdate": "2026-01-02T03:04:05Z", "monthly_tpv": "1234.5", "employees": "1200", "description": "rockets"}}
    contacts = [{"id": "1", "properties": {"firstname": "Анна", "lastname": "К.", "email": "anna@acme.example", "phone": "+7 (701) 123-45-67", "company": "Acme", "website": "acme.example"}},
                {"id": "2", "properties": {"firstname": None, "email": "bad address"}}]
    deals = [{"id": "21", "properties": {"dealname": "Big deal", "amount": "50000", "dealstage": "closedwon", "closedate": "2026-05-06"}}]
    return Site({
        f"GET {base}/account-info/v3/details": bearer(HS_TOKEN, {"uiDomain": "app-eu1.hubspot.com", "portalId": 777, "companyCurrency": "EUR"}),
        f"POST {base}/crm/v3/objects/contacts/search": found(contacts), f"POST {base}/crm/v3/objects/deals/search": found(deals),
        f"POST {base}/crm/v3/objects/companies/search": bearer(HS_TOKEN, companies),
        f"GET {base}/crm/v3/objects/calls": bearer(HS_TOKEN, {"results": [{"id": "31", "properties": {
            "hs_call_title": "Demo call", "hs_call_body": "<p>Went <b>well</b></p>", "hs_call_status": "COMPLETED", "hs_call_duration": "65000", "hs_timestamp": "2026-02-03T10:00:00Z", "hs_call_to_number": "+1555"}}]}),
        f"GET {base}/crm/v3/objects/communications": bearer(HS_TOKEN, {"results": [{"id": "41", "properties": {
            "hs_communication_channel_type": "WHATS_APP", "hs_communication_logged_from": "CRM", "hs_lastmodifieddate": "2026-02-03T10:00:00Z"}}]}),
    })


def test_hubspot_records(data):
    site = hubspot()
    with drive(data, "hubspot", site, [HS_TOKEN]) as port:
        assert "Add Your HubSpot Token" in says(port.open("contacts")[1]) and not site.calls
        session, view = fails_then_recovers(port, site, "contacts", preferences=HS)
        assert titles(view) == ["Анна К.", "bad address"] and facts(view, "Анна К.")["Phone"] == "+7 (701) 123-45-67"
        for title in ["Open in HubSpot", "Call", "Write on WhatsApp", "Write Email", "Open Website"]:
            press(port, session, view, title, "Анна К.")
        assert opened(port) == ["https://app-eu1.hubspot.com/contacts/777/contact/1", "tel:+77011234567", "https://wa.me/77011234567", "mailto:anna@acme.example", "https://acme.example/"]
        assert "Write Email" not in [a["title"] for a in view["actions"] if a["id"] in item(view, "bad address")["actionIds"]]
        press(port, session, view, "Copy Email", "Анна К.")
        assert copied(port) == "anna@acme.example"
        view = press(port, session, view, "Hide Details")
        assert not facts(view) and extras(item(view, "Анна К.")) == ["anna@acme.example", "+7 (701) 123-45-67"]
        details = len(site.sent("account-info"))
        view = port.search(session, "анна")
        assert titles(view) == ["Анна К."] and site.calls[-1][2]["query"] == "анна" and len(site.sent("account-info")) == details
        assert "No Contacts" in says(port.search(session, "nobody"))

        session, view = port.open("companies", preferences=HS)
        shown = facts(view, "Acme")
        assert shown["Monthly Tpv"] == "1,234.50 EUR" and shown["Employees"] == "1,200" and shown["Industry"] == "Computer Software"
        assert {"monthly_tpv", "employees"} <= set(site.calls[-1][2]["properties"])
        assert titles(port.search(session, "rockets")) == ["Acme", "Orbit"]
        port.open("companies", preferences={**HS, "propertyFormatting": "{bad"}, error="not a JSON object")

        _, view = port.open("deals", preferences=HS)
        assert items(view)[0]["subtitle"] == "50,000.00 EUR" and facts(view, "Big deal")["Close Date"] == "6 May 2026"
        assert site.calls[-1][2]["limit"] == 100
        _, view = port.open("contacts", preferences={**HS, "accessToken": "other"})
        assert "Token Refused" in says(view) and any(a["title"] == "Open Settings" for a in view["actions"])


def test_hubspot_calls_and_messages(data):
    site = hubspot()
    with drive(data, "hubspot", site, [HS_TOKEN]) as port:
        session, view = fails_then_recovers(port, site, "calls", preferences=HS)
        shown = facts(view, "Demo call")
        assert shown["Length"] == "1:05" and shown["Status"] == "Completed" and shown["To Number"] == "+1555"
        assert "Went well" in json.dumps(view)
        before = len(site.calls)
        assert "No Calls" in says(port.search(session, "nothing")) and titles(port.search(session, "DEMO")) == ["Demo call"] and len(site.calls) == before
        _, view = port.open("communications", preferences=HS)
        assert titles(view) == ["Whats App"] and items(view)[0]["subtitle"] == "Logged from CRM" and facts(view, "Whats App")["Time"]
        # A token without access to this kind of record gets a hint, not a list.
        site.table["GET api.hubapi.com/crm/v3/objects/calls"] = (403, {})
        assert "read scopes" in says(port.open("calls", preferences=HS)[1])


# --- Webflow ----------------------------------------------------------------------------------

def test_webflow_index(data):
    first, second = "wf-secret-a", "wf-secret-b"
    sites = [{"id": f"s{n}", "displayName": f"Site {n}", "shortName": f"site-{n}", "previewUrl": f"https://cdn.example/{n}.png" if n % 2 else None,
              "lastPublished": f"2026-01-{n:02}T00:00:00Z" if n > 1 else None} for n in range(1, 11)]

    def listing(query, body, headers):
        return {f"Bearer {first}": {"sites": sites}, f"Bearer {second}": {"sites": [{"id": "z", "displayName": "Другой 😀", "shortName": "other", "lastPublished": "2026-02-01T00:00:00Z"}]}}.get(headers["authorization"], (401, {}))
    site = Site({"GET api.webflow.com/v2/sites": listing, "GET api.webflow.com/v2/sites/s10/assets": bearer(first, {"assets": [
        {"id": "a1", "displayName": "logo.png", "hostedUrl": "https://cdn.example/logo.png"}, {"id": "a2", "originalFileName": "doc.pdf", "hostedUrl": "https://cdn.example/doc.pdf"}, {"id": "a3", "hostedUrl": "file:///x"}]})})
    with drive(data, "webflow-sites", site, [first, second]) as port:
        session, view = port.open("index")
        assert "Add a Webflow Token" in says(view) and not site.calls
        session, view = fails_then_recovers(port, site, "index", preferences={"webflowToken": first})
        sections = [n for n in nodes(view["root"]) if n["type"] == "Grid.Section"]
        assert [(s["props"]["title"], len(s["children"])) for s in sections] == [("Recently Published", 8), ("All Sites", 2)]
        assert titles(view, "Grid.Item")[0] == "Site 10" and titles(view, "Grid.Item")[-1] == "Site 1"
        assert item(view, "Site 9", "Grid.Item")["content"] == "https://cdn.example/9.png" and item(view, "Site 10", "Grid.Item")["content"].startswith("data:image/svg")
        for title in ["Open in Designer", "Open Live Site", "Open Site Settings"]:
            press(port, session, view, title, "Site 10", "Grid.Item")
        assert opened(port) == ["https://webflow.com/design/site-10", "https://site-10.webflow.io/", "https://webflow.com/dashboard/sites/site-10"]
        view = press(port, session, view, "Show Assets", "Site 10", "Grid.Item")
        assert titles(view, "Grid.Item") == ["logo.png", "doc.pdf"]
        press(port, session, view, "Copy Asset Address", "doc.pdf", "Grid.Item")
        assert copied(port) == "https://cdn.example/doc.pdf"
        assert len(titles(back(port, session, view), "Grid.Item")) == 10
        _, view = port.open("index", preferences={"webflowToken": f"{first}, {second} bad-token"})
        assert titles(view, "Grid.Item")[0] == "Другой 😀" and "1 token was not accepted" in json.dumps(view)
        assert "Token Refused" in says(port.open("index", preferences={"webflowToken": "bad"})[1])


# --- Postman ----------------------------------------------------------------------------------

PM_KEY = "PMAK-secret"


def test_postman_send_request(data):
    collection = {"variable": [{"key": "base", "value": "https://service.example"}], "item": [
        {"name": "Папка", "auth": {"type": "bearer"}, "item": [{"name": "Get user", "request": {"method": "GET", "header": [{"key": "X-Team", "value": "{{team}}"}],
            "url": {"raw": "{{base}}/users/:id?q=1&empty=", "query": [{"key": "q", "value": "1"}, {"key": "empty", "value": ""}]}}}]},
        {"name": "Create", "request": {"method": "POST", "url": "https://service.example/users"}}]}
    keyed = lambda answer: lambda query, body, headers: answer if headers.get("x-api-key") == PM_KEY else (401, {})  # noqa: E731
    hits = []

    def service(query, body, headers):
        hits.append((query, headers.get("x-team")))
        assert "x-api-key" not in headers and PM_KEY not in json.dumps(headers)
        return {"name": "Анна 😀", "id": 7}
    site = Site({"GET api.getpostman.com/collections": keyed({"collections": [{"id": "c1", "uid": "9-c1", "name": "My API", "isPublic": True}]}),
                 "GET api.getpostman.com/collections/9-c1": keyed({"collection": collection}), "GET service.example/users/a/b": service})
    with drive(data, "postman", site, [PM_KEY]) as port:
        assert "Add Your Postman API Key" in says(port.open("sendRequest")[1])
        session, view = fails_then_recovers(port, site, "sendRequest", preferences={"accessToken": PM_KEY})
        assert extras(item(view, "My API")) == ["Public"]
        view = press(port, session, view, "Show Requests", "My API")
        assert titles(view) == ["Get user", "Create"] and "Only GET can be sent" in extras(item(view, "Create"))
        assert "Prepare Request" not in [a["title"] for a in view["actions"] if a["id"] in item(view, "Create")["actionIds"]]
        assert titles(port.search(session, "папка")) == ["Get user"]
        view = port.search(session, "")
        view = press(port, session, view, "Prepare Request", "Get user")
        shown = fields(view)
        assert shown["var0"]["defaultValue"] == "https://service.example" and shown["query0"]["defaultValue"] == "1" and shown["headers"]["defaultValue"] == "X-Team: {{team}}"
        assert "bearer" in json.dumps(view)
        form = {"var0": shown["var0"]["defaultValue"], "var1": "red", "query0": "мир & co", "query1": "", "headers": "X-Team: {{team}}"}
        view = press(port, session, view, "Send Request", **form, step0="")
        assert fields(view)["step0"]["error"] and not hits
        view = press(port, session, view, "Send Request", **form, step0="a/b")
        assert hits == [({"q": "мир & co"}, "red")], hits
        assert facts(view)["Status"] == "200" and '"name": "Анна 😀"' in says(view) and says(view).startswith("# HTTP 200")
        view = press(port, session, view, "Copy Response")
        assert json.loads(copied(port)) == {"name": "Анна 😀", "id": 7}
        site.table["GET service.example/users/a/b"] = (500, "```oops")
        view = press(port, session, view, "Send Again")
        assert "# HTTP 500" in says(view) and "````" in says(view)
        view = back(port, session, view)
        assert fields(view)["step0"]["defaultValue"] == "a/b"


# --- Firecrawl --------------------------------------------------------------------------------

FC = {"apiKey": "fc-secret"}


def test_firecrawl_llms_txt(data):
    progress, base = [], "api.firecrawl.dev/v2"

    def page(url, title, status=200):
        return {"metadata": {"sourceURL": url, "statusCode": status}, "json": {"title": title, "description": "О чём это"}, "markdown": f"# {title}\n```code```"}

    def status(query, body, headers):
        if query.get("skip"):
            return {"success": True, "status": "completed", "data": [page("https://site.example/", "Home")]}
        progress.append(1)
        if len(progress) < 3:
            return {"success": True, "status": "scraping", "total": 3, "completed": len(progress), "next": f"https://{base}/batch/scrape/job-1?skip=1"}
        return {"success": True, "status": "completed", "completed": 3, "next": f"https://{base}/batch/scrape/job-1?skip=1",
                "data": [page("https://site.example/b", "Second"), page("https://site.example/gone", "Gone", 404)]}
    site = Site({f"POST {base}/map": bearer("fc-secret", {"success": True, "links": [{"url": "https://site.example/b"}, {"url": "https://site.example/gone"}]}),
                 f"POST {base}/batch/scrape": bearer("fc-secret", {"success": True, "id": "job-1"}), f"GET {base}/batch/scrape/job-1": bearer("fc-secret", status)})
    with drive(data, "firecrawl", site, ["fc-secret"]) as port:
        port.open("open-firecrawl")
        assert opened(port) == ["https://firecrawl.dev/"]
        assert "Add Your Firecrawl API Key" in says(port.open("generate-llms-txt")[1])
        session, view = port.open("generate-llms-txt", preferences=FC)
        view = press(port, session, view, "Generate", url="nope", maxUrls="500", showFullText=False)
        assert fields(view)["url"]["error"] and fields(view)["maxUrls"]["error"] and not site.calls
        site.down = (503, "x")
        view = press(port, session, view, "Generate", url="site.example", maxUrls="5", showFullText=True)
        assert "HTTP 503" in notice(view) and fields(view)["url"]["defaultValue"] == "site.example"
        site.down = (402, {})
        view = press(port, session, view, "Generate", url="site.example", maxUrls="5", showFullText=True)
        assert "Not Enough Credits" in notice(view)
        site.down = None
        site.calls.clear()
        view = press(port, session, view, "Generate", url="site.example", maxUrls="5", showFullText=True)
        assert site.calls[0][2] == {"url": "https://site.example/", "limit": 5, "includeSubdomains": False}
        assert site.calls[1][2]["urls"] == ["https://site.example/", "https://site.example/b", "https://site.example/gone"] and "markdown" in site.calls[1][2]["formats"]
        assert "read 1 of 3 pages" in says(view)
        site.down = (503, "x")
        view = port.refresh(session)
        assert "read 1 of 3 pages" in says(view), "one failed look must not end the job"
        site.down = None
        assert "read 2 of 3 pages" in says(port.refresh(session))
        view = port.refresh(session)
        assert facts(view)["Pages"] == "2" and port.refresh(session)["mode"] == "unchanged"
        view = press(port, session, view, "Copy llms.txt")
        assert copied(port) == "# https://site.example/ llms.txt\n\n- [Home](https://site.example/): О чём это\n- [Second](https://site.example/b): О чём это\n"
        press(port, session, view, "Copy llms-full.txt")
        assert "## Home" in copied(port) and "```code```" in copied(port) and "Gone" not in copied(port)
        assert len(site.sent("POST")) == 2


# --- Tana -------------------------------------------------------------------------------------

TN = {"workspaceApiToken": "tana-secret"}
TANA = "POST europe-west1-tagr-prod.cloudfunctions.net/addToNodeV2"


def test_tana_notes_and_lists(data):
    site = Site({TANA: bearer("tana-secret", {"children": []})})
    with drive(data, "tana", site, ["tana-secret"]) as port:
        assert "Add Your Tana Token" in says(port.open("quickAddCommand")[1])
        session, view = port.open("manageTargetNodesCommand", preferences=TN)
        assert "No Target Nodes" in says(view)
        view = press(port, session, view, "Add Target Node")
        view = press(port, session, view, "Add", name="", node="x")
        assert fields(view)["name"]["error"] and fields(view)["node"]["error"]
        view = press(port, session, view, "Add", name="Работа", node="https://app.tana.inc?nodeid=node_12345")
        assert titles(view) == ["Работа"] and items(view)[0]["subtitle"] == "node_12345" and "Added" in notice(view)
        view = press(port, session, view, "Add Target Node")
        view = press(port, session, view, "Add", name="работа", node="other_12345")
        assert "used already" in fields(view)["name"]["error"]

        session, view = port.open("manageSupertagsCommand", preferences=TN)
        view = press(port, session, view, "Add Supertag")
        view = press(port, session, view, "Add", name="todo", node="tag_1234567", color="green")
        view = press(port, session, view, "Edit", "todo")
        assert fields(view)["color"]["defaultValue"] == "green"
        view = press(port, session, view, "Save Changes", name="идея", node="tag_1234567", color="blue")
        assert titles(view) == ["идея"]
        press(port, session, view, "Copy Node ID", "идея")
        assert copied(port) == "tag_1234567"

        session, view = port.open("quickAddCommand", preferences=TN)
        site.down = (503, "x")
        view = press(port, session, view, "Create Note", note0="Купить молоко 😀", target="node_12345", tags=["идея"])
        assert "HTTP 503" in notice(view) and fields(view)["note0"]["defaultValue"] == "Купить молоко 😀" and len(site.calls) == 1
        site.down = None
        view = press(port, session, view, "Create Note", note0="Купить молоко 😀", target="node_12345", tags=["идея"])
        assert site.calls[-1][2] == {"targetNodeId": "node_12345", "nodes": [{"name": "Купить молоко 😀", "supertags": [{"id": "tag_1234567"}]}]}
        shown = fields(view)
        assert "Note Added" in notice(view) and "note0" not in shown and shown["note1"]["defaultValue"] == "" and shown["target"]["defaultValue"] == "node_12345" and shown["tags"]["defaultValue"] == ["идея"]
        view = press(port, session, view, "Create Note", note1=" ", target="INBOX", tags=[])
        assert fields(view)["note1"]["error"] and len(site.calls) == 2
        view = press(port, session, view, "Create Note", note1="x", target="INBOX", tags=[])
        assert site.calls[-1][2] == {"targetNodeId": "INBOX", "nodes": [{"name": "x"}]}
        site.table[TANA] = (401, {})
        assert "Token Refused" in notice(press(port, session, view, "Create Note", note2="y", target="INBOX", tags=[]))

        session, view = port.open("manageTargetNodesCommand", preferences=TN)
        port.say["response"] = 0
        press(port, session, view, "Remove", "Работа")
        port.say["response"] = 1
        assert "No Target Nodes" in says(press(port, session, view, "Remove", "Работа")) and len(asked(port)) == 2


# --- UpNote -----------------------------------------------------------------------------------

def test_upnote_commands(data):
    with drive(data, "upnote", Site({})) as port:
        session, view = port.open("create-note")
        assert fields(view)["markdown0"]["defaultValue"] is True
        view = press(port, session, view, "Create Note", title0="", textarea0="", notebook0="", markdown0=False, new_window0=False)
        assert opened(port)[-1] == "upnote://x-callback-url/note/new" and "title1" in fields(view)
        view = press(port, session, view, "Create Note", title1="Дом & сад", textarea1="# a\nb+c", notebook1="My Notebook", markdown1=True, new_window1=True)
        link = urlsplit(opened(port)[-1])
        assert (link.scheme, link.netloc, link.path) == ("upnote", "x-callback-url", "/note/new")
        assert dict(parse_qsl(link.query.replace("+", "%2B"))) == {"title": "Дом & сад", "text": "# a\nb+c", "notebook": "My Notebook", "markdown": "true", "new_window": "true"}
        if sys.platform == "win32":
            long = "ы" * 3000
            view = press(port, session, view, "Create Note", title2="Long", textarea2=long, notebook2="", markdown2=True, new_window2=False)
            assert opened(port)[-1] == "upnote://x-callback-url/note/new?title=Long" and copied(port) == long and "Paste the Text" in notice(view)
        session, view = port.open("view-tag")
        view = press(port, session, view, "Show Notes with Tag", tag0=" ")
        assert fields(view)["tag0"]["error"]
        before = len(opened(port))
        press(port, session, view, "Show Notes with Tag", tag0="#работа")
        assert opened(port)[before:] == ["upnote://x-callback-url/tag/view?tag=%D1%80%D0%B0%D0%B1%D0%BE%D1%82%D0%B0"]
        session, view = port.open("create-notebook")
        press(port, session, view, "Create Notebook", title0="Plans 2027")
        assert opened(port)[-1] == "upnote://x-callback-url/notebook/new?title=Plans%202027"


# --- signing in -------------------------------------------------------------------------------

class Tokens:
    """A token service that replaces the refresh token on each use."""

    def __init__(self, prefix, first):
        self.prefix, self.first, self.round = prefix, first, 0

    def __call__(self, query, body, headers):
        if body["grant_type"] == "refresh_token":
            if body["refresh_token"] != f"{self.prefix}-refresh-{self.round}":
                return 400, {"error": "invalid_grant"}
            assert body["client_id"] == "client-1" and body["client_secret"] == APP_SECRET
        elif not self.first(body):
            return 400, {"error": "invalid_grant"}
        self.round += 1
        return {"access_token": f"{self.prefix}-access-{self.round}", "refresh_token": f"{self.prefix}-refresh-{self.round}", "expires_in": 3600}

    def guard(self, answer):
        def check(query, body, headers):
            if headers.get("authorization") != f"Bearer {self.prefix}-access-{self.round}":
                return 401, {"error": "token expired"}
            return answer(query, body, headers) if callable(answer) else answer
        return check


APP_SECRET, CODE = "app-secret-77", "NA_code_55"


# --- Oura -------------------------------------------------------------------------------------

OURA = {"client_id": "client-1", "client_secret": APP_SECRET, "unit_measurement": "metric"}
OURA_SECRETS = [APP_SECRET, CODE, "oura-access", "oura-refresh"]
TODAY = datetime.now().date()
OURA_API = "GET api.ouraring.com/v2/usercollection"


def oura():
    proof = {}

    def first(body):
        digest = base64.urlsafe_b64encode(hashlib.sha256(body["code_verifier"].encode()).digest()).decode().rstrip("=")
        return body["code"] == CODE and body["client_id"] == "client-1" and body["client_secret"] == APP_SECRET and body["redirect_uri"] == "http://localhost/oura" and digest == proof["challenge"]
    tokens = Tokens("oura", first)
    day, before = str(TODAY), str(TODAY - timedelta(days=1))

    def daily(name, records):
        def answer(query, body, headers):
            assert query["start_date"] <= query["end_date"]
            return {"data": [r for r in records if query["start_date"] <= r["day"] <= query["end_date"]]}
        return f"{OURA_API}/{name}", tokens.guard(answer)
    stamp = f"{day}T10:00:00+00:00"
    table = {"POST api.ouraring.com/oauth/token": tokens,
             f"{OURA_API}/personal_info": tokens.guard({"age": 31, "weight": 70.5, "height": 1.8, "biological_sex": "female", "email": "me@mail.example"})}
    table.update([
        daily("daily_readiness", [{"day": before, "score": 1}, {"day": day, "score": 81, "temperature_deviation": -0.2, "contributors": {"previous_night": 77, "activity_balance": 55, "hrv_balance": None}}]),
        daily("daily_sleep", [{"day": day, "score": 72, "contributors": {"deep_sleep": 90}}]),
        daily("daily_activity", [{"day": day, "score": 66, "steps": 12345, "active_calories": 400, "total_calories": 2400, "equivalent_walking_distance": 9100, "meters_to_target": -500,
                                  "high_activity_time": 600, "medium_activity_time": 3900, "contributors": {"stay_active": 60}}]),
        daily("workout", [{"day": before, "activity": "cycling", "intensity": "hard", "distance": 20000, "calories": 500, "start_datetime": f"{before}T10:00:00+00:00", "end_datetime": f"{before}T11:00:00+00:00"},
                          {"day": day, "activity": "running", "intensity": "moderate", "distance": 5000, "calories": None, "start_datetime": stamp, "end_datetime": stamp.replace("10:00", "10:30", 1)}]),
        daily("daily_resilience", [{"day": before, "level": "solid", "contributors": {"sleep_recovery": 60.4, "daytime_recovery": 50, "stress": 40}}, {"day": day, "level": "strong", "contributors": {}}]),
        daily("daily_stress", [{"day": day, "stress_high": 3900, "recovery_high": 600, "day_summary": "restored"}])])
    return Site(table), tokens, proof


def connect_oura(port, proof, command="index"):
    session, view = port.open(command, preferences=OURA)
    assert fields(view)["redirect"]["defaultValue"] == "http://localhost/oura"
    view = press(port, session, view, "Open Oura Sign-In", redirect="http://localhost/oura")
    page = urlsplit(opened(port)[-1])
    query = dict(parse_qsl(page.query))
    assert page.netloc == "cloud.ouraring.com" and query["client_id"] == "client-1" and query["code_challenge_method"] == "S256" and "daily" in query["scope"]
    proof["challenge"] = query["code_challenge"]
    return session, view, query["state"]


def test_oura_views(data):
    site, tokens, proof = oura()
    with drive(data, "oura", site, OURA_SECRETS) as port:
        assert "Add Your Oura Application" in says(port.open("index")[1])
        port.open("summary", preferences=OURA, error="Oura Is Not Connected")
        assert not site.calls
        session, view, state = connect_oura(port, proof)
        reply = press(port, session, view, "Connect", codeSecret="http://localhost/oura?code=x&state=other")
        assert "another sign-in" in notice(reply) and not site.calls
        reply = press(port, session, reply, "Connect", codeSecret="wrong")
        assert "Oura Refused" in notice(reply)
        view = press(port, session, reply, "Connect", codeSecret=f"http://localhost/oura?code={CODE}&state={state}")
        assert "Oura Connected" in notice(view) and item(view, "Height")["subtitle"] == "1.80 m" and item(view, "Weight")["subtitle"] == "70.5 kg"
        _, view = port.open("index", preferences={**OURA, "unit_measurement": "imperial"})
        assert item(view, "Height")["subtitle"] == "5 ft 11 in"

        _, reply = port.open("summary", preferences=OURA)
        assert reply["mode"] == "no-view" and "Readiness 81 · Sleep 72 · Activity 66 · Steps 12,345 · 9.1 km" in json.dumps(reply, ensure_ascii=False)
        assert site.sent("daily_activity")[-1][1] == {"start_date": str(TODAY), "end_date": str(TODAY + timedelta(days=1))}
        _, view = fails_then_recovers(port, site, "readiness", preferences=OURA)
        assert item(view, "Readiness Score")["subtitle"] == "81" and item(view, "Previous Night")["subtitle"] == "77" and item(view, "HRV Balance")["subtitle"] == "N/A" and item(view, "Temperature Deviation")["subtitle"] == "-0.2 °C"
        _, view = port.open("sleep", preferences=OURA)
        assert item(view, "Sleep Score")["subtitle"] == "72" and item(view, "Deep Sleep")["subtitle"] == "90"
        _, view = port.open("activity", preferences=OURA)
        assert "Steps 12,345" in extras(item(view, "Activity Score")) and item(view, "Distance Goal")["subtitle"] == "Reached, 500 m more" and "Medium 1 h 05 min" in extras(item(view, "Movement"))
        _, view = port.open("workouts", preferences=OURA)
        assert len(titles(view)) == 2 and item(view, "Total")["subtitle"] == "30 min in 1 workouts"
        _, view = port.open("workouts", preferences=OURA, arguments={"days": "7"})
        assert titles(view)[1].startswith("Running") and titles(view)[2].startswith("Cycling") and extras(item(view, "Total")) == ["25.0 km", "500 Cal"]
        assert "whole number" in says(port.open("workouts", preferences=OURA, arguments={"days": "семь"})[1])
        _, view = port.open("resilience", preferences=OURA)
        assert [i["subtitle"] for i in items(view)] == ["Strong", "Solid"] and "Sleep 60" in extras(items(view)[1]) and "Sleep N/A" in extras(items(view)[0])
        _, view = port.open("stress", preferences=OURA)
        assert extras(items(view)[0]) == ["Stress 1 h 05 min", "Recovery 10 min"]
        site.table[f"{OURA_API}/daily_sleep"] = tokens.guard({"data": []})
        assert "No Sleep Data" in says(port.open("sleep", preferences=OURA)[1])


def test_oura_keeps_and_ends_the_sign_in(data):
    site, tokens, proof = oura()
    with drive(data, "oura", site, OURA_SECRETS) as port:
        session, view, _ = connect_oura(port, proof)
        press(port, session, view, "Connect", codeSecret=CODE)
    guard, refused = site.table[f"{OURA_API}/personal_info"], []

    def once(query, body, headers):
        if not refused:
            refused.append(1)
            return 401, {}
        return guard(query, body, headers)
    site.table[f"{OURA_API}/personal_info"] = once
    with drive(data, "oura", site, OURA_SECRETS) as port:
        session, view = port.open("index", preferences=OURA)
        assert item(view, "Age")["subtitle"] == "31" and tokens.round == 2, "the sign-in is renewed when Oura refuses the token"
        port.say["response"] = 0
        press(port, session, view, "Sign Out")
        port.say["response"] = 1
        assert view["root"]["type"] == "List" and press(port, session, view, "Sign Out")["root"]["type"] == "Form"
        assert not list(data.glob("oura*"))


def test_oura_menu_bar(data):
    site, tokens, proof = oura()
    with drive(data, "oura", site, OURA_SECRETS, effects=TRAY) as port:
        port.open("menu-bar", preferences=OURA)
        assert any(i.get("commandName") == "index" for i in trays(port)[-1]["items"]) and not site.calls
        session, view, _ = connect_oura(port, proof)
        press(port, session, view, "Connect", codeSecret=CODE)
        pump(port, 2)
        menu = trays(port)[-1]
        assert menu["title"] == "81 · 72 · 66" and {"Readiness: 81", "Steps: 12,345", "Distance: 9.1 km"} <= {i["title"] for i in menu["items"]}
        port.open("menu-bar", preferences={**OURA, "showScoresInTitle": False})
        assert trays(port)[-1]["title"] == "" and "81" in trays(port)[-1]["tooltip"]
    site.down = (503, "down")
    with drive(data, "oura", site, OURA_SECRETS, effects=TRAY) as port:
        port.request("background.activate", key="menu-bar", data={})
        pump(port, 1)
        assert "HTTP 503" in trays(port)[-1]["tooltip"]
        site.down = None
        click(port, "Refresh Now")
        assert trays(port)[-1]["tooltip"] == "Oura: 81 · 72 · 66"
        click(port, "Remove This Item")
        assert ("host.background.release", {"key": "menu-bar"}) in port.calls


# --- WHOOP ------------------------------------------------------------------------------------

WHOOP_SECRETS = [APP_SECRET, CODE, "whoop-access", "whoop-refresh"]


def whoop():
    tokens = Tokens("whoop", lambda body: body["code"] == CODE and body["client_secret"] == APP_SECRET and body["redirect_uri"] == "whoop://tezbar/done" and "code_verifier" not in body)
    api = "GET api.prod.whoop.com/developer/v2"
    hour = 3_600_000
    cycle = {"id": 5, "start": "2026-03-01T06:00:00Z", "end": None, "score_state": "SCORED", "score": {"strain": 12.34, "kilojoule": 8288.3}}
    sleep = {"id": "sl-1", "start": "2026-02-28T22:00:00Z", "end": "2026-03-01T06:00:00Z", "nap": False, "score": {
        "sleep_performance_percentage": 88, "respiratory_rate": 15.27, "sleep_needed": {"baseline_milli": 8 * hour},
        "stage_summary": {"total_in_bed_time_milli": 8 * hour, "total_awake_time_milli": hour, "total_slow_wave_sleep_time_milli": 2 * hour, "total_rem_sleep_time_milli": 2 * hour, "disturbance_count": 12}}}
    workout = {"id": "w-1", "sport_name": "running", "start": "2026-03-01T10:00:00Z", "end": "2026-03-01T11:00:00Z", "score": {
        "strain": 9.9, "average_heart_rate": 140, "max_heart_rate": 180, "kilojoule": 2000, "distance_meter": 10000, "altitude_gain_meter": 100, "zone_durations": {"zone_five_milli": hour / 4}}}
    lists = {"cycle": [cycle, {"id": 4, "start": "2026-02-28T06:00:00Z", "score_state": "PENDING_SCORE"}], "activity/sleep": [sleep], "activity/workout": [workout],
             "recovery": [{"cycle_id": 5, "sleep_id": "sl-1", "score": {"recovery_score": 44, "resting_heart_rate": 51, "hrv_rmssd_milli": 62.4}}]}
    table = {f"{api}/{path}": tokens.guard(lambda query, body, headers, found=found: {"records": found[:int(query["limit"])]}) for path, found in lists.items()}
    return Site({"POST api.prod.whoop.com/oauth/oauth2/token": tokens, **table}), tokens


def test_whoop(data):
    site, tokens = whoop()
    with drive(data, "whoop", site, WHOOP_SECRETS) as port:
        port.open("overview", error="WHOOP Is Not Connected")
        session, view = port.open("biometrics")
        assert view["root"]["type"] == "Form" and not site.calls
        view = press(port, session, view, "Open WHOOP Sign-In", client="client-1", clientSecret="", redirect="http://a.example")
        shown = fields(view)
        assert shown["clientSecret"]["error"] and shown["redirect"]["error"] and shown["client"]["defaultValue"] == "client-1"
        view = press(port, session, view, "Open WHOOP Sign-In", client="client-1", clientSecret=APP_SECRET, redirect="whoop://tezbar/done")
        page = urlsplit(opened(port)[-1])
        query = dict(parse_qsl(page.query))
        assert page.netloc == "api.prod.whoop.com" and "offline" in query["scope"] and len(query["state"]) >= 8
        view = press(port, session, view, "Connect", codeSecret=f"whoop://tezbar/done?code={CODE}&state={query['state']}")
        first = titles(view)[0]
        shown = facts(view, first)
        assert "WHOOP Connected" in notice(view) and shown["Recovery"] == "44%" and shown["Strain"] == "12.3" and shown["Calories"] == "1,981 Cal"
        assert shown["Asleep"] == "7 h 00 min" and shown["Deep"].startswith("25%") and shown["Restorative Sleep"].startswith("50%") and shown["Wake Events"] == "1.5 per hour"
        assert "still working" in facts(view, titles(view)[1])["Note"]

        _, reply = port.open("overview")
        assert reply["mode"] == "no-view" and "🟡 44% Recovery  ·  12.3 Strain  ·  88% Sleep  ·  1,981 Cal  ·  51 RHR" in json.dumps(reply, ensure_ascii=False)
        _, reply = port.open("overview", preferences={"recovery": "hide", "calories": "hide", "rhr": "hide", "hrv": "show"})
        assert "12.3 Strain  ·  88% Sleep  ·  62 HRV" in json.dumps(reply, ensure_ascii=False) and "Recovery" not in json.dumps(reply)
        _, view = fails_then_recovers(port, site, "workouts")
        shown = facts(view, titles(view)[0])
        assert titles(view)[0].endswith("Running"), titles(view)
        assert shown["Zone 5 (90–100%)"] == "25% · 15 min" and shown["Distance"] == "10.00 km", shown
        session, view = port.open("workouts", preferences={"units": "imperial"})
        assert facts(view, titles(view)[0])["Distance"] == "6.21 mi" and facts(view, titles(view)[0])["Climbed"] == "328 ft"
    # When the renewal is refused, the user can sign in again.
    tokens.round = 9
    with drive(data, "whoop", site, WHOOP_SECRETS) as port:
        session, view = port.open("biometrics")
        assert "Signed Out" in says(view)
        view = press(port, session, view, "Refresh")
        assert fields(view)["client"]["defaultValue"] == "client-1" and fields(view)["redirect"]["defaultValue"] == "whoop://tezbar/done"


def test_whoop_sign_out(data):
    site, _ = whoop()
    with drive(data, "whoop", site, WHOOP_SECRETS) as port:
        session, view = port.open("biometrics")
        view = press(port, session, view, "Open WHOOP Sign-In", client="client-1", clientSecret=APP_SECRET, redirect="whoop://tezbar/done")
        view = press(port, session, view, "Connect", codeSecret=CODE)
        port.say["response"] = 0
        press(port, session, view, "Sign Out")
        assert view["root"]["type"] == "List" and len(asked(port)) == 1
        port.say["response"] = 1
        view = press(port, session, view, "Sign Out")
        assert not fields(view)["client"].get("defaultValue") and not list(data.glob("whoop*"))
        port.open("overview", error="WHOOP Is Not Connected")


# --- LIFX -------------------------------------------------------------------------------------

LX = {"lifx_token": "lifx-secret"}


def lifx():
    able = {"has_color": True, "has_variable_color_temp": True, "has_multizone": True, "min_kelvin": 2500, "max_kelvin": 9000}
    lamps = [{"id": "l1", "label": "Кухня", "power": "on", "connected": True, "brightness": 0.95, "color": {"hue": 120, "saturation": 1, "kelvin": 3500}, "group": {"name": "Home"},
              "location": {"name": "Flat"}, "last_seen": "2026-03-01T10:00:00Z", "product": {"name": "LIFX Z", "capabilities": able}},
             {"id": "l2", "label": "Hall", "power": "off", "connected": False, "brightness": 0.5, "color": {}, "group": {}, "product": {"name": "White", "capabilities": {}}}]
    base = "api.lifx.com/v1"

    def results(*states):
        return 207, {"results": [{"id": f"l{n}", "label": lamps[n - 1]["label"], "status": state} for n, state in enumerate(states, 1)]}

    def state(query, body, headers):
        lamps[0].update({name: value for name, value in body.items() if name in ("power", "brightness")})
        return results("ok")

    def toggle(query, body, headers):
        lamps[0]["power"] = "off" if lamps[0]["power"] == "on" else "on"
        return results("ok")
    table = {f"GET {base}/lights/all": lambda *_: lamps, f"PUT {base}/lights/id:l1/state": state, f"POST {base}/lights/id:l1/toggle": toggle,
             f"POST {base}/lights/id:l2/toggle": (207, {"results": [{"id": "l2", "label": "Hall", "status": "offline"}]}),
             f"PUT {base}/lights/all/state": results("ok", "offline"), f"POST {base}/lights/all/effects/move": results("ok"), f"POST {base}/lights/id:l1/effects/off": results("ok"),
             f"GET {base}/scenes": [{"uuid": "sc-1", "name": "Вечер", "states": [{}, {}]}], f"PUT {base}/scenes/scene_id:sc-1/activate": results("ok", "timed_out")}
    return Site({key: bearer("lifx-secret", answer) for key, answer in table.items()}), lamps


def test_lifx_lights(data):
    site, lamps = lifx()
    with drive(data, "lifx", site, ["lifx-secret"]) as port:
        assert "Add Your LIFX Token" in says(port.open("index")[1]) and not site.calls
        session, view = fails_then_recovers(port, site, "index", preferences=LX)
        assert extras(item(view, "Кухня")) == ["95%", "On"] and "Offline" in extras(item(view, "Hall")) and item(view, "Кухня")["icon"]["tintColor"] == "#00ff00"
        view = press(port, session, view, "Turn Off", "Кухня")
        assert lamps[0]["power"] == "off" and "Turn On" in [a["title"] for a in view["actions"] if a["id"] in item(view, "Кухня")["actionIds"]]
        reply = press(port, session, view, "Turn On", "Hall")
        assert "Hall is offline" in notice(reply) and reply["effects"][0]["style"] == "failure"
        view = press(port, session, reply, "Increase Brightness", "Кухня")
        assert site.sent("/state")[-1][2] == {"brightness": 1.0} and "Brightness 100%" in notice(view)
        view = press(port, session, view, "Make Warmer", "Кухня")
        assert site.sent("/state")[-1][2] == {"color": "kelvin:2500"}
        for command, row, body in [("Set Brightness", "30%", {"brightness": 0.3}), ("Set Color", "Mint", {"color": "#00ff99"}), ("Set Color Temperature", "4000 K, Neutral", {"color": "kelvin:4000"})]:
            view = press(port, session, view, command, "Кухня")
            view = press(port, session, view, "Set", row)
            assert site.sent("/state")[-1][2] == body and "Кухня" in titles(view), command
        view = press(port, session, view, "Set Custom Color", "Кухня")
        view = press(port, session, view, "Set Color", hex="красный")
        assert fields(view)["hex"]["error"]
        view = back(port, session, press(port, session, view, "Set Color", hex="F80"))
        assert site.sent("/state")[-1][2] == {"color": "#ff8800"}
        view = press(port, session, view, "Turn Off Effect", "Кухня")
        assert site.sent("effects/off")
        view = press(port, session, view, "Show Details")
        assert facts(view, "Кухня")["Model"] == "LIFX Z" and facts(view, "Кухня")["Location"] == "Flat"
        assert "Token Refused" in says(port.open("index", preferences={"lifx_token": "no"})[1])


def test_lifx_scenes_effects_and_all_lights(data):
    site, _ = lifx()
    with drive(data, "lifx", site, ["lifx-secret"]) as port:
        session, view = fails_then_recovers(port, site, "viewScenes", preferences=LX)
        assert extras(item(view, "Вечер")) == ["2 lights"]
        reply = press(port, session, view, "Set Scene", "Вечер")
        assert "Scene Set" in notice(reply) and "Hall did not answer in time" in notice(reply) and site.calls[-1][2] == {"duration": 3}
        session, view = port.open("viewEffects", preferences={**LX, "move_effect_period": "2.5"})
        press(port, session, view, "Move Backward", "Move")
        assert site.calls[-1][2] == {"direction": "backward", "period": 2.5, "power_on": True}
        _, reply = port.open("turnOnAllLights", preferences=LX)
        assert "Turned on 1 light; Hall is offline" in json.dumps(reply) and site.calls[-1][2] == {"power": "on"}
        port.open("turnOffAllLights", preferences=LX)
        assert site.calls[-1][2] == {"power": "off"} and len(site.sent("PUT api.lifx.com/v1/lights/all/state")) == 2
        site.down = (503, "x")
        port.open("turnOffAllLights", preferences=LX, error="HTTP 503")
        assert len(site.sent("PUT api.lifx.com/v1/lights/all/state")) == 3, "a change is not sent twice"
        port.open("turnOnAllLights", error="Add Your LIFX Token")


# --- Elgato Key Light -------------------------------------------------------------------------

class Lamps:
    """Two lamps. `where` maps an address to a lamp, as the network does."""

    def __init__(self):
        self.state = {"a": {"on": 1, "brightness": 40, "temperature": 200}, "b": {"on": 0, "brightness": 98, "temperature": 340}}
        self.where = {"192.0.2.1": "a", "192.0.2.2": "b"}
        self.found = [{"id": "a._elg", "name": "Lamp A", "host": "192.0.2.1", "port": 9123}, {"id": "b._elg", "name": "Lamp B", "host": "192.0.2.2", "port": 9123}]
        self.searches, self.puts = 0, []

    def __call__(self, method, host, path, query, headers, body):
        if host == "key-lights.test":
            self.searches += 1
            return 200, self.found
        lamp = self.where.get(host)
        if lamp is None:
            return 404, {}
        if path == "/elgato/accessory-info":
            return 200, {"displayName": "Стол 😀" if lamp == "a" else ""}
        assert path == "/elgato/lights"
        if method == "PUT":
            sent = json.loads(body)
            assert sent["numberOfLights"] == 1
            self.state[lamp] = sent["lights"][0]
            self.puts.append((lamp, sent["lights"][0]))
        return 200, {"numberOfLights": 1, "lights": [self.state[lamp]]}


def lamp(on, brightness, temperature):
    return {"on": on, "brightness": brightness, "temperature": temperature}


def test_elgato_commands(data):
    lamps = Lamps()
    with drive(data, "elgato-key-light", lamps) as port:
        found, lamps.found = lamps.found, []
        port.open("toggle", error="No Key Light was found")
        port.open("discoverLights", error="No Key Light was found")
        lamps.found = found
        _, reply = port.open("discoverLights")
        assert "Found 2 lights: Стол 😀, Lamp B" in json.dumps(reply, ensure_ascii=False)
        searches = lamps.searches
        _, reply = port.open("toggle")
        assert "Turned off 2 lights" in json.dumps(reply) and lamps.state == {"a": lamp(0, 40, 200), "b": lamp(0, 98, 340)}
        port.open("toggle")
        assert lamps.state["a"]["on"] == lamps.state["b"]["on"] == 1
        _, reply = port.open("increaseBrightness")
        assert "Brightness 45%" in json.dumps(reply) and lamps.state["b"]["brightness"] == 100
        port.open("decreaseBrightness")
        assert (lamps.state["a"]["brightness"], lamps.state["b"]["brightness"]) == (40, 95)
        port.open("increaseTemperature")
        assert (lamps.state["a"]["temperature"], lamps.state["b"]["temperature"]) == (210, 344)
        port.open("decreaseTemperature")
        assert lamps.state["a"]["temperature"] == 200 and lamps.searches == searches, "known lamps are used without a search"
        # A lamp with a new address is found again.
        del lamps.where["192.0.2.1"]
        lamps.where["192.0.2.9"] = "a"
        lamps.found[0]["host"] = "192.0.2.9"
        port.open("increaseBrightness")
        assert lamps.state["a"]["brightness"] == 45 and lamps.searches == searches + 1
        lamps.where.pop("192.0.2.2")
        _, reply = port.open("toggle")
        assert "Not reached: Lamp B" in json.dumps(reply) and lamps.state["a"]["on"] == 0
        lamps.where.clear()
        port.open("toggle", error="Not reached")
        lamps.where["192.0.2.9"] = "a"
        _, reply = port.open("toggle")
        assert "Turned on 1 light" in json.dumps(reply)


def test_elgato_targets(data):
    lamps = Lamps()
    with drive(data, "elgato-key-light", lamps) as port:
        found, lamps.found = lamps.found, []
        session, view = port.open("configure-target-lights")
        assert "No Key Lights Found" in says(view)
        lamps.found = found
        view = press(port, session, view, "Search Again")
        assert titles(view) == ["All Lights", "Стол 😀", "Lamp B"] and item(view, "All Lights")["icon"]["tintColor"] == "green"
        view = press(port, session, view, "Select Light", "Lamp B")
        assert "Commands Control 1 light" in notice(view) and item(view, "All Lights")["icon"]["tintColor"] != "green"
        port.open("toggle")
        assert [name for name, _ in lamps.puts] == ["b"]
        view = press(port, session, view, "Deselect Light", "Lamp B")
        port.open("toggle", error="No light is selected")
        view = press(port, session, view, "Control All Lights", "All Lights")
        port.open("toggle")
        assert [name for name, _ in lamps.puts][1:] in (["a", "b"], ["b", "a"])
        view = press(port, session, view, "Add Light by Address")
        view = press(port, session, view, "Add Light", address="лампа")
        assert fields(view)["address"]["error"].startswith("Enter an address")
        view = press(port, session, view, "Add Light", address="192.0.2.50")
        assert "No Key Light answers" in fields(view)["address"]["error"]
        lamps.where["192.0.2.50"], lamps.state["c"] = "c", lamp(0, 1, 150)
        view = press(port, session, view, "Add Light", address="192.0.2.50")
        assert titles(view)[-1] == "192.0.2.50:9123"
        view = press(port, session, view, "Search Again")
        assert len(titles(view)) == 4, "a search keeps lamps that were added by hand"
        assert len(titles(press(port, session, view, "Remove Light", "192.0.2.50:9123"))) == 3


def test_elgato_presets(data):
    lamps = Lamps()
    with drive(data, "elgato-key-light", lamps) as port:
        session, view = port.open("apply-preset")
        assert titles(view) == ["Default", "Night", "Day", "Warm", "Cold"] and extras(item(view, "Day"))[0] == "80%"
        reply = press(port, session, view, "Activate", "Day")
        assert lamps.state["a"] == lamps.state["b"] == lamp(1, 80, 264) and "Set 2 lights: 80%" in notice(reply)
        view = press(port, session, reply, "Create Preset")
        view = press(port, session, view, "Save Preset", name="", icon="", brightness="101", temperature="много")
        assert all(fields(view)[name]["error"] for name in ("name", "brightness", "temperature"))
        view = press(port, session, view, "Save Preset", name="Созвон", icon="🎥", brightness="60", temperature="0")
        assert item(view, "Созвон")["icon"] == "🎥" and extras(item(view, "Созвон")) == ["60%", "7000 K"]
        view = press(port, session, view, "Edit", "Созвон")
        assert fields(view)["brightness"]["defaultValue"] == "60"
        view = press(port, session, view, "Save Preset", name="Созвон", icon="🎥", brightness="70", temperature="100")
        view = press(port, session, view, "Activate", "Созвон")
        assert lamps.state["a"] == lamp(1, 70, 344)
        port.say["response"] = 0
        press(port, session, view, "Delete", "Night")
        port.say["response"] = 1
        view = press(port, session, view, "Delete", "Night")
        assert titles(view) == ["Default", "Day", "Warm", "Cold", "Созвон"] and len(asked(port)) == 2
        assert titles(port.open("apply-preset")[1]) == titles(view)


# --- GitHub Profile ---------------------------------------------------------------------------

GH = {"username": "octo-cat", "githubToken": "ghp_secret"}


def test_github_profile(data):
    start = TODAY - timedelta(days=364)
    days = [{"date": str(start + timedelta(days=n)), "contributionCount": 2 if n >= 360 else 0, "contributionLevel": "SECOND_QUARTILE" if n >= 360 else "NONE"} for n in range(365)]
    calendar = {"totalContributions": 1010, "weeks": [{"contributionDays": days[n:n + 7]} for n in range(0, 365, 7)]}
    activity = {"data": {"user": {"contributionsCollection": {"contributionCalendar": calendar}, "repositories": {"nodes": [{"primaryLanguage": {"name": "Rust", "color": "#dea584"}}]}}}}
    repo = {"name": "Spoon_Knife", "html_url": "https://github.com/octo-cat/Spoon_Knife", "description": "Тест *x*", "language": "Rust", "stargazers_count": 1500, "updated_at": "2026-01-02T00:00:00Z", "fork": True}
    base = "api.github.com"
    site = Site({f"GET {base}/users/octo-cat": bearer("ghp_secret", {"login": "octo-cat", "name": "Окто <b>", "bio": "Hi # there", "followers": 12345, "public_repos": 8, "blog": "octo.example",
                                                                     "avatar_url": "https://avatars.example/u/1?v=4", "created_at": "2020-01-01T00:00:00Z"}),
                 f"GET {base}/users/octo-cat/repos": bearer("ghp_secret", [repo]), f"POST {base}/graphql": bearer("ghp_secret", activity)})
    with drive(data, "github-profile", site, ["ghp_secret"]) as port:
        assert "Check the GitHub Username" in says(port.open("show-github-profile", preferences={**GH, "username": "a/b"})[1])
        assert "Add a GitHub Token" in says(port.open("show-github-profile", preferences={"username": "octo-cat"})[1]) and not site.calls
        session, view = fails_then_recovers(port, site, "show-github-profile", preferences=GH)
        shown = facts(view)
        assert shown["Followers"] == "12,345" and shown["Contributions in a Year"] == "1,010" and shown["Last 30 Days"] == "10" and shown["Current Streak"] == shown["Longest Streak"] == "5 days"
        assert "Окто <b>" in says(view) and "\\<b\\>" in view["root"]["props"]["markdown"] and "u/1?v=4&s=96" in says(view)
        drawing = says(view).split("![Contributions](data:image/svg+xml;base64,")[1].split(")")[0]
        assert base64.b64decode(drawing).count(b"<rect") == 365
        for title in ["Open Profile in Browser", "Open Stars", "Open Pull Requests", "Open Website"]:
            press(port, session, view, title)
        assert opened(port)[1:] == ["https://github.com/octo-cat?tab=stars", "https://github.com/pulls?q=is%3Apr+author%3Aocto-cat", "https://octo.example/"]
        view = press(port, session, view, "Browse Repositories")
        assert extras(item(view, "Spoon_Knife"))[:3] == ["★ 1,500", "Fork", "Rust"]
        press(port, session, view, "Copy Clone Address", "Spoon_Knife")
        assert copied(port) == "https://github.com/octo-cat/Spoon_Knife.git"
        view = press(port, session, back(port, session, view), "Show Activity Charts")
        assert says(view).count("data:image/svg+xml;base64,") == 3 and facts(view)["Most Used Language"] == "Rust"
        view = back(port, session, view)
        assert facts(view)["Followers"] == "12,345"
        press(port, session, view, "Change User")
        assert port.calls[-1][0] == "host.settings.open"
        # One missing part does not hide the profile.
        site.table[f"POST {base}/graphql"] = (200, {"data": {"user": None}, "errors": [{"message": "Something broke"}]})
        _, view = port.open("show-github-profile", preferences=GH)
        assert "Something broke" in says(view) and facts(view)["Followers"] == "12,345" and "Current Streak" not in facts(view)
        site.table[f"GET {base}/users/octo-cat"] = (404, {})
        assert "User Not Found" in says(port.open("show-github-profile", preferences=GH)[1])


if __name__ == "__main__":
    run(globals())
