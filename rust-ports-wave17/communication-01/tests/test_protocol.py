"""Protocol tests for the communication-01 lane. Run through tools/verify.py.

Web requests go to a local server, mail to the stand-in for Bridge in bridge.py, Spark and `sips`
are small scripts, and every link, copy, paste and question ends in this file. So nothing here can
reach an account, a mailbox, a calendar, the hosts file, a browser or the clipboard.
"""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from email import message_from_bytes
from email.policy import default as modern
import base64
import json
import os
from pathlib import Path
import socket
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from bridge import Bridge, FINGERPRINT, Folder, letter  # noqa: E402
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, _headers, body):
        key = f"{method} {host}{unquote(path)}"
        query, sent = dict(parse_qsl(query, keep_blank_values=True)), dict(parse_qsl(body.decode()))
        self.calls.append((key, query, sent))
        if self.down:
            return self.down
        answer = self.table.get(key, (404, "nothing here"))
        if callable(answer):
            answer = answer(query, sent)
        return answer if isinstance(answer, tuple) else (200, answer)


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.shell.reveal": True,
            "host.clipboard.read": "", "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    store = data / "store"
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, store, host, origin, env) as port:
        port.say, port.now, replies, inner = say, {}, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and "root" in reply:
                port.now[params["sessionId"]] = reply
            return reply
        port.request = request
        yield port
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


def press(port, session, _view, title, row=None, /, **values):
    """Uses an action. Every drawing gives its actions new ids, so like a user this presses what is
    on the screen now; `_view` only says at the call which screen that is."""
    view = port.now[session]
    return port.act(session, action(view, title, row and item(view, row)), **values)


