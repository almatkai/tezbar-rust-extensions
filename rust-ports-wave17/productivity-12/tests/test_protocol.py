"""Protocol tests for the productivity-12 lane. Run through tools/verify.py.

Every request goes to a local server and every link, copy and question to this file, so nothing here
can reach an account, a server, a browser or the clipboard. The helpers follow the data-02 lane.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from email.utils import format_datetime
import json
from pathlib import Path
import re
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
LONG = "Очень длинный текст 😀 " * 500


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
        sent = json.loads(body) if body else None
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
def drive(data, slug, site=None, secrets=(), effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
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


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def offers(view, row=None):
    ids = item(view, row)["actionIds"] if row else view["root"]["props"]["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def call(port, session, action_id, **values):
    """A callback of a field, a menu or the back button. Those are not in the list of actions."""
    return port.request("session.call", sessionId=session, operation="extension:invoke-action",
                        payload={"actionId": action_id, "formValues": values})


def back(port, session, view):
    return call(port, session, view["root"]["props"]["backActionId"])


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    menu = view["root"]["props"]["searchBarAccessory"]
    options = [n["props"]["value"] for n in menu["children"]]
    assert value in options, (value, options)
    return call(port, session, menu["props"]["actionId"], value=value)


def notice(reply):
    return " ".join(f'{effect.get("title") or ""}: {effect.get("message") or ""}' for effect in reply.get("effects") or [])


def extras(view, row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in item(view, row).get("accessories") or []]


def around(view, row):
    if not row:
        return view["root"]
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(around(view, row)) if n["type"].endswith("Metadata.Label")}


def tags(view, row=None):
    return {n["props"]["title"]: [c["props"]["text"] for c in n["children"]] for n in nodes(around(view, row)) if n["type"].endswith("Metadata.TagList")}


def panel(view, row):
    """The text beside the list row called `row`."""
    return next(n["props"]["markdown"] for n in nodes(around(view, row)) if n["type"] == "List.Item.Detail").replace("\\", "")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for method, params in port.calls if method == "host.shell.open"]


def copied(port):
    return [params for method, params in port.calls if method == "host.clipboard.write"][-1]["text"]


def setup(port, command, words, button=None, **options):
    """A command without its key says so, and leads to the settings and to the page for a key."""
    session, view = port.open(command, **options)
    assert words in says(view), says(view)
    press(port, session, view, "Open Settings")
    assert port.calls[-1] == ("host.settings.open", {"section": "extensions"})
    if button:
        press(port, session, view, button)
        assert opened(port)[-1].startswith("https://")


def fails_then_recovers(port, site, command, garbled="not valid JSON", **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), garbled),((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def bearer(token, answer):
    """An answer for the right token only."""
    def check(query, body, headers):
        if headers.get("authorization") != f"Bearer {token}":
            return 401, {"errorDescription": "bad token", "message": "bad token"}
        return answer(query, body, headers) if callable(answer) else answer
    return check


# --- One Tab Group ----------------------------------------------------------------------------

def test_one_tab_group(data):
    hour = 60 * 60 * 1000
    created = int(datetime.now(timezone.utc).timestamp() * 1000)
    sessions = [
        {"title": "Работа 😀", "created_at": created - 3 * hour, "starred": True, "tabTree": [
            {"title": "Docs", "url": "https://docs.example/a?b=1"},
            {"title": "Группа", "color": "red", "children": [{"title": "One", "url": "https://one.example"}, {"title": "Odd", "url": "javascript:alert(1)"}]}]},
        {"title": "", "created_at": None, "tabTree": None}, None, 5]
    licenses = lambda query, _b, _h: {"data": {"account_id": 7} if query.get("key") == "lic-secret" else None}
    site = Site({"GET tabdeck.so/api/sdb/license/fetchByKey": licenses,
                 "GET tabdeck.so/api/sdb/session/fetchByAccountId": lambda query, *_: sessions if query == {"accountId": "7"} else []})
    settings = {"licenseKey": " lic-secret "}
    with drive(data, "one-tab-group", site, ["lic-secret"]) as port:
        setup(port, "index", "License Key Needed", "Open Tab Deck")
        assert not site.calls
        setup(port, "index", "License Not Found", preferences={"licenseKey": "wrong"})
        session, view = fails_then_recovers(port, site, "index", preferences=settings)
        assert titles(view) == ["Работа 😀", "Untitled"] and extras(view, "Работа 😀") == ["★", "3 tabs, 1 group"]
        assert item(view, "Работа 😀")["subtitle"] == "Created 3 hours ago"
        assert not any("onetab" in key or headers.get("authorization") for key, _, _, headers in site.calls)
        view = choose(port, session, view, "favorites")
        assert titles(view) == ["Работа 😀"]
        view = press(port, session, view, "Show Tabs", "Работа 😀")
        assert titles(view) == ["Docs", "Группа"]
        press(port, session, view, "Open in Browser", "Docs")
        assert opened(port)[-1] == "https://docs.example/a?b=1"
        view = press(port, session, view, "Show Tabs of This Group", "Группа")
        assert "Open in Browser" not in offers(view, "Odd")
        view = back(port, session, back(port, session, view))
        assert "No Results" in says(port.search(session, "нет такого"))
        _, view = port.open("index", preferences=settings)
        assert titles(view) == ["Работа 😀"], "the menu was not remembered"
        assert all(key.startswith("GET ") for key, *_ in site.calls)


# --- Daily Sites ------------------------------------------------------------------------------

def test_daily_sites(data):
    site = Site({"GET news.example/": (200, "<html><head><title>Новости &amp; погода</title></head></html>")})
    xml = data / "in.xml"
    with drive(data, "daily-sites", site) as port:
        session, view = port.open("dailysites")
        assert titles(view) == ["Manage Sites"]
        # The page title becomes the name, and "Add Another" opens an empty form.
        session, view = port.open("addsite")
        view = press(port, session, view, "Add Site", url="javascript:alert(1)", category="none", error="Check the Form")
        assert "https://" in fields(view)["url"]["error"]
        category = fields(view)["category"]
        view = call(port, session, category["actionId"], value="custom")
        view = press(port, session, view, "Add Site", url="https://news.example/", name="", category="custom", customCategory="Утро")
        assert "Site Added: Новости & погода" in notice(view) and view["root"]["type"] == "Form"
        assert not {"url", "name"} & set(fields(view)), "the app would keep the old text in these fields"
        url, name, chosen = [key for key in fields(view)][:3]
        port.say["response"] = 0
        view = press(port, session, view, "Add Site", **{url: "http://shop.example", name: LONG, chosen: "Утро"})
        assert len(titles(view)) == 3 and extras(view, "Новости & погода") == ["Утро"]
        session, view = port.open("addsite")
        press(port, session, view, "Add Site", url="https://news.example/", name="x", category="none", error="Check the Form")

        # Import adds only what is new and refuses hostile files.
        session, view = port.open("importsites")
        for text, words in [("<!DOCTYPE a [<!ENTITY x SYSTEM 'file:///etc/passwd'>]><sites/>", "Not Imported"), ("<a>" * 5000, "Not Imported"), ("", "Not Imported")]:
            xml.write_text(text, encoding="utf-8")
            view = press(port, session, view, "Import", file=[str(xml)], error=words)
        view = press(port, session, view, "Import", file=[], error="Check the Form")
        xml.write_text("<sites><site><name>Mine</name><url>https://news.example/</url></site><site><name>Карты 😀</name><url>https://maps.example/</url><category>Утро</category></site>"
                       "<site><name>bad</name><url>file:///etc/passwd</url></site></sites>", encoding="utf-8")
        view = press(port, session, view, "Import", file=[str(xml)])
        assert "1 site added, 1 already there, 1 without" in notice(view), notice(view)
        assert "Новости & погода" in titles(view) and "Mine" not in titles(view)

        # Filter, open one and all.
        view = choose(port, session, view, "Утро")
        assert len(titles(view)) == 4
        view = port.search(session, "карты")
        assert titles(view) == ["Карты 😀", "Manage Sites"]
        press(port, session, view, "Open in Browser", "Карты 😀")
        view = port.search(session, "")
        view = press(port, session, view, "Open All Filtered Sites", "Карты 😀")
        assert "Sites Opened: 3 sites" in notice(view)
        assert len(opened(port)) == 4 and all(url.startswith(("https://", "http://")) for url in opened(port))
        press(port, session, view, "Copy URL", "Карты 😀")
        assert copied(port) == "https://maps.example/"

        # Edit and delete; a refused question changes nothing.
        view = press(port, session, view, "Edit Site", "Карты 😀")
        assert fields(view)["name"]["defaultValue"] == "Карты 😀"
        view = press(port, session, view, "Save Changes", url="https://maps.example/", name="Maps", category="Утро")
        assert "Site Saved" in notice(view) and "Maps" in titles(view)
        press(port, session, view, "Delete Site", "Maps")
        assert "Maps" in titles(port.open("dailysites")[1]) and "Maps" in asked(port)[-1]["title"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete Site", "Maps")
        assert "Maps" not in titles(view)

        # Export asks before it replaces a file.
        session, view = port.open("exportsites", preferences={"xmlFolder": str(data)})
        assert fields(view)["folder"]["defaultValue"] == str(data)
        view = press(port, session, view, "Export", folder="nowhere", filename="../x", error="Check the Form")
        assert fields(view)["folder"]["error"] and fields(view)["filename"]["error"]
        view = press(port, session, view, "Export", folder=str(data), filename="сайты")
        assert "Sites Exported" in notice(view)
        out = data / "сайты.xml"
        assert "Новости &amp; погода" in out.read_text(encoding="utf-8")
        out.write_text("mine", encoding="utf-8")
        port.say["response"] = 0
        session, view = port.open("exportsites", preferences={"xmlFolder": str(data)})
        press(port, session, view, "Export", folder=str(data), filename="сайты")
        assert "Replace" in asked(port)[-1]["title"] and out.read_text(encoding="utf-8") == "mine"
        port.say["response"] = 1
        press(port, session, view, "Export", folder=str(data), filename="сайты")
        assert out.read_text(encoding="utf-8") != "mine"
        session, view = port.open("dailysites")
        view = press(port, session, view, "Delete All Sites")
        assert titles(view) == ["Manage Sites"]


def test_daily_sites_ask_before_many_tabs(data):
    (data / "many.xml").write_text("<sites>" + "".join(f"<site><name>S{n}</name><url>https://s{n}.example</url></site>" for n in range(12)) + "</sites>", encoding="utf-8")
    with drive(data, "daily-sites") as port:
        session, view = port.open("importsites")
        view = press(port, session, view, "Import", file=[str(data / "many.xml")])
        port.say["response"] = 0
        press(port, session, view, "Open All Filtered Sites", "S1")
        assert "12" in asked(port)[-1]["title"] and not opened(port)


# --- Rize -------------------------------------------------------------------------------------

def test_rize(data):
    state = {"session": None, "reply": None}

    def api(_query, body, _headers):
        if state["reply"]:
            return state["reply"]
        text = body["query"]
        if "currentSession {" in text:
            return {"data": {"currentSession": state["session"]}}
        name = re.search(r"\{ (\w+)\(input", text)[1]
        assert f"$input: {name[0].upper()}{name[1:]}Input!" in text
        return {"data": {name: {"session": {"id": "1", "type": "focus", "title": "Глубокая работа"}}}}

    denied = {"errors": [{"message": "no", "extensions": {"code": "AUTHENTICATION_ERROR"}}]}
    site = Site({"POST api.rize.io/api/v1/graphql": lambda q, b, h: api(q, b, h) if h.get("authorization") == "Bearer rz-secret" else denied})
    settings = {"apiKey": "rz-secret"}
    with drive(data, "rize-io-sessions", site, ["rz-secret"]) as port:
        setup(port, "start-session", "API Key Needed", "Open Rize API Settings")
        port.open("stop-session", error="API Key Needed")
        port.open("stop-session", preferences={"apiKey": "wrong"}, error="Key Not Accepted")
        session, view = port.open("start-session", preferences=settings)
        assert not site.sent("graphql")[1:], "a form must not ask anything"
        assert len([n for n in nodes(view["root"]) if n["type"] == "Form.Dropdown.Item"]) == 16
        # A failed start keeps the text and is not repeated.
        for state["reply"], words in [((503, "down"), "Service Trouble"), ({"errors": [{"message": "Уже идёт"}]}, "Rize Refused"), ({"data": {}}, "Nothing Changed")]:
            before = len(site.calls)
            view = press(port, session, view, "Start Session", type="focus", duration="45", description="Отчёт 😀", error=words)
            assert len(site.calls) == before + 1 and fields(view)["description"]["defaultValue"] == "Отчёт 😀"
        state["reply"] = None
        view = press(port, session, view, "Start Session", type="focus", duration="7", description="", error="Check the Form")
        view = press(port, session, view, "Start Session", type="focus", duration="45", description="Отчёт 😀")
        assert "Session Started: Отчёт 😀, 45 minutes" in notice(view)
        sent = site.calls[-1][2]["variables"]["input"]
        assert (sent["type"], sent["length"], sent["title"], sent["intention"]) == ("focus", 2700, "Отчёт 😀", "Отчёт 😀")
        press(port, session, view, "Start Session", type="break", duration="5", description="")
        assert site.calls[-1][2]["variables"]["input"]["title"] == "Break Session"

        session, view = port.open("extend-session", preferences=settings)
        assert "Session Extended: 1.5 hours more" in notice(press(port, session, view, "Extend Session", duration="90"))
        assert site.calls[-1][2]["variables"]["input"]["length"] == 5400 and "extendCurrentSession" in site.calls[-1][2]["query"]

        before = len(site.calls)
        port.open("stop-session", preferences=settings, error="No Active Session")
        assert len(site.calls) == before + 1
        state["session"] = {"id": "1"}
        _, reply = port.open("stop-session", preferences=settings)
        assert reply["message"] == "Stopped session: Глубокая работа" and len(site.calls) == before + 3


# --- vCenter ----------------------------------------------------------------------------------

PASSWORD = "pa ss-Тайна"
VC = "vc.example.local"


class Vcenter:
    """A vCenter server with three machines."""

    def __init__(self, host=VC):
        self.host, self.token, self.logins = host, "tok-secret-1", 0
        self.power = {"vm-1": "POWERED_ON", "vm-2": "POWERED_OFF", "vm-3": "SUSPENDED"}
        self.names = {"vm-1": "База 😀", "vm-2": "web", "vm-3": "old"}
        self.table = {f"POST {host}/api/session": self.login}
        self.get("vm", lambda: [{"vm": id, "name": self.names[id], "power_state": state, "cpu_count": 2, "memory_size_MiB": 4096} for id, state in self.power.items()])
        self.get("host", lambda: [{"host": "h-1", "name": "esx1", "connection_state": "CONNECTED", "power_state": "POWERED_ON"}, {"host": "h-2", "name": "esx2", "connection_state": "NOT_RESPONDING", "power_state": "STANDBY"}])
        self.get("network", lambda: [{"network": "n-1", "name": "Офис", "type": "STANDARD_PORTGROUP"}])
        self.get("datastore", lambda: [{"datastore": "d-1", "name": "ssd", "type": "VMFS", "capacity": 2_000_000_000_000, "free_space": 500_000_000_000}])
        self.get("storage/policies", lambda: [{"policy": "p-1", "name": "Gold", "description": ""}])
        for id in self.power:
            self.get(f"vm/{id}", lambda id=id: self.info(id))
            self.table[f"POST {host}/api/vcenter/vm/{id}/power"] = self.guard(lambda query, _b, id=id: self.switch(id, query["action"]))
            self.table[f"POST {host}/api/vcenter/vm/{id}/guest/power"] = self.guard(lambda query, _b: (204, ""))
        self.get("vm/vm-1/guest/networking/interfaces", lambda: [{"nic": "4000", "mac_address": "00:50:56:AA:BB:CC", "ip": {"ip_addresses": [{"ip_address": "fe80::1"}, {"ip_address": "10.1.2.3"}]}}])
        self.get("vm/vm-1/storage/policy", lambda: {"disks": {"2000": "p-1"}, "vm_home": "p-1"})
        self.get("vm/vm-1/storage/policy/compliance", lambda: {"overall_compliance": "COMPLIANT", "disks": {"2000": {"status": "COMPLIANT", "policy": "p-1"}}})
        self.table[f"POST {host}/api/vcenter/vm/vm-1/console/tickets"] = self.guard(lambda _q, body: {"ticket": f"vmrc://clone:cst-1@{host}/?moid=vm-1"} if body == {"type": "VMRC"} else (400, {}))

    def login(self, _query, _body, headers):
        if headers.get("authorization") != "Basic " + base64.b64encode(f"admin@vsphere.local:{PASSWORD}".encode()).decode():
            return 401, {"error_type": "UNAUTHENTICATED", "messages": []}
        assert headers["accept-language"] == "en-US"
        self.logins += 1
        return 201, json.dumps(self.token)

    def guard(self, answer):
        def check(query, body, headers):
            assert "authorization" not in headers, "the password was sent again"
            return answer(query, body) if headers.get("vmware-api-session-id") == self.token else (401, {"messages": [{"default_message": "session"}]})
        return check

    def get(self, path, answer):
        self.table[f"GET {self.host}/api/vcenter/{path}"] = self.guard(lambda _q, _b: answer())

    def switch(self, id, order):
        self.power[id] = {"start": "POWERED_ON", "stop": "POWERED_OFF", "suspend": "SUSPENDED", "reset": "POWERED_ON"}[order]
        return 204, ""

    def info(self, id):
        return {"name": self.names[id], "guest_OS": "UBUNTU_64", "power_state": self.power[id], "boot": {"type": "EFI"}, "cpu": {"count": 2, "cores_per_socket": 1}, "memory": {"size_MiB": 4096},
                "cdroms": {"3000": {"label": "CD/DVD drive 1", "backing": {"type": "ISO_FILE", "iso_file": "[ssd] ubuntu.iso"}}},
                "disks": {"2000": {"label": "Hard disk 1", "capacity": 42_000_000_000}, "2001": {"label": "Hard disk 2", "capacity": 8_000_000_000}},
                "nics": {"4000": {"label": "Network adapter 1", "mac_address": "00:50:56:aa:bb:cc", "backing": {"network": "n-1"}}}}


def add_server(port, session, view, name="Прод", server=VC, **options):
    view = press(port, session, view, "Add Server")
    return press(port, session, view, "Save Server", name=name, server=server, username="admin@vsphere.local", password=PASSWORD, **options)


def orders(site):
    return [(key.split("/vm/")[1], query["action"]) for key, query, *_ in site.calls if key.endswith("/power") and key.startswith("POST")]


def test_vcenter_machines(data):
    center = Vcenter()
    site = Site(center.table)
    with drive(data, "vmware-vcenter", site, [PASSWORD, "tok-secret"]) as port:
        session, view = port.open("vm")
        assert "No Server Yet" in says(view)
        view = press(port, session, view, "Add Server")
        view = press(port, session, view, "Save Server", name="ALL", server="https://a/b", username="", password="", error="Check the Form")
        assert all(fields(view)[field]["error"] for field in ["name", "server", "username", "password"]) and not site.calls
        entry = {"name": "Прод", "server": VC, "username": "admin@vsphere.local"}
        view = press(port, session, view, "Save Server", **entry, password="wrong", error="Sign-In Failed")
        assert fields(view)["name"]["defaultValue"] == "Прод" and fields(view)["password"]["defaultValue"] == ""
        view = press(port, session, view, "Save Server", **entry, password=PASSWORD)
        assert "Server Saved: Прод" in notice(view) and titles(view) == ["old", "web", "База 😀"], titles(view)
        assert center.logins == 1 and item(view, "web")["subtitle"] == "Ubuntu (64-bit)"

        # Details, search by address, copies.
        view = press(port, session, view, "Show Detail", "База 😀")
        shown = facts(view, "База 😀")
        assert shown["Memory"] == "4 GB" and shown["CPU"] == "2 cores" and shown["Boot"] == "EFI" and shown["CD/DVD drive 1"] == "[ssd] ubuntu.iso"
        assert shown["Hard disk 1 Capacity"] == "42.00 GB" and shown["Total Disk Capacity"] == "50.00 GB" and shown["Network adapter 1"] == "Офис"
        assert tags(view, "База 😀") == {"Power State": ["On"], "Storage Policy": ["Gold", "Compliant"], "IPs": ["fe80::1", "10.1.2.3"]}
        view = press(port, session, view, "Hide Detail", "База 😀")
        assert titles(port.search(session, "10.1.2")) == ["База 😀"] and "No Results" in says(port.search(session, LONG))
        view = port.search(session, "")
        press(port, session, view, "Copy IP Address", "База 😀")
        assert copied(port) == "10.1.2.3"
        press(port, session, view, "Copy Name", "База 😀")
        assert copied(port) == "База 😀"

        # The list comes from the cache; "Refresh All" asks again.
        before = len(site.calls)
        port.open("vm")
        assert len(site.calls) == before
        view = press(port, session, view, "Refresh All", "web")
        assert len(site.sent(f"GET {VC}/api/vcenter/vm")) > 1 and len(site.calls) > before
        center.names["vm-2"] = "web-2"
        view = press(port, session, view, "Refresh", "web")
        assert "Refreshed" in notice(view) and "web-2" in titles(view)

        # Power: what is offered depends on the state, a refused question sends nothing.
        assert "Power On" in offers(view, "web-2") and "Power Off" not in offers(view, "web-2") and "Restart Guest OS" not in offers(view, "web-2")
        port.say["response"] = 0
        for order in ["Power Off", "Reset", "Suspend", "Restart Guest OS", "Shut Down Guest OS"]:
            press(port, session, view, order, "База 😀")
            question = asked(port)[-1]
            assert order in question["title"] and "База 😀" in question["title"] and "Прод" in question["message"] and question["cancelId"] == 0
        press(port, session, view, "Power On", "web-2")
        assert not orders(site)
        port.say["response"] = 1
        view = press(port, session, view, "Power On", "web-2")
        assert "Powered On" in notice(view) and orders(site) == [("vm-2/power", "start")] and "Power Off" in offers(view, "web-2")
        view = press(port, session, view, "Shut Down Guest OS", "База 😀")
        assert orders(site)[1:] == [("vm-1/guest/power", "shutdown")]
        # A failed order is not repeated, and vCenter's own words are shown.
        site.table[f"POST {VC}/api/vcenter/vm/vm-1/power"] = (500, {"messages": [{"default_message": "Диск занят"}]})
        view = press(port, session, view, "Power Off", "База 😀", error="Service Trouble")
        assert "Диск занят" in notice(view) and len(orders(site)) == 3
        # An expired session leads to one new sign-in and the order still counts once.
        center.token = "tok-secret-2"
        view = press(port, session, view, "Suspend", "web-2")
        assert center.power["vm-2"] == "SUSPENDED" and center.logins == 2

        # The console with a ticket and without one.
        press(port, session, view, "Open Console", "База 😀")
        assert opened(port)[-1] == f"vmrc://clone:cst-1@{VC}/?moid=vm-1"
        press(port, session, view, "Open Console", "old")
        assert opened(port)[-1] == f"vmrc://{VC}/?moid=vm-3"

        # Another address or account needs the password again; deleting forgets it.
        view = press(port, session, view, "Edit Server", "old")
        view = press(port, session, view, "Save Server", server="evil.example", username="admin@vsphere.local", password="", error="Check the Form")
        assert not site.sent("evil.example")
        view = press(port, session, view, "Save Server", server=VC, username="admin@vsphere.local", password="")
        assert "Server Saved" in notice(view)
        view = press(port, session, view, "Delete Server", "old")
        assert "No Server Yet" in says(view) and not list(data.glob("passwords*"))
        assert "Прод" not in "".join(file.read_text(encoding="utf-8") for file in data.rglob("*.json"))


def test_vcenter_lists_and_menu(data):
    one, two = Vcenter(), Vcenter("10.0.0.9")
    site = Site({**one.table, **two.table})
    with drive(data, "vmware-vcenter", site, [PASSWORD, "tok-secret"]) as port:
        session, view = port.open("host")
        view = add_server(port, session, view)
        assert titles(view) == ["esx1", "esx2"] and item(view, "esx2")["subtitle"] == "Not Responding" and extras(view, "esx1") == []
        view = add_server(port, session, view, "Второй", "10.0.0.9:8443")
        assert len(titles(view)) == 2, "the chosen server must stay"
        view = choose(port, session, view, "")
        assert titles(view) == ["esx1", "esx2"] * 2 and extras(view, "esx1") == ["Прод"]
        view = add_server(port, session, view, error="Check the Form")
        session, view = port.open("network")
        assert titles(view) == ["Офис", "Офис"]
        # One broken server does not hide the other, and what was loaded before stays.
        for key in [key for key in site.table if "10.0.0.9" in key]:
            site.table[key] = (503, "<b>down</b>")
        view = press(port, session, view, "Refresh", "Офис")
        assert titles(view) == ["Service Trouble: Второй", "Офис", "Офис"] and "loaded before" in item(view, "Service Trouble: Второй")["subtitle"]
        assert "Edit Server “Второй”" in offers(view, "Service Trouble: Второй")
        session, view = port.open("datastore")
        assert "ssd" in titles(view) and item(view, "ssd")["subtitle"] == "500.00 GB free of 2.00 TB"
        view = press(port, session, view, "Show Detail", "ssd")
        assert facts(view, "ssd") == {"Name": "ssd", "Type": "VMFS", "Capacity": "2.00 TB", "Free Space": "500.00 GB"}
        site.table.update(two.table)
        view = press(port, session, view, "Try Again", "Service Trouble: Второй")
        assert titles(view) == ["ssd", "ssd"]
        view = choose(port, session, view, "Второй")
        _, view = port.open("datastore")
        assert titles(view) == ["ssd"], "the menu was not remembered"
        port.say["response"] = 0
        press(port, session, view := press(port, session, port.search(session, ""), "Refresh", "ssd"), "Delete Server “Второй”", "ssd")
        assert "Второй" in asked(port)[-1]["title"]


def test_vcenter_without_the_password(data):
    site = Site(Vcenter().table)
    (data / "servers").mkdir()
    (data / "servers" / "storage.json").write_text(json.dumps({"servers": [{"name": "Прод", "host": VC, "user": "admin@vsphere.local"}]}), encoding="utf-8")
    with drive(data, "vmware-vcenter", site, [PASSWORD]) as port:
        session, view = port.open("vm")
        assert titles(view) == ["Password Missing: Прод"] and not site.calls
        view = press(port, session, view, "Edit Server", "Password Missing: Прод")
        view = press(port, session, view, "Save Server", server=VC, username="admin@vsphere.local", password=PASSWORD)
        assert len(titles(view)) == 3
        (data / "servers" / "storage.json").write_text("{oops", encoding="utf-8")
        session, view = port.open("vm")
        assert "Saved Entries Cannot Be Read" in says(view)
        view = press(port, session, view, "Put the File Aside and Start Over")
        assert "No Server Yet" in says(view) and [f for f in (data / "servers").glob("damaged-*.json") if f.read_text() == "{oops"]


@windows_only
def test_vcenter_remote_desktop_on_windows(data):
    with drive(data, "vmware-vcenter", Site(Vcenter().table), [PASSWORD]) as port:
        session, view = port.open("vm")
        view = add_server(port, session, view)
        assert "Open Remote Desktop" not in offers(view, "web")
        press(port, session, view, "Open Remote Desktop", "База 😀")
        assert (data / "started.txt").read_text() == "/v:10.1.2.3"


@mac_only
def test_vcenter_remote_desktop_on_macos(data):
    apps = []
    with drive(data, "vmware-vcenter", Site(Vcenter().table), [PASSWORD], {"host.apps.list": lambda _: {"apps": apps}}) as port:
        session, view = port.open("vm")
        view = add_server(port, session, view)
        view = press(port, session, view, "Open Remote Desktop", "База 😀", error="Remote Desktop Not Opened")
        apps.append({"name": "Windows App", "path": "/Applications/Windows App.app", "bundleId": "com.microsoft.rdc.macos"})
        press(port, session, view, "Open Remote Desktop", "База 😀")
        assert opened(port)[-1] == "rdp://full%20address=s%3A10.1.2.3"
        apps.append({"name": "Parallels Client", "path": "/Applications/P.app", "bundleId": "com.2X.Client.Mac"})
        press(port, session, view, "Open Remote Desktop", "База 😀")
        assert opened(port)[-1] == "tuxclient://?Command=LaunchApp&ConnType=2&Server=10.1.2.3"


# --- Weather ----------------------------------------------------------------------------------

class Met:
    """The two services of MET Norway and the place search."""

    def __init__(self):
        self.start = datetime.now(timezone.utc).replace(minute=0, second=0, microsecond=0)
        self.expires, self.unchanged = timedelta(minutes=30), False
        self.table = {"GET api.met.no/weatherapi/locationforecast/2.0/compact": self.forecast, "GET api.met.no/weatherapi/sunrise/3.0/sun": self.sun,
                      "GET nominatim.openstreetmap.org/search": self.search}

    def forecast(self, query, _body, headers):
        assert set(query) == {"lat", "lon"} and all(re.fullmatch(r"-?\d+\.\d{4}", value) for value in query.values()), query
        assert headers["user-agent"] == "Tezbar-Extension/0.1"
        about = {"Expires": format_datetime(datetime.now(timezone.utc) + self.expires, usegmt=True), "Last-Modified": "Fri, 25 Dec 2026 08:00:00 GMT"}
        if self.unchanged:
            assert headers["if-modified-since"] == about["Last-Modified"]
            return 304, "", about
        hours = [*range(60), *range(60, 240, 6)]
        rows = [{"time": (self.start + timedelta(hours=hour)).strftime("%Y-%m-%dT%H:%M:%SZ"), "data": {
            "instant": {"details": {"air_temperature": -3 + hour / 10, "wind_speed": 4.0, "wind_from_direction": 225.0}},
            "next_1_hours" if hour < 60 else "next_6_hours": {"summary": {"symbol_code": "lightsnow"}, "details": {"precipitation_amount": 0.5}}}} for hour in hours]
        return 200, {"properties": {"meta": {"updated_at": self.start.strftime("%Y-%m-%dT%H:%M:%SZ")}, "timeseries": rows}}, about

    def sun(self, query, _body, _headers):
        return {"properties": {"sunrise": {"time": f"{query['date']}T08:19+00:00"}, "sunset": {"time": None}}}

    def search(self, query, _body, _headers):
        assert query["format"] == "json" and query["addressdetails"] == "1"
        if query["q"].lower() not in ("oslo", "москва"):
            return []
        name = query["q"].capitalize()
        return [{"place_id": 5, "lat": "59.913330", "lon": "10.738970", "class": "place", "type": "city", "addresstype": "city", "name": name, "address": {"city": name, "country": "Norway"}},
                {"place_id": 6, "lat": "48.1", "lon": "-96.1", "addresstype": "village", "name": name, "address": {"village": name, "country": "United States"}}]


def picture(view):
    svg = base64.b64decode(re.search(r"data:image/svg\+xml;base64,([A-Za-z0-9+/=]+)\)", view["root"]["props"]["markdown"])[1], validate=True).decode()
    assert svg.startswith("<svg") and svg.endswith("</svg>") and "NaN" not in svg
    return svg


def test_weather(data):
    met = Met()
    site = Site(met.table)
    with drive(data, "yr-weather-forecast", site) as port:
        session, view = port.open("yr")
        assert "Find a Place" in titles(view) and not site.calls
        press(port, session, view, "Open Settings", "Choose Units and Clock")
        view = press(port, session, view, "Hide Welcome Message", "Find a Place")
        assert "No Favorites Yet" in says(view)
        # Typing asks nobody; the place search is used only on demand.
        assert "Keep Typing" in says(port.search(session, "os"))
        view = port.search(session, "Oslo tomorrow")
        assert titles(view) == ["Search for “Oslo”"] and not site.calls
        site.down = (503, "<h1>")
        view = press(port, session, view, "Search", error="Service Trouble")
        site.down = None
        view = press(port, session, view, "Search")
        assert titles(view) == ["Oslo, Norway", "Oslo, United States"] and site.calls[-1][1]["q"] == "Oslo"
        view = press(port, session, view, "Show Current Weather", "Oslo, Norway")
        view = press(port, session, view, "Add to Favorites", "Oslo, United States")
        view = press(port, session, view, "Add to Favorites", "Oslo, Norway")
        assert "★ Favorite" in extras(view, "Oslo, Norway")
        assert "No Place Found" in titles(press(port, session, port.search(session, "🌍 nowhere"), "Search"))

        # Favorites show their weather, can be moved and removed.
        view = port.search(session, "")
        assert titles(view) == ["Oslo, United States", "Oslo, Norway"] and item(view, "Oslo, Norway")["subtitle"] == "-3°C"
        assert extras(view, "Oslo, Norway")[:3] == ["☔ 0.5 mm", "💨 4.0 m/s", "↗ SW"] and extras(view, "Oslo, Norway")[3].startswith("🌅 ")
        view = press(port, session, view, "Move Up", "Oslo, Norway")
        assert titles(view) == ["Oslo, Norway", "Oslo, United States"]
        reply = press(port, session, view, "Show Current Weather", "Oslo, Norway")
        assert "-3°C · wind 4.0 m/s from ↗ SW · precipitation 0.5 mm" in notice(reply), notice(reply)

        # The forecast in all its forms, with one request in half an hour.
        view = press(port, session, reply, "Open Forecast", "Oslo, Norway")
        asked_for = len(site.sent("locationforecast"))
        assert asked_for == 2 and "48-Hour Forecast" in says(view) and "MET Norway" in says(view) and "OpenStreetMap" in says(view)
        assert "dasharray" in picture(view)
        view = press(port, session, view, "Show Data Table")
        assert "| Time | | Temp | Wind | From | Precip |" in says(view)
        view = press(port, session, view, "Show 9-Day Summary")
        assert "Morning" in says(view) and says(view).count("###") >= 8
        view = press(port, session, view, "Show Graph")
        assert "dasharray" not in picture(view)
        view = press(port, session, view, "Remove from Favorites")
        view = back(port, session, view)
        assert titles(view) == ["Oslo, United States"]
        view = press(port, session, port.search(session, "oslo i morgen"), "Search")
        assert not items(view)[0]["subtitle"] == ""
        day = [title for title in offers(view, "Oslo, Norway") if title.startswith("Show Weather for ")][0]
        view = press(port, session, view, day, "Oslo, Norway")
        assert day.removeprefix("Show Weather for ") in says(view) and picture(view)
        view = press(port, session, view, "Show 48-Hour Forecast")
        assert "48-Hour Forecast" in says(view) and len(site.sent("locationforecast")) == asked_for

        # Other units and no extras.
        _, view = port.open("yr", preferences={"units": "imperial", "clockFormat": "12h", "showSunTimes": False, "showWindDirection": False})
        assert item(view, "Oslo, United States")["subtitle"] == "27°F" and extras(view, "Oslo, United States") == ["☔ 0.02 in", "💨 8.9 mph"]


def test_weather_cache_and_trouble(data):
    met = Met()
    site = Site(met.table)
    (data / "favorites").mkdir()
    saved = [{"key": "osm:5", "name": "Осло 😀", "lat": 59.91333, "lon": 10.73897}, {"key": "bad", "name": "Broken", "lat": "x"}]
    (data / "favorites" / "storage.json").write_text(json.dumps({"favorites": saved}), encoding="utf-8")
    cache = data / "cache-forecasts.json"

    def expire():
        entries = json.loads(cache.read_text(encoding="utf-8"))
        for entry in entries.values():
            entry["expires"] = 5
        cache.write_text(json.dumps(entries), encoding="utf-8")

    with drive(data, "yr-weather-forecast", site) as port:
        site.down = (503, "<h1>down</h1>")
        session, view = port.open("yr")
        assert titles(view) == ["Осло 😀"] and "HTTP 503" in item(view, "Осло 😀")["subtitle"]
        page = press(port, session, view, "Open Forecast", "Осло 😀")
        assert "HTTP 503" in says(page)
        site.down = None
        page = press(port, session, page, "Refresh")
        assert picture(page)
        # An expired forecast is only checked for changes, and still shown when nobody answers.
        expire()
        met.unchanged = True
        before = len(site.sent("locationforecast"))
        view = press(port, session, back(port, session, page), "Refresh & Clear Cache", "Осло 😀")
        assert item(view, "Осло 😀")["subtitle"] == "-3°C" and len(site.sent("locationforecast")) == before + 1
        expire()
        site.down = (500, "")
        _, view = port.open("yr")
        assert item(view, "Осло 😀")["subtitle"] == "-3°C"
        assert len(json.loads((data / "favorites" / "storage.json").read_text(encoding="utf-8"))["favorites"]) == 2


# --- Distraction Tracker ----------------------------------------------------------------------

def test_distractions(data):
    file = data / "distractions" / "storage.json"
    with drive(data, "distraction-tracker") as port:
        session, view = port.open("list-distractions")
        assert "Nothing Tracked Yet" in says(view)
        first, form = port.open("track-distraction")
        second, other = port.open("track-distraction")
        form = press(port, first, form, "Save Distraction", time="вчера", title=" ", feeling="", error="Check the Form")
        assert all(fields(form)[field]["error"] for field in ["time", "title", "feeling"]) and not file.exists()
        saved = press(port, first, form, "Save Distraction", time="2026-03-05 14:30", title="Чат 😀", feeling="bored", planningProblem=True, internalTrigger=False, ideas="Закрыть | чат\n# позже")
        assert "Distraction Saved" in notice(saved) and "Чат 😀" in says(saved) and facts(saved) == {"Time": "2026-03-05 14:30"}
        assert tags(saved) == {"Feeling": ["🥱 Bored"], "Triggers": ["Planning Problem"]}
        # The second form was opened before the first was saved; both entries stay.
        press(port, second, other, "Save Distraction", time="", title=LONG, feeling="tired", externalTrigger=True)
        assert len(json.loads(file.read_text(encoding="utf-8"))["entries"]) == 2
        again = press(port, first, saved, "Track Another")
        assert again["root"]["type"] == "Form"

        session, view = port.open("list-distractions")
        assert len(titles(view)) == 2 and titles(view)[1] == "Чат 😀"
        assert extras(view, "Чат 😀") == ["Planning Problem", "🥱 Bored", "2026-03-05 14:30"]
        view = port.search(session, "закрыть чат")
        assert titles(view) == ["Чат 😀"]
        view = press(port, session, view, "Show Details", "Чат 😀")
        view = press(port, session, view, "Edit")
        view = press(port, session, view, "Save Changes", time="2026-03-05 14:30", title="Почта", feeling="bored", ideas="")
        assert "Почта" in says(view) and "None noted" in says(view)
        view = port.search(session, "") if view["root"]["type"] == "List" else back(port, session, view)
        view = port.search(session, "почта")
        port.say["response"] = 0
        press(port, session, view, "Delete Distraction", "Почта")
        assert "Почта" in asked(port)[-1]["title"] and len(json.loads(file.read_text(encoding="utf-8"))["entries"]) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Delete Distraction", "Почта")
        assert "Distraction Deleted" in notice(view) and not titles(view)

        # A damaged file stays as it is until the user puts it aside.
        session, form = port.open("track-distraction")
        file.write_text('{"entries": [{"title": "важно"', encoding="utf-8")
        form = press(port, session, form, "Save Distraction", time="", title="Новое", feeling="sad", error="Saved Entries Cannot Be Read")
        assert "важно" in file.read_text(encoding="utf-8") and fields(form)["title"]["defaultValue"] == "Новое"
        session, view = port.open("list-distractions")
        view = press(port, session, view, "Put the File Aside and Start Over")
        assert "Damaged File Kept" in notice(view) and not file.exists()
        kept = list(file.parent.glob("damaged-*.json"))
        assert len(kept) == 1 and "важно" in kept[0].read_text(encoding="utf-8")


# --- massCode ---------------------------------------------------------------------------------

def test_masscode(data):
    code = "let a = \"😀\";\n```\nend"
    snippets = [{"id": 1, "name": "Мост", "folder": {"name": "Rust"}, "contents": [{"id": 11, "label": "Fragment 1", "language": "rust"}, {"id": 12, "label": "Two", "language": "plain_text"}]},
                {"id": 2, "name": "Empty", "folder": None, "contents": [{"id": 21, "label": "x", "language": "css"}]}]
    full = {"id": 1, "contents": [{"id": 11, "value": code}, {"id": 12, "value": "второй"}]}
    site = Site({"GET 127.0.0.1/snippets": bearer("mc_secret", lambda query, *_: snippets if query == {"isDeleted": "0"} else None),
                 "GET 127.0.0.1/snippets/1": bearer("mc_secret", full), "GET 127.0.0.1/snippets/2": bearer("mc_secret", {"id": 2, "contents": [{"id": 21, "value": None}]})})
    settings = {"token": "mc_secret"}
    with drive(data, "masscode", site, ["mc_secret"]) as port:
        setup(port, "index", "Token Not Accepted")
        setup(port, "index", "Port Not Usable", preferences={"port": "80/../x"})
        session, view = fails_then_recovers(port, site, "index", preferences=settings)
        assert titles(view) == ["Мост", "Мост", "Empty"] and extras(view, "Empty") == ["Inbox"]
        assert code in panel(view, "Мост") and "````rust" in panel(view, "Мост") and "no text for it" in panel(view, "Empty")
        view = press(port, session, view, "Copy to Clipboard", "Мост")
        assert "Snippet Copied" in notice(view) and copied(port) == code
        view = press(port, session, view, "Copy to Clipboard", "Empty", error="No Code in This Fragment")
        view = port.search(session, "two")
        assert titles(view) == ["Мост"]
        press(port, session, view, "Open in massCode", "Мост")
        assert opened(port)[-1] == "masscode://goto?snippetId=1"
        view = press(port, session, view, "Show Code", "Мост")
        assert "второй" in says(view)
        press(port, session, view, "Copy to Clipboard")
        assert copied(port) == "второй"
        view = back(port, session, view)
        assert "No Results" in says(port.search(session, LONG))
        before = len(site.calls)
        session, view = port.open("index", preferences={"enableMockData": True})
        assert len(titles(view)) == 4 and len(site.calls) == before and "Open in massCode" not in offers(view, "Center a box")
        site.table["GET 127.0.0.1/snippets"] = {"hello": 1}
        setup(port, "index", "Another Program Answered")


# --- Wrike ------------------------------------------------------------------------------------

def test_wrike(data):
    tasks = [{"id": "1", "title": "Отчёт 😀", "status": "Active", "briefDescription": "Кратко", "permalink": "https://www.wrike.com/open.htm?id=1", "description": "<p>Первый <b>шаг</b></p><script>bad()</script><a href=\"javascript:x\">link</a>"},
             {"id": "2", "title": "Plain", "status": "Odd", "permalink": "file:///x", "description": ""}, {"id": "3"}]

    def search(query, _body, _headers):
        assert query["fields"] == "[description]" and query["sortField"] == "status", query
        return {"data": tasks if query["title"] == "отчёт" else []}

    site = Site({"GET www.wrike.com/api/v4/tasks": bearer("wr-secret", search)})
    settings = {"token": "wr-secret"}
    with drive(data, "wrike", site, ["wr-secret"]) as port:
        setup(port, "search", "Token Needed", "Open Wrike API Settings")
        session, view = port.open("search", preferences={"token": "wrong"})
        assert "Search Wrike" in says(view) and not site.calls
        assert "Token Not Accepted" in says(port.search(session, "x"))
        session, view = port.open("search", preferences=settings)
        for down, words in [((503, "<h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((400, {"errorDescription": "Плохо"}), "Плохо")]:
            site.down = down
            assert words in says(port.search(session, "отчёт"))
        site.down = None
        view = port.search(session, "отчёт")
        assert titles(view) == ["Отчёт 😀", "Plain"] and extras(view, "Отчёт 😀") == ["Active"]
        press(port, session, view, "Open in Browser", "Отчёт 😀")
        assert opened(port)[-1] == "https://www.wrike.com/open.htm?id=1" and "Open in Browser" not in offers(view, "Plain")
        press(port, session, view, "Copy Title and Permalink", "Отчёт 😀")
        assert copied(port) == "Отчёт 😀 - https://www.wrike.com/open.htm?id=1"
        view = press(port, session, view, "Show Task", "Отчёт 😀")
        assert "**шаг**" in says(view) and "bad()" not in says(view) and "javascript" not in says(view) and tags(view) == {"Status": ["Active"]}
        press(port, session, view, "Copy Permalink")
        view = back(port, session, view)
        assert "No Results" in says(port.search(session, LONG))
        assert "Search Wrike" in says(port.search(session, ""))


# --- SnapAsk ----------------------------------------------------------------------------------

def test_snapask(data):
    def chat(_query, body, _headers):
        said = body["messages"][0]["content"]
        return {"model": body["model"] + "-1", "choices": [{"message": {"content": f"**Ответ** {said[:20]}"}, "finish_reason": "stop"}], "usage": {"prompt_tokens": 3, "completion_tokens": 4, "total_tokens": 7}}

    site = Site({"POST api.openai.com/v1/chat/completions": bearer("sk-secret", chat), "POST ai.local/v1/chat/completions": bearer("sk-secret", chat)})
    settings = {"apiKey": "sk-secret"}
    with drive(data, "snapask", site, ["sk-secret"]) as port:
        setup(port, "snap-ask", "API Key Needed", "Open OpenAI API Keys", arguments={"query": "x"})
        setup(port, "snap-ask", "Base URL Not Usable", preferences={**settings, "baseURL": "https://u:p@x.example"}, arguments={"query": "x"})
        setup(port, "snap-ask", "Key Not Accepted", preferences={"apiKey": "wrong"}, arguments={"query": "x"})
        before = len(site.calls)
        session, view = fails_then_recovers(port, site, "snap-ask", "Check the base URL", preferences=settings, arguments={"query": "Почему небо синее? 😀"})
        assert len(site.calls) == before + 4, "a question must be sent once"
        assert says(view).startswith("**Ответ** Почему") and site.calls[-1][2]["model"] == "gpt-6-luna"
        assert facts(view) == {"Question": "Почему небо синее? 😀", "Model": "gpt-6-luna-1", "Completion Tokens": "4", "Prompt Tokens": "3", "Total Tokens": "7"}
        press(port, session, view, "Copy Answer")
        assert copied(port).startswith("**Ответ**")

        session, view = port.open("snap-ask", preferences={**settings, "baseURL": "http://ai.local:1234/v1/", "model": "own"})
        view = press(port, session, view, "Ask", query="  ", error="Check the Form")
        view = press(port, session, view, "Ask", query=LONG)
        assert "**Ответ**" in says(view) and site.calls[-1][0].startswith("POST ai.local") and site.calls[-1][2]["model"] == "own"
        assert back(port, session, view)["root"]["type"] == "Form"
        _, view = port.open("snap-ask", preferences=settings, arguments={"query": "я" * 60_000})
        assert "Question Too Long" in says(view)


# The checks of the lane look for every command by its name:
# "index" "dailysites" "addsite" "importsites" "exportsites" "start-session" "stop-session" "extend-session"
# "vm" "host" "network" "datastore" "yr" "track-distraction" "list-distractions" "search" "snap-ask"

if __name__ == "__main__":
    run(globals())
