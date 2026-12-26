"""Protocol tests for the web-03 lane. Run through tools/remote.py.

Every request goes to a local server and every link, copy, file and question to this file, so
nothing here can reach a service, a browser or the clipboard.
"""
from contextlib import contextmanager
import json
from pathlib import Path
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
DOWN = (503, "<h1>down</h1>")


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is data, a finished (status, body), or a
    function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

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
def drive(data, slug, site=None, secrets=(), env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a file."""
    say = {"response": 1}
    host = {name: True for name in ["host.shell.open", "host.shell.reveal", "host.clipboard.write", "host.settings.open"]}
    host["host.dialog.confirm"] = lambda _: dict(say)
    env = {"TEZBAR_PORT_NOW": "2026-12-24T15:04:05", **(env or {})}
    with web(site or Site()) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        replies, inner = [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and "root" in reply:
                port.now[params.get("sessionId")] = reply
            return reply
        port.say, port.request, port.now = say, request, {}
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        for secret in secrets if file.is_file() else ():
            assert secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def row(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, title, at=None, kind="List.Item", **values):
    """Presses an action of the row `at`, or of the whole screen, in what the user sees now."""
    view = port.now[session]
    return port.act(session, action(view, title, at and row(view, at, kind)), **values)


def offered(view, at=None, kind="List.Item"):
    """The titles of the actions of a row, or of the whole screen."""
    ids = row(view, at, kind)["actionIds"] if at else view["root"]["props"]["actionIds"]
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in ids]


def dropdown(view):
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Dropdown")


def choices(view):
    return [n["props"]["title"] for n in dropdown(view)["children"]]


def choose(port, session, value):
    return port.act(session, dropdown(port.now[session])["props"]["actionId"], value=value)


def back(port, session):
    return port.act(session, port.now[session]["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    """What the app tells the user besides the view."""
    said = [effect.get("title") or "" for effect in reply.get("effects") or []]
    return " ".join([*said, reply.get("message") or ""]).strip()


def extras(item):
    return [extra["text"] for extra in item.get("accessories") or [] if "text" in extra]


def part(view, title):
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)


def beside(view, title):
    """The text beside a row."""
    return next(n["props"]["markdown"] for n in nodes(part(view, title)) if n["type"] == "List.Item.Detail").replace("\\", "")


def facts(view, title):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(part(view, title)) if n["type"].endswith("Metadata.Label")}


def links(view, title):
    return {n["props"]["title"]: n["props"]["target"] for n in nodes(part(view, title)) if n["type"].endswith("Metadata.Link")}


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"].endswith(".Section")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for kind in ["List", "Grid"] for e in items(view, f"{kind}.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def field(view, name):
    """The field whose id starts with `name`."""
    return next(props for key, props in fields(view).items() if key.split("-")[0] == name)


def described(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Form.Description"}


def submit(port, session, title, error=None, **typed):
    """Presses a button of a form as the app does: only a submit sends what is in the fields."""
    view = port.now[session]
    button = next(a for a in view["actions"] if a["title"] == title)
    assert button["kind"] == "submit-form", f"{title} would not send the form"
    values = {key: props.get("value", props.get("defaultValue", "")) for key, props in fields(view).items()}
    for name, value in typed.items():
        values[next(key for key in values if key.split("-")[0] == name)] = value
    return port.act(session, button["id"], error=error, **values)


def told(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params.get("target") or params["url"] for params in told(port, "host.shell.open")]


def copied(port):
    return told(port, "host.clipboard.write")[-1]["text"]


BROKEN = [(DOWN, "HTTP 503"), ((200, "no json"), "cannot read"), ((200, "[" * 60_000), "cannot read"), ((404, "[]"), "404"),
          ((429, {}, {"Retry-After": "60"}), "limits")]


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = None
    for down, words in BROKEN:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, "Refresh")
        assert words in says(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, "Refresh")


# --- lucky-surf -------------------------------------------------------------------------------

def test_lucky_surf(data):
    target = ["https://result.example/x?a=1"]
    site = Site({f"GET lucky.surf/{q}": lambda *_: {"url": target[0]} for q in ["Мост & co", "../a?b#c", "marked", "copied"]})
    with drive(data, "lucky-surf", site) as port:
        _, reply = port.open("lucky-surf", arguments={"query": " Мост & co "})
        assert opened(port) == [target[0]] and "Opened result.example" in notice(reply)
        port.open("lucky-surf", arguments={"query": "../a?b#c"})
        port.effects["host.selection.read"] = {"text": "marked\n"}
        port.open("lucky-surf")
        port.effects["host.selection.read"] = RuntimeError("nothing is selected")
        port.effects["host.clipboard.read"] = {"text": "copied"}
        port.open("lucky-surf", arguments={"query": " "})
        assert [call[0].split("/", 1)[1] for call in site.calls] == ["Мост & co", "../a?b#c", "marked", "copied"]
        assert len(opened(port)) == 4

        for bad in ["javascript:alert(1)", "file:///etc/passwd", "tezbar://x", "", None, 7, {"a": 1}]:
            target[0] = bad
            port.open("lucky-surf", arguments={"query": "marked"}, error="no page that can be opened")
        for down, words in BROKEN:
            site.down = down
            port.open("lucky-surf", arguments={"query": "marked"}, error=words)
        asked = len(site.calls)
        port.effects["host.clipboard.read"] = {"text": ""}
        port.open("lucky-surf", error="Nothing to look for")
        port.open("lucky-surf", arguments={"query": "ы" * 5000}, error="too long")
        port.open("lucky-surf", arguments={"query": ".."}, error="more than dots")
        assert len(opened(port)) == 4 and len(site.calls) == asked, "nothing else is opened or asked"


# --- 2fa-directory ----------------------------------------------------------------------------

def test_2fa_directory(data):
    sites = [["Bank", {"domain": "bank.example", "url": "https://www.bank.example", "tfa": ["totp", "sms"], "keywords": ["banking"], "documentation": "https://bank.example/2fa",
                       "notes": "Call *first*\u001b", "contact": {"twitter": "bank", "email": "help@bank.example", "form": "javascript:alert(1)"}, "additional-domains": ["банк.example"]}],
             ["Game", {"domain": "game.example", "keywords": ["gaming"]}], ["Bad", {"domain": "x@evil.example"}], None]
    sites += [[f"Shop {n}", {"domain": f"shop{n}.example", "keywords": ["retail"]}] for n in range(250)]
    site = Site({"GET api.2fa.directory/v3/all.json": lambda *_: sites})
    with drive(data, "2fa-directory", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert len(choices(view)) == 40 and "252 websites" in sections(view)
        assert len(titles(view)) == 100 and len(titles(more(port, session))) == 200
        assert len(titles(more(port, session))) == 252
        view = port.search(session, "BANK")
        assert titles(view) == ["bank.example"] and titles(port.search(session, "банк")) == ["bank.example"]
        assert beside(view, "bank.example") == "Call *first*"
        assert facts(view, "bank.example")["Second factors"] == "totp, sms"
        assert links(view, "bank.example") == {"Address": "https://www.bank.example/", "Documentation": "https://bank.example/2fa", "X": "https://x.com/bank"}
        press(port, session, "Open in Browser", "bank.example")
        press(port, session, "Open Documentation", "bank.example")
        assert opened(port) == ["https://bank.example/", "https://bank.example/2fa"]
        press(port, session, "Copy Contact Email", "bank.example")
        assert copied(port) == "help@bank.example"
        assert "No Websites" in says(choose(port, session, "gaming"))
        view = port.search(session, "")
        assert titles(view) == ["game.example"] and offered(view, "game.example") == ["Open in Browser", "Refresh"]


# --- early-tools-news -------------------------------------------------------------------------

def feed(*stories):
    parts = "".join(f"<item><title>{title}</title><link>{link}</link><description>{about}</description><pubDate>{date}</pubDate></item>" for title, link, about, date in stories)
    return f'<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel><title>x</title>{parts}</channel></rss>'


def test_early_tools_news(data):
    address = "GET feed.informer.com/digests/{}/feeder.rss".format
    site = Site({
        address("0SYH5PPNPD"): feed(("Old", "https://www.old.example/1", "", "Mon, 21 Dec 2026 10:00:00 +0000"), ("Bad", "javascript:alert(1)", "", "")),
        address("PY09VDLVRF"): feed(("Новость &amp;amp; co", "https://new.example/2", "&lt;p&gt;about робот&lt;/p&gt;", "Thu, 24 Dec 2026 10:00:00 +0100")),
        address("OL5GPXO2BT"): feed(("Middle", "https://mid.example/3", "", "Tue, 22 Dec 2026 10:00:00 +0000")),
    })
    with drive(data, "early-tools-news", site) as port:
        session, view = fails_then_recovers(port, site, "early-tools-news")
        assert titles(view) == ["Новость & co", "Middle", "Old"], "the newest first"
        assert [i["subtitle"] for i in items(view)] == ["new.example", "mid.example", "old.example"]
        assert row(view, "Middle")["accessories"] == [{"date": "2026-12-22T10:00:00+00:00"}]
        assert titles(port.search(session, "РОБОТ")) == ["Новость & co"]
        press(port, session, "Open in Browser", "Новость & co")
        press(port, session, "Copy Link", "Новость & co")
        assert opened(port) == ["https://new.example/2"] and copied(port) == "https://new.example/2"
        assert "No Stories" in says(port.search(session, "nothing"))
        port.search(session, "")
        site.table[address("OL5GPXO2BT")] = DOWN
        view = press(port, session, "Refresh", "Old")
        assert sections(view) == {"1 of 3 feeds did not answer": ["Новость & co", "Old"]}


# --- ohdear -----------------------------------------------------------------------------------

def test_ohdear(data):
    token = "od-SeCrEt-42"

    def check(kind, result, **more):
        return {"id": 1, "type": kind, "label": kind.replace("_", " ").title(), "enabled": True, "latest_run_result": result, "summary": f"{kind} summary", "active_snooze": None, **more}
    pages = {
        "1": [{"id": 1, "team_id": 5, "label": "Good", "sort_url": "good.example", "tags": ["prod"], "checks": [check("uptime", "succeeded")]},
              {"id": 2, "team_id": 5, "label": "", "sort_url": "down.example", "checks": [check("broken_links", "failed"), check("uptime", "failed"), check("dns", "failed", enabled=False)]}],
        "2": [{"id": 3, "team_id": 6, "label": "Мост", "sort_url": "most.example", "checks": [check("certificate_health", "warning", active_snooze={"id": 1})]}, "odd"],
    }

    def monitors(query, _, headers):
        if headers.get("authorization") != f"Bearer {token}":
            return 401, {"message": "Unauthenticated."}
        page = query["page[number]"]
        return {"data": pages[page], "links": {"next": "https://ohdear.app/api/monitors?page%5Bnumber%5D=2" if page == "1" else None}}
    site = Site({"GET ohdear.app/api/monitors": monitors, "GET ohdear.app/api/me": lambda *_: {"teams": [{"id": 5, "name": "Team A"}]}})
    good = {"apiToken": token}
    with drive(data, "ohdear", site, [token, "wrong-key"]) as port:
        for preferences, words in [({}, "Add Your API Token"), ({"apiToken": "ключ"}, "Check Your API Token"), ({"apiToken": "wrong-key"}, "Token Not Accepted")]:
            session, view = port.open("index", preferences=preferences)
            assert words in says(view)
        press(port, session, "Open Settings")
        press(port, session, "Open Oh Dear")
        assert told(port, "host.settings.open") and opened(port) == ["https://ohdear.app/user/api-tokens"]

        site.table["GET ohdear.app/api/monitors"], asked = (302, "", {"Location": "https://evil.example/x"}), len(site.calls)
        _, view = port.open("index", preferences=good)
        assert "HTTP 302" in says(view) and not site.sent("evil.example") and len(site.calls) == asked + 2, "the token goes nowhere else"
        site.table["GET ohdear.app/api/monitors"] = monitors

        session, view = fails_then_recovers(port, site, "index", preferences=good)
        assert [(i["title"], i["subtitle"], extras(i)) for i in items(view)] == [
            ("down.example", "Team A", ["Down +1"]), ("Мост", "", ["Certificate Health (snoozed)"]), ("Good", "Team A", ["Passed"])]
        assert offered(view, "Good") == ["Open Monitor", "Check Reports", "Copy Monitor Link", "Refresh"]
        press(port, session, "Open Uptime Report", "down.example")
        press(port, session, "Open Monitor", "Good")
        assert opened(port)[1:] == ["https://ohdear.app/monitors/2/check/uptime/report", "https://ohdear.app/monitors/1/active-checks"]
        press(port, session, "Copy Monitor Link", "Мост")
        assert copied(port) == "https://ohdear.app/monitors/3/active-checks"
        assert titles(port.search(session, "PROD")) == ["Good"]
        port.search(session, "")
        assert titles(choose(port, session, "issues")) == ["down.example", "Мост"]
        view = press(port, session, "Check Reports", "down.example")
        assert [(i["title"], extras(i)) for i in items(view)] == [("Uptime", ["Down"]), ("Broken Links", ["Failed"])]
        press(port, session, "Open Report", "Broken Links")
        press(port, session, "Copy Report Link", "Uptime")
        assert opened(port)[-1].endswith("/monitors/2/check/broken-links/report") and copied(port).endswith("/2/check/uptime/report")
        assert "No Checks" in says(port.search(session, "nothing"))
        assert titles(back(port, session)) == ["down.example", "Мост"], "the filter stays"
        pages["1"], pages["2"] = [], []
        assert "No Monitors" in says(press(port, session, "Refresh", "Мост"))


# --- popicons ---------------------------------------------------------------------------------

def test_popicons(data):
    def icon(name, category="Files & documents", **more):
        return {"icon": name, "category": category, "tags": ["paper"], "svg": f'<svg width="24" fill="none" onload="x()"><path d="M1 1" fill-rule="evenodd" stroke="#201F29"/></svg>', **more}
    sets = {"Style=Line": [icon("File"), icon("Робот", "AI", tags=["bot"]), icon("Broken", svg="<b>"), icon("None", svg=None)], "Style=Solid": [icon("Solid File")]}
    site = Site({"GET popicons-universal.up.railway.app/v1/web/icons": lambda query, *_: {"data": sets[query["variant"]]}})
    command = "browse-popicons"
    with drive(data, "popicons", site) as port:
        session, view = fails_then_recovers(port, site, command)
        assert sections(view) == {"Files & Documents": ["File"], "Ai": ["Робот"]} and choices(view) == ["Line", "Solid", "Duotone"]
        assert row(view, "File", "Grid.Item")["content"]["source"]["dark"].startswith("data:image/svg+xml;base64,")
        assert titles(port.search(session, "BOT"), "Grid.Item") == ["Робот"]
        port.search(session, "")
        assert "Copied" in notice(press(port, session, "Copy SVG", "File", "Grid.Item"))
        assert copied(port) == '<svg xmlns="http://www.w3.org/2000/svg" width="24" fill="none">\n  <path d="M1 1" fill-rule="evenodd" stroke="currentColor" />\n</svg>'
        press(port, session, "Copy JSX", "File", "Grid.Item")
        assert 'fillRule="evenodd"' in copied(port)
        press(port, session, "Copy Name", "Робот", "Grid.Item")
        assert copied(port) == "Робот"
        for title in ["Get Popicons", "Request Custom Icon Set"]:
            press(port, session, title, "File", "Grid.Item")
        assert opened(port) == ["https://popicons.cc/", "https://cal.com/uxthings/popicons"]

        assert titles(choose(port, session, "solid"), "Grid.Item") == ["Solid File"]
        session, view = port.open(command, preferences={"color": "red", "iconPreviewSize": "small"})
        assert titles(view, "Grid.Item") == ["Solid File"] and view["root"]["props"]["columns"] == 8, "the style is kept"
        press(port, session, "Copy SVG", "Solid File", "Grid.Item")
        assert 'stroke="red"' in copied(port)
        choose(port, session, "line")
        sets["Style=Line"].append(icon("Fresh"))
        view = press(port, session, "Refresh", "File", "Grid.Item")
        assert "1 new icon" in notice(view) and sections(view)["New"] == ["Fresh"]
        site.down = DOWN
        session, view = port.open(command)
        assert "File" in titles(view, "Grid.Item") and "does not answer" in view["root"]["props"]["searchBarPlaceholder"]
        assert "No Icons Found" in says(port.search(session, "nothing"))


# --- invoice-generator ------------------------------------------------------------------------

def test_invoice_generator(data):
    key, downloads = "ig-SeCrEt-9", data / "Загрузки"
    downloads.mkdir()
    (downloads / "INV-7.pdf").write_bytes(b"mine")
    pdf = b"%PDF-1.7 invoice"
    site = Site({"POST invoice-generator.com/": lambda *_: (200, pdf)})
    settings = {"apiKey": key, "name": "Ada", "address": "Street 5, Berlin", "invoiceNumberPrefix": "INV-", "invoiceDateFormat": "DD.MM.YYYY"}
    with drive(data / "own", "invoice-generator", site, [key, "bad key"], {"TEZBAR_PORT_DOWNLOADS": str(downloads)}) as port:
        for preferences, words in [({}, "Add Your API Key"), ({"apiKey": "bad key"}, "Check Your API Key")]:
            session, view = port.open("generate-invoice", preferences=preferences)
            assert words in says(view)
        press(port, session, "Get an API Key")
        press(port, session, "Open Settings")
        assert opened(port) == ["https://invoice-generator.com/developers"] and told(port, "host.settings.open")

        session, view = port.open("generate-invoice", preferences=settings)
        assert [field(view, name)["defaultValue"] for name in ["number", "from", "date", "currency", "locale"]] == ["INV-", "Ada", "2026-12-24", "USD", "en-US"]
        for box in ["include_address", "include_tax"]:
            view = port.act(session, field(port.now[session], box)["actionId"], value=True)
        assert field(view, "address")["defaultValue"] == "Street 5, Berlin"
        view = press(port, session, "Add Item")
        assert field(view, "name_1")["title"] == "Item 2"
        press(port, session, "Remove Item")
        view = press(port, session, "Add Custom Field")
        assert field(view, "cf_name_1") and "name_1-0" not in fields(view)
        press(port, session, "Remove Custom Field")

        view = submit(port, session, "Generate Invoice", error="Check the Form", number="INV-7", to="", tax="1,5", name_0="Work")
        assert field(view, "to")["error"] == "The recipient is needed" and "1,5" in field(view, "tax")["error"]
        filled = {"to": "Боб\nStreet 1", "tax": "19", "quantity_0": "1.5", "unit_cost_0": "1234567890.10", "shipping": "4.90", "currency": "EUR", "cf_name_0": "PO", "cf_value_0": "77"}
        port.say["response"] = 0
        view = submit(port, session, "Generate Invoice", **filled)
        assert not site.calls and field(view, "to")["defaultValue"] == filled["to"], "nothing is sent without a yes"
        question = told(port, "host.dialog.confirm")[0]
        assert "INV-7" in question["message"] and "invoice-generator.com" in question["message"]
        port.say["response"] = 1
        reply = submit(port, session, "Generate Invoice")
        assert "Saved INV-7 (2).pdf" in notice(reply)
        assert (downloads / "INV-7.pdf").read_bytes() == b"mine" and (downloads / "INV-7 (2).pdf").read_bytes() == pdf
        assert told(port, "host.shell.reveal") == [{"path": str(downloads / "INV-7 (2).pdf")}] and opened(port)[-1] == str(downloads / "INV-7 (2).pdf")
        [(_, _, sent, headers)] = site.calls
        assert headers["authorization"] == f"Bearer {key}" and headers["accept-language"] == "en-US"
        assert sent == {"number": "INV-7", "from": "Ada\nStreet 5\nBerlin", "to": filled["to"], "date": "24.12.2026", "currency": "EUR", "tax": 19, "shipping": 4.9,
                        "fields": {"tax": "%", "shipping": True}, "items": [{"name": "Work", "quantity": 1.5, "unit_cost": 1234567890.1}], "custom_fields": [{"name": "PO", "value": "77"}]}

        for down, words in [((401, {"message": f"bad {key}"}), "API Key Not Accepted"), (DOWN, "Service Trouble"), ((200, "no pdf"), "Unreadable Answer"),
                            ((400, {"message": "Tax is wrong"}), "Invoice Not Created"), ((400, {"message": f"{key} <b>"}), "Request Refused"), ((302, "", {"Location": "https://evil.example/"}), "Request Refused")]:
            site.down, before = down, len(site.calls)
            submit(port, session, "Generate Invoice", error=words)
            assert len(site.calls) == before + 1, "an invoice is sent once"
        assert not site.sent("evil.example") and len(list(downloads.iterdir())) == 2
        site.down = None
        submit(port, session, "Generate Invoice")
        assert (downloads / "INV-7 (3).pdf").exists(), "works again"
        view = press(port, session, "Reset Form")
        assert field(view, "number")["defaultValue"] == "INV-" and "to-1" in fields(view) and "tax-1" not in fields(view)


# --- trovu ------------------------------------------------------------------------------------

TROVU = {
    "config": {"namespaces": ["o", "<$language>", ".<$country>"], "defaultKeyword": "g", "language": "en", "country": "us"},
    "shortcuts": {
        "o": {"g 1": {"url": "https://g.example/?q=<query>", "title": "Search", "tags": ["web-search"], "examples": [{"arguments": "berlin", "description": "asks for Berlin"}]},
              "w 1": {"url": "https://<$language>.wiki.example/<article>", "title": "Wiki", "description": "An *encyclopedia*", "tags": ["is-affiliate"]},
              "gd 2": "https://maps.example/<from: {type: city}>/<to: {type: city}>", "bad 0": "javascript:alert(1)", "on 1": "https://day.example/<day: {type: date, output: YYYY-MM-DD}>",
              "old 1": {"deprecated": {"alternative": {"query": "g <1>"}, "created": "2020-01-01"}}},
        "de": {"nur 0": {"url": "https://nur.example/", "title": "Nur"}}, ".de": {"a 1": "https://a.example/de/<q>"}, "dpl": {"left 0": "https://left.example"},
    },
    "types": {"city": {"de": {"b": "Berlin"}}, "date": {"days_of_the_week": {"en": ["su mo tu we th fr sa"]}}},
}


def test_trovu(data):
    site = Site({"GET trovu.net/data.json": lambda *_: TROVU})
    with drive(data, "trovu", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert titles(view) == ["Welcome", "Namespaces", "Tags", "Your Own Shortcuts"]
        assert "2026-12-24 15:04" in beside(view, "Welcome")
        press(port, session, "Open the Documentation", "Welcome")
        assert opened(port) == ["https://trovu.net/docs/"]

        def send(query, error=None):
            port.search(session, query)
            press(port, session, "Send Query", error=error)
            return opened(port)[-1]
        for query, address in [
            ("w berlin", "https://en.wiki.example/berlin"), ("de.w мост/../x?y", "https://de.wiki.example/%D0%BC%D0%BE%D1%81%D1%82%2F..%2Fx%3Fy"), ("gd london, liverpool", "https://maps.example/london/liverpool"),
            (".de.gd b, x", "https://maps.example/Berlin/x"), (".de.a tee", "https://a.example/de/tee"), ("on +1","https://day.example/2026-12-25"),
            ("unknown words, too", "https://g.example/?q=unknown%20words%2C%20too"),
        ]:
            assert send(query) == address, query
        before = len(opened(port))
        for query in ["bad", "old x"]:
            send(query, error="Not Opened")
        assert len(opened(port)) == before, "only web pages are opened"

        view = port.search(session, "w berlin")
        assert offered(view, "w") == ["Send Query", "Hide Details", "Edit Shortcut", "Report Problem"]
        assert "An *encyclopedia*" in beside(view, "w") and extras(row(view, "w")) == ["Wiki 🤝", "o"]
        press(port, session, "Edit Shortcut", "w")
        press(port, session, "Report Problem", "w")
        assert opened(port)[-2:] == ["https://github.com/trovu/trovu/search?q=w%201%20path%3Adata%2Fshortcuts%2Fo.yml",
                                     "https://github.com/trovu/trovu/issues/new?title=Problem%20with%20shortcut%20%60o.w%201%60"]
        assert press(port, session, "Hide Details", "w")["root"]["props"]["isShowingDetail"] is False
        assert titles(port.search(session, "ns:de")) == ["nur"] and titles(port.search(session, "tag:web-search")) == ["g"]
        assert titles(port.search(session, "left")) == ["Press Enter to send the query"]

        asked = len(site.calls)
        port.open("index")
        assert len(site.calls) == asked, "the shortcuts are kept"
        TROVU["shortcuts"]["o"]["fresh 0"] = "https://fresh.example/"
        port.search(session, "reload")
        assert "Loaded" in notice(press(port, session, "Send Query")) and len(site.calls) == asked + 1
        assert send("fresh") == "https://fresh.example/"
        site.down = DOWN
        port.search(session, "reload")
        press(port, session, "Send Query", error="Service Trouble")
        assert send("fresh") == "https://fresh.example/", "a failed reload keeps the shortcuts"
        site.down = None
        session, _ = port.open("index", preferences={"language": "de", "country": "de"})
        assert send("w x") == "https://de.wiki.example/x" and send("a tee") == "https://a.example/de/tee"
    with drive(data, "trovu") as port:
        session, _ = port.open("index", preferences={"language": "de", "country": "de"})
        assert send("w y") == "https://de.wiki.example/y", "without the network"


def test_trovu_with_files_of_the_user(data):
    def file(user, name="shortcuts"):
        return f"GET raw.githubusercontent.com/{user}/trovu-data-user/master/{name}.yml"
    laughs = "a: &a [x, x, x, x, x, x, x, x, x]\n" + "".join(f"{b}: &{b} [{', '.join([f'*{a}'] * 9)}]\n" for a, b in zip("abcdefgh", "bcdefghi"))
    site = Site({
        "GET trovu.net/data.json": lambda *_: TROVU,
        file("ada", "config"): "language: de\ncountry: at\ndefaultKeyword: w\nnamespaces:\n- o\n- github: .\n- github: loop-a\n  name: a\n- name: big\n  url: https://big.example/s.yml\n"
                               "- name: local\n  url: file:///etc/passwd\n- name: me\n  shortcuts:\n    in 0: https://in.example/\n",
        file("ada"): "mine 1:\n  url: https://mine.example/<q>\n  title: Моё\nevil 0: file:///etc/passwd\nround 0:\n  include:\n    key: round 0\n    namespace: loop-b\n",
        file("loop-a"): "round 0:\n  include:\n    key: round 0\n    namespace: loop-b\n",
        file("loop-b"): "round 0:\n  include:\n    key: round 0\n    namespace: loop-c\n",
        file("loop-c"): "round 0:\n  include:\n    key: round 0\n    namespace: loop-b\n",
        "GET big.example/s.yml": laughs,
    })
    with drive(data, "trovu", site) as port:
        for name, words in [("https://github.com/ada", "Check the GitHub Name"), ("nobody", "No Trovu Files")]:
            _, view = port.open("index", preferences={"github": name})
            assert words in says(view)
        site.calls.clear()
        session, view = port.open("index", preferences={"github": "ada"})
        assert "Not found or not readable:** the shortcuts of big, local." in beside(view, "Welcome"), beside(view, "Welcome")
        assert len(site.calls) == 7, [call[0] for call in site.calls]
        for query, address in [("mine x", "https://mine.example/x"), ("in", "https://in.example/"), ("words", "https://de.wiki.example/words")]:
            port.search(session, query)
            press(port, session, "Send Query")
            assert opened(port)[-1] == address
        port.search(session, "evil")
        press(port, session, "Send Query", error="Not Opened")
        assert "round" not in titles(port.search(session, "round"))


# --- charged ----------------------------------------------------------------------------------

def test_charged_converter(data):
    with drive(data, "charged") as port:
        session, view = port.open("starknetConverterCommand")
        assert "Type a Value" in says(view)
        view = port.search(session, "hello")
        shown = {i["title"]: i["subtitle"] for i in items(view)}
        assert list(shown) == ["Felt", "Felt*", "Hex", "Selector", "String", "U256", "Big3"]
        assert (shown["Felt"], shown["Hex"], shown["String"]) == ("448378203247", "0x68656c6c6f", "hello")
        press(port, session, "Copy Hex", "Hex")
        assert copied(port) == "0x68656c6c6f"
        assert row(port.search(session, "0x68656c6c6f"), "String")["subtitle"] == "hello"
        assert row(port.search(session, "transfer"), "Selector")["subtitle"] == "0x83afd3f4caedc6eebf44246fe54e38c95e3179a5ec9ea81740eca5b482d12e"
        for strange in ["-1", "мост 👋", "0x", "1.5", "9" * 1900, "'", "   "]:
            port.search(session, strange)


BOOK = "GET raw.githubusercontent.com/cairo-book/cairo-book/main/"


def test_charged_cairo_book(data):
    site = Site({
        f"{BOOK}src/SUMMARY.md": "# Book\n\n[Introduction](ch00-00.md)\n- [Getting `Started`](ch01-00.md)\n- [Away](https://evil.example/x.md)\n",
        f"{BOOK}src/ch01-00.md": "# Started\n\n```cairo\n{{#include ../listings/ch01/a.cairo:2:2}}\n```\n\n{{#include ../../../../evil/x.cairo}}\n\n```\n{{#include ../listings/gone.cairo}}\n```\n",
        f"{BOOK}listings/ch01/a.cairo": "fn a() {\n    let x: Array<felt252>;\n}\n",
    })
    with drive(data, "charged", site) as port:
        session, view = fails_then_recovers(port, site, "cairoBookCommand")
        assert titles(view) == ["Introduction", "Getting Started"]
        press(port, session, "Open in Browser", "Introduction")
        assert opened(port) == ["https://www.starknet.io/cairo-book/ch00-00.html"]
        assert titles(port.search(session, "START")) == ["Getting Started"]
        page = press(port, session, "Read Chapter", "Getting Started")["root"]["props"]["markdown"]
        assert "let x: Array<felt252>;" in page and "fn a()" not in page and page.count("could not be loaded") == 2
        assert not site.sent("evil") and len(site.sent("gone")) == 1
        press(port, session, "Open in Browser")
        assert opened(port)[-1].endswith("/ch01-00.html")
        assert titles(back(port, session)) == ["Getting Started"]
        assert "No Chapters" in says(port.search(session, "nothing"))
        port.search(session, "intro")
        assert "HTTP 404" in says(press(port, session, "Read Chapter", "Introduction"))


def test_charged_ecosystem(data):
    source = """import { Project } from "./types";
    export const allProjects: Array<Project> = [
      { id: "swap", name: "Swap", description: "A *market*", tags: ["defi"], image: "swap.png", isLive: true, isTestnetLive: false,
        network: { website: "https://swap.example", twitter: "javascript:alert(1)", discord: "" } },
      { id: "plain", name: "Простой", tags: ["games"], network: {}, isLive: false, isTestnetLive: true },
      { id: "x", name: "Hidden", isHidden: true, network: {} },
    ];"""
    site = Site({"GET raw.githubusercontent.com/419Labs/starknet-ecosystem.com/main/data/ecosystem.ts": source})
    with drive(data, "charged", site) as port:
        session, view = fails_then_recovers(port, site, "starknetEcosystemSearchCommand")
        assert titles(view) == ["Swap", "Простой"] and "A *market*" in beside(view, "Swap")
        assert facts(view, "Swap") == {"Mainnet live": "Yes", "Testnet live": "No"} and links(view, "Swap") == {"Website": "https://swap.example/"}
        press(port, session, "Open in Browser", "Swap")
        press(port, session, "Open in Browser", "Простой")
        assert [url.rstrip("/") for url in opened(port)] == ["https://swap.example", "https://www.starknet-ecosystem.com/projects/plain"]
        assert titles(port.search(session, "GAMES")) == ["Простой"] and "No Projects" in says(port.search(session, "nothing"))


NODE = "POST starknet-rpc.publicnode.com/"


def test_charged_stats_and_chads(data):
    def answer(question):
        block = question["params"][0]
        number = 100 if block == "latest" else block["block_number"]
        fee = {"receipt": {"actual_fee": {"amount": "0xde0b6b3a7640000", "unit": "FRI"}}}
        return {"jsonrpc": "2.0", "id": question["id"], "result": {"block_number": number, "timestamp": 1000 + number * 2, "transactions": [fee, fee]}}
    site = Site({NODE: lambda _, sent, __: [answer(one) for one in sent] if isinstance(sent, list) else answer(sent)})
    with drive(data, "charged", site) as port:
        session, view = fails_then_recovers(port, site, "starknetStatsCommand")
        assert {i["title"]: extras(i) for i in items(view)} == {"Transactions per Second": ["1.00"], "Average Transaction Fee": ["1.000000 STRK"], "Total Blocks": ["101"]}
        press(port, session, "Copy Value", "Total Blocks")
        press(port, session, "Open Starkscan", "Total Blocks")
        assert copied(port) == "101" and opened(port) == ["https://starkscan.co/"]
        assert titles(port.search(session, "fee")) == ["Average Transaction Fee"]
        site.calls.clear()
        _, view = port.open("starknetChadsCommand")
        assert "This List Is Gone" in says(view) and not site.calls


def test_charged_utils(data):
    with drive(data, "charged") as port:
        session, view = port.open("starknetUtilsCommand")
        assert {name: len(rows) for name, rows in sections(view).items()} == {"Hash": 9, "Stark": 2, "U256": 2, "Constants": 3}
        for tool in titles(view):
            view = press(port, session, "Open Command", tool)
            if view["root"]["type"] == "Form":
                needed = [name for name, props in fields(view).items() if props.get("required")]
                view = submit(port, session, "Calculate", error="Check the Form")
                assert all(field(view, name)["error"] for name in needed), tool
            else:
                press(port, session, "Copy Output")
                assert copied(port) and "```" in view["root"]["props"]["markdown"]
            back(port, session)
        press(port, session, "Open Command", "Get Selector From Name")
        view = submit(port, session, "Calculate", funcName="transfer")
        selector = "0x83afd3f4caedc6eebf44246fe54e38c95e3179a5ec9ea81740eca5b482d12e"
        assert described(view) == {"Output": selector, "Decimal": str(int(selector, 16))} and field(view, "funcName")
        press(port, session, "Copy Output")
        assert copied(port) == selector
        press(port, session, "Copy as Decimal")
        assert copied(port) == str(int(selector, 16))
        back(port, session)
        press(port, session, "Open Command", "BN to U256")
        assert described(submit(port, session, "Calculate", bignumber="0x200000000000000000000000000000001"))["Output"] == '{"low":"0x1","high":"0x2"}'
        back(port, session)
        press(port, session, "Open Command", "Generate random address")
        press(port, session, "Copy Output")
        first = copied(port)
        press(port, session, "Generate Another")
        press(port, session, "Copy Output")
        assert first != copied(port) and int(first, 16) < 2**251
        back(port, session)
        assert "No Tools" in says(port.search(session, "nothing"))


def test_charged_transaction_builder(data):
    def function(name, reads, inputs, outputs=()):
        return {"type": "function", "name": name, "inputs": [{"name": n, "type": t} for n, t in inputs], "outputs": [{"type": t} for t in outputs],
                "state_mutability": "view" if reads else "external"}
    u256, address = "core::integer::u256", "core::starknet::contract_address::ContractAddress"
    token = json.dumps([{"type": "interface", "name": "I", "items": [function("transfer", False, [("to", address), ("amount", u256)], ["core::bool"]), function("balanceOf", True, [("owner", address)], [u256])]}])
    proxy = [function("get_implementation", True, [], ["core::felt252"])]
    answers = {"getClassAt": lambda params: {"result": {"abi": {"0x1": token, "0x2": proxy, "0x4": 5}[params[1]]}} if params[1] in ["0x1", "0x2", "0x4"] else {"error": {"code": 20, "message": "Contract not found"}},
               "getClass": lambda params: {"result": {"abi": token}} if params == ["latest", "0x77"] else {"error": {"code": 28, "message": "Class hash not found"}},
               "call": lambda params: {"result": ["0x77"] if not params[0]["calldata"] else ["0x68656c6c6f", "0x0"]},
               "getStorageAt": lambda _: {"result": "0x0"}}

    def node(_, sent, __):
        return {"jsonrpc": "2.0", "id": sent["id"], **answers[sent["method"].removeprefix("starknet_")](sent["params"])}
    site = Site({NODE: node, "POST starknet-sepolia-rpc.publicnode.com/": node})
    command = "starknetTransactionBuilderCommand"
    with drive(data, "charged", site) as port:
        session, view = port.open(command)
        assert not any(word in json.dumps(view).lower() for word in ["private key", "seed", "password"])
        view = submit(port, session, "Show Functions", error="Check the Form", contractAddress="alice")
        assert field(view, "contractAddress")["error"] and not site.calls
        assert "Contract not found" in says(submit(port, session, "Show Functions", contractAddress="0x3"))
        back(port, session)
        assert "does not say" in says(submit(port, session, "Show Functions", contractAddress="0x4"))
        back(port, session)
        site.down = DOWN
        assert "HTTP 503" in says(submit(port, session, "Show Functions", contractAddress="0x1"))
        site.down = None
        view = press(port, session, "Refresh")
        assert sections(view) == {"Write": ["transfer"], "Read": ["balanceOf"]} and row(view, "transfer")["subtitle"] == "to: ContractAddress, amount: u256"
        press(port, session, "Copy Name", "transfer")
        assert copied(port) == "transfer"

        view = press(port, session, "Fill In Values", "transfer")
        view = submit(port, session, "Build Transaction", error="Check the Form", argument_0="0x5", argument_1="-1")
        assert field(view, "argument_1")["error"] and field(view, "argument_0")["defaultValue"] == "0x5"
        asked = len(site.calls)
        view = submit(port, session, "Build Transaction", argument_1=str(2**128 + 7))
        assert "not signed or sent" in says(view) and len(site.calls) == asked
        press(port, session, "Copy Transaction")
        assert json.loads(copied(port)) == {"contractAddress": "0x1", "entrypoint": "transfer", "calldata": ["5", "7", "1"]}
        press(port, session, "Copy Calldata")
        assert json.loads(copied(port)) == ["5", "7", "1"]
        assert field(back(port, session), "argument_1")["defaultValue"] == str(2**128 + 7)
        back(port, session)

        press(port, session, "Fill In Values", "balanceOf")
        site.down = DOWN
        submit(port, session, "Call Contract", error="Service Trouble", argument_0="5")
        site.down = None
        view = submit(port, session, "Call Contract")
        assert all(text in says(view) for text in ["0x68656c6c6f", "hello", "448378203247"])
        request = site.calls[-1][2]["params"][0]
        assert request == {"contract_address": "0x1", "entry_point_selector": "0x2e4263afad30923c891518314c3c95dbe830a16874e8abc5777a9a20b54c76e", "calldata": ["0x5"]}
        press(port, session, "Copy Felt")
        assert copied(port) == "448378203247"

        session, view = port.open(command)
        assert field(view, "contractAddress")["defaultValue"] == "0x1", "the last contract is kept"
        view = submit(port, session, "Show Functions", contractAddress="0x2", network="SN_SEPOLIA", implementationContract=True)
        assert sections(view) == {"Write": ["transfer"], "Read": ["balanceOf"]}, "the functions behind the proxy"
        assert len(site.sent("sepolia")) == 3
        back(port, session)
        assert titles(submit(port, session, "Show Functions", implementationContract=False)) == ["get_implementation"]
        methods = {call[2]["method"] for call in site.calls}
        assert methods == {"starknet_getClassAt", "starknet_getClass", "starknet_call"}, "nothing that changes the network"


if __name__ == "__main__":
    run(globals())