def choose(port, session, _view, value):
    return port.act(session, port.now[session]["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    return " ".join(f"{e.get('title') or ''} {e.get('message') or ''}" for e in reply.get("effects") or [])


def failed(reply):
    return any(e.get("style") == "failure" for e in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def offers(view, row=None):
    ids = item(view, row)["actionIds"] if row else view["root"]["props"]["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def facts(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def aside(view, row):
    """The Markdown and the labels next to a row."""
    node = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return node["children"][0]["props"]["markdown"].replace("\\", ""), facts(node)


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def back(port, session, _view):
    return port.act(session, port.now[session]["root"]["props"]["backActionId"])


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return calls(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] for params in calls(port, "host.shell.open")]


def copied(port):
    return calls(port, "host.clipboard.write")[-1]["text"]


def ago(**span):
    return datetime.now(timezone.utc) - timedelta(**span)


# --- Element ----------------------------------------------------------------------------------

FACTS = "GET raw.githubusercontent.com/Bowserinator/Periodic-Table-JSON/master/PeriodicTableJSON.json"


def test_element_table(data):
    entry = {"summary": "An element. 🧪", "source": "https://en.wikipedia.org/wiki/X", "electron_affinity": 72.7, "density": 0.08, "phase": "Gas", "melt": 13.99, "category": "nonmetal", "extra": "x"}
    whole = {"elements": [{**entry, "number": number} for number in range(1, 120)]}
    site = Site({FACTS: whole})
    with drive(data, "element", site) as port:
        # Without a network the table is still there, and it says what is missing.
        for down in [(503, "<h1>"), (200, "no json"), (200, {"elements": []})]:
            site.down = down
            session, view = port.open("index")
            assert len(titles(view)) == 118 and "need a connection" in aside(view, "Gold")[0], down
            assert "<h1>" not in json.dumps(view) and "Open Article" not in offers(view, "Gold")
        site.down = None
        view = press(port, session, view, "Refresh")
        markdown, known = aside(view, "Hydrogen")
        assert "An element. 🧪" in markdown and known["Atomic Mass"] == "1.01" and known["Density"] == "0.08 g/L"
        assert known["Melting Point"] == "13.99 K (-259.2 °C)" and known["Category"] == "Nonmetal"
        assert set(item(view, "Gold")["keywords"]) == {"Au", "79", "nonmetal"}
        press(port, session, view, "Open Article", "Gold")
        assert opened(port) == ["https://en.wikipedia.org/wiki/X"]
        for title, text in [("Copy Atomic Mass", "196.97"), ("Copy Electron Affinity", "72.7 kJ/mol"), ("Copy Density", "0.08 g/L")]:
            assert "Copied" in notice(press(port, session, view, title, "Gold")) and copied(port) == text
        # Kept for a month, and used when a later refresh fails.
        count = len(site.calls)
        _, view = port.open("index", preferences={"decimalPlaces": "3"})
        assert len(site.calls) == count and aside(view, "Gold")[1]["Atomic Mass"] == "196.967"
        site.down = (500, "")
        assert "need a connection" not in aside(press(port, session, view, "Refresh"), "Gold")[0]
        port.effects["host.clipboard.write"] = False
        assert failed(press(port, session, view, "Copy Atomic Mass", "Gold"))
        port.dispose(session)


def test_element_molar_mass(data):
    effects = {"host.ai.ask": RuntimeError("no model")}
    with drive(data, "element", effects=effects) as port:
        session, view = port.open("calculateMolarMass")
        assert "Type a Formula" in says(view) and view["root"]["props"]["__hasServerSearch"]
        view = port.search(session, "Ca(OH)2")
        assert titles(view) == ["74.09 g/mol", "Calcium", "Oxygen", "Hydrogen"]
        assert extras(item(view, "Oxygen")) == ["2 ×", "32.00 g/mol", "43.2 %"]
        press(port, session, view, "Copy Molar Mass", "74.09 g/mol")
        assert copied(port) == "74.09 g/mol"
        reply = press(port, session, view, "Ask AI for the Name")
        assert failed(reply) and "did not answer" in notice(reply)
        port.effects["host.ai.ask"] = {"text": "Unknown."}
        assert "knows no name" in notice(press(port, session, view, "Ask AI for the Name"))
        port.effects["host.ai.ask"] = {"text": "Calcium hydroxide.\n"}
        view = press(port, session, view, "Ask AI for the Name")
        assert item(view, "74.09 g/mol")["subtitle"] == "Calcium hydroxide" and "Ca(OH)2" in calls(port, "host.ai.ask")[-1]["prompt"]
        press(port, session, view, "Copy Name")
        assert copied(port) == "Calcium hydroxide"
        view = port.search(session, "Xx2")
        assert "There is no element" in says(view)
        assert item(port.search(session, "H2O"), "18.02 g/mol")["subtitle"] == "H2O"
        assert "Type a Formula" in says(port.search(session, ""))


# --- Instapaper -------------------------------------------------------------------------------

def test_instapaper(data):
    account = {"email": "me@reader.example", "password": "geheim-5521"}
    add = "POST www.instapaper.com/api/add"
    site = Site({add: (201, "201")})
    with drive(data, "instapaper", site, secrets=[account["password"]]) as port:
        def save(clipboard, error=None, **changes):
            port.effects["host.clipboard.read"] = clipboard
            return port.open("save-clipboard", preferences={**account, **changes}, error=error)[1]
        for text, reason in [("", "no text"), ("just words", "does not hold a web address"), ("file:///etc/hosts", "does not hold"), ({"text": "https://a.example b"}, "does not hold")]:
            save(text, error=reason)
        save("https://a.example/", error="email address", email=" ")
        assert not site.calls
        reply = save(" https://news.example/статья?a=1&b=2\n")
        assert reply["mode"] == "no-view" and "Saved to Instapaper" in reply["message"]
        assert site.calls == [(add, {}, {"url": "https://news.example/%D1%81%D1%82%D0%B0%D1%82%D1%8C%D1%8F?a=1&b=2", "username": "me@reader.example", "password": "geheim-5521"})]
        for status, reason in [(403, "did not accept"), (400, "refused"), (500, "Try again later"), (503, "Try again later"), (429, "Wait a minute")]:
            before = len(site.calls)
            site.down = (status, "geheim-5521")
            save("https://a.example/", error=reason)
            assert len(site.calls) == before + 1, "a change is sent once"
        site.down = None
        assert "Saved" in save({"text": "https://a.example/"})["message"]


# --- SwitchHosts ------------------------------------------------------------------------------

def test_switchhosts(data):
    entries = [
        {"id": "1", "title": "Дом 🏠", "type": "local", "on": True},
        {"id": "2", "title": "Block list", "type": "remote", "on": False, "url": "https://hosts.example/list", "refresh_interval": 3600, "last_refresh": "2026-01-02 10:00"},
        {"id": "3", "title": "Both", "type": "group", "on": False, "include": ["1", "2", "9"]},
        {"id": "4", "title": "Choice", "type": "folder", "on": False, "folder_mode": 1},
        {"title": "no id"},
    ]

    def toggle(query, _):
        entry = next(entry for entry in entries if entry.get("id") == query["id"])
        entry["on"] = not entry["on"]
        return 200, "ok"
    api = "GET 127.0.0.1/api/"
    site = Site({api + "list": lambda *_: {"success": True, "data": entries}, api + "toggle": toggle, api + "refresh": {"success": True, "changed": False}})
    with drive(data, "switchhosts", site) as port:
        site.down = (200, {"success": False})
        session, view = port.open("switchhosts")
        assert "did not send its list" in says(view)
        site.down = (404, "<h1>")
        view = press(port, session, view, "Refresh")
        assert "404" in says(view) and "<h1>" not in json.dumps(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Дом 🏠", "Block list", "Both", "Choice"]
        assert aside(view, "Block list")[1] == {"Status": "Off", "Type": "Remote", "Address": "https://hosts.example/list", "Automatic Refresh": "Every hour", "Last Refresh": "2026-01-02 10:00"}
        assert aside(view, "Both")[1]["Contains"] == "Дом 🏠, Block list, a deleted entry" and aside(view, "Choice")[1]["Choice"] == "One at a time"
        view = press(port, session, view, "Enable", "Block list")
        assert "Enabled: Block list" in notice(view) and aside(view, "Block list")[1]["Status"] == "On" and entries[1]["on"]
        assert ("GET 127.0.0.1/api/toggle", {"id": "2"}, {}) in site.calls
        view = press(port, session, view, "Disable", "Block list")
        assert "Disabled" in notice(view) and not entries[1]["on"]
        view = press(port, session, view, "Download Again", "Block list")
        assert "Already Up to Date" in notice(view)
        site.table[api + "refresh"] = {"success": False, "message": "timeout"}
        assert "timeout" in notice(press(port, session, view, "Download Again", "Block list"))
        site.table[api + "toggle"] = (200, "no")
        reply = press(port, session, view, "Enable", "Choice")
        assert failed(reply) and "waiting for your password" in notice(reply) and not entries[3]["on"]
        port.dispose(session)
        assert not entries[1]["on"]


def test_switchhosts_is_closed(data):
    with socket.create_server(("127.0.0.1", 0)) as door:
        nobody = f"http://127.0.0.1:{door.getsockname()[1]}"
    store = data / "store"
    with Port(BINS, LANE, "switchhosts", store, {"host.shell.open": True}, nobody) as port:
        session, view = port.open("switchhosts")
        assert "Install and open SwitchHosts" in says(view)
        port.act(session, action(view, "Get SwitchHosts"))
        assert opened(port) == ["https://switchhosts.vercel.app/"]


# --- Search Router ----------------------------------------------------------------------------

BANGS = "GET raw.githubusercontent.com/kagisearch/bangs/main/data/bangs.json"
KAGI = "GET raw.githubusercontent.com/kagisearch/bangs/main/data/kagi_bangs.json"


def bangs(*more_of_them):
    known = [("g", "Google", "https://www.google.com/search?q={{{s}}}", ["google"]), ("w", "Wikipedia", "https://en.wikipedia.org/w/index.php?search={{{s}}}", []), ("habr", "Хабр", "https://habr.com/search/?q={{{s}}}", [])]
    return [{"s": name, "d": url.split("/")[2], "t": trigger, "ts": names, "u": url, "c": "Tech"} for trigger, name, url, names in [*known, *more_of_them]] + [{"broken": True}]


def test_search_router_search(data):
    site = Site({BANGS: bangs(), KAGI: [{"s": "Kagi Maps", "d": "kagi.com", "t": "km", "u": "/maps?q={{{s}}}"}]})
    site.down = (500, "")
    effects = {"host.window.visibility": True}
    with drive(data, "search-router", site, effects=effects) as port:
        # A query from the launcher opens at once; the form is there for the next one.
        session, view = port.open("search", arguments={"query": "!yt guitar lessons"})
        assert opened(port) == ["https://www.youtube.com/results?search_query=guitar%20lessons"] and not site.calls
        assert calls(port, "host.window.visibility") == [{"visible": False}] and fields(view)["query"]["defaultValue"] == "!yt guitar lessons"
        for query, target in [("Привет & мир !w", "https://en.wikipedia.org/w/index.php?search=%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82%20%26%20%D0%BC%D0%B8%D1%80"),
                              ("parser @gh", "https://www.google.com/search?q=parser%20site%3Agithub.com"), ("!gh", "https://github.com/")]:
            press(port, session, view, "Search the Web", query=query)
            assert opened(port)[-1] == target, query
        # A trigger nobody knows: the list is loaded once, and may know it.
        press(port, session, view, "Search the Web", query="!habr раст")
        assert opened(port)[-1].startswith("https://www.google.com/search?q=habr%20") and site.calls
        site.down = None
        press(port, session, view, "Search the Web", query="!habr rust")
        assert opened(port)[-1] == "https://habr.com/search/?q=rust"
        press(port, session, view, "Search the Web", query="!km Almaty")
        assert opened(port)[-1] == "https://kagi.com/maps?q=Almaty"
        port.effects["host.shell.open"] = False
        reply = press(port, session, view, "Search the Web", query="cats")
        assert failed(reply) and "Not Opened" in notice(reply) and fields(reply)["query"]["defaultValue"] == "cats"
        _, view = port.open("search", arguments={"query": "cats"})
        assert failed(view) and view["root"]["type"] == "Form"
        port.effects["host.shell.open"] = True
        _, view = port.open("search", preferences={"engineTriggerPrefix": "@"})
        assert any("cannot be used" in n["props"].get("text", "") for n in nodes(view["root"]))
        session, view = port.open("search", preferences={"engineTriggerPrefix": ""})
        press(port, session, view, "Search the Web", query="w Almaty")
        assert opened(port)[-1].endswith("index.php?search=Almaty")
        port.dispose(session)


def test_search_router_engines(data):
    site = Site({BANGS: bangs(), KAGI: (404, "")})
    site.down = (503, "<h1>")
    with drive(data, "search-router", site, effects={"host.window.visibility": True}) as port:
        session, view = port.open("browse-search-engines")
        section = titles(view, "List.Section")[0]
        assert "could not be loaded" in section and "YouTube" in titles(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Google", "Wikipedia", "Хабр"] and "3 engines" in titles(view, "List.Section")[0]
        assert "Default" in extras(item(view, "Google"))
        view = port.search(session, "хабр")
        assert titles(view) == ["Хабр"] and view["root"]["props"]["searchText"] == "хабр"
        view = press(port, session, view, "Set as Default")
        assert "Default" in extras(item(view, "Хабр"))
        press(port, session, view, "Copy Trigger")
        assert copied(port) == "!habr"
        # Searching with one engine.
        one = press(port, session, view, "Search with Хабр")
        assert titles(one) == ["Open Хабр"]
        one = port.search(session, "rust async")
        press(port, session, one, "Search with Хабр")
        assert opened(port)[-1] == "https://habr.com/search/?q=rust%20async"
        view = back(port, session, one)
        assert titles(view) == ["Хабр"]
        # Making, changing and deleting an own engine.
        form = press(port, session, view, "Add Search Engine")
        form = press(port, session, form, "Add Another Address", name="Wiki", trigger="!Мой", url_0="https://wiki.example/?q={{{s}}}")
        assert fields(form)["name"]["defaultValue"] == "Wiki" and "url_1" in fields(form)
        wrong = press(port, session, form, "Add Search Engine", name="Wiki", trigger="мой", url_0="https://wiki.example/", url_1="javascript:{{{s}}}")
        assert failed(wrong) and all(fields(wrong)[name]["error"] for name in ("trigger", "url_0", "url_1")) and not fields(wrong)["name"].get("error")
        view = press(port, session, wrong, "Add Search Engine", name="Wiki", trigger="!W", url_0="https://wiki.example/?q={{{s}}}", url_1="https://b.example/{{{s}}}")
        assert "Search Engine Added: !w" in notice(view)
        view = port.search(session, "w")
        assert titles(view)[0] == "Wiki" and "Replaces Wikipedia" in extras(item(view, "Wiki")) and "2 addresses" in extras(item(view, "Wiki"))
        form = press(port, session, view, "Edit Search Engine", "Wiki")
        assert [fields(form)[name]["defaultValue"] for name in ("name", "trigger", "url_1")] == ["Wiki", "w", "https://b.example/{{{s}}}"]
        view = press(port, session, form, "Save Search Engine", name="Wiki 2", trigger="w2", url_0="https://wiki.example/?q={{{s}}}", url_1="https://b.example/{{{s}}}")
        assert {"Wiki 2", "Wikipedia"} <= set(titles(view)) and "Wiki" not in titles(view)
        view = choose(port, session, view, "custom")
        assert titles(view) == ["Wiki 2"]
        port.say["response"] = 0
        press(port, session, view, "Delete Search Engine", "Wiki 2")
        assert len(asked(port)) == 1 and titles(port.open("browse-search-engines")[1]) == ["Wiki 2"], "the filter is remembered"
        # Two addresses open together.
        search, start = port.open("search")
        before = len(opened(port))
        assert "2 pages" in notice(press(port, search, start, "Search the Web", query="!w2 a b"))
        assert opened(port)[before:] == ["https://wiki.example/?q=a%20b", "https://b.example/a%20b"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete Search Engine", "Wiki 2")
        assert "No Custom Engines" in says(view) and "Deleted" in notice(view)


def test_search_router_adding(data):
    with drive(data, "search-router") as port:
        session, form = port.open("add-custom-search-engine")
        empty = press(port, session, form, "Add Search Engine")
        assert failed(empty) and {"name", "trigger", "url_0"} == {name for name, field in fields(empty).items() if field.get("error")}
        good = {"name": "Заметки", "trigger": "notes", "url_0": "http://localhost:8080/?q={{{s}}}", "category": "Мои"}
        form = press(port, session, form, "Add Search Engine", **good)
        assert "Search Engine Added: !notes" in notice(form) and fields(form)["name"]["defaultValue"] == ""
        again = press(port, session, form, "Add Search Engine", **good)
        assert "already has this trigger" in fields(again)["trigger"]["error"] and fields(again)["name"]["defaultValue"] == "Заметки"
        # The other commands know it at once.
        session, view = port.open("search")
        port.effects["host.window.visibility"] = True
        press(port, session, view, "Search the Web", query="!notes чай")
        assert opened(port) == ["http://localhost:8080/?q=%D1%87%D0%B0%D0%B9"]


# --- Smart Calendars --------------------------------------------------------------------------

@mac_only
def test_smart_calendars_text_and_url(data):
    def content(port, start):
        target = opened(port)[-1]
        assert target.startswith(start), target
        return base64.b64decode(unquote(target[len(start):])).decode()
    with drive(data, "smart-calendars-ai-create-events-using-ai") as port:
        port.effects["host.clipboard.read"] = " Обед с Анной 🍲 13:00\n"
        _, reply = port.open("create-calendar-event-from-text")
        assert reply["mode"] == "no-view" and "Sent" in reply["message"] and content(port, "smartcalendars://") == "Обед с Анной 🍲 13:00"
        port.effects["host.clipboard.read"] = {"text": "https://concert.example/?id=5"}
        port.open("create-calendar-event-from-url")
        assert content(port, "smartcalendars://webpage/") == "https://concert.example/?id=5"
        before = len(opened(port))
        for command, text, reason in [("create-calendar-event-from-text", "", "no text"), ("create-calendar-event-from-text", "я" * 40_000, "too long"),
                                      ("create-calendar-event-from-url", "javascript:alert(1)", "does not hold a web address")]:
            port.effects["host.clipboard.read"] = text
            port.open(command, error=reason)
        assert len(opened(port)) == before
        port.effects["host.clipboard.read"], port.effects["host.shell.open"] = "tomorrow", False
        port.open("create-calendar-event-from-text", error="Install it")


@mac_only
def test_smart_calendars_pictures(data):
    command, start = "create-calendar-event-from-image", "smartcalendars://image/"
    sips = "open(sys.argv[sys.argv.index('--out') + 1], 'wb').write(b'x' * (500_000 if '1600' in sys.argv else 9))"
    tools = FakeTools(data, sips=sips)
    poster, notes = data / "Афиша 1.PNG", data / "notes.txt"
    poster.write_bytes(b"png")
    notes.write_text("x")
    clipboard = {"image": {"data": base64.b64encode(b"png").decode()}}
    effects = {"host.clipboard.read": lambda params: clipboard.get(params["format"], ""), "host.selection.read": {"files": []}}
    with drive(data, "smart-calendars-ai-create-events-using-ai", effects=effects, env=tools.env) as port:
        session, view = port.open(command)
        # The first size was too large for an address, the second one fits.
        assert len(tools.calls("sips")) == 2 and opened(port) == [start + base64.b64encode(b"x" * 9).decode()]
        assert any("from the clipboard was sent" in n["props"].get("text", "") for n in nodes(view["root"]))
        clipboard.clear()
        port.effects["host.selection.read"] = {"files": [str(notes), str(poster)]}
        port.open(command)
        assert len(opened(port)) == 2 and str(poster) in tools.calls("sips")[-1]
        port.effects["host.selection.read"] = RuntimeError("nothing selected")
        session, view = port.open(command)
        assert any("no picture on the clipboard" in n["props"].get("text", "") for n in nodes(view["root"])) and len(opened(port)) == 2
        for chosen, reason in [([], "Choose a picture"), ([str(notes)], "Choose a picture"), ([str(data / "gone.png")], "cannot be read")]:
            view = press(port, session, view, "Create Event or Reminder", picture=chosen)
            assert reason in fields(view)["picture"]["error"], reason
        view = press(port, session, view, "Create Event or Reminder", picture=[str(poster)])
        assert "Sent" in notice(view) and len(opened(port)) == 3 and not fields(view)["picture"].get("error")
        tools.put("sips", "sys.exit(1)")
        view = press(port, session, view, "Create Event or Reminder", picture=str(poster))
        assert "could not be read" in fields(view)["picture"]["error"]
        press(port, session, view, "Get Smart Calendars")
        assert opened(port)[-1] == "https://apps.apple.com/app/id6738797058"
    assert not [file for file in (data / "store").rglob("*") if file.suffix in (".jpg", ".png")], "pictures were left behind"


# --- Spark ------------------------------------------------------------------------------------

FAKE_SPARK = """
import json, os, pathlib, sys, time
here, args = pathlib.Path(__file__).parent, sys.argv[1:]
(here / "log" / f"{{time.time_ns()}}-{{os.getpid()}}").write_text(json.dumps(args))
table, line = json.loads((here / "answers.json").read_text()), " ".join(args)
best = max((key for key in table if line.startswith(key)), key=len, default=None)
answer = table[best] if best else {{"error": {{"message": "fake spark has no answer to: " + line}}}}
code, out, err = answer if isinstance(answer, list) else (1 if "error" in answer else 0, json.dumps(answer), "")
sys.stdout.write(out)
sys.stderr.write(err)
sys.exit(code)
"""


class Spark:
    """A `spark` program. `table` has its answers by the beginning of the arguments: JSON data, or
    [exit code, output, errors]."""

    def __init__(self, data, table):
        self.folder, self.table = data / "spark", table
        (self.folder / "log").mkdir(parents=True)
        script = self.folder / "script.py"
        script.write_text(FAKE_SPARK.format(), encoding="utf-8")
        if os.name == "nt":
            self.program = self.folder / "spark.cmd"
            self.program.write_text(f'@"{sys.executable}" -IBS "{script}" %*\n')
        else:
            self.program = self.folder / "spark"
            self.program.write_text(f'#!/bin/sh\nexec "{sys.executable}" -IBS "{script}" "$@"\n')
            self.program.chmod(0o755)
        self.preferences = {"sparkPath": str(self.program)}
        self.write()

    def write(self, **changes):
        self.table.update({name.replace("_", " "): answer for name, answer in changes.items()})
        (self.folder / "answers.json").write_text(json.dumps(self.table))

    def answers(self, start, answer):
        self.table[start] = answer
        self.write()

    def calls(self, start=""):
        """Every start so far, without the `--json` that each one must end with."""
        found = [json.loads(file.read_text()) for file in sorted((self.folder / "log").iterdir())]
        assert all(args[-1] == "--json" for args in found), found
        return [args[:-1] for args in found if " ".join(args).startswith(start)]


def spark_mail(number, sender, subject, *flags, **changes):
    name, address = sender
    return {"id": number, "from": [{"name": name, "email": address}], "subject": subject, "date": ago(minutes=int(number)).isoformat(), "flags": list(flags), "account": "me@co.example", **changes}


ANNA, BOB = ("Анна", "anna@co.example"), ("", "bob@b.example")
DONE = {"messages": [{"id": "1", "status": "done"}]}
ACCOUNTS = {"accounts": [{"email": "me@co.example", "title": "Work", "access": "send", "aliases": [], "teams": [],
                          "calendars": [{"identifier": "cal-1", "title": "Main", "access": "read-write"}, {"identifier": "cal-2", "title": "Holidays", "access": "read-only"}]}]}


def test_spark_inbox(data):
    letters = data / "files"
    letters.mkdir()
    (letters / "plan.pdf").write_bytes(b"x")
    (letters / "setup.exe").write_bytes(b"x")
    thread = {"subject": "Отчёт 📈", "link": "https://sparkmailapp.com/dl?token=abc-1", "labels": ["label:Work"], "messages": [
        {"id": "1", "type": "Email", "from": [{"name": "Анна", "email": "anna@co.example"}], "to": [{"email": "me@co.example"}], "date": ago(minutes=1).isoformat(), "flags": [],
         "body": "See **this** ![x](https://t.example/p.gif) <script>", "attachments": [{"id": "a1", "name": "plan.pdf", "size": 2048}, {"id": "a2", "name": "setup.exe", "size": 1}]},
        {"id": "c9", "type": "Chat Message", "from": [{"name": "Bob"}], "date": ago(minutes=1).isoformat(), "body": "ok"}]}
    spark = Spark(data, {
        "emails --page 1": {"emails": [spark_mail("1", ANNA, "Отчёт 📈", "unread", "attachment"), spark_mail("2", BOB, "", "starred")], "page": {"total_pages": 2}, "new_sender_count": 1},
        "emails --page 2": {"emails": [spark_mail("2", BOB, ""), spark_mail("3", BOB, "Third")], "page": {"total_pages": 2}},
        "emails --filter=is:unread": {"emails": [], "page": {"total_pages": 1}},
        "emails --filter=category:invitation": {"emails": [spark_mail("8", BOB, "Party")]},
        "emails --new-senders": {"emails": [spark_mail("9", ("Eve", "eve@e.example"), "Hello")]},
        "thread 1": thread, "action": DONE, "action moveToTrash 2": {"messages": [{"id": "2", "status": "failed", "reason": "locked"}]},
        "attachment a1": {"path": str(letters / "plan.pdf")}, "attachment a2": {"path": str(letters / "setup.exe")},
        "contact-action": {"contacts": [{"status": "done"}]}, "event rsvp 8": {"already_set": False},
    })
    with drive(data, "spark", effects={"host.clipboard.pasteText": True, "host.window.launchCommand": True}) as port:
        session, view = port.open("show-inbox", preferences=spark.preferences)
        assert titles(view) == ["1 new sender", "Анна", "bob@b.example"] and view["hasMore"]
        assert item(view, "bob@b.example")["subtitle"] == "No subject" and "Pinned" in extras(item(view, "bob@b.example")) and "📎" in extras(item(view, "Анна"))
        assert [i["subtitle"] for i in items(more(port, session))][-1] == "Third"
        # The view that was chosen comes back next time.
        view = choose(port, session, view, "unread")
        assert "No E-mails" in says(view)
        session, view = port.open("show-inbox", preferences=spark.preferences)
        assert "No E-mails" in says(view)
        view = choose(port, session, view, "inbox")
        # Changes.
        view = press(port, session, view, "Mark as Read", "Анна")
        assert "Marked as Read" in notice(view) and "Mark as Unread" in offers(view, "Анна") and spark.calls("action")[-1] == ["action", "markAsSeen", "1"]
        port.say["response"] = 0
        press(port, session, view, "Move to Trash", "bob@b.example")
        assert len(spark.calls("action")) == 1 and len(asked(port)) == 1
        port.say["response"] = 1
        reply = press(port, session, view, "Move to Trash", "bob@b.example")
        assert failed(reply) and "locked" in notice(reply) and "bob@b.example" in titles(reply)
        press(port, session, view, "Copy Sender Address", "Анна")
        assert copied(port) == "anna@co.example"
        # Snoozing.
        form = press(port, session, view, "Snooze…", "Анна")
        wrong = press(port, session, form, "Snooze", until="own", time="2020-01-01 10:00")
        assert "has passed" in fields(wrong)["time"]["error"]
        assert "2026-01-31 14:30" in fields(press(port, session, wrong, "Snooze", until="own", time="soon"))["time"]["error"]
        view = press(port, session, wrong, "Snooze", until="own", time="2099-05-04 08:15")
        assert "Snoozed" in notice(view) and spark.calls("action snooze") == [["action", "snooze", "1", "--date=2099-05-04T08:15"]]
        # Reading. The body of an e-mail loads no picture and no HTML.
        page = press(port, session, view, "Open Thread", "Анна")
        raw = page["root"]["props"]["markdown"]
        assert "[x](https://t.example/p.gif)" in raw and "![" not in raw and "\\<script>" in raw and facts(page["root"])["Labels"] == "Work"
        press(port, session, page, "Open plan.pdf")
        assert opened(port)[-1].endswith("plan.pdf")
        reply = press(port, session, page, "Open setup.exe")
        assert "Shown in Its Folder" in notice(reply) and calls(port, "host.shell.reveal")[0]["path"].endswith("setup.exe") and not opened(port)[-1].endswith(".exe")
        press(port, session, page, "Open in Spark")
        assert opened(port)[-1] == "readdle-spark://bl=abc-1"
        press(port, session, page, "Copy Spark Link")
        assert copied(port) == thread["link"]
        view = press(port, session, page, "Archive")
        assert "Archived" in notice(view) and view["root"]["type"] == "List" and spark.calls("action archive") == [["action", "archive", "1"]]
        # Spark may keep an action until the user agrees there.
        spark.answers("action markAsDone", {"message": "Waiting for approval in Spark"})
        assert "Waiting for approval" in notice(press(port, session, view, "Mark as Done", "Анна"))
        view = press(port, session, view, "Review New Senders")
        port.say["response"] = 0
        press(port, session, view, "Block Sender", "Eve")
        assert not spark.calls("contact-action")
        view = press(port, session, view, "Accept Sender", "Eve")
        assert spark.calls("contact-action") == [["contact-action", "acceptContact", "eve@e.example"]]
        view = choose(port, session, view, "invitations")
        press(port, session, view, "Accept", "bob@b.example")
        assert not spark.calls("event")
        port.say["response"] = 1
        assert "Invitation Accepted" in notice(press(port, session, view, "Accept", "bob@b.example")) and spark.calls("event") == [["event", "rsvp", "8", "accept"]]
        assert len(asked(port)) == 5, "three answers were no, two were yes"
        count = len(spark.calls())
        port.dispose(session)
        assert len(spark.calls()) == count


def test_spark_troubles(data):
    spark = Spark(data, {"emails": [1, "", "Error: Can't access your Spark Desktop"]})
    with drive(data, "spark") as port:
        session, view = port.open("show-inbox", preferences={"sparkPath": str(data / "nowhere" / "spark")})
        assert "Spark CLI Not Found" in says(view) and {"Open Settings", "Open Spark Settings", "Get Spark"} <= set(offers(view))
        press(port, session, view, "Open Settings")
        press(port, session, view, "Open Spark Settings")
        press(port, session, view, "Get Spark")
        assert calls(port, "host.settings.open") and opened(port) == ["com.readdle.spark.utm.email.desktop://sparkmailapp.com/dpl/ai-agents", "https://sparkmailapp.com/download"]
        _, view = port.open("show-inbox")
        assert "Spark CLI Not Found" in says(view), "the real program must be out of reach here"
        session, view = port.open("show-inbox", preferences=spark.preferences)
        for answer, words in [(None, "Spark Is Not Reachable"), ([1, "", "error: unknown option '--json'"], "Update Spark"), ([0, "Inbox: 3", ""], "Update Spark"),
                              ({"error": {"message": "Account does not have triage access"}}, "Not Allowed in Spark"), ({"other": 1}, "Unexpected Answer"), ([3, "", ""], "no reason")]:
            if answer:
                spark.answers("emails", answer)
                view = press(port, session, view, "Refresh")
            assert words in says(view), (words, says(view))
        spark.answers("emails", {"emails": [spark_mail("1", ANNA, "Hi")]})
        assert titles(press(port, session, view, "Refresh")) == ["Анна"]


def test_spark_search_and_folders(data):
    found = {"matches": [spark_mail("1", ANNA, "Budget"), spark_mail("2", BOB, "Old", outside_plan_range=True)], "semantic_available": False}
    spark = Spark(data, {
        "search": {"error": {"message": "Spark took too long to respond"}},
        "folders": {"sections": [{"kind": "unified", "folders": [{"name": "Inbox", "identifier": "Inbox", "message_count": 5}]},
                                 {"kind": "account", "email": "me@co.example", "folders": [{"name": "Проекты", "identifier": "me@co.example:Проекты", "message_count": 2}, {"name": "?"}]}]},
        "emails": {"emails": [spark_mail("3", ANNA, "In a folder")]},
    })
    with drive(data, "spark") as port:
        session, view = port.open("search-mail", preferences=spark.preferences)
        assert "Search All Mail" in says(view) and not spark.calls()
        view = port.search(session, "budget from:anna@co.example in:sent")
        assert "Spark Did Not Answer" in says(view) and view["root"]["props"]["searchText"].startswith("budget"), "the search field must stay"
        spark.answers("search", found)
        view = press(port, session, view, "Refresh")
        assert spark.calls("search")[-1] == ["search", "budget", "--in=Sent", "--filter=from:anna@co.example"]
        assert titles(view) == ["Анна"] and titles(view, "List.Section") == ["Matches by keyword only"]
        spark.answers("search --page-size", {"emails": [], "page": {"total_pages": 1}})
        assert "Nothing Found" in says(port.search(session, "is:unread"))
        port.search(session, "--delete everything")
        assert spark.calls("search")[-1] == ["search", "delete everything"], "words must not become options"
        _, view = port.open("search-mail", preferences=spark.preferences, arguments={"query": "budget"})
        assert titles(view) == ["Анна"]

        session, view = port.open("show-folders", preferences=spark.preferences)
        assert titles(view) == ["Inbox", "Проекты"] and extras(item(view, "Проекты")) == ["2"]
        view = choose(port, session, view, "account:me@co.example")
        assert titles(view) == ["Проекты"] and titles(port.open("show-folders", preferences=spark.preferences)[1]) == ["Проекты"]
        press(port, session, view, "Copy Folder ID")
        assert copied(port) == "me@co.example:Проекты"
        view = press(port, session, view, "Open Folder")
        assert titles(view) == ["Анна"] and spark.calls("emails")[-1][:2] == ["emails", "me@co.example:Проекты"]
        assert titles(back(port, session, view)) == ["Проекты"]


def test_spark_codes(data):
    def mails(*subjects):
        return {"emails": [spark_mail(str(index + 1), BOB, subject) for index, subject in enumerate(subjects)] + [spark_mail("50", ANNA, "Your code 999999")]}
    spark = Spark(data, {"search": mails(), "thread 1": {"messages": [{"id": "1", "body": "Order 5551234. Your login code is 482913."}]}})
    effects = {"host.clipboard.pasteText": True, "host.window.launchCommand": True}
    with drive(data, "spark", effects=effects) as port:
        def find(**changes):
            return port.open("find-verification-code", preferences={**spark.preferences, **changes})[1]["message"]
        assert "No verification code" in find() and spark.calls() == [["search", "--filter=newer_than:1d"]]
        spark.answers("search", mails("Код 77001: verify", "Lunch"))
        assert "Pasted" in find() and calls(port, "host.clipboard.pasteText") == [{"text": "77001"}] and not calls(port, "host.clipboard.write")
        assert "Copied" in find(codeAction="copy") and copied(port) == "77001"
        port.effects["host.clipboard.pasteText"] = False
        port.open("find-verification-code", preferences=spark.preferences, error="could not paste")
        port.effects["host.clipboard.pasteText"] = True
        # More than one: the other command shows them, the likeliest first.
        spark.answers("search", mails("Your verification code", "PIN 12345"))
        assert "Several" in find() and calls(port, "host.window.launchCommand")[0]["commandName"] == "pick-verification-code"
        session, view = port.open("pick-verification-code", preferences=spark.preferences)
        assert titles(view) == ["482913", "5551234", "12345"] and "login code" in item(view, "482913")["subtitle"] and offers(view, "482913")[0] == "Paste Code"
        press(port, session, view, "Paste Code", "482913")
        assert calls(port, "host.clipboard.pasteText")[-1] == {"text": "482913"}
        press(port, session, view, "Copy Code", "12345")
        assert copied(port) == "12345"
        spark.answers("search", {"error": {"message": "not responding"}})
        port.open("find-verification-code", preferences=spark.preferences, error="Not Reachable")
        spark.answers("search", mails())
        assert "No Codes" in says(press(port, session, view, "Refresh"))


def test_spark_writing(data):
    spark = Spark(data, {
        "accounts": ACCOUNTS, "templates": {"templates": [{"id": 5, "name": "Offer"}]},
        "template 5": {"subject": "Offer", "placeholders": [{"name": "client", "kind": "manual", "is_required": True}, {"name": "date", "kind": "auto"}]},
        "draft": {"id": "d1", "link": "https://sparkmailapp.com/dl?token=t1"}, "action send d1": {"error": {"message": "no connection to the server"}},
        "emails": {"emails": [spark_mail("1", ANNA, "Hi")]},
    })
    with drive(data, "spark") as port:
        session, form = port.open("compose-email", preferences=spark.preferences)
        wrong = press(port, session, form, "Send…", to="nobody", subject="x", body="")
        assert fields(wrong)["to"]["error"] and fields(wrong)["body"]["error"] and not spark.calls("draft")
        letter_ = {"from": "me@co.example", "to": "Анна <anna@co.example>, bob@b.example", "bcc": "c@c.example", "subject": "План 🙂", "body": "--force **now**"}
        port.say["response"] = 0
        done = press(port, session, wrong, "Send…", **letter_)
        assert "It was not sent" in says(done) and not spark.calls("action")
        assert spark.calls("draft") == [["draft", "--account=me@co.example", "--to=anna@co.example", "--to=bob@b.example", "--bcc=c@c.example", "--subject=План 🙂", "--body=--force **now**"]]
        question = asked(port)[-1]["message"]
        assert "bob@b.example" in question and "Bcc: c@c.example" in question and "План 🙂" in question
        press(port, session, done, "Open in Spark")
        assert opened(port)[-1] == "readdle-spark://bl=t1"
        # A failed attempt to send can be repeated without a second draft.
        port.say["response"] = 1
        session, form = port.open("compose-email", preferences=spark.preferences)
        assert fields(form)["from"]["defaultValue"] == "me@co.example", "the sender is remembered"
        reply = press(port, session, form, "Send…", **letter_)
        assert failed(reply) and "Draft Saved, but Not Sent" in notice(reply) and fields(reply)["body"]["defaultValue"] == letter_["body"]
        spark.answers("action send d1", {"messages": [{"id": "d1", "status": "sent"}]})
        done = press(port, session, reply, "Send…", **letter_)
        assert "E-mail Sent" in says(done) and len(spark.calls("draft")) == 2 and len(spark.calls("action send")) == 2
        # A template and its blanks.
        session, form = port.open("compose-email", preferences=spark.preferences)
        form = press(port, session, form, "Load Template Fields", template="5", to="", body="")
        assert fields(form)["blank0"]["title"] == "client" and "blank1" not in fields(form)
        spark.answers("draft", {"id": "d2", "unresolved_placeholders": ["date"]})
        done = press(port, session, form, "Save Draft", template="5", blank0="Анна = Co", to="", body="", noSignature=True)
        assert spark.calls("draft")[-1] == ["draft", "--template=5", "--placeholder=client=Анна = Co", "--no-signature"] and "Not filled in: date" in says(done)
        # Answers.
        session, view = port.open("show-inbox", preferences=spark.preferences)
        form = press(port, session, view, "Reply All", "Анна")
        assert "to" not in fields(form)
        done = press(port, session, form, "Save Draft", body="Да")
        assert spark.calls("draft")[-1] == ["draft", "--reply-all=1", "--body=Да"]
        form = press(port, session, back(port, session, done), "Forward", "Анна")
        assert fields(press(port, session, form, "Save Draft", to=""))["to"]["error"]
        press(port, session, form, "Save Draft", to="bob@b.example")
        assert spark.calls("draft")[-1] == ["draft", "--forward=1", "--to=bob@b.example"]


def test_spark_calendar(data):
    start = datetime.now().replace(hour=10, minute=0, second=0, microsecond=0) + timedelta(days=1)
    at = lambda **span: (start + timedelta(**span)).isoformat()  # noqa: E731
    event = {"id": "e1", "title": "Планёрка", "start": at(), "end": at(minutes=45), "calendar": {"title": "Main"}, "attending_status": "pending", "conference_url": "https://meet.example/x",
             "attendees": [{"name": "Анна", "email": "anna@co.example", "status": "accepted"}], "location": "Room 5", "notes": "<b>x</b>", "meeting_transcript_id": "m1"}
    spark = Spark(data, {
        "events": {"events": []}, "events --week": {"events": [event, {"id": "e2", "title": "Holiday", "start": at(), "all_day": True}]},
        "event rsvp": {"ok": True, "status": "x"}, "event create": {"event": {}, "attendee_changes": {"added": ["anna@co.example"]}}, "accounts": ACCOUNTS,
        "availability": {"free_slots": [{"start": at(), "end": at(hours=2)}, {"start": at(days=1), "end": at(days=1, minutes=20)}], "unchecked_attendees": ["bob@b.example"]},
        "contacts an": {"contacts": [{"name": "Анна", "email": "anna@co.example"}]},
        "meetings": {"meetings": [{"id": "m1", "title": "Планёрка", "date": at(), "duration_seconds": 2700}], "page": {"total_pages": 1}},
        "meeting --notes m1": {"title": "Планёрка", "summary": "We *agreed*", "notes": "ok", "date": at(), "link": "https://sparkmailapp.com/dl?token=m-1", "participants": [{"name": "Анна"}]},
    })
    with drive(data, "spark", effects={"host.clipboard.pasteText": True}) as port:
        session, view = port.open("show-agenda", preferences=spark.preferences)
        assert "Nothing is planned: today" in says(view)
        view = choose(port, session, view, "week")
        assert set(titles(view)) == {"Планёрка", "Holiday"} and extras(item(view, "Планёрка")) == ["Not answered", "Video call", "Notes", "Main", "10:00 – 10:45"]
        press(port, session, view, "Join Meeting", "Планёрка")
        assert opened(port)[-1] == "https://meet.example/x"
        view = press(port, session, view, "Show Details", "Планёрка")
        assert aside(view, "Планёрка")[1]["Attendees"] == "✓ Анна"
        port.say["response"] = 0
        press(port, session, view, "Decline", "Планёрка")
        assert not spark.calls("event rsvp")
        port.say["response"] = 1
        view = press(port, session, view, "Decline", "Планёрка")
        assert "Invitation Declined" in notice(view) and spark.calls("event rsvp") == [["event", "rsvp", "e1", "decline"]]
        press(port, session, view, "Copy Event Details", "Планёрка")
        assert copied(port).startswith("Планёрка\n") and "Room 5" in copied(port)
        assert "We *agreed*" in says(press(port, session, view, "Show Meeting Notes", "Планёрка"))

        session, view = port.open("find-free-time", preferences=spark.preferences, arguments={"attendees": "bob@b.example"})
        assert spark.calls("availability") == [["availability", "--week", "--attendees=bob@b.example"]]
        assert titles(view, "List.Section")[0] == "Not Checked" and extras(item(view, "10:00 – 12:00")) == ["2 h"]
        view = port.search(session, "bob@b.example, an")
        assert "Анна" in titles(view) and len(spark.calls("availability")) == 1, "a half-typed name asks for no new times"
        view = press(port, session, view, "Add Attendee", "Анна")
        assert view["root"]["props"]["searchText"] == "bob@b.example, anna@co.example, " and spark.calls("availability")[-1][-1] == "--attendees=bob@b.example,anna@co.example"
        press(port, session, view, "Paste All Slots", "10:00 – 12:00")
        assert calls(port, "host.clipboard.pasteText")[0]["text"].count("\n") == 1
        form = press(port, session, view, "Create Event…", "10:00 – 12:00")
        filled = {name: field["defaultValue"] for name, field in fields(form).items()}
        assert filled["start"] == start.strftime("%Y-%m-%d 10:00") and filled["end"] == start.strftime("%Y-%m-%d 10:30") and filled["people"] == "bob@b.example, anna@co.example"
        wrong = press(port, session, form, "Create Event", **{**filled, "end": filled["start"]})
        assert fields(wrong)["title"]["error"] and fields(wrong)["end"]["error"]
        port.say["response"] = 0
        good = {**filled, "title": "Sync", "calendar": "cal-1", "call": "meet"}
        press(port, session, wrong, "Create Event", **good)
        assert not spark.calls("event create") and "bob@b.example, anna@co.example" in asked(port)[-1]["message"]
        port.say["response"] = 1
        reply = press(port, session, wrong, "Create Event", **good)
        assert len(asked(port)) == 4 and "Event Created" in notice(reply) and "--video-conference=meet" in spark.calls("event create")[0] and "--calendar=cal-1" in spark.calls("event create")[0]

        session, view = port.open("show-meetings", preferences=spark.preferences)
        assert extras(item(view, "Планёрка"))[0] == "45 min"
        page = press(port, session, view, "Show Notes")
        press(port, session, page, "Copy Summary")
        assert copied(port) == "We *agreed*" and facts(page["root"])["Participants"] == "Анна"
        press(port, session, page, "Open in Spark")
        assert opened(port)[-1] == "readdle-spark://bl=m-1"


def test_spark_contacts(data):
    known = {"name": "Анна", "accepted": True, "is_priority": True, "category": "personal", "notifications": False, "other_emails": ["anna@home.example"]}
    spark = Spark(data, {"contacts": {"contacts": [{"name": "Анна", "email": "anna@co.example"}, {"email": "bob@b.example"}]}, "contact anna@co.example": known,
                         "contact-action": {"contacts": [{"status": "done"}]}, "search": {"emails": [spark_mail("1", ANNA, "Hi")]}, "accounts": ACCOUNTS, "templates": {"templates": []}})
    with drive(data, "spark") as port:
        session, view = port.open("search-contacts", preferences=spark.preferences)
        assert "Search Your Contacts" in says(view) and not spark.calls()
        view = port.search(session, "ан")
        assert titles(view) == ["Анна", "bob@b.example"] and extras(item(view, "Анна")) == ["Priority"]
        assert "Remove from Priority" in offers(view, "Анна") and "Mark as Priority" in offers(view, "bob@b.example")
        spark.answers("contact anna@co.example", {**known, "is_priority": False})
        view = press(port, session, view, "Remove from Priority", "Анна")
        assert spark.calls("contact-action") == [["contact-action", "unmarkContactAsPrimary", "anna@co.example"]] and extras(item(view, "Анна")) == []
        port.say["response"] = 0
        press(port, session, view, "Block", "Анна")
        assert len(spark.calls("contact-action")) == 1
        port.say["response"] = 1
        spark.answers("contact-action", {"contacts": [{"status": "refused", "reason": "Read-only account."}]})
        reply = press(port, session, view, "Block", "Анна")
        assert failed(reply) and "Read-only account." in notice(reply) and len(asked(port)) == 2
        page = press(port, session, view, "Show Contact", "Анна")
        assert facts(page["root"])["Other Addresses"] == "anna@home.example" and facts(page["root"])["GateKeeper"] == "Accepted"
        mails = press(port, session, page, "Show E-mails")
        assert titles(mails) == ["Анна"] and spark.calls("search")[-1][:2] == ["search", "--filter=from:anna@co.example"]
        page = back(port, session, mails)
        assert fields(press(port, session, page, "Compose E-mail"))["to"]["defaultValue"] == "anna@co.example"
        spark.answers("contacts", {"error": {"message": "Spark took too long to respond"}})
        session, view = port.open("search-contacts", preferences=spark.preferences)
        assert "Spark Did Not Answer" in says(port.search(session, "ан"))


# --- Proton Mail ------------------------------------------------------------------------------

SECRET = "тайна-Bridge-7741"
HTML = "<style>p{}</style><h1>Меню</h1><p>Суп <b>дня</b></p><img src='https://t.example/open.png' alt='Pic' width=600><a href='https://www.cafe.example/x'>Site</a>"


def proton_folders():
    inbox = Folder("\\HasNoChildren", [
        (letter("Обед 🍲", "Анна <anna@x.example>", "Суп дня", html=HTML, files=[("меню.pdf", b"PDF-1"), ("a.pdf", b"PDF-2")], Message_ID="<1@x.example>", Cc="cat@x.example", X_Pm_Internal_Id="id=="),
         datetime.now(timezone.utc), False),
        (letter("Old note", "bob@b.example", "See https://www.a.example/x"), datetime(2020, 2, 15, 12, tzinfo=timezone.utc), True),
        (letter("Invoice", "Shop <shop@s.example>", "Pay *now*"), datetime(2020, 3, 5, 12, tzinfo=timezone.utc), False),
    ])
    return {"INBOX": inbox, "Trash": Folder("\\Trash"), "Archive": Folder("\\Archive"), "Sent": Folder("\\Sent"), "Drafts": Folder("\\Drafts"),
            "Folders": Folder("\\Noselect"), "Folders/&BB8EQAQ4BDIENQRC-": Folder()}


@contextmanager
def proton(data, mode="starttls", folders=None, env=None):
    with Bridge(data / "bridge", SECRET, folders or proton_folders(), mode) as bridge:
        encoded = base64.b64encode(SECRET.encode()).decode()
        with drive(data, "proton-mail", secrets=[SECRET, encoded], env=env) as port:
            bridge.preferences = {"imapPort": bridge.imap, "smtpPort": bridge.smtp, "username": bridge.user, "password": SECRET}
            yield bridge, port


def test_proton_mail_reading(data):
    with proton(data) as (bridge, port):
        session, view = port.open("list-emails", preferences=bridge.preferences)
        assert titles(view) == ["Обед 🍲", "Invoice", "Old note"] and titles(view, "List.Section") == ["Today", "March 2020", "February 2020"], titles(view, "List.Section")
        assert item(view, "Обед 🍲")["subtitle"] == "Анна" and "📎" in extras(item(view, "Обед 🍲")) and "📎" not in extras(item(view, "Invoice"))
        assert not view["hasMore"] and "Delete Permanently" not in offers(view, "Invoice")
        # Search and filters happen on the server.
        assert titles(port.search(session, "анна")) == ["Обед 🍲"] and titles(port.search(session, "shop")) == ["Invoice"]
        view = port.search(session, "nothing")
        assert "Try other words" in says(view) and view["root"]["props"]["searchText"] == "nothing"
        view = port.search(session, "")
        assert titles(choose(port, session, view, "unread")) == ["Обед 🍲", "Invoice"]
        assert titles(choose(port, session, view, "attachment")) == ["Обед 🍲"]
        assert titles(choose(port, session, view, "read")) == ["Old note"]
        view = choose(port, session, view, "all")
        # Reading marks nothing and loads no picture of the sender.
        page = press(port, session, view, "Read E-mail", "Обед 🍲")
        raw = page["root"]["props"]["markdown"]
        assert "### Меню" in raw and "Суп **дня**" in raw and "[Site](https://www.cafe.example/x)" in raw and "open.png" not in raw and "anna@x.example" in says(page)
        assert not bridge.said("UID STORE")
        press(port, session, page, "Open in Proton Mail")
        assert opened(port)[-1] == "https://mail.proton.me/u/0/almost-all-mail/id%3D%3D"
        press(port, session, page, "Copy Text")
        assert copied(port) == "Суп дня"
        press(port, session, page, "Copy E-mail as Markdown")
        assert copied(port).startswith("# Обед 🍲") and "**дня**" in copied(port)
        view = back(port, session, page)
        press(port, session, view, "Copy Sender Address", "Invoice")
        assert copied(port) == "shop@s.example"
        # The preview, and names hidden for a demonstration.
        view = press(port, session, view, "Show Preview", "Invoice")
        assert aside(view, "Invoice")[0] == "Pay *now*" and "[a.example](https://www.a.example/x)" in aside(view, "Old note")[0]
        view = press(port, session, view, "Hide Names for a Demo", "Invoice")
        assert not any(name in json.dumps(view["root"], ensure_ascii=False) for name in ("Анна", "Invoice", "bob@b", "Суп"))
        assert bridge.logins == 1, "the connection is used again"
        session, view = port.open("list-emails", preferences={**bridge.preferences, "loadRemoteImages": True, "showPreview": True})
        assert view["root"]["props"]["isShowingDetail"]
        page = press(port, session, view, "Read E-mail", "Обед 🍲")
        assert "![Pic](https://t.example/open.png)" in page["root"]["props"]["markdown"]


def test_proton_mail_sorting(data):
    with proton(data) as (bridge, port):
        inbox, trash, archive = (bridge.folders[name] for name in ("INBOX", "Trash", "Archive"))
        session, view = port.open("list-emails", preferences=bridge.preferences)
        view = press(port, session, view, "Mark as Read", "Invoice")
        assert "Marked as Read" in notice(view) and "Mark as Unread" in offers(view, "Invoice") and "\\Seen" in inbox.mails[2].flags
        view = press(port, session, view, "Mark as Unread", "Invoice")
        assert "\\Seen" not in inbox.mails[2].flags
        view = press(port, session, view, "Archive", "Old note")
        assert "Old note" not in titles(view) and len(archive.mails) == 1 and len(inbox.mails) == 2
        bridge.refusals["UID MOVE"] = "folder is locked"
        reply = press(port, session, view, "Move to Trash", "Invoice")
        assert failed(reply) and "folder is locked" in notice(reply) and "Invoice" in titles(reply) and not trash.mails
        bridge.refusals.clear()
        page = press(port, session, view, "Read E-mail", "Invoice")
        view = press(port, session, page, "Move to Trash")
        assert "Moved to Trash" in notice(view) and titles(view) == ["Обед 🍲"] and len(trash.mails) == 1
        # An e-mail that left the folder meanwhile: another one must not be taken for it.
        gone = inbox.mails.pop()
        reply = press(port, session, view, "Archive", "Обед 🍲")
        assert failed(reply) and "Out of Date" in notice(reply) and len(archive.mails) == 1
        inbox.mails.append(gone)
        # The mailboxes, and deleting for good in the trash.
        boxes = press(port, session, view, "Show Mailboxes", "Обед 🍲")
        assert titles(boxes) == ["Inbox", "Drafts", "Sent", "Archive", "Trash", "Привет"] and titles(boxes, "List.Section") == ["Mailboxes", "Folders"]
        assert extras(item(boxes, "Inbox")) == ["1", "1"]
        view = press(port, session, boxes, "Open Folder", "Trash")
        port.say["response"] = 0
        press(port, session, view, "Delete Permanently", "Invoice")
        assert len(trash.mails) == 1 and "cannot be brought back" in asked(port)[-1]["message"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete Permanently", "Invoice")
        assert not trash.mails and "Deleted" in notice(view) and "No E-mails" in says(view)
        # A server without MOVE copies and removes only this one.
        bridge.abilities = "IMAP4rev1 UIDPLUS"
        inbox.add(letter("Second", "x@x.example", "x"))
        other = {**bridge.preferences, "username": bridge.user + " "}
        bridge.drops.add("NOOP")
        session, view = port.open("list-emails", preferences=other)
        bridge.drops.clear()
        press(port, session, view, "Archive", "Second")
        assert len(archive.mails) == 2 and [mail.uid for mail in inbox.mails] == [1] and bridge.said("UID EXPUNGE")
        _, view = port.open("list-emails", preferences={**bridge.preferences, "openOn": "mailboxes"})
        assert "Привет" in titles(view)


def test_proton_mail_pages(data):
    folders = proton_folders()
    folders["INBOX"] = Folder("", [(letter(f"Nr {number}", "a@a.example", "x"), datetime(2020, 1, 1, tzinfo=timezone.utc) + timedelta(hours=number), False) for number in range(60)])
    with proton(data, folders=folders) as (bridge, port):
        session, view = port.open("list-emails", preferences={**bridge.preferences, "emailsToLoad": "25"})
        assert titles(view) == [f"Nr {number}" for number in range(59, 34, -1)] and view["hasMore"]
        # New mail and removed mail in between: nothing is shown twice, nothing is skipped.
        folders["INBOX"].mails = [mail for mail in folders["INBOX"].mails if mail.uid != 35]
        view = more(port, session)
        assert titles(view) == [f"Nr {number}" for number in range(59, 8, -1) if number != 34] and view["hasMore"]
        bridge.drops.add("UID FETCH")
        reply = more(port, session)
        assert failed(reply) and "Could Not Load More" in notice(reply)
        bridge.drops.clear()
        view = more(port, session)
        assert len(titles(view)) == 59 and not view["hasMore"]
        # The folder was made anew: old numbers mean other e-mails.
        folders["INBOX"].version = 8
        bridge.drops.add("NOOP")
        reply = press(port, session, view, "Archive", "Nr 5")
        assert failed(reply) and "Out of Date" in notice(reply) and not folders["Archive"].mails


def test_proton_mail_files(data):
    downloads = data / "Downloads"
    downloads.mkdir()
    (downloads / "a.pdf").write_text("mine")
    with proton(data, env={"TEZBAR_PORT_DOWNLOADS": str(downloads)}) as (bridge, port):
        session, view = port.open("list-emails", preferences=bridge.preferences)
        files = press(port, session, view, "Show Attachments", "Обед 🍲")
        assert titles(files) == ["меню.pdf", "a.pdf"] and item(files, "a.pdf")["subtitle"] == "5 B"
        reply = press(port, session, files, "Save to Downloads", "a.pdf")
        assert "Saved" in notice(reply) and (downloads / "a (1).pdf").read_bytes() == b"PDF-2" and (downloads / "a.pdf").read_text() == "mine"
        press(port, session, files, "Save All to Downloads", "a.pdf")
        folder = next(entry for entry in downloads.iterdir() if entry.is_dir())
        assert {file.name: file.read_bytes() for file in folder.iterdir()} == {"меню.pdf": b"PDF-1", "a.pdf": b"PDF-2"}
        reply = press(port, session, back(port, session, files), "Open Original in Browser", "Invoice")
        assert failed(reply) and "only plain text" in notice(reply)
        press(port, session, view, "Open Original in Browser", "Обед 🍲")
        page = Path(opened(port)[-1]).read_text(encoding="utf-8")
        assert "Content-Security-Policy" in page and "<h1>Меню</h1>" in page
        assert Path(opened(port)[-1]).parent.name == "proton-mail-originals" and (os.name == "nt" or Path(opened(port)[-1]).stat().st_mode & 0o077 == 0)


def test_proton_mail_writing(data):
    with proton(data) as (bridge, port):
        session, form = port.open("compose-email", preferences=bridge.preferences)
        wrong = press(port, session, form, "Send…", to="anna", bcc="анна@x.example", subject="", body="x")
        assert {name for name, field in fields(wrong).items() if field.get("error")} == {"to", "bcc", "subject"} and not bridge.log
        mail = {"to": "Анна <anna@x.example>", "cc": "bob@b.example", "bcc": "hidden@h.example", "subject": "План 🙂", "body": "Hi **you**\n.\n<script>"}
        port.say["response"] = 0
        form = press(port, session, wrong, "Send…", **mail)
        assert not bridge.log and "Bcc: hidden@h.example" in asked(port)[-1]["message"] and fields(form)["body"]["defaultValue"] == mail["body"]
        port.say["response"] = 1
        bridge.unknown.add("bob@b.example")
        reply = press(port, session, form, "Send…", **mail)
        assert failed(reply) and "nobody is called bob@b.example" in notice(reply) and not bridge.sent and "DATA" not in bridge.log
        bridge.unknown.clear()
        bridge.ending = "refuse"
        assert "content was refused" in notice(press(port, session, form, "Send…", **mail)) and not bridge.sent
        bridge.ending = "drop"
        reply = press(port, session, form, "Send…", **mail)
        assert failed(reply) and "It May Have Been Sent" in notice(reply) and fields(reply)["subject"]["defaultValue"] == "План 🙂"
        bridge.ending = "accept"
        form = press(port, session, form, "Send…", **mail)
        assert "E-mail Sent" in notice(form) and fields(form)["to"]["defaultValue"] == ""
        assert len(bridge.sent) == 1 and bridge.sent[0]["to"] == ["anna@x.example", "bob@b.example", "hidden@h.example"]
        sent = message_from_bytes(bridge.sent[0]["raw"], policy=modern)
        assert sent["Subject"] == "План 🙂" and sent["From"] == "me@proton.example" and "hidden" not in bridge.sent[0]["raw"].decode()
        assert sent.get_body(("plain",)).get_content().replace("\r\n", "\n").strip() == mail["body"]
        html = sent.get_body(("html",)).get_content()
        assert "<strong>you</strong>" in html and "<script>" not in html
        # The other way to sign in, as plain text only.
        bridge.ways = "LOGIN"
        session, form = port.open("compose-email", preferences={**bridge.preferences, "composeFormat": "plaintext"})
        assert "E-mail Sent" in notice(press(port, session, form, "Send…", **mail))
        assert message_from_bytes(bridge.sent[1]["raw"], policy=modern).get_content_type() == "text/plain"


def test_proton_mail_answering(data):
    with proton(data) as (bridge, port):
        session, view = port.open("list-emails", preferences=bridge.preferences)
        form = press(port, session, view, "Reply All", "Обед 🍲")
        filled = {name: field["defaultValue"] for name, field in fields(form).items()}
        assert filled["to"] == "anna@x.example" and filled["cc"] == "cat@x.example" and filled["subject"] == "Re: Обед 🍲" and filled["body"].endswith("Анна wrote:\n> Суп дня")
        view = press(port, session, form, "Send…", **{**filled, "body": "Да!\n" + filled["body"]})
        assert "E-mail Sent" in notice(view) and "Обед 🍲" in titles(view)
        sent = message_from_bytes(bridge.sent[0]["raw"], policy=modern)
        assert sent["In-Reply-To"] == "<1@x.example>" and sent["References"] == "<1@x.example>"
        form = press(port, session, view, "Forward", "Обед 🍲")
        filled = {name: field["defaultValue"] for name, field in fields(form).items()}
        assert filled["to"] == "" and filled["subject"] == "Fwd: Обед 🍲" and "From: Анна <anna@x.example>" in filled["body"]
        assert any("not sent along" in n["props"].get("text", "") for n in nodes(form["root"]))
        assert "Обед 🍲" in titles(back(port, session, form))


def test_proton_mail_troubles(data):
    with proton(data) as (bridge, port):
        _, view = port.open("list-emails", preferences={**bridge.preferences, "password": ""})
        assert "Sign-In Missing" in says(view) and "Open Settings" in {a["title"] for a in view["actions"]}
        with socket.create_server(("127.0.0.1", 0)) as door:
            nobody = str(door.getsockname()[1])
        _, view = port.open("list-emails", preferences={**bridge.preferences, "imapPort": nobody})
        assert "Cannot Reach Proton Mail Bridge" in says(view)
        session, form = port.open("compose-email", preferences={**bridge.preferences, "smtpPort": nobody})
        reply = press(port, session, form, "Send…", to="a@a.example", subject="x", body="y")
        assert failed(reply) and "Cannot Reach" in notice(reply) and fields(reply)["body"]["defaultValue"] == "y"
        bridge.password = "changed"
        session, view = port.open("list-emails", preferences=bridge.preferences)
        assert "Bridge Refused the Sign-In" in says(view) and view["root"]["props"]["__hasServerSearch"]
        bridge.password = SECRET
        bridge.drops.add("UID SEARCH")
        view = press(port, session, view, "Refresh")
        assert "Connection Lost" in says(view)
        bridge.drops.clear()
        view = press(port, session, view, "Refresh")
        assert "Invoice" in titles(view)
        # The connection died while nobody looked: the next action makes a new one.
        bridge.drops.add("NOOP")
        assert "Marked as Read" in notice(press(port, session, view, "Mark as Read", "Invoice"))


def test_proton_mail_encryption(data):
    with proton(data / "tls", mode="tls") as (bridge, port):
        _, view = port.open("list-emails", preferences=bridge.preferences)
        assert "Invoice" in titles(view)
        session, form = port.open("compose-email", preferences=bridge.preferences)
        assert "E-mail Sent" in notice(press(port, session, form, "Send…", to="a@a.example", subject="x", body="y"))
    # These lead to this computer too, but the extension does not take them for it, so they stand for
    # a computer elsewhere.
    host = "localhost." if os.name == "nt" else "127.1"
    for mode in ("starttls", "tls"):
        with proton(data / f"far-{mode}", mode=mode) as (bridge, port):
            far = {**bridge.preferences, "imapHost": host, "smtpHost": host}
            _, view = port.open("list-emails", preferences=far)
            assert "Unknown Certificate" in says(view) and FINGERPRINT in says(view), says(view)
            session, form = port.open("compose-email", preferences=far)
            assert FINGERPRINT in notice(press(port, session, form, "Send…", to="a@a.example", subject="x", body="y"))
            assert not bridge.said("LOGIN") and not bridge.said("AUTH"), "no password before the certificate is known"
            pin = ":".join(FINGERPRINT[at:at + 2].upper() for at in range(0, 64, 2))
            _, view = port.open("list-emails", preferences={**far, "fingerprint": pin})
            assert "Invoice" in titles(view), says(view)
    # A busy Bridge greets so late that the extension tries encryption from the start first.
    with proton(data / "late") as (bridge, port):
        bridge.late = 1
        _, view = port.open("list-emails", preferences=bridge.preferences)
        assert "Invoice" in titles(view), says(view)
        session, form = port.open("compose-email", preferences=bridge.preferences)
        assert "E-mail Sent" in notice(press(port, session, form, "Send…", to="a@a.example", subject="x", body="y"))
        assert len(bridge.said("STARTTLS")) == 2
    with proton(data / "plain", mode="plain") as (bridge, port):
        _, view = port.open("list-emails", preferences={**bridge.preferences, "imapHost": host})
        assert "No Encrypted Connection" in says(view) and not bridge.said("LOGIN")
        _, view = port.open("list-emails", preferences=bridge.preferences)
        assert "Invoice" in titles(view)
    with proton(data / "closed", mode="closed") as (bridge, port):
        _, view = port.open("list-emails", preferences=bridge.preferences)
        assert "Cannot Reach" in says(view)


if __name__ == "__main__":
    run(globals())
