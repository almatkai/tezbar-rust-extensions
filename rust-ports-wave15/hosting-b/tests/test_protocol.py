"""Protocol tests for the hosting-b lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a real account or host.
"""
import base64
from contextlib import contextmanager
import csv
import io
import json
from pathlib import Path
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


# --- a fake service -------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path", with `prefix` left out. An answer is JSON data for
    `wrap`, a finished (status, body), or a function of the query and what was sent."""

    def __init__(self, prefix, table, allowed, wrap=lambda data: data):
        self.prefix, self.table, self.allowed, self.wrap = prefix, table, allowed, wrap
        self.down = self.stuck = None  # a status for every request, or only for changes
        self.writes, self.asked = [], []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{host}{unquote(path)}".removeprefix(self.prefix)
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        sent = body
        if "json" in headers.get("content-type", ""):
            sent = json.loads(body)
        elif "x-www-form-urlencoded" in headers.get("content-type", ""):
            sent = dict(parse_qsl(body.decode(), keep_blank_values=True))
        change = method != "GET"
        if change:
            self.writes.append((method, key, query, sent))
        else:
            self.asked.append((key, query))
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
        return answer if isinstance(answer, tuple) else (200, self.wrap(answer))


def bearer(token):
    return lambda _, headers: headers.get("authorization") == f"Bearer {token}"


@contextmanager
def drive(data, slug, site, secrets, *, effects=None):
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
        for secret in secrets:
            assert secret not in shown, "A secret is visible"
            assert secret.encode() not in stored, "A secret is stored in plain text"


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


def fails_and_recovers(port, site, command, preferences, good, **more):
    """Server trouble is retried, then shown; so is a refused key. "Refresh" recovers."""
    site.down, before = 503, len(site.asked)
    session, view = port.open(command, preferences=preferences, **more)
    assert "503" in whole(view), view
    assert len(site.asked) - before == 3, site.asked[before:]
    site.down, before = 401, len(site.asked)
    view = press(port, session, view, "Refresh")
    assert len(site.asked) - before == 1, "A refused key must not be sent again"
    press(port, session, view, "Open Settings")
    assert port.calls[-1][0] == "host.settings.open", port.calls[-1]
    site.down = None
    view = press(port, session, view, "Refresh")
    assert good in whole(view), view
    port.dispose(session)


def needs_setup(port, command, said, preferences=None, **more):
    session, view = port.open(command, preferences=preferences, **more)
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


def questions(port):
    return sum(name == "host.dialog.confirm" for name, _ in port.calls)


# --- Microsoft Tenant ID --------------------------------------------------------------------

CONTOSO, GOV, UNKNOWN = "11111111-2222-4333-8444-555555555555", "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee", "99999999-2222-4333-8444-555555555555"
MS_TOKENS = ["ms-device-0451", "ms-access-0451", "ms-refresh-0451", "ms-access-1984", "ms-refresh-1984"]
LOGIN = "login.microsoftonline.com"


def microsoft():
    def config(host, domain, tenant):
        return {f"GET {host}/{domain}/v2.0/.well-known/openid-configuration":
                {"issuer": f"https://{host}/{tenant}/v2.0", "tenant_region_scope": "EU"}}

    def realm(query, _):
        return {
            "user@contoso.com": {"NameSpaceType": "Managed", "FederationBrandName": "=Контосо, Ltd"},
            "user@fed.example": {"NameSpaceType": "Federated", "FederationBrandName": "Fed", "AuthURL": "https://sts.fed.example/adfs"},
        }.get(query["login"], {"NameSpaceType": "Unknown"})

    table = {
        **config(LOGIN, "contoso.com", CONTOSO), **config(LOGIN, "fed.example", CONTOSO),
        **config("login.microsoftonline.us", "agency.example", GOV),
        f"GET {LOGIN}/getuserrealm.srf": realm,
        "GET login.microsoftonline.us/getuserrealm.srf": realm,
    }
    return Site("", table, lambda *_: True)


def tenant_effects(selected="", clipboard=""):
    world = {"selection": selected, "clipboard": clipboard}
    return world, {"host.selection.read": lambda _: world["selection"], "host.clipboard.read": lambda _: world["clipboard"],
                   "host.clipboard.pasteText": True}


def test_tenant_find(data):
    site, (_, effects) = microsoft(), tenant_effects()
    with drive(data, "microsoft-tenant-id", site, [], effects=effects) as port:
        session, view = port.open("find-tenant-id")
        assert "Find a Microsoft Tenant ID" in whole(view) and not site.asked
        assert "Keep Typing" in whole(port.search(session, "conto")) and not site.asked
        view = port.search(session, "https://www.Contoso.com/about?x=1")
        assert titles(view) == [CONTOSO], titles(view)
        info = panel(view, CONTOSO)
        assert (info["Domain"], info["Organization"], info["Sign-In"], info["Cloud"], info["Region"]) == (
            "contoso.com", "=Контосо, Ltd", "Managed", "Commercial", "EU"), info
        assert copied(port, session, view, "Copy Tenant ID", CONTOSO) == CONTOSO
        assert copied(port, session, view, "Copy Azure CLI Command") == f"az login --tenant {CONTOSO}"
        assert copied(port, session, view, "Copy Azure PowerShell Command") == f"Connect-AzAccount -TenantId {CONTOSO}"
        assert copied(port, session, view, "Copy Graph PowerShell Command") == f"Connect-MgGraph -TenantId {CONTOSO}"
        assert json.loads(copied(port, session, view, "Copy as JSON"))["organization"] == "=Контосо, Ltd"
        assert opened(port, session, view, "Open Azure Portal") == "https://portal.azure.com/contoso.com"
        press(port, session, view, "Paste Tenant ID")
        assert port.calls[-1] == ("host.clipboard.pasteText", {"text": CONTOSO}), port.calls[-1]

        view = port.search(session, "contoso.com; a@fed.example nobody.example agency.example contoso.com 😀")
        assert titles(view) == [CONTOSO, CONTOSO, "nobody.example", GOV], titles(view)
        assert row(view, "nobody.example")["subtitle"] == "No Microsoft tenant uses this domain"
        assert "US Gov (GCC High / DoD)" in marks(view, GOV)
        assert opened(port, session, view, "Open Azure Portal", GOV) == "https://portal.azure.us/agency.example"
        rows = list(csv.reader(io.StringIO(copied(port, session, view, "Copy All as CSV"))))
        assert rows[0] == ["domain", "tenantId", "cloud", "organization", "authType"]
        assert rows[1] == ["contoso.com", CONTOSO, "Commercial", "'=Контосо, Ltd", "Managed"], rows
        assert len(rows) == 4
        assert copied(port, session, view, "Copy All Tenant IDs").split("\n") == [CONTOSO, CONTOSO, GOV]
        assert opened(port, session, view, "Open Federation Sign-In") == "https://sts.fed.example/adfs"
        assert port.refresh(session)["mode"] == "unchanged"

        # The history: newest first, each domain once.
        view = port.search(session, "")
        assert [i["subtitle"] for i in items(view)] == ["contoso.com", "fed.example", "agency.example"], items(view)
        again = press(port, session, view, "Look Up Again", GOV)
        assert titles(again) == [GOV] and props(again)["searchText"] == "agency.example"
        view = back(port, session, again)
        view = press(port, session, view, "Remove from History", GOV)
        assert len(items(view)) == 2
        port.say["response"] = 0
        assert press(port, session, view, "Clear History")["mode"] == "unchanged"
        port.say["response"] = 1
        assert "Find a Microsoft Tenant ID" in whole(press(port, session, view, "Clear History"))


def test_tenant_find_fails_and_recovers(data):
    site, (_, effects) = microsoft(), tenant_effects()
    with drive(data, "microsoft-tenant-id", site, [], effects=effects) as port:
        site.down = 503
        session, view = port.open("find-tenant-id", arguments={"query": "contoso.com"})
        assert titles(view) == ["contoso.com"] and "503" in row(view, "contoso.com")["subtitle"], view
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == [CONTOSO]


def test_tenant_clipboard(data):
    site = microsoft()
    world, effects = tenant_effects(clipboard="mail anna@contoso.com, please")
    with drive(data, "microsoft-tenant-id", site, [], effects=effects) as port:
        def text():
            method, params = port.calls[-1]
            assert method == "host.clipboard.write", method
            return params["text"]

        _, reply = port.open("resolve-from-clipboard")
        assert text() == CONTOSO and reply["mode"] == "no-view", reply
        world["selection"] = "agency.example"
        port.open("resolve-from-clipboard")
        assert text() == GOV, "The selection goes first"
        world["selection"] = "agency.example, contoso.com"
        port.open("resolve-from-clipboard")
        assert text().startswith("domain,tenantId") and text().count("\n") == 2
        count = len(port.calls)
        world["selection"] = "nobody.example"
        port.open("resolve-from-clipboard", error="No Microsoft tenant uses this domain")
        world.update(selection="", clipboard="")
        port.open("resolve-from-clipboard", error="no domain")
        world["clipboard"] = "contoso.com"
        site.down = 503
        port.open("resolve-from-clipboard", error="503")
        assert not any(method == "host.clipboard.write" for method, _ in port.calls[count:])


def test_tenant_organization(data):
    site, (_, effects) = microsoft(), tenant_effects()
    token = f"POST {LOGIN}/organizations/oauth2/v2.0/token"
    graph = "GET graph.microsoft.com/v1.0/tenantRelationships/findTenantInformationByTenantId(tenantId='{}')".format
    site.table[f"POST {LOGIN}/organizations/oauth2/v2.0/devicecode"] = {
        "device_code": MS_TOKENS[0], "user_code": "ABCD-1234", "verification_uri": "https://microsoft.com/devicelogin", "expires_in": 900, "interval": 5}
    site.table[token] = (400, {"error": "authorization_pending"})
    site.table[graph(CONTOSO)] = {"tenantId": CONTOSO, "displayName": "Контосо 😀", "defaultDomainName": "contoso.com"}
    good = {"Bearer " + MS_TOKENS[1], "Bearer " + MS_TOKENS[3]}
    site.allowed = lambda key, headers: "graph" not in key or headers.get("authorization") in good
    with drive(data, "microsoft-tenant-id", site, MS_TOKENS, effects=effects) as port:
        session, view = port.open("lookup-by-tenant-id")
        assert "Look Up a Tenant by Its ID" in whole(view)
        assert "Not a Tenant ID" in whole(port.search(session, "contoso.com"))
        personal = "9188040d-6c67-4c5b-b112-36a304b66dad"
        assert panel(port.search(session, personal.upper()), personal)["Kind"] == "Personal Microsoft accounts"
        assert not site.asked and not site.writes, "All of this is known without a request"

        view = port.search(session, CONTOSO)
        assert "Sign-In Needed" in whole(view) and not site.writes
        assert port.refresh(session)["mode"] == "unchanged"
        view = press(port, session, view, "Sign In with Microsoft")
        assert "Your Code: ABCD-1234" in whole(view), view
        started = site.writes[0][3]
        assert started["client_id"] == "45666adf-6a4e-48d0-9801-217cb0e0f6da" and "CrossTenantInformation.ReadBasic.All" in started["scope"]
        press(port, session, view, "Copy Code and Open Microsoft")
        assert port.calls[-2] == ("host.clipboard.write", {"text": "ABCD-1234"})
        assert port.calls[-1][1]["target"] == "https://microsoft.com/devicelogin"
        assert port.refresh(session)["mode"] == "unchanged"
        site.table[token] = (400, {"error": "slow_down"})
        port.refresh(session)
        count = len(site.writes)
        assert port.refresh(session)["mode"] == "unchanged" and len(site.writes) == count, "One turn is skipped"
        site.table[token] = {"access_token": MS_TOKENS[1], "refresh_token": MS_TOKENS[2], "expires_in": 30}
        view = port.refresh(session)
        assert site.writes[-1][3]["device_code"] == MS_TOKENS[0]
        info = panel(view, CONTOSO)
        assert (info["Organization"], info["Domain"]) == ("Контосо 😀", "contoso.com"), info
        assert port.refresh(session)["mode"] == "unchanged"

        # The first token has run out by now.
        site.table[token] = {"access_token": MS_TOKENS[3], "refresh_token": MS_TOKENS[4], "expires_in": 3600}
        view = port.search(session, UNKNOWN)
        assert (site.writes[-1][3]["grant_type"], site.writes[-1][3]["refresh_token"]) == ("refresh_token", MS_TOKENS[2])
        assert row(view, UNKNOWN)["subtitle"] == "No Microsoft tenant has this ID"
        site.table[graph(UNKNOWN)] = (403, {"error": {"code": "Forbidden"}})
        assert "Permission Needed" in whole(press(port, session, view, "Refresh"))
        site.down = 503
        view = port.search(session, CONTOSO)
        assert "503" in whole(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert panel(view, CONTOSO)["Domain"] == "contoso.com"

        good.clear()
        view = press(port, session, view, "Refresh")
        assert "Sign In Again" in whole(view)
        view = press(port, session, view, "Refresh")
        assert "Sign-In Needed" in whole(view)
        site.table[token] = (400, {"error": "authorization_declined"})
        view = press(port, session, view, "Sign In with Microsoft")
        assert "The sign-in was declined." in whole(view), view

        # What was found goes to the history of the other command.
        assert titles(port.open("find-tenant-id")[1]) == [CONTOSO]
        needs_setup(port, "lookup-by-tenant-id", "Check the Application ID", {"clientId": "my app"}, arguments={"query": CONTOSO})


def test_tenant_sign_out(data):
    site, (_, effects) = microsoft(), tenant_effects()
    site.table[f"POST {LOGIN}/organizations/oauth2/v2.0/devicecode"] = {
        "device_code": MS_TOKENS[0], "user_code": "ABCD-1234", "verification_uri": "https://microsoft.com/devicelogin"}
    site.table[f"POST {LOGIN}/organizations/oauth2/v2.0/token"] = {"access_token": MS_TOKENS[1], "refresh_token": MS_TOKENS[2], "expires_in": 3600}
    with drive(data, "microsoft-tenant-id", site, MS_TOKENS, effects=effects) as port:
        session, view = port.open("lookup-by-tenant-id", arguments={"query": CONTOSO})
        view = press(port, session, view, "Sign In with Microsoft")
        assert row(view, CONTOSO)["subtitle"] == "No Microsoft tenant has this ID"
        assert list(Path(data).rglob("*.protected"))
        view = press(port, session, view, "Sign Out")
        assert toast(view) == "Signed Out: The saved sign-in was removed from this computer." and "Sign-In Needed" in whole(view)
        assert not list(Path(data).rglob("*.protected"))


# --- deSEC ----------------------------------------------------------------------------------

DESEC = {"token": "ds-secret-0451"}


def desec():
    def domains(query, _):
        if query["cursor"] == ":b":
            return [{"name": "пример.example", "minimum_ttl": 3600, "published": None}]
        link = '<https://desec.io/api/v1/domains/?cursor=>; rel="first", <https://desec.io/api/v1/domains/?cursor=:b>; rel="next"'
        return 200, [{"name": "a.example", "minimum_ttl": 60, "published": "2026-01-02T03:04:05Z"}], {"Link": link}

    sets = [
        {"type": "A", "subname": "", "ttl": 3600, "records": ["192.0.2.1", "192.0.2.2"], "touched": "2026-01-02T03:04:05Z"},
        {"type": "TXT", "subname": "www", "ttl": 60, "records": ['"v=spf1 -all"'], "touched": None},
    ]
    return Site("desec.io/api/v1/", {
        "GET domains/": domains, "GET domains/a.example/rrsets/": sets, "GET domains/a.example/zonefile/": "a.example. 60 IN A 192.0.2.1\n",
        "POST domains/": (201, {}), "POST domains/a.example/rrsets/": (201, {}),
        "DELETE domains/a.example/": (204, ""), "DELETE domains/a.example/rrsets/@/A/": (204, ""),
    }, lambda _, headers: headers.get("authorization") == f"Token {DESEC['token']}")


def test_desec(data):
    site = desec()
    with drive(data, "desec", site, DESEC.values()) as port:
        needs_setup(port, "domain-management", "deSEC token Needed")
        assert not site.asked
        fails_and_recovers(port, site, "domain-management", DESEC, "a.example")
        session, view = port.open("domain-management", preferences=DESEC)
        assert titles(view) == ["a.example", "пример.example"], titles(view)
        assert marks(view, "пример.example") == ["Not published yet"]
        assert titles(port.search(session, "ПРИМЕР")) == ["пример.example"]
        assert "No Matches" in whole(port.search(session, "zzz"))
        view = port.search(session, "")
        assert opened(port, session, view, "Open in deSEC", "a.example") == "https://desec.io/domains/a.example"
        said = press(port, session, view, "Copy Zone File", "a.example")
        assert toast(said) == "Zone File Copied: a.example" and port.calls[-1][1]["text"] == "a.example. 60 IN A 192.0.2.1\n"

        form = press(port, session, said, "Create Domain")
        form = press(port, session, form, "Create Domain", name="nonsense")
        assert wrong(form, "name") and fields(form)["name"]["defaultValue"] == "nonsense" and not site.writes
        site.table["POST domains/"] = (400, {"name": ["This domain name is unavailable."]})
        form = press(port, session, form, "Create Domain", name="taken.example")
        assert "This domain name is unavailable." in form["effects"][0]["title"]
        site.table["POST domains/"] = (201, {})
        view = press(port, session, form, "Create Domain", name=" New.Example. ")
        assert toast(view) == "Domain Created: new.example" and site.writes[-1][3] == {"name": "new.example"} and len(site.writes) == 2

        records = press(port, session, view, "Show Record Sets", "a.example")
        assert titles(records) == ["a.example", "www.a.example"] and "192.0.2.2" in beside(records, "a.example")
        assert panel(records, "www.a.example")["Subname"] == "www"
        assert copied(port, session, records, "Copy Records", "a.example") == "192.0.2.1\n192.0.2.2"
        form = press(port, session, records, "Create Record Set", "a.example")
        assert fields(form)["ttl"]["defaultValue"] == "3600"
        form = press(port, session, form, "Create Record Set", type="TXT", subname="", records=" ", ttl="soon")
        assert wrong(form, "records") and fields(form)["ttl"]["error"]
        records = press(port, session, form, "Create Record Set", type="TXT", subname="Mail", records="привет\nsay \"hi\"", ttl="60")
        assert toast(records) == "Record Set Created: TXT"
        assert site.writes[-1][3] == {"type": "TXT", "subname": "mail", "ttl": 60, "records": ['"привет"', '"say \\"hi\\""']}, site.writes[-1]
        records, sent = guarded(port, site, session, records, "Delete Record Set", "a.example", named=["A records of a.example"])
        assert sent[:2] == ("DELETE", "domains/a.example/rrsets/@/A/")
        view = back(port, session, records)
        _, sent = guarded(port, site, session, view, "Delete Domain", "a.example", named=["a.example"])
        assert sent[:2] == ("DELETE", "domains/a.example/")


# --- DreamHost ------------------------------------------------------------------------------

DREAM = {"api_key": "dh-secret-0451"}


def dreamhost():
    sites = [{"domain": "a.example", "type": "shared"}, {"domain": "магазин.example", "type": "redirect"}]

    def websites(query, _):
        start = int(query["offset"])
        return {"data": sites[start:start + 1], "meta": {"total": 2}}

    records = {"data": [
        {"name": "@", "domain": "a.example", "type": "MX", "value": "0 mx.dreamhost.com.", "isProtected": True, "managedBy": "mail"},
        {"name": "www", "domain": "www.a.example", "type": "TXT", "value": "длинный " * 30, "isProtected": False},
    ]}
    return Site("api.dreamhost.com/v1/", {
        "GET websites": websites, "GET dns/a.example": records, "GET tasks/7": {"taskId": 7, "status": "success"},
        "POST dns/a.example": (202, {"taskId": 7, "status": "pending"}), "DELETE dns/a.example": (202, {"taskId": 7, "status": "pending"}),
    }, bearer(DREAM["api_key"]))


def test_dreamhost(data):
    site = dreamhost()
    with drive(data, "dreamhost", site, DREAM.values()) as port:
        needs_setup(port, "manage-dns-records", "DreamHost API key Needed")
        fails_and_recovers(port, site, "manage-dns-records", DREAM, "a.example")
        session, view = port.open("manage-dns-records", preferences={"api_key": "old"})
        assert "New API Key Needed" in whole(view)
        assert opened(port, session, view, "Open API Keys").startswith("https://panel.dreamhost.com/")

        session, view = port.open("manage-dns-records", preferences=DREAM)
        assert titles(view) == ["a.example", "магазин.example"]
        assert opened(port, session, view, "Open Website", "a.example") == "https://a.example/"
        records = press(port, session, view, "Show DNS Records", "a.example")
        assert "Delete Record" not in offered(records, "@") and "Set by DreamHost: Mail" in marks(records, "@")
        assert copied(port, session, records, "Copy Value", "www") == "длинный " * 30
        form = press(port, session, records, "Add Record", "www")
        form = press(port, session, form, "Add Record", host="www", type="A", value="nowhere")
        assert "IPv4" in wrong(form, "value") and not site.writes
        records = press(port, session, form, "Add Record", host="mail.a.example", type="A", value="192.0.2.9")
        assert toast(records) == "Record Added: a.example"
        assert site.writes == [("POST", "dns/a.example", {}, {"records": [{"name": "mail", "type": "A", "fields": {"ip": "192.0.2.9"}}]})], site.writes

        records, sent = guarded(port, site, session, records, "Delete Record", "www", named=["TXT", "www.a.example"])
        assert sent[3] == {"record": {"name": "www", "type": "TXT", "value": "длинный " * 30}}, sent
        site.table["GET tasks/7"] = {"taskId": 7, "status": "failure"}
        records = press(port, session, records, "Delete Record", "www")
        assert toast(records, "failure") == "The Change Failed: DreamHost accepted the change but could not finish it. Refresh and try again."
        site.table["GET tasks/7"] = (500, "")
        assert toast(press(port, session, records, "Delete Record", "www")) == "Change Sent: DreamHost is still working on it. Refresh in a minute."


# --- Vanguard Backup ------------------------------------------------------------------------

VANGUARD = {"vanguard_url": "https://backup.example/", "api_token": "vg-secret-0451"}


def vanguard():
    def page(*rows):
        return {"data": list(rows), "links": {"next": None}}

    def servers(query, _):
        first = query["page"] == "1"
        name, address, state = ("Сервер 😀", "192.0.2.1", "online") if first else ("old", "192.0.2.2", "offline")
        entry = {"id": 1 if first else 2, "label": name, "connection": {"ip_address": address, "port": 22, "username": "backup"}, "status": {"connectivity": state}}
        return {"data": [entry], "links": {"next": "https://backup.example/api/remote-servers?page=2" if first else None}}

    tasks = [
        {"id": 5, "label": "Nightly", "description": "Файлы *сайта*", "status": "ready", "paused_at": None, "remote_server_id": 1, "backup_destination_id": 3,
         "schedule": {"frequency": "daily", "scheduled_utc_time": "02:00"}, "last_run_local_time": None},
        {"id": 6, "label": "Paused", "description": None, "status": "ready", "paused_at": "2026-01-01T00:00:00Z", "schedule": {}},
    ]
    return Site("backup.example/api/", {
        "GET remote-servers": servers, "GET backup-tasks": page(*tasks), "GET backup-destinations": page({"id": 3, "label": "S3", "type_human": "Custom S3"}),
        "GET user": {"data": {"account_settings": {"timezone": "Asia/Almaty"}}}, "GET ssh-key": {"public_key": "ssh-ed25519 AAAA vanguard"},
        "POST remote-servers": (201, {}), "POST backup-tasks": (201, {}), "POST backup-destinations": (201, {}),
    }, bearer(VANGUARD["api_token"]))


def test_vanguard_servers(data):
    site = vanguard()
    with drive(data, "vanguard-backup", site, [VANGUARD["api_token"], "db-pass-1"]) as port:
        needs_setup(port, "search-remote-servers", "Vanguard address Needed")
        needs_setup(port, "search-remote-servers", "Check the Vanguard address", {**VANGUARD, "vanguard_url": "backup.example"})
        fails_and_recovers(port, site, "search-remote-servers", VANGUARD, "Сервер")
        session, view = port.open("search-remote-servers", preferences=VANGUARD)
        assert titles(view) == ["Сервер 😀", "old"] and marks(view, "old") == ["backup@192.0.2.2:22", "Offline"]
        assert copied(port, session, view, "Copy IP Address", "old") == "192.0.2.2"
        form = press(port, session, view, "Add Remote Server", "old")
        assert copied(port, session, form, "Copy Public SSH Key") == "ssh-ed25519 AAAA vanguard"
        form = press(port, session, form, "Add Remote Server", label="New", ip_address="host.example", port="22", username="u", database_password="db-pass-1")
        assert "IP address" in wrong(form, "ip_address") and fields(form)["label"]["defaultValue"] == "New"
        site.table["POST remote-servers"] = (422, {"message": "Taken.", "errors": {"ip_address": ["Taken."]}})
        form = press(port, session, form, "Add Remote Server", label="New", ip_address="192.0.2.3", port="22", username="u", database_password="db-pass-1")
        assert toast(form, "failure") and "Taken." in form["effects"][0]["title"]
        site.table["POST remote-servers"] = (201, {})
        view = press(port, session, form, "Add Remote Server", label="New", ip_address="192.0.2.3", port="22", username="u", database_password="db-pass-1")
        assert toast(view) == "Remote Server Added: New" and len(site.writes) == 2
        assert site.writes[-1][3] == {"label": "New", "ip_address": "192.0.2.3", "port": 22, "username": "u", "database_password": "db-pass-1"}


def test_vanguard_tasks(data):
    site = vanguard()
    with drive(data, "vanguard-backup", site, [VANGUARD["api_token"]]) as port:
        fails_and_recovers(port, site, "search-backup-tasks", VANGUARD, "Nightly")
        session, view = port.open("search-backup-tasks", preferences=VANGUARD)
        assert marks(view, "Nightly") == ["Ready"] and marks(view, "Paused") == ["Paused"]
        info = panel(view, "Nightly")
        assert (info["Schedule"], info["Last Run"]) == ("Daily at 02:00 UTC", "Never"), info
        assert "\\*" in beside(view, "Nightly"), "Text from outside is escaped"
        form = press(port, session, view, "Add Backup Task", "Nightly")
        shape = fields(form)
        assert "Asia/Almaty" in shape["time_to_run_at"]["title"] and "source_path" in shape and "database_name" not in shape
        form = port.act(session, shape["type"]["actionId"], value="database")
        assert "database_name" in fields(form) and "source_path" not in fields(form)
        values = dict(label="Базы", remote_server_id="1", backup_destination_id="3", type="database", maximum_backups_to_keep="5",
                      frequency="weekly", time_to_run_at="23:45", description="", store_path="")
        form = press(port, session, form, "Add Backup Task", database_name="", **values)
        assert wrong(form, "database_name") and not site.writes
        view = press(port, session, form, "Add Backup Task", database_name="shop", **values)
        assert toast(view) == "Backup Task Added: Базы"
        assert site.writes[-1][3] == {"label": "Базы", "remote_server_id": 1, "backup_destination_id": 3, "type": "database", "database_name": "shop",
                                      "maximum_backups_to_keep": 5, "frequency": "weekly", "time_to_run_at": "23:45"}, site.writes[-1]


def test_vanguard_destinations(data):
    site = vanguard()
    with drive(data, "vanguard-backup", site, [VANGUARD["api_token"], "s3-secret-0451"]) as port:
        fails_and_recovers(port, site, "search-backup-destinations", VANGUARD, "Custom S3")
        session, view = port.open("search-backup-destinations", preferences=VANGUARD)
        assert row(view, "S3")["subtitle"] == "Custom S3"
        form = press(port, session, view, "Add Backup Destination", "S3")
        values = dict(label="Spaces", type="custom_s3", s3_access_key="AK", s3_secret_key="s3-secret-0451", s3_bucket_name="b", custom_s3_region="", path_style_endpoint=True)
        form = press(port, session, form, "Add Backup Destination", custom_s3_endpoint="", **values)
        assert wrong(form, "custom_s3_endpoint") and fields(form)["s3_secret_key"]["defaultValue"] == ""
        view = press(port, session, form, "Add Backup Destination", custom_s3_endpoint="https://fra1.example", **values)
        assert toast(view) == "Backup Destination Added: Spaces"
        sent = site.writes[-1][3]
        assert (sent["custom_s3_endpoint"], sent["path_style_endpoint"], "custom_s3_region" in sent) == ("https://fra1.example", True, False), sent
        form = press(port, session, view, "Add Backup Destination", "S3")
        form = port.act(session, fields(form)["type"]["actionId"], value="local")
        assert set(fields(form)) == {"label", "type"}
        press(port, session, form, "Add Backup Destination", label="Disk", type="local")
        assert site.writes[-1][3] == {"label": "Disk", "type": "local"}


# --- Gatus ----------------------------------------------------------------------------------

GATUS = {"gatusUrl": "http://status.example:8080/", "authToken": "gt-secret-0451"}


def gatus():
    def check(success, status=200):
        return {"success": success, "status": status, "duration": 12_600_000, "timestamp": "2026-01-02T03:04:05Z",
                "conditionResults": [{"condition": "[STATUS] == 200", "success": success}], "errors": [] if success else ["*timeout*"]}

    web_site = {"key": "core_web", "name": "Сайт", "group": "core", "results": [check(False, 500), check(True)],
                "events": [{"type": "HEALTHY", "timestamp": "2026-01-02T03:04:05Z"}]}
    rows = [web_site, {"key": "_dns", "name": "dns", "group": "", "results": [check(False, 0)]}, {"key": "_new", "name": "new", "results": []}]
    site = Site("status.example/api/v1/endpoints/", {
        "GET statuses": rows, "GET core_web/statuses": web_site, "GET core_web/uptimes/24h": "0.9876", "GET core_web/uptimes/7d": "1",
        "GET core_web/response-times/24h": "42",
    }, bearer(GATUS["authToken"]))
    site.rows, site.check = rows, check
    return site


def test_gatus(data):
    site = gatus()
    with drive(data, "gatus-status", site, [GATUS["authToken"]]) as port:
        needs_setup(port, "list-statuses", "Gatus address Needed")
        fails_and_recovers(port, site, "list-statuses", GATUS, "Сайт")
        session, view = port.open("list-statuses", preferences=GATUS)
        assert view["refreshMs"] == 30000 == port.manifest["commands"][0]["refreshMs"]
        assert marks(view, "Сайт") == ["13 ms", "UP"] and row(view, "Сайт")["subtitle"] == "HTTP 200"
        assert marks(view, "dns")[-1] == "DOWN" and marks(view, "new") == ["UNKNOWN"]
        assert opened(port, session, view, "Open in Gatus", "Сайт") == "http://status.example:8080/endpoints/core_web"
        assert port.refresh(session)["mode"] == "unchanged"
        site.down = 503
        assert port.refresh(session)["mode"] == "unchanged", "A failed refresh keeps the list"
        site.down = None
        site.rows[0]["results"].append(site.check(False, 502))
        assert marks(port.refresh(session), "Сайт")[-1] == "DOWN"
        view = press(port, session, view, "Show Details", "Сайт")
        info = labels(view["root"])
        assert (info["Uptime, 24 Hours"], info["Uptime, 7 Days"], info["Average Response, 24 Hours"]) == ("98.76%", "100%", "42 ms"), info
        assert info["HTTP Status"] == "502" and "**DOWN**" in props(view)["markdown"] and "\\*timeout\\*" in props(view)["markdown"]
        del site.table["GET core_web/uptimes/7d"]
        view = press(port, session, view, "Refresh")
        assert labels(view["root"])["Uptime, 7 Days"] == "Not available"
        assert titles(back(port, session, view))
        site.table["GET statuses"] = {"hello": 1}
        assert "does not look like a Gatus server" in whole(port.open("list-statuses", preferences=GATUS)[1])


# --- UploadKit ------------------------------------------------------------------------------

UPLOADKIT = {"apiKey": "uk_live_secret_0451"}


def test_uploadkit(data):
    file = {"id": "f1", "name": "Фото (1).png", "status": "UPLOADED", "url": "https://cdn.example/f1/a(1).png", "size": 8, "type": "image/png"}
    storage = {"seen": []}

    def allowed(key, headers):
        if key.startswith("storage.example"):
            storage["seen"].append(headers)
            return "authorization" not in headers
        return headers.get("authorization") == f"Bearer {UPLOADKIT['apiKey']}"

    site = Site("", {
        "POST api.uploadkit.dev/api/v1/upload/request": {"fileId": "f1", "uploadUrl": "https://storage.example/put?sig=up-signature-0451"},
        "PUT storage.example/put": (200, ""),
        "POST api.uploadkit.dev/api/v1/upload/complete": {"file": file},
    }, allowed)
    image = Path(data) / "pictures" / "Фото (1).png"
    image.parent.mkdir()
    image.write_bytes(b"\x89PNG\r\n\x1a\n")
    with drive(data, "uploadkit", site, [*UPLOADKIT.values(), "up-signature-0451"]) as port:
        needs_setup(port, "upload-image", "UploadKit API key Needed")
        session, form = port.open("upload-image", preferences=UPLOADKIT)
        form = press(port, session, form, "Upload Image", image=[])
        assert wrong(form, "image") == "Choose an image"
        form = press(port, session, form, "Upload Image", image=[str(image.parent)])
        assert "folder" in wrong(form, "image") and not site.writes
        site.down = 503
        form = press(port, session, form, "Upload Image", image=[str(image)])
        assert "503" in form["effects"][0]["title"] and len(site.writes) == 1, "An upload is not repeated"
        site.down = None
        site.table["PUT storage.example/put"] = (403, "<Error>")
        form = press(port, session, form, "Upload Image", image=[str(image)])
        assert "403" in form["effects"][0]["title"] and site.writes[-1][0] == "PUT", "Nothing is completed after a failure"
        site.table["PUT storage.example/put"] = (200, "")
        site.writes.clear()
        view = press(port, session, form, "Upload Image", image=[str(image)])
        request, put, complete = site.writes
        assert (request[3]["fileName"], request[3]["fileSize"], request[3]["contentType"]) == ("Фото (1).png", 8, "image/png"), request
        assert put[2:] == ({"sig": "up-signature-0451"}, b"\x89PNG\r\n\x1a\n") and complete[3] == {"fileId": "f1"}
        assert storage["seen"][-1]["content-type"] == "image/png"
        assert port.calls[-1] == ("host.clipboard.write", {"text": file["url"]})
        assert "a%281%29.png" in props(view)["markdown"] and labels(view["root"])["Size"] == "8 B"
        assert opened(port, session, view, "Open Image") == file["url"]
        assert "image" in fields(press(port, session, view, "Upload Another Image"))


# --- SpinupWP -------------------------------------------------------------------------------

SPINUP, SPINUP_TWO = "sw-secret-0451", "sw-secret-1984"


def spinupwp():
    def server(number, name, **more):
        return {"id": number, "name": name, "ip_address": f"192.0.2.{number}", "provider_name": "Hetzner", "status": "provisioned",
                "connection_status": "connected", "database": {"server": "mysql-8.0"}, "disk_space": {"used": 1_610_612_736, "total": 10_737_418_240}, **more}

    def servers(query, _):
        first = query["page"] == "1"
        entry = server(1, "веб 😀", reboot_required=True) if first else server(2, "setup", status="provisioning")
        return {"data": [entry], "pagination": {"next": "https://api.spinupwp.app/v1/servers?page=2" if first else None}}

    def rows(*data):
        return {"data": list(data), "pagination": {"next": None}}

    site = {"id": 9, "domain": "shop.example", "status": "deployed", "is_wordpress": True, "php_version": "8.3", "page_cache": {"enabled": True},
            "https": {"enabled": True}, "git": {"branch": "main"}, "basic_auth": {"enabled": False}, "wp_core_update": True, "wp_plugin_updates": 2}
    plain = {"id": 10, "domain": "plain.example", "status": "deployed", "is_wordpress": False, "php_version": "8.1", "git": None, "page_cache": {"enabled": False}}
    event = {"id": 70, "name": "Deploying site", "status": "deployed", "initiated_by": "Анна", "output": "```\ndone", "created_at": "2026-01-02T03:04:05Z",
             "started_at": "2026-01-02T03:04:05Z", "finished_at": "2026-01-02T03:04:47Z"}
    done = (202, {"event_id": 70})
    fake = Site("api.spinupwp.app/v1/", {
        "GET servers": servers, "GET sites": rows(site, plain), "GET events": rows(event, event),
        "POST servers/1/services/nginx/restart": done, "POST servers/1/reboot": done, "POST sites/9/page-cache/purge": done,
        "POST sites/9/git/deploy": done, "POST sites/9/file-permissions/correct": done, "DELETE sites/9": done,
    }, None)
    fake.used = []

    def allowed(_, headers):
        fake.used.append(headers.get("authorization"))
        return fake.used[-1] in (f"Bearer {SPINUP}", f"Bearer {SPINUP_TWO}")

    fake.allowed = allowed
    return fake


def test_spinupwp_dashboard(data):
    with drive(data, "spinupwp", spinupwp(), []) as port:
        port.open("spinupwp-dashboard")
        assert port.calls == [("host.shell.open", {"target": "https://spinupwp.app/"})], port.calls


def test_spinupwp_servers(data):
    site, preferences = spinupwp(), {"apiToken": SPINUP}
    with drive(data, "spinupwp", site, [SPINUP]) as port:
        needs_setup(port, "spinupwp-servers", "API Token Needed")
        fails_and_recovers(port, site, "spinupwp-servers", preferences, "веб")
        session, view = port.open("spinupwp-servers", preferences=preferences)
        assert titles(view) == ["веб 😀", "setup"] and marks(view, "веб 😀") == ["Reboot needed"]
        assert panel(view, "веб 😀")["Disk Used"] == "1.5 GB of 10.0 GB"
        assert "Reboot Server" not in offered(view, "setup")
        assert opened(port, session, view, "Open in SpinupWP", "setup") == "https://spinupwp.app/servers/2"
        view, sent = guarded(port, site, session, view, "Restart Nginx", "веб 😀", named=["веб 😀"])
        assert sent[:2] == ("POST", "servers/1/services/nginx/restart")
        _, sent = guarded(port, site, session, view, "Reboot Server", "веб 😀", named=["веб 😀"])
        assert sent[:2] == ("POST", "servers/1/reboot")


def test_spinupwp_sites(data):
    site, preferences = spinupwp(), {"apiToken": SPINUP}
    with drive(data, "spinupwp", site, [SPINUP]) as port:
        fails_and_recovers(port, site, "spinupwp-sites", preferences, "shop.example")
        session, view = port.open("spinupwp-sites", preferences=preferences)
        assert marks(view, "shop.example") == ["HTTPS", "Cached", "main", "3 updates"], marks(view, "shop.example")
        assert not {"Purge Page Cache", "Purge Object Cache", "Run Git Deployment"} & set(offered(view, "plain.example"))
        assert opened(port, session, view, "Open Site", "shop.example") == "https://shop.example/"
        asked = questions(port)
        view = press(port, session, view, "Purge Page Cache", "shop.example")
        assert toast(view) == "Purge Page Cache: Started: shop.example" and questions(port) == asked and len(site.writes) == 1
        view, _ = guarded(port, site, session, view, "Run Git Deployment", "shop.example", named=["main", "shop.example"])
        view, _ = guarded(port, site, session, view, "Correct File Permissions", "shop.example", named=["shop.example"])
        form = press(port, session, view, "Delete Site", "shop.example")
        count = len(site.writes)
        form = press(port, session, form, "Delete Site", domain="shop", database=True, backups=False)
        assert wrong(form, "domain") and len(site.writes) == count
        port.say["response"] = 0
        assert press(port, session, form, "Delete Site", domain="shop.example", database=True, backups=False)["mode"] == "unchanged"
        assert "with its database" in port.calls[-1][1]["message"] and len(site.writes) == count
        port.say["response"] = 1
        view = press(port, session, form, "Delete Site", domain="shop.example", database=True, backups=False)
        assert toast(view) == "Deletion Started: shop.example" and site.writes[count:] == [("DELETE", "sites/9", {"delete_database": "true"}, b"")], site.writes[-1]


def test_spinupwp_events(data):
    site, preferences = spinupwp(), {"apiToken": SPINUP}
    with drive(data, "spinupwp", site, [SPINUP]) as port:
        fails_and_recovers(port, site, "spinupwp-events", preferences, "Deploying site")
        session, view = port.open("spinupwp-events", preferences=preferences)
        assert titles(view) == ["Deploying site"], "The same event is shown once"
        assert marks(view, "Deploying site")[0] == "42 s"
        output = press(port, session, view, "Show Output", "Deploying site")
        assert props(output)["markdown"].startswith("````\n") and copied(port, session, output, "Copy Output") == "```\ndone"


def test_spinupwp_accounts(data):
    site = spinupwp()
    with drive(data, "spinupwp", site, [SPINUP, SPINUP_TWO]) as port:
        session, view = port.open("spinupwp-accounts")
        assert "No Accounts" in whole(view)
        form = press(port, session, view, "Add Account")
        form = press(port, session, form, "Add Account", name="", token="")
        assert wrong(form, "name") and fields(form)["token"]["error"]
        view = press(port, session, form, "Add Account", name="Агентство", token=SPINUP)
        assert toast(view) == "Account Saved: Агентство" and marks(view, "Агентство") == ["In use"]
        view = press(port, session, press(port, session, view, "Add Account"), "Add Account", name="Two", token=SPINUP_TWO)
        assert titles(view) == ["Агентство", "Two"] and not site.asked

        other, servers = port.open("spinupwp-servers", preferences={"apiToken": "unused"})
        assert site.used[-1] == f"Bearer {SPINUP}"
        assert titles(choose(port, other, servers, "Two")) and site.used[-1] == f"Bearer {SPINUP_TWO}"
        view = press(port, session, view, "Refresh")
        assert marks(view, "Two") == ["In use"]
        view = press(port, session, view, "Use This Account", "Агентство")
        assert marks(view, "Агентство") == ["In use"] and marks(view, "Two") == []
        # Without a new token the saved one stays.
        form = press(port, session, view, "Edit Account", "Агентство")
        view = press(port, session, form, "Edit Account", name="Agency", token="")
        port.open("spinupwp-servers")
        assert titles(view) == ["Agency", "Two"] and site.used[-1] == f"Bearer {SPINUP}"
        port.say["response"] = 0
        assert press(port, session, view, "Delete Account", "Agency")["mode"] == "unchanged"
        port.say["response"] = 1
        view = press(port, session, view, "Delete Account", "Agency")
        assert titles(view) == ["Two"] and marks(view, "Two") == ["In use"]


# --- DeployHQ -------------------------------------------------------------------------------

DEPLOYHQ = {"deployHQAPIKey": "dq-secret-0451-key", "deployHQAccountName": "acme", "deployHQUsername": "me@acme.example"}


def test_deployhq(data):
    basic = base64.b64encode(f"{DEPLOYHQ['deployHQUsername']}:{DEPLOYHQ['deployHQAPIKey']}".encode()).decode()
    projects = [
        {"name": "Магазин", "permalink": "shop", "identifier": "x1", "zone": "uk", "last_deployed_at": None,
         "repository": {"branch": "main", "hosting_service": {"name": "GitHub", "tree_url": "https://github.com/acme/shop/tree/main"}}},
        {"name": "Empty", "permalink": "empty", "identifier": "x2", "last_deployed_at": "2026-01-02T03:04:05Z", "repository": None},
    ]
    site = Site("acme.deployhq.com/", {"GET projects": projects}, lambda _, headers: headers.get("authorization") == f"Basic {basic}")
    with drive(data, "deployhq", site, [DEPLOYHQ["deployHQAPIKey"], basic]) as port:
        needs_setup(port, "searchProjects", "DeployHQ API key Needed")
        needs_setup(port, "searchProjects", "Check the Account Name", {**DEPLOYHQ, "deployHQAccountName": "acme.deployhq.com"})
        assert not site.asked
        fails_and_recovers(port, site, "searchProjects", DEPLOYHQ, "Магазин")
        session, view = port.open("searchProjects", preferences=DEPLOYHQ)
        assert offered(view, "Магазин")[:2] == ["Open Project", "Open Repository"] and "Open Repository" not in offered(view, "Empty")
        assert panel(view, "Магазин")["Last Deployed"] == "Never" and "2026" in panel(view, "Empty")["Last Deployed"]
        assert opened(port, session, view, "Open Project", "Магазин") == "https://acme.deployhq.com/projects/shop"
        assert opened(port, session, view, "Open Repository", "Магазин") == "https://github.com/acme/shop/tree/main"
        assert titles(port.search(session, "main")) == ["Магазин"]
        _, view = port.open("searchProjects", preferences={**DEPLOYHQ, "defaultAction": "visit-repository"})
        assert offered(view, "Магазин")[0] == "Open Repository"
        site.table["GET projects"] = []
        assert "No Projects" in whole(port.open("searchProjects", preferences=DEPLOYHQ)[1])


# --- cPanel ---------------------------------------------------------------------------------

CPANEL = {"cpanel_url": "https://panel.example:2083", "cpanel_username": "anna", "api_token": "CPSECRET0451"}


def cpanel():
    def b64(text):
        return base64.b64encode(text.encode()).decode()

    def record(line, name, kind, *data):
        return {"type": "record", "line_index": line, "dname_b64": b64(name), "record_type": kind, "ttl": 14400, "data_b64": [b64(d) for d in data]}

    zone = [
        {"type": "control", "line_index": 0, "text_b64": b64("$TTL 14400")},
        record(1, "a.example.", "SOA", "ns1.example.", "mail.example.", "2026010203", "1", "2", "3", "4"),
        record(2, "a.example.", "NS", "ns1.example."), record(3, "www", "A", "192.0.2.1"), record(4, "a.example.", "MX", "10", "mx.a.example."),
        record(5, "_note", "TXT", "привет ```"),
    ]

    def files(query, _):
        if query["dir"] == "/":
            return [{"file": "public_html", "fullpath": "/home/anna/public_html", "path": "/home/anna", "type": "dir", "mtime": 1767323045}]
        return [{"file": "индекс.php", "fullpath": "/home/anna/public_html/индекс.php", "path": "/home/anna/public_html", "type": "file",
                 "rawmimetype": "text/x-php", "humansize": "2 KB", "mtime": 1767323045}]

    site = Site("panel.example/execute/", {
        "GET Email/list_pops": [{"email": "anna", "login": "Main Account"}, {"email": "info@a.example", "login": "info@a.example", "suspended_incoming": 0, "suspended_login": "1"}],
        "GET Email/list_pops_with_disk": [{"email": "info@a.example", "humandiskused": "1 MB", "humandiskquota": "250 MB", "diskusedpercent": 0, "suspended_login": 1}],
        "GET DomainInfo/list_domains": {"main_domain": "a.example", "addon_domains": ["b.example"], "sub_domains": ["shop.a.example"], "parked_domains": []},
        "GET DNS/parse_zone": zone, "GET Fileman/list_files": files, "GET Fileman/get_file_content": lambda query, _: {"content": f"<?php // {query['file']} ```"},
        "GET Mysql/list_databases": [{"database": "anna_shop", "disk_usage": 1536, "users": ["anna_web"]}], "GET Postgresql/list_databases": [],
        "GET Mysql/dump_database_schema": "CREATE TABLE t (id int);",
        "GET Variables/get_user_information": {"user": "anna", "domain": "a.example", "ip": "192.0.2.1", "spf_enableds": 1, "feature": {"ssh": "0", "cron": "1"}},
        "GET ResourceUsage/get_usages": [{"description": "Disk *Usage*", "usage": 1536, "maximum": 1048576, "formatter": "format_bytes"}, {"description": "Domains", "usage": "2", "maximum": None}],
        "GET Ftp/list_ftp_with_disk": [{"user": "anna", "login": "anna", "type": "main", "dir": "/home/anna", "humandiskused": "1 MB", "humandiskquota": "None", "diskusedpercent": 0, "deleteable": 0}],
        "GET Tokens/list": [{"name": "backup", "has_full_access": 1, "features": None, "create_time": 1767323045, "expires_at": None}],
        "POST Email/add_pop": "info", "POST Ftp/add_ftp": None, "POST Tokens/create_full_access": {"token": "FRESHTOKEN99", "create_time": 1}, "POST Tokens/revoke": 1,
        "POST UserManager/change_password": 1, "POST DNS/mass_edit_zone": {"new_serial": "2026010204"},
    }, lambda _, headers: headers.get("authorization") == f"cpanel anna:{CPANEL['api_token']}", lambda answer: {"status": 1, "data": answer, "errors": None})
    site.table["POST Ftp/add_ftp"] = 1
    site.refuse = lambda why: (200, {"status": 0, "data": None, "errors": [why]})
    return site


def test_cpanel_email(data):
    site = cpanel()
    with drive(data, "cpanel", site, [CPANEL["api_token"], "пароль-0451"]) as port:
        needs_setup(port, "email-accounts", "cPanel address Needed")
        fails_and_recovers(port, site, "email-accounts", CPANEL, "info@a.example")
        session, view = port.open("email-accounts", preferences=CPANEL)
        assert marks(view, "info@a.example") == ["Incoming on", "Login off"] and "Show Disk Usage" not in offered(view, "anna")
        disk = press(port, session, view, "Show Disk Usage", "info@a.example")
        assert labels(disk["root"])["Quota"] == "250 MB" and site.asked[-1][1]["email"] == "info"
        view = back(port, session, disk)
        form = press(port, session, view, "Create Email Account", "anna")
        assert [o["props"]["value"] for n in form["root"]["children"] if n["props"].get("id") == "domain" for o in n["children"]] == ["a.example", "b.example", "shop.a.example"]
        values = dict(domain="a.example", password="пароль-0451", quota="250", send_welcome_email=True, skip_update_db=False)
        form = press(port, session, form, "Create Email Account", email="new@a.example", **values)
        assert wrong(form, "email") and not site.writes and fields(form)["password"]["defaultValue"] == ""
        site.table["POST Email/add_pop"] = site.refuse("Такой ящик уже есть.")
        form = press(port, session, form, "Create Email Account", email="new", **values)
        assert toast(form, "failure") == "cPanel Refused: Такой ящик уже есть."
        site.table["POST Email/add_pop"] = "new+a.example"
        assert toast(press(port, session, form, "Create Email Account", email="new", **values)) == "Email Account Created"
        assert site.writes[-1][2:] == ({}, {"email": "new", "domain": "a.example", "password": "пароль-0451", "quota": "250", "send_welcome_email": "1", "skip_update_db": "0"}), site.writes[-1]


def test_cpanel_domains(data):
    site = cpanel()
    with drive(data, "cpanel", site, [CPANEL["api_token"]]) as port:
        fails_and_recovers(port, site, "domains", CPANEL, "a.example")
        session, view = port.open("domains", preferences=CPANEL)
        assert [s["title"] for s in items(view, "List.Section")] == ["Main Domain", "Addon Domains", "Subdomains"]
        assert "Show DNS Zone" not in offered(view, "shop.a.example")
        zone = press(port, session, view, "Show DNS Zone", "a.example")
        assert titles(zone) == ["www", "a.example.", "_note"], titles(zone)
        assert beside(zone, "a.example.").count("Destination: mx.a.example.") == 1 and beside(zone, "_note").startswith("````")
        zone = choose(port, session, zone, "TXT (1)")
        assert titles(zone) == ["_note"]
        zone = choose(port, session, zone, "All (3)")
        form = press(port, session, zone, "Create DNS Record", "www")
        form = press(port, session, form, "Create DNS Record", dname="mail", record_type="A", record="nowhere", ttl="60")
        assert "IPv4" in wrong(form, "record")
        zone = press(port, session, form, "Create DNS Record", dname="mail", record_type="A", record="192.0.2.5", ttl="60")
        sent = site.writes[-1][3]
        assert (sent["serial"], sent["zone"], json.loads(sent["add"])) == ("2026010203", "a.example", {"dname": "mail", "ttl": 60, "record_type": "A", "data": ["192.0.2.5"]}), sent
        zone, sent = guarded(port, site, session, zone, "Delete DNS Record", "www", named=["A record of www", "192.0.2.1"])
        assert sent[3] == {"serial": "2026010203", "zone": "a.example", "remove": "3"}, sent


def test_cpanel_databases(data):
    site, mysql = cpanel(), {"database_type": "Mysql"}
    with drive(data, "cpanel", site, [CPANEL["api_token"]]) as port:
        fails_and_recovers(port, site, "databases", CPANEL, "anna_shop", arguments=mysql)
        session, view = port.open("databases", preferences=CPANEL, arguments=mysql)
        assert panel(view, "anna_shop") == {"Disk Usage": "1.5 KB", "Users": "anna_web"}
        schema = press(port, session, view, "Show Schema", "anna_shop")
        assert "CREATE TABLE" in props(schema)["markdown"] and site.asked[-1] == ("Mysql/dump_database_schema", {"dbname": "anna_shop"})
        _, view = port.open("databases", preferences=CPANEL, arguments={"database_type": "Postgresql"})
        assert "No Databases" in whole(view) and site.asked[-1][0] == "Postgresql/list_databases"


def test_cpanel_files(data):
    site = cpanel()
    with drive(data, "cpanel", site, [CPANEL["api_token"]]) as port:
        fails_and_recovers(port, site, "files", CPANEL, "public_html")
        session, view = port.open("files", preferences=CPANEL)
        folder = press(port, session, view, "Open Folder", "public_html")
        assert site.asked[-1][1]["dir"] == "/home/anna/public_html" and marks(folder, "индекс.php")[:2] == ["text/x-php", "2 KB"]
        shown = press(port, session, folder, "Show Content", "индекс.php")
        assert "<?php // индекс.php" in props(shown)["markdown"] and props(shown)["markdown"].startswith("````")
        folder = back(port, session, shown)
        assert copied(port, session, folder, "Copy Path", "индекс.php") == "/home/anna/public_html/индекс.php"
        assert titles(back(port, session, folder)) == ["public_html"]
        session, view = port.open("files", preferences={**CPANEL, "show_raw_mime_type": False})
        assert marks(press(port, session, view, "Open Folder", "public_html"), "индекс.php")[0] == "2 KB"


def test_cpanel_account(data):
    site = cpanel()
    with drive(data, "cpanel", site, [CPANEL["api_token"], "old-0451", "new-0451"]) as port:
        site.down = 503
        session, view = port.open("account", preferences=CPANEL)
        assert "503" in whole(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        info = labels(view["root"])
        assert (info["SPF"], info["DKIM"], info["Features"], info["Features Off"]) == ("Yes", "No", "cron", "ssh"), info
        assert "Disk \\*Usage\\***: 1\\.5 KB, of 1 MB" in props(view)["markdown"], props(view)["markdown"]
        form = press(port, session, view, "Change Account Password")
        form = press(port, session, form, "Change Account Password", oldpass="old-0451", newpass="", enablemysql=True)
        assert wrong(form, "newpass") and not site.writes
        view = press(port, session, form, "Change Account Password", oldpass="old-0451", newpass="new-0451", enablemysql=True)
        assert toast(view) == "Password Changed" and site.writes == [
            ("POST", "UserManager/change_password", {}, {"oldpass": "old-0451", "newpass": "new-0451", "enablemysql": "1"})], site.writes


def test_cpanel_ftp(data):
    site = cpanel()
    with drive(data, "cpanel", site, [CPANEL["api_token"], "ftp-0451"]) as port:
        fails_and_recovers(port, site, "ftp-accounts", CPANEL, "/home/anna")
        session, view = port.open("ftp-accounts", preferences=CPANEL)
        assert panel(view, "anna")["Can Be Deleted"] == "No" and copied(port, session, view, "Copy Folder", "anna") == "/home/anna"
        form = press(port, session, view, "Create FTP Account", "anna")
        view = press(port, session, form, "Create FTP Account", user="deploy", domain="b.example", **{"pass": "ftp-0451"}, disallowdot=True)
        assert toast(view) == "FTP Account Created"
        assert site.writes[-1][1:] == ("Ftp/add_ftp", {}, {"user": "deploy", "domain": "b.example", "pass": "ftp-0451", "disallowdot": "1"})


def test_cpanel_tokens(data):
    site = cpanel()
    with drive(data, "cpanel", site, [CPANEL["api_token"]]) as port:
        fails_and_recovers(port, site, "api-tokens", CPANEL, "backup")
        session, view = port.open("api-tokens", preferences=CPANEL)
        assert (panel(view, "backup")["Features"], panel(view, "backup")["Expires"]) == ("All", "Never")
        form = press(port, session, view, "Create API Token", "backup")
        form = press(port, session, form, "Create API Token", name="мой ключ")
        assert wrong(form, "name") and not site.writes
        view = press(port, session, form, "Create API Token", name="deploy")
        assert toast(view) == "API Token Created: The token is on the clipboard." and port.calls[-1] == ("host.clipboard.write", {"text": "FRESHTOKEN99"})
        assert "FRESHTOKEN99" not in json.dumps(port.replies), "The new token goes to the clipboard only"
        _, sent = guarded(port, site, session, view, "Revoke API Token", "backup", named=["backup"])
        assert sent[1:] == ("Tokens/revoke", {}, {"name": "backup"})


# --- Paymenter ------------------------------------------------------------------------------

PAYMENTER = {"paymenter_url": "https://billing.example/", "api_key": "PAYM-secret-0451"}


def paymenter():
    def entry(number, **data):
        return {"id": str(number), "type": "x", "attributes": data}

    def invoices(query, _):
        first = query["page"] == "1"
        status, due = ("paid", "2026-01-02T03:04:05Z") if first else ("pending", None)
        return {"data": [entry(1 if first else 2, status=status, currency_code="KZT", due_at=due)],
                "links": {"next": "https://billing.example/api/v1/admin/invoices?page=2" if first else None}}

    return Site("billing.example/api/v1/admin/", {
        "GET invoices": invoices,
        "GET tickets": {"data": [entry(4, subject="Не работает 😀", status="open", priority="high", department="Support")], "links": {}},
        "GET users": {"data": [entry(8, first_name="Анна", last_name=None, email="anna@a.example")], "links": {}},
        "POST users": (201, {}),
    }, bearer(PAYMENTER["api_key"]))


def test_paymenter_lists(data):
    site = paymenter()
    with drive(data, "paymenter", site, [PAYMENTER["api_key"]]) as port:
        needs_setup(port, "invoices", "Paymenter address Needed")
        fails_and_recovers(port, site, "invoices", PAYMENTER, "Invoice 1")
        session, view = port.open("invoices", preferences=PAYMENTER)
        assert titles(view) == ["Invoice 1", "Invoice 2"] and marks(view, "Invoice 2") == ["Pending"]
        assert opened(port, session, view, "Open in Paymenter", "Invoice 2") == "https://billing.example/admin/invoice/invoices/2/edit"
        assert titles(port.search(session, "paid")) == ["Invoice 1"]
        fails_and_recovers(port, site, "tickets", PAYMENTER, "Не работает")
        session, view = port.open("tickets", preferences=PAYMENTER)
        assert marks(view, "Не работает 😀") == ["Support", "High", "Open"]
        assert opened(port, session, view, "Open in Paymenter") == "https://billing.example/admin/tickets"
        site.table["GET tickets"] = (200, "<html>")
        _, view = port.open("tickets", preferences=PAYMENTER)
        assert "does not look like the right server" in whole(view)


def test_paymenter_users(data):
    site = paymenter()
    with drive(data, "paymenter", site, [PAYMENTER["api_key"], "пароль-0451"]) as port:
        fails_and_recovers(port, site, "users", PAYMENTER, "anna@a.example")
        session, view = port.open("users", preferences=PAYMENTER)
        assert row(view, "anna@a.example")["subtitle"] == "Анна"
        form = press(port, session, view, "New User", "anna@a.example")
        values = dict(first_name="Li", last_name="Ли", password="пароль-0451")
        form = press(port, session, form, "Create User", email="nobody", **values)
        assert wrong(form, "email") and fields(form)["password"]["defaultValue"] == "" and not site.writes
        site.table["POST users"] = (422, {"message": "The email has already been taken.", "errors": {}})
        form = press(port, session, form, "Create User", email="li@a.example", **values)
        assert "already been taken" in form["effects"][0]["title"]
        site.table["POST users"] = (201, {})
        view = press(port, session, form, "Create User", email="li@a.example", **values)
        assert toast(view) == "User Created: li@a.example" and len(site.writes) == 2
        assert site.writes[-1][3] == {"first_name": "Li", "last_name": "Ли", "email": "li@a.example", "password": "пароль-0451"}


if __name__ == "__main__":
    run(globals())
