"""Protocol tests for the productivity-16 lane. Run through tools/verify.py.

Every web request goes to a local server, the mail server and the browser of a sign-in are played by
this file, bibmanager is a stand-in in the folder of the test, and every link, copy, paste, menu,
question and AI prompt comes here. Nothing reaches a real account, vault, mailbox or the clipboard.
"""
from base64 import b64decode, urlsafe_b64encode
from contextlib import contextmanager, redirect_stdout
from datetime import datetime, timedelta
from email import message_from_bytes, policy
from hashlib import sha256
from io import StringIO
import json
from pathlib import Path
import re
import socket
import ssl
import sys
from threading import Thread
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, parse_qsl, unquote, urlsplit
from urllib.request import ProxyHandler, build_opener

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


# --- helpers, for the most part those of productivity-14 --------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key, headers = f"{method} {host}{unquote(path)}", {name.lower(): value for name, value in headers.items()}
        body = body.decode(errors="replace")
        self.calls.append((key, dict(parse_qsl(query, keep_blank_values=True)), headers, body))
        if self.down:
            return self.down
        answer = self.answer(key, dict(parse_qsl(query)), body, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def answer(self, key, query, body, headers):
        answer = self.table.get(key)
        return answer(query, body, headers) if callable(answer) else answer

    def count(self, part):
        return len([call for call in self.calls if part in call[0]])


@contextmanager
def drive(data, slug, site=None, secrets=(), env=None, **more):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say, store = {"response": 1}, data / "ext"
    host = {"host.shell.open": True, "host.shell.reveal": True, "host.clipboard.write": True, "host.clipboard.pasteText": True,
            "host.settings.open": True, "host.dialog.confirm": lambda _: dict(say), "host.window.suppressBlur": True,
            "host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
            "host.background.release": {"retained": False}}
    host.update({"host." + name.replace("_", "."): effect for name, effect in more.items()})
    with web(site or Site()) as (local, _), Port(BINS, LANE, slug, store, host, local, env) as port:
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls, port.events], ensure_ascii=False)
    for secret in secrets:
        assert secret not in shown, f"{secret} was shown"
        for file in store.rglob("*"):
            assert not file.is_file() or secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, /, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def says(view):
    return json.dumps(view, ensure_ascii=False)


def names(view):
    return [entry["title"] for entry in view["actions"]]


def quiet(work, *args, **values):
    """For steps that have to fail or to change nothing, which the harness would report."""
    with redirect_stdout(StringIO()):
        return work(*args, **values)


def wrong(port, session, view, title, words, row=None, /, **values):
    """Presses an action that has to fail with these words. Returns the view that is shown then."""
    reply = quiet(press, port, session, view, title, row, **values)
    failed = says([effect for effect in reply.get("effects") or [] if effect.get("style") == "failure"])
    assert words in failed, f"{title}: {failed!r} instead of {words!r}"
    return reply


def made(port, method):
    return [params for name, params in port.calls if name == "host." + method]


def opened(port):
    return [params.get("url") or params.get("target") for params in made(port, "shell.open")]


def copied(port):
    return made(port, "clipboard.write")[-1]["text"]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def choose(port, session, view, value):
    """Chooses an entry of the menu beside the search field."""
    menu = view["root"]["props"]["searchBarAccessory"]
    assert value in [entry["props"]["value"] for entry in menu["children"]], says(menu)
    return port.act(session, menu["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def fields(view):
    """The fields of a form by the names in the source; the app sees longer ones."""
    named = [node["props"] for node in nodes(view["root"]) if "~" in str((node.get("props") or {}).get("id"))]
    return {props["id"].split("~")[0]: props for props in named}


def fill(view, **values):
    return {fields(view)[name]["id"]: value for name, value in values.items()}


def facts(view):
    return {props["title"]: props["text"] for props in items(view, "Detail.Metadata.Label")}


def markdown(view):
    return view["root"]["props"]["markdown"]


def notes(row):
    """The texts at the end of a row."""
    return [entry.get("text") or entry["tag"]["value"] for entry in row["accessories"]]


def day(offset=0):
    return (datetime.now() + timedelta(days=offset)).strftime("%Y-%m-%d")


def wait_for(port, session, ready):
    """Asks for new drawings, as the app does, until one of them is `ready`."""
    end = time.time() + 20
    while time.time() < end:
        view = port.refresh(session)
        if "root" in view and ready(view):
            return view
        time.sleep(0.05)
    raise AssertionError("the view did not change")


def recovers(port, session, view, site, title, shown):
    """Every trouble of a service can be read, and Refresh ends it."""
    for down, words in [((503, "x"), "Service Trouble"), ((429, "x"), "Too Many Requests"), ((404, "x"), "Not Found"), ((200, "<html>"), "Unexpected Answer"), ((200, {"odd": 1}), "Unexpected Answer")]:
        site.down = down
        view = press(port, session, view, "Refresh") if "Refresh" in names(view) else port.search(session, view["root"]["props"]["searchText"])
        assert words in says(view), (down, says(view))
        if view["root"]["type"] == "List":
            assert view["root"]["props"]["__hasServerSearch"] is True
    site.down = None
    view = press(port, session, view, "Refresh")
    assert titles(view)[0] == title and shown in says(view), says(view)
    return view


# --- penflow-ai -------------------------------------------------------------------------------

def test_penflow_suggests(data):
    asked = []

    def ai(call):
        asked.append(call["prompt"])
        if "beginning of a word" in call["prompt"]:
            return "\n".join(["confident", " confirm ", "", "confuse", "conflict", "confer", "confess", "confide", "confine", "conform"])
        if "Translate the text" in call["prompt"]:
            return {"text": "Translation: I want to learn\nProfessional: I wish to study\nCasual: I wanna learn 🙂\nAcademic: I intend to study"}
        return "Professional: One: two\nCasual: b\nAcademic: c"

    with drive(data, "penflow-ai", ai_ask=ai) as port:
        session, view = port.open("index")
        assert "Start Typing" in says(view) and not asked
        view = port.search(session, "conf")
        assert titles(view)[:3] == ["confident", "confirm", "confuse"] and len(titles(view)) == 8 and len(asked) == 1
        view = port.search(session, "I am conf")
        assert titles(view) == ["confident", "confirm", "confuse", "One: two", "b", "c"] and len(asked) == 3
        assert notes(item(view, "b")) == ["Polish"] and notes(item(view, "confirm")) == ["Completion"]
        view = port.search(session, "我想 learn ")
        assert titles(view) == ["I want to learn", "I wish to study", "I wanna learn 🙂", "I intend to study"] and "我想 learn" in asked[-1]
        press(port, session, view, "Copy to Clipboard", "I wanna learn 🙂")
        assert copied(port) == "I wanna learn 🙂"
        press(port, session, view, "Paste to Active App", "I wish to study")
        assert made(port, "clipboard.pasteText") == [{"text": "I wish to study"}]
        count = len(asked)
        assert "No Suggestions Yet" in says(port.search(session, "x ")) and len(asked) == count
        assert "Too Long" in says(port.search(session, "я" * 1001)) and len(asked) == count


def test_penflow_without_ai(data):
    answers = {"now": RuntimeError("no provider")}
    with drive(data, "penflow-ai", ai_ask=lambda _: answers["now"]) as port:
        session, view = port.open("index")
        view = port.search(session, "help me writ")
        assert "No Answer from the AI" in says(view) and view["root"]["props"]["searchText"] == "help me writ"
        press(port, session, view, "Open Settings")
        assert made(port, "settings.open")
        answers["now"] = " "
        view = press(port, session, view, "Refresh")
        assert "The answer was empty" in says(view)
        answers["now"] = "Sorry, I cannot"
        assert "Sorry, I cannot" in titles(press(port, session, view, "Refresh"))


# --- pangu-for-raycast ------------------------------------------------------------------------

def test_pangu_spaces(data):
    state = {"selected": {"text": "請使用uname -m指令來檢查你的Linux作業系統\n第2行Привет🙂"}, "clipboard": {"text": "剪貼簿clipboard"}}
    with drive(data, "pangu-for-raycast", selection_read=lambda _: state["selected"], clipboard_read=lambda _: state["clipboard"]) as port:
        _, reply = port.open("pangu")
        assert reply["mode"] == "no-view"
        assert made(port, "clipboard.pasteText") == [{"text": "請使用 uname -m 指令來檢查你的 Linux 作業系統\n第 2 行Привет🙂"}], port.calls  # pangu.js has no rule for Cyrillic
        assert not made(port, "clipboard.read"), "the clipboard was read although text was selected"
        for nothing in ("", {"text": " "}, RuntimeError("not allowed")):
            state["selected"] = nothing
            port.open("pangu")
            assert made(port, "clipboard.pasteText")[-1] == {"text": "剪貼簿 clipboard"}
        pasted = len(made(port, "clipboard.pasteText"))
        state["clipboard"] = {"text": ""}
        port.open("pangu", error="Select some text or copy it first")
        state["clipboard"] = RuntimeError("busy")
        port.open("pangu", error="could not read the clipboard")
        state["clipboard"] = {"text": "a" * (1024 * 1024 + 1)}
        port.open("pangu", error="too long")
        assert len(made(port, "clipboard.pasteText")) == pasted


# --- raycast-translate-ge ---------------------------------------------------------------------

def test_translate_ge(data):
    def words(query, *_):
        rows = {("en", "ka", "house"): [{"en": "house", "ka": "სახ\r\nლი"}, None, {"en": "household", "ka": "ოჯახი"}], ("ka", "en", "სახლი"): [{"ka": "სახლი", "en": "house, home"}]}
        return {"found": rows.get((query["from"], query["to"], query["str"]), [])}

    site = Site({"GET beta2.translate.ge/api/translate": words})
    with drive(data, "raycast-translate-ge", site) as port:
        session, view = port.open("index")
        assert "Enter a Word" in says(view) and not site.calls
        view = port.search(session, " house ")
        assert [(row["title"], row["subtitle"]) for row in items(view)] == [("house", "სახლი"), ("household", "ოჯახი")]
        press(port, session, view, "Copy to Clipboard", "household")
        assert copied(port) == "ოჯახი"
        view = port.search(session, "სახლი")
        assert item(view, "სახლი")["subtitle"] == "house, home"
        view = recovers(port, session, view, site, "სახლი", "house, home")
        site.down = (401, {"message": "no"})
        view = port.search(session, "house")
        assert "No Access" in says(view) and "Open Settings" not in names(view)
        site.down = None
        assert "Not in the Dictionary" in says(port.search(session, "дом 🙂"))
        count = len(site.calls)
        assert "Too Long" in says(port.search(session, "a" * 201)) and len(site.calls) == count


# --- chronometer ------------------------------------------------------------------------------

def test_chronometer(data):
    with drive(data, "chronometer") as port:
        port.open("stop-chrono", error="not running")
        port.open("lap-chrono", error="not running")
        session, view = port.open("index")
        assert titles(view) == ["00:00.0"] and "Stopped" in says(view) and "Lap" not in names(view)
        assert "root" not in port.refresh(session), "a watch that stands still was drawn again"
        assert "Chronometer started" in says(port.open("start-chrono")[1])
        port.open("start-chrono", error="already running")
        time.sleep(0.15)
        view = port.refresh(session)
        assert "Running" in says(view) and titles(view) != ["00:00.0"], titles(view)
        assert "Lap 1 recorded" in says(port.open("lap-chrono")[1])
    # Every process ends with its command; the watch goes on.
    with drive(data, "chronometer") as port:
        session, view = port.open("index")
        view = press(port, session, view, "Lap")
        assert titles(view)[1:] == ["Lap 2", "Lap 1"]
        press(port, session, view, "Copy Lap Time", "Lap 1")
        assert re.fullmatch(r"00:\d\d\.\d", copied(port))
        assert "Chronometer stopped" in says(port.open("stop-chrono")[1])
        view = wrong(port, session, view, "Stop", "not running")
        assert "Start" in names(view) and "Stopped" in says(view)
        stood = titles(view)[0]
        view = press(port, session, view, "Copy Elapsed Time")
        assert copied(port) == stood and titles(view)[0] == stood
        view = press(port, session, view, "Start")
        assert "Running" in says(view) and titles(view)[0] >= stood
        view = press(port, session, view, "Reset")
        assert titles(view) == ["00:00.0"] and "Stopped" in says(view)


# --- arabic-keyboard --------------------------------------------------------------------------

def test_arabic_keyboard(data):
    with drive(data, "arabic-keyboard") as port:
        session, view = port.open("index")
        assert len(items(view, "Grid.Item")) == 38 and titles(view, "Grid.Section") == ["Letters", "Numbers"]
        view = wrong(port, session, view, "Copy to Clipboard", "Choose a letter first")
        for name in ("S, Seen", "L, Laam", "2, Two"):
            view = port.act(session, action(view, "Select", item(view, name, "Grid.Item")))
        assert view["root"]["props"]["searchText"] == "سل٢"
        view = port.search(session, "سل٢ hi")
        view = port.act(session, action(view, "Select", item(view, "M, Meem", "Grid.Item")))
        assert len(items(view, "Grid.Item")) == 38
        press(port, session, view, "Copy to Clipboard")
        assert copied(port) == "سل٢ hiم"


# --- go-links ---------------------------------------------------------------------------------

def test_go_links(data):
    export = "\n".join(json.dumps(link) for link in [
        {"Short": "wiki", "Long": "https://w.example/a", "Clicks": 3}, {"Short": "s/Поиск", "Long": "https://wiki.example/?q={{.Path}}", "Clicks": 1}, {"Short": "bad", "Long": "javascript:alert(1)"}])
    site = Site({"GET go/.export": (200, export)})
    with drive(data, "go-links", site) as port:
        session, view = port.open("go")
        assert titles(view) == ["go/wiki", "go/s/Поиск", "go/bad"] and notes(item(view, "go/wiki")) == ["3 clicks"]
        view = port.search(session, "WIKI")
        assert titles(view) == ["go/wiki", "go/s/Поиск"]
        press(port, session, view, "Open in Browser", "go/wiki")
        press(port, session, view, "Open in Browser", "go/s/Поиск")
        assert opened(port) == ["https://w.example/a", "http://go/s%2F%D0%9F%D0%BE%D0%B8%D1%81%D0%BA"]
        press(port, session, view, "Copy Short Link", "go/s/Поиск")
        assert copied(port) == "go/s/Поиск"
        view = port.search(session, "zz")
        assert "No Links Found" in says(view)
        view = port.search(session, "bad")
        wrong(port, session, view, "Open in Browser", "cannot be opened")
        view = port.search(session, "")
        for down, words in [((503, "x"), "Service Trouble"), ((200, "<html>"), "Unexpected Answer"), ((302, "", {"Location": "https://evil.example/.export"}), "Request Refused"), ((302, "", {"Location": "http://go.tail1.ts.net/.export"}), "Request Refused")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view), (down, says(view))
        assert not site.count("evil.example") and not site.count("ts.net")
        site.down = None
        site.table = {"GET go/.export": (302, "", {"Location": "https://go.tail1.ts.net/.export"}), "GET go.tail1.ts.net/.export": (200, export)}
        assert len(titles(press(port, session, view, "Refresh"))) == 3


# --- readeck ----------------------------------------------------------------------------------

READECK_TOKEN = "readeck-token-for-tests"
READECK = {"serverUrl": "https://read.example.com/", "apiToken": READECK_TOKEN}
BOOKMARKS = "read.example.com/api/bookmarks"


def bookmark(number, title=None):
    return {"id": f"b{number}", "title": title or f"Page {number}", "description": "About", "site_name": "Site", "href": f"https://read.example.com/api/bookmarks/b{number}", "url": f"https://a.example/{number}"}


def test_readeck_search(data):
    def pages(query, _, headers):
        assert headers["authorization"] == f"Bearer {READECK_TOKEN}"
        if query.get("is_marked") == "true":
            return [bookmark(7, "Любимое 🙂")]
        everything = [bookmark(n) for n in range(40) if query.get("search", "") in f"Page {n}"]
        return everything[int(query["offset"]):][:int(query["limit"])]

    site = Site({f"GET {BOOKMARKS}": pages, f"DELETE {BOOKMARKS}/b7": (204, "")})
    with drive(data, "readeck", site, [READECK_TOKEN]) as port:
        for preferences, words in [({}, "Readeck URL Needed"), ({**READECK, "serverUrl": "read.example.com"}, "Check the Readeck URL"), ({**READECK, "apiToken": ""}, "API Token Needed")]:
            session, view = port.open("search", preferences=preferences)
            assert words in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        session, view = port.open("search", preferences=READECK)
        assert len(titles(view)) == 30 and view["root"]["props"]["pagination"]["hasMore"] is True
        view = more(port, session)
        assert len(titles(view)) == 40 and view["root"]["props"]["pagination"]["hasMore"] is False
        view = port.search(session, "Page 39")
        assert titles(view) == ["Page 39"]
        press(port, session, view, "Open in Browser")
        press(port, session, view, "Open the Source Site")
        assert opened(port) == ["https://read.example.com/bookmarks/b39", "https://a.example/39"]
        press(port, session, view, "Copy to Clipboard")
        assert copied(port) == "https://read.example.com/bookmarks/b39"
        view = recovers(port, session, view, site, "Page 39", "About")
        view = choose(port, session, view, "favorite")
        assert titles(view) == ["Любимое 🙂"]
        port.say["response"] = 0
        assert "root" not in press(port, session, view, "Delete Bookmark") and not site.count("DELETE")
        port.say["response"] = 1
        assert "Любимое 🙂" in made(port, "dialog.confirm")[0]["message"]
        view = press(port, session, view, "Delete Bookmark")
        assert "Bookmark deleted" in says(view) and site.count("DELETE") == 1
        site.table[f"DELETE {BOOKMARKS}/b7"] = (503, "x")
        wrong(port, session, view, "Delete Bookmark", "No Confirmation")
        assert site.count("DELETE") == 2, "an unclear deletion was repeated"
        # The type is chosen again next time.
        session, view = port.open("search", preferences=READECK)
        assert titles(view) == ["Любимое 🙂"]
        site.down = (401, {"message": f"bad {READECK_TOKEN}"})
        view = press(port, session, view, "Refresh")
        assert "Not Accepted" in says(view) and "Open Settings" in names(view)


def test_readeck_add(data):
    site = Site({f"POST {BOOKMARKS}": (202, {"status": 202, "message": "Link submited"})})
    with drive(data, "readeck", site, [READECK_TOKEN]) as port:
        session, view = port.open("add", preferences=READECK)
        view = wrong(port, session, view, "Add Link", "web address", **fill(view, url="example", title="Т", labels="a"))
        assert fields(view)["title"]["defaultValue"] == "Т" and "error" in fields(view)["url"] and not site.calls
        site.down = (422, {"is_valid": False, "fields": {"url": {"errors": ["invalid URL"]}}})
        values = {"url": "https://a.example/x?y=1", "title": "Заметка", "labels": " a, б ,,"}
        view = wrong(port, session, view, "Add Link", "url: invalid URL", **fill(view, **values))
        site.down = (502, "x")
        view = wrong(port, session, view, "Add Link", "No Confirmation", **fill(view, **values))
        assert len(site.calls) == 2, "an unclear change was repeated"
        site.down = None
        view = press(port, session, view, "Add Link", **fill(view, **values))
        assert "Link added" in says(view) and fields(view)["url"]["defaultValue"] == ""
        assert json.loads(site.calls[-1][3]) == {"url": "https://a.example/x?y=1", "title": "Заметка", "labels": ["a", "б"]}


# --- incident-io ------------------------------------------------------------------------------

INCIDENT_KEY, OTHER_KEY = "incident-key-for-tests", "other-incident-key"
INCIDENT = {"apiKey": INCIDENT_KEY}
API = "api.incident.io/v2"


def incident(number, name, summary="", status="live", severity="Major"):
    return {"id": f"i{number}", "name": name, "summary": summary, "permalink": f"https://app.incident.io/x/incidents/{number}", "created_at": f"2026-03-0{number}T10:00:00Z",
            "incident_status": {"category": status}, "severity": {"name": severity}}


class IncidentSite(Site):
    def __init__(self):
        super().__init__()
        self.live = [incident(1, "База недоступна", "PostgreSQL stopped"), incident(2, "Slow API", "latency of payments")]

    def answer(self, key, query, body, headers):
        if headers.get("authorization") not in (f"Bearer {INCIDENT_KEY}", f"Bearer {OTHER_KEY}"):
            return 401, {"errors": [{"message": f"bad key {headers.get('authorization')}"}]}
        if key == f"GET {API}/schedules":
            users = [{"user": {"name": "Аня", "email": "anya@x.example"}}, {"user": {"name": "", "email": "bo@x.example"}}]
            return {"schedules": [{"id": "s1", "name": "Primary", "current_shifts": users}, {"id": "s2", "name": "Night", "current_shifts": []}]}
        if key != f"GET {API}/incidents":
            return None
        if query.get("status_category[one_of]") == "live":
            return {"incidents": self.live}
        if query.get("after") == "i2":
            return {"incidents": [self.live[1], incident(3, "Closed one", status="closed")], "pagination_meta": {"after": None}}
        return {"incidents": self.live, "pagination_meta": {"after": "i2"}}


def test_incident_lists(data):
    site = IncidentSite()
    with drive(data, "incident-io", site, [INCIDENT_KEY]) as port:
        session, view = port.open("incident")
        assert "Incident.io API Key Needed" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        session, view = port.open("incident", preferences=INCIDENT)
        assert titles(view) == ["База недоступна", "Slow API"] and "Status: live" in item(view, "Slow API")["subtitle"]
        press(port, session, view, "Open in Browser", "Slow API")
        assert opened(port) == ["https://app.incident.io/x/incidents/2"]
        view = more(port, session)
        assert titles(view) == ["База недоступна", "Slow API", "Closed one"], "an incident on two pages is listed once"
        assert titles(port.search(session, "база")) == ["База недоступна"]
        recovers(port, session, port.search(session, ""), site, "База недоступна", "Slow API")
        session, view = port.open("oncall", preferences=INCIDENT)
        assert [row["subtitle"] for row in items(view)] == ["On-call: Аня, bo@x.example", "On-call: No one currently on-call"]
        press(port, session, view, "Copy On-Call Email(s)", "Primary")
        assert copied(port) == "anya@x.example, bo@x.example"
    with drive(data, "incident-io", site, ["wrong-key"]) as port:
        session, view = port.open("incident", preferences={"apiKey": "wrong-key"})
        assert "Not Accepted" in says(view) and "Open Settings" in names(view)


def test_incident_search_with_ai(data):
    site, asked, answers = IncidentSite(), [], {"now": 'Here: {"keywords": ["PostgreSQL", "база"]}'}

    def ai(call):
        asked.append(call["prompt"])
        return answers["now"]

    with drive(data, "incident-io", site, [INCIDENT_KEY], ai_ask=ai) as port:
        session, view = port.open("ai-incident-search", preferences=INCIDENT)
        assert "Describe an Incident" in says(view)
        view = port.search(session, "database trouble")
        assert titles(view) == ["Search with AI"] and not asked, "the AI is asked only on demand"
        view = press(port, session, view, "Search with AI")
        assert len(asked) == 1 and "database trouble" in asked[0]
        assert titles(view) == ["Search Keywords", "База недоступна"] and item(view, "Search Keywords")["subtitle"] == "postgresql, база"
        press(port, session, view, "Copy Summary", "База недоступна")
        assert copied(port) == "PostgreSQL stopped"
        press(port, session, view, "Open in Browser", "База недоступна")
        # Without the AI the words of the search are used.
        answers["now"] = RuntimeError("no provider")
        view = press(port, session, port.search(session, "payments of us"), "Search with AI")
        assert titles(view) == ["Search Keywords (Without AI)", "Slow API"]
        site.down = (503, "x")
        view = press(port, session, view, "Search Again")
        assert "Service Trouble" in says(view)
        site.down = None
        assert "Slow API" in titles(press(port, session, view, "Refresh"))


def menu(port):
    last = made(port, "tray.set")[-1]
    return last["title"], [entry["title"] for entry in last["items"]]


def click(port, title):
    entry = next(e for e in made(port, "tray.set")[-1]["items"] if e["title"] == title)
    return port.request("background.event", resourceId="live-incidents", actionId=entry["id"])


def until(port, ready):
    """Serves the background work until `ready()`."""
    end = time.time() + 15
    while not ready():
        assert time.time() < end, f"nothing happened: {port.calls[-3:]}"
        port.request("background.event", resourceId="live-incidents", actionId="old", error="no longer available")
        time.sleep(0.05)


def test_incident_menu_bar(data):
    site, footer = IncidentSite(), ["-", "Show All Incidents", "-", "Refresh Now", "Open Settings", "Remove This Item"]
    with drive(data, "incident-io", site, [INCIDENT_KEY, OTHER_KEY]) as port:
        port.open("live-incidents", error="Incident.io API Key Needed")
        assert not made(port, "tray.set")
        port.open("live-incidents", preferences=INCIDENT)
        title, entries = menu(port)
        assert title == "2" and entries[0] == "2 Active Incidents" and entries[1].startswith("База недоступна · ") and entries[3:] == footer
        assert made(port, "background.retain")[0]["durable"] is True
        click(port, entries[2])
        assert opened(port) == ["https://app.incident.io/x/incidents/2"]
        site.live = []
        click(port, "Refresh Now")
        assert menu(port) == ("", ["0 Active Incidents", "No active incidents", *footer])
        site.down = (503, "x")
        click(port, "Refresh Now")
        assert "Service Trouble" in menu(port)[1][0]
        site.down, site.live = None, [incident(4, "New")]
        # Another key in the settings reaches the item as soon as a command opens.
        port.open("oncall", preferences={"apiKey": OTHER_KEY})
        until(port, lambda: menu(port)[0] == "1")
        assert site.calls[-1][2]["authorization"] == f"Bearer {OTHER_KEY}"
        click(port, "Open Settings")
        assert made(port, "settings.open")
    # The app starts again and hands the item back.
    with drive(data, "incident-io", site, [INCIDENT_KEY, OTHER_KEY]) as port:
        port.request("background.activate", key="live-incidents", data={})
        until(port, lambda: made(port, "tray.set"))
        assert menu(port)[0] == "1"
        click(port, "Remove This Item")
        assert made(port, "tray.remove") and made(port, "background.release")
    assert not list((data / "ext").glob("*.protected"))


# --- beeminder --------------------------------------------------------------------------------

BEE_TOKEN = "beeminder-token-for-tests"
BEE = {"beeminderApiToken": BEE_TOKEN, "beeminderUsername": "me"}
GOALS = "www.beeminder.com/api/v1/users/me/goals"


def goal(slug, safebuf, delta, **changes):
    return {"slug": slug, "title": f"Title of {slug}", "pledge": 5, "baremin": "+1", "gunits": "km", "safebuf": safebuf, "losedate": time.time() + 7500, "rate": 1, "runits": "d",
            "delta": delta, "last_datapoint": {"value": 3.5, "timestamp": time.time()}, **changes}


def test_beeminder_goals(data):
    site = Site({f"GET {GOALS}": lambda query, *_: [goal("run", 0, 0.5), goal("читать", 9, 20, last_datapoint=None, pledge=None)] if query["auth_token"] == BEE_TOKEN else (404, {"errors": {"message": "x"}})})
    with drive(data, "beeminder", site, [BEE_TOKEN]) as port:
        for preferences, words in [({}, "Personal Auth Token Needed"), ({"beeminderApiToken": BEE_TOKEN}, "Beeminder Username Needed")]:
            session, view = port.open("beeminder", preferences=preferences)
            assert words in says(view) and "Open Settings" in names(view) and not site.calls
        session, view = port.open("beeminder", preferences={**BEE, "showDaysAboveLine": True})
        assert titles(view) == ["run", "читать"]
        first, second = notes(item(view, "run")), notes(item(view, "читать"))
        assert first[0] == "+1 km due" and first[1].startswith("0d2h") and first[2:] == ["1d delta", "🔴"] and second[1:] == ["9d", "21d delta", "🟢"], (first, second)
        assert (item(view, "run")["subtitle"], item(view, "run")["icon"]["source"]) == ("Pledged $5", "✓") and "icon" not in item(view, "читать")
        press(port, session, view, "Open Goal in Beeminder", "читать")
        assert opened(port) == ["https://www.beeminder.com/me/%D1%87%D0%B8%D1%82%D0%B0%D1%82%D1%8C"]
        view = press(port, session, view, "Pin Goal", "читать")
        assert titles(view) == ["читать", "run"] and notes(item(view, "читать"))[0] == "📌"
        view = recovers(port, session, view, site, "читать", "Pledged $5")
        assert titles(port.search(session, "title RUN")) == ["run"]
        view = press(port, session, port.search(session, ""), "Unpin Goal", "читать")
        assert titles(view) == ["run", "читать"]


def test_beeminder_datapoint_is_sent_once(data):
    site = Site({f"GET {GOALS}": [goal("run", 0, 0.5)], f"POST {GOALS}/run/datapoints.json": (503, "x")})
    sent = lambda: [dict(parse_qsl(call[3])) for call in site.calls if call[0].startswith("POST")]  # noqa: E731
    with drive(data, "beeminder", site, [BEE_TOKEN]) as port:
        session, view = port.open("beeminder", preferences=BEE)
        view = press(port, session, view, "Enter Datapoint", "run")
        assert fields(view)["dataPoint"]["placeholder"] == "Last datapoint: 3.5"
        for bad, words in [("", "A datapoint is needed"), ("two", "has to be a number"), ("NaN", "has to be a number")]:
            view = wrong(port, session, view, "Submit", words, **fill(view, dataPoint=bad, comment="c"))
        port.say["response"] = 0
        press(port, session, view, "Submit", **fill(view, dataPoint="2.5", comment="Утро 🙂"))
        question = made(port, "dialog.confirm")[0]["message"]
        assert "Goal: run" in question and "Value: 2.5" in question and "Утро 🙂" in question and not sent()
        port.say["response"] = 1
        view = wrong(port, session, view, "Submit", "No Confirmation", **fill(view, dataPoint="2.5", comment="Утро 🙂"))
        assert len(sent()) == 1, "an unclear datapoint was repeated"
        assert fields(view)["dataPoint"]["defaultValue"] == "2.5"
        # The user sends it again; Beeminder says that it is there already.
        site.table[f"POST {GOALS}/run/datapoints.json"] = (422, {"errors": "Duplicate datapoint"})
        view = press(port, session, view, "Submit", **fill(view, dataPoint="2.5", comment="Утро 🙂"))
        first, second = sent()
        assert "Datapoint submitted" in says(view) and first == second and len(first["requestid"]) == 32
        assert (first["auth_token"], first["value"], first["comment"]) == (BEE_TOKEN, "2.5", "Утро 🙂")
        assert all("auth_token" not in call[1] for call in site.calls if call[0].startswith("POST"))
        # The list looks again after a moment, because Beeminder needs one to count.
        site.table[f"GET {GOALS}"] = [goal("run", 4, 4)]
        assert "4d" in notes(item(wait_for(port, session, lambda view: "4d" in says(view)), "run"))
        # The next datapoint has a number of its own.
        site.table[f"POST {GOALS}/run/datapoints.json"] = {"id": "1"}
        view = press(port, session, wait_or_draw(port, session), "Enter Datapoint", "run")
        press(port, session, view, "Submit", **fill(view, dataPoint="1", comment=""))
        assert len(sent()) == 3 and sent()[2]["requestid"] != first["requestid"]


def wait_or_draw(port, session):
    """The view as it is now."""
    return port.search(session, "")


# --- bibmanager -------------------------------------------------------------------------------

BIB_MANAGER = '''
import json, os, types
from . import utils
HOME = os.path.dirname(__file__)
def load():
    print("Loading the database")
    if os.path.exists(os.path.join(HOME, "broken")):
        raise ValueError("The database is damaged")
    with open(os.path.join(HOME, "papers.json"), encoding="utf-8") as file:
        papers = json.load(file)
    for paper in papers:
        paper["authors"] = [types.SimpleNamespace(**author) for author in paper["authors"]] or None
    return [types.SimpleNamespace(**paper) for paper in papers]
def find(key=None):
    return next((paper for paper in load() if paper.key == key), None)
'''
BIB_PDF = '''
import json, os
from . import utils
HOME = os.path.dirname(__file__)
def fetch(bibcode, filename=None, replace=None):
    assert replace is False
    path = os.path.join(HOME, "papers.json")
    with open(path, encoding="utf-8") as file:
        papers = json.load(file)
    for paper in papers:
        if paper["bibcode"] == bibcode and bibcode != "gone":
            paper["pdf"] = "new.pdf"
    with open(path, "w", encoding="utf-8") as file:
        json.dump(papers, file)
    with open(utils.BM_PDF() + "new.pdf", "w") as file:
        file.write("pdf")
'''
BIB_UTILS = '''
import os
def BM_PDF():
    return os.path.join(os.path.dirname(__file__), "pdf", "")
def purify(name):
    return name.lower()
def get_authors(authors):
    return " and ".join(f"{author.last}, {author.first}" for author in authors)
def get_fields(content):
    yield "key"
    for line in content.splitlines():
        if " = " in line:
            name, value = line.split(" = ", 1)
            yield name.strip(), value.strip("{},"), None
'''


def paper(key, title, **values):
    return {"key": key, "title": title, "adsurl": f"https://ui.adsabs.harvard.edu/abs/{key}", "bibcode": f"code-{key}", "year": 2001, "month": 3, "tags": ["deep sky"],
            "content": f"@ARTICLE{{{key},\n title = {{{title}}},\n keywords = {{Comets, Moon}},\n}}", "authors": [{"first": "A.", "last": "Smith"}], "pdf": None, **values}


def test_bibmanager(data):
    package = data / "modules" / "bibmanager"
    (package / "pdf").mkdir(parents=True)
    for name, source in [("__init__", ""), ("bib_manager", BIB_MANAGER), ("pdf_manager", BIB_PDF), ("utils", BIB_UTILS)]:
        (package / f"{name}.py").write_text(source, encoding="utf-8")
    papers = [paper("Smith2001", "On comets", pdf="old.pdf"), paper("Иванов2005", "Звёзды 🙂", year=2005, tags=[], authors=[{"first": "И.", "last": "Иванов"}]),
              paper("Gone", None, bibcode="gone", adsurl=None, year=None, month=None, authors=[]), paper("Nocode", "No code", bibcode=None)]
    (package / "papers.json").write_text(json.dumps(papers), encoding="utf-8")
    settings, env = {"python": sys.executable}, {"PYTHONPATH": str(package.parent), "PYTHONDONTWRITEBYTECODE": "1"}
    with drive(data, "bibmanager", env=env) as port:
        session, view = port.open("index", preferences={"python": ""})
        assert "Python Needed" in says(view)
        session, view = port.open("index", preferences={"python": str(data / "no-python")})
        assert "Python Was Not Found" in says(view) and "Open Settings" in names(view)
        session, view = port.open("index", preferences=settings)
        assert titles(view) == ["Smith2001", "Иванов2005", "Gone", "Nocode"], says(view)
        assert "March 2001" in says(view) and "Smith, A\\\\." in says(view)
        assert titles(port.search(session, "комет")) == [] and titles(port.search(session, "comets smith 2001")) == ["Smith2001", "Nocode"]
        assert titles(port.search(session, ".deep+sky smith2001")) == ["Smith2001"]
        view = port.search(session, "")
        view = wrong(port, session, view, "Open PDF", "PDF Not Found", "Smith2001")
        (package / "pdf" / "old.pdf").write_text("pdf")
        press(port, session, view, "Open PDF", "Smith2001")
        assert Path(opened(port)[-1]) == package / "pdf" / "old.pdf"
        press(port, session, view, "Open ADS Link in Browser", "Smith2001")
        assert opened(port)[-1] == "https://ui.adsabs.harvard.edu/abs/Smith2001"
        press(port, session, view, "Copy bibtex", "Иванов2005")
        assert copied(port) == papers[1]["content"]
        press(port, session, view, "Paste bibkey", "Иванов2005")
        assert made(port, "clipboard.pasteText") == [{"text": "Иванов2005"}]
        view = press(port, session, view, "Download PDF", "Иванов2005")
        assert "PDF downloaded" in says(view)
        press(port, session, view, "Open PDF", "Иванов2005")
        assert Path(opened(port)[-1]).name == "new.pdf"
        view = wrong(port, session, view, "Download PDF", "No PDF was found", "Gone")
        view = wrong(port, session, view, "Download PDF", "no ADS bibcode", "Nocode")
        (package / "broken").write_text("")
        view = press(port, session, view, "Refresh")
        assert "The database is damaged" in says(view)
        (package / "broken").unlink()
        assert len(titles(press(port, session, view, "Refresh"))) == 4
    with drive(data, "bibmanager", env={"PYTHONPATH": str(data)}) as port:
        session, view = port.open("index", preferences=settings)
        assert "Bibmanager Was Not Found" in says(view)
        press(port, session, view, "Open the Page of Bibmanager")
        assert opened(port) == ["https://bibmanager.readthedocs.io/"]


# --- mail-to-self -----------------------------------------------------------------------------

PASSWORD = "pass-Слово-7"

# The certificate of the lane productivity-07, made for tests, for 127.0.0.1. Nothing but a test build with the variable below trusts it.
CERTIFICATE = (
    "MIIBPDCB46ADAgECAgQBAgMEMAoGCCqGSM49BAMCMBsxGTAXBgNVBAMTEHRlemJhciB0ZXN0IG9ubHkwIBcNMjAwMTAxMDAwMDAwWhgPMjEyMDAxMDEwMDAwMDBaMBsxGTAX"
    "BgNVBAMTEHRlemJhciB0ZXN0IG9ubHkwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQsqKUXyR+dXjyF/+B2sKz8abi+8iO6CZPlq+amJ/FUiJP8upyDtlOFIvZ0SHMKDz30"
    "C3SlHk09A5LT+DfvaDLmoxMwETAPBgNVHREECDAGhwR/AAABMAoGCCqGSM49BAMCA0gAMEUCIHnhtynhQqPOg4s+2w1jHQAjT0E+ObxxhbVFZ6QEpNhXAiEArskl5siwW+iC"
    "YgScGa7bb4V/2etcPLuhejRWSywskbo=")
CERTIFICATE_KEY = (
    "MIGiAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBHkwdwIBAQQgWSxKlGI8oUqp7HCG89x5ioWammEHL4MzyPeR+mlz1OugCgYIKoZIzj0DAQehRANCAAQsqKUXyR+dXjyF/+B2"
    "sKz8abi+8iO6CZPlq+amJ/FUiJP8upyDtlOFIvZ0SHMKDz30C3SlHk09A5LT+DfvaDLmoA0wCwYDVR0PMQQDAgCA")


class MailServer:
    """A mail server on this computer. `mails` holds the envelope and the text of every mail."""

    def __init__(self, folder, security="ssl", auth="LOGIN PLAIN"):
        self.security, self.auth = security, auth
        self.refuse, self.drop, self.commands, self.mails, self.logins = "", False, [], [], []
        pem = folder / "server.pem"
        lines = "\n".join(CERTIFICATE_KEY[at:at + 64] for at in range(0, len(CERTIFICATE_KEY), 64))
        pem.write_text(f"-----BEGIN PRIVATE KEY-----\n{lines}\n-----END PRIVATE KEY-----\n{ssl.DER_cert_to_PEM_cert(b64decode(CERTIFICATE))}")
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.load_cert_chain(pem)

    def __enter__(self):
        self.socket = socket.create_server(("127.0.0.1", 0))
        self.port = self.socket.getsockname()[1]
        Thread(target=self.accept, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.socket.close()

    def accept(self):
        while True:
            try:
                connection, _ = self.socket.accept()
            except OSError:
                return
            Thread(target=self.quietly, args=[connection], daemon=True).start()

    def quietly(self, connection):
        try:
            connection.settimeout(20)
            self.talk(connection)
        except OSError:
            pass
        finally:
            connection.close()

    def talk(self, connection):
        if self.security == "ssl":
            connection = self.tls.wrap_socket(connection, server_side=True)
        lines = connection.makefile("rb")

        def answer(text):
            connection.sendall(text.encode() + b"\r\n")

        answer("220 test server")
        encrypted, mail = self.security == "ssl", {}
        while line := lines.readline():
            line = line.decode().strip()
            command = line.split(" ")[0].upper()
            self.commands.append(line)
            if command == "EHLO":
                offers = ["test"] + (["STARTTLS"] if self.security == "starttls" and not encrypted else []) + [f"AUTH {self.auth}", "8BITMIME"]
                for offer in offers[:-1]:
                    answer(f"250-{offer}")
                answer(f"250 {offers[-1]}")
            elif command == "STARTTLS":
                answer("220 go on")
                connection = self.tls.wrap_socket(connection, server_side=True)
                lines, encrypted = connection.makefile("rb"), True
            elif command == "AUTH":
                if line.startswith("AUTH PLAIN"):
                    _, user, password = b64decode(line.split(" ")[2]).decode().split("\0")
                else:
                    answer("334 VXNlcm5hbWU6")
                    user = b64decode(lines.readline()).decode()
                    answer("334 UGFzc3dvcmQ6")
                    password = b64decode(lines.readline()).decode()
                self.logins.append((user, encrypted))
                # Some servers repeat what they were sent.
                answer("235 welcome" if (user, password) == ("user", PASSWORD) else f"535 wrong password {password}")
            elif command == "MAIL":
                mail = {"from": line.split("<")[1].split(">")[0]}
                answer("250 ok")
            elif command == "RCPT":
                mail["to"] = line.split("<")[1].split(">")[0]
                answer("550 unknown reader" if self.refuse == "rcpt" else "250 ok")
            elif command == "DATA":
                answer("354 go on")
                text = b""
                while (part := lines.readline()) not in (b".\r\n", b""):
                    text += part
                self.mails.append({**mail, "text": text})
                if self.drop:
                    return
                answer("552 too large" if self.refuse == "data" else "250 queued")
            elif command == "QUIT":
                answer("221 bye")
                return
            else:
                answer("250 ok")


def mail_settings(server, **changes):
    return {"smtpHost": "127.0.0.1", "smtpPort": str(server.port), "encryption": "ssl_tls", "smtpUsername": "user", "smtpPassword": PASSWORD, "senderEmail": "me@mail.example",
            "recipientList": "Inbox <inbox@mail.example>, idea@mail.example", **changes}


TRUSTED = {"TEZBAR_W17_MAIL_CERTIFICATE": CERTIFICATE}


def test_mail_goes_out_once(data):
    with MailServer(data) as server, drive(data, "mail-to-self", secrets=[PASSWORD, "wrong-Слово"], env=TRUSTED) as port:
        settings = mail_settings(server)
        session, view = port.open("send-mail", preferences=settings)
        assert fields(view)["recipient"]["defaultValue"] == "inbox@mail.example"
        values = {"recipient": "idea@mail.example", "subject": "Мост\r\nBcc: evil@x.example", "body": ".Первая\nвторая 🙂"}
        port.say["response"] = 0
        press(port, session, view, "Send Email", **fill(view, **values))
        question = made(port, "dialog.confirm")[0]["message"]
        assert "To: idea@mail.example" in question and "me@mail.example" in question and "Bcc" in question and not server.commands
        port.say["response"] = 1
        view = press(port, session, view, "Send Email", **fill(view, **values))
        assert "Sent" in says(view) and fields(view)["body"]["defaultValue"] == ""
        assert len(server.mails) == 1 and server.logins == [("user", True)]
        mail = server.mails[0]
        message = message_from_bytes(mail["text"], policy=policy.default)
        assert (mail["from"], mail["to"], message["To"], message["From"]) == ("me@mail.example", "idea@mail.example", "idea@mail.example", "Mail to Self <me@mail.example>")
        assert message["Subject"] == "Мост Bcc: evil@x.example" and message["Bcc"] is None
        assert message.get_content().replace("\r\n", "\n").rstrip("\n") == ".Первая\nвторая 🙂"
        # The last recipient is chosen again.
        session, view = port.open("send-mail", preferences=settings)
        assert fields(view)["recipient"]["defaultValue"] == "idea@mail.example"

        values = {"recipient": "inbox@mail.example", "subject": "", "body": "x"}
        server.refuse = "rcpt"
        view = wrong(port, session, view, "Send Email", "unknown reader", **fill(view, **values))
        assert fields(view)["body"]["defaultValue"] == "x" and len(server.mails) == 1
        server.refuse, server.drop = "", True
        view = wrong(port, session, view, "Send Email", "may have been sent", **fill(view, **values))
        assert len(server.mails) == 2, "an unclear mail was repeated"
        server.drop = False
        press(port, session, view, "Send Email", **fill(view, **values))
        assert len(server.mails) == 3 and message_from_bytes(server.mails[2]["text"], policy=policy.default)["Subject"] == "(no subject)"

        session, view = port.open("send-mail", preferences={**settings, "smtpPassword": "wrong-Слово", "recipientList": "me@mail.example"})
        assert "recipient" not in fields(view)
        wrong(port, session, view, "Send Email", "Sign-In Refused", **fill(view, subject="a", body="b"))
        for changes, words in [({"smtpHost": ""}, "Mail Server Needed"), ({"encryption": "none"}, "Encryption Needed"), ({"senderEmail": "me"}, "Check the Sender Email"), ({"recipientList": "me@x.example>\r\nDATA"}, "Check the Recipients")]:
            session, view = port.open("send-mail", preferences={**settings, **changes})
            assert words in says(view) and "Open Settings" in names(view)
        assert len(server.mails) == 3


def test_mail_is_always_encrypted(data):
    with MailServer(data, "starttls", "LOGIN") as server, drive(data, "mail-to-self", secrets=[PASSWORD], env=TRUSTED) as port:
        session, view = port.open("send-mail", preferences=mail_settings(server, encryption="starttls"))
        press(port, session, view, "Send Email", **fill(view, recipient="inbox@mail.example", subject="a", body="b"))
        assert len(server.mails) == 1 and server.logins == [("user", True)]
    with MailServer(data, "none") as server, drive(data, "mail-to-self", secrets=[PASSWORD], env=TRUSTED) as port:
        session, view = port.open("send-mail", preferences=mail_settings(server, encryption="starttls"))
        wrong(port, session, view, "Send Email", "No Encryption", **fill(view, recipient="inbox@mail.example", subject="a", body="b"))
        assert not server.logins and not server.mails
    # A certificate that nobody vouches for: the password stays here.
    for security, encryption in (("ssl", "ssl_tls"), ("starttls", "starttls")):
        with MailServer(data, security) as server, drive(data, "mail-to-self", secrets=[PASSWORD]) as port:
            session, view = port.open("send-mail", preferences=mail_settings(server, encryption=encryption))
            wrong(port, session, view, "Send Email", "No Secure Connection", **fill(view, recipient="inbox@mail.example", subject="a", body="b"))
            assert not server.logins and not server.mails


# --- heptabase --------------------------------------------------------------------------------

HEPTA = "api.heptabase.com"
SPACE = {"spaceId": "space-1"}


class HeptaSite(Site):
    """The sign-in and the tools of Heptabase. `tools` holds the text that every tool answers."""

    def __init__(self):
        super().__init__()
        self.tools, self.asked, self.issued, self.good, self.challenge, self.ended = {}, [], 0, None, "", False

    def secrets(self):
        return [f"{kind}-secret-{n}" for n in range(1, 6) for kind in ("access", "refresh")]

    def tokens(self):
        self.issued += 1
        self.good = f"access-secret-{self.issued}"
        return {"access_token": self.good, "refresh_token": f"refresh-secret-{self.issued}", "expires_in": 3600}

    def answer(self, key, query, body, headers):
        if key == f"GET {HEPTA}/.well-known/openid-configuration":
            place = f"https://{HEPTA}"
            return {"issuer": place, "authorization_endpoint": f"{place}/authorize", "token_endpoint": f"{place}/token", "registration_endpoint": f"{place}/register", "revocation_endpoint": f"{place}/revoke"}
        if key == f"POST {HEPTA}/register":
            about = json.loads(body)
            assert about["client_name"] == "Tezbar" and about["redirect_uris"][0].startswith("http://127.0.0.1:")
            return 201, {"client_id": "client-1"}
        if key == f"POST {HEPTA}/revoke":
            self.good = None
            return {}
        if key == f"POST {HEPTA}/token":
            form = dict(parse_qsl(body))
            assert form["client_id"] == "client-1"
            if form["grant_type"] == "authorization_code":
                assert form["code"] == "4/code" and urlsafe_b64encode(sha256(form["code_verifier"].encode()).digest()).decode().rstrip("=") == self.challenge
                return self.tokens()
            if self.ended or form["refresh_token"] != f"refresh-secret-{self.issued}":
                return 400, {"error": "invalid_grant"}
            return self.tokens()
        if key == f"POST {HEPTA}/mcp":
            if not self.good or headers.get("authorization") != f"Bearer {self.good}":
                return 401, {"error": "invalid_token"}
            call = json.loads(body)["params"]
            self.asked.append((call["name"], call["arguments"]))
            answer = self.tools.get(call["name"], "")
            if isinstance(answer, tuple):
                return answer
            result = {"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": answer}]}}
            return 200, f"event: message\ndata: {json.dumps(result)}\n\n", {"Content-Type": "text/event-stream"}
        return None

    def sent(self, tool):
        return [arguments for name, arguments in self.asked if name == tool]


def visit(address):
    """What the browser does; a proxy of this computer has no part in it."""
    return build_opener(ProxyHandler({})).open(address, timeout=10).read().decode()


def sign_in(port, session, view, site):
    view = press(port, session, view, "Sign In with Heptabase")
    assert "Continue in your browser" in says(view)
    target = urlsplit(opened(port)[-1])
    asked = {name: value[0] for name, value in parse_qs(target.query).items()}
    assert (target.netloc, asked["client_id"], asked["prompt"], asked["code_challenge_method"]) == (HEPTA, "client-1", "consent", "S256")
    site.challenge = asked["code_challenge"]
    try:
        visit(f"{asked['redirect_uri']}?state=wrong&code=x")
        raise AssertionError("an answer with another state was taken")
    except HTTPError as error:
        assert error.code == 404
    assert "go back to Tezbar" in visit(f"{asked['redirect_uri']}?state={asked['state']}&code=4%2Fcode&iss=https%3A%2F%2F{HEPTA}")
    view = wait_for(port, session, lambda view: "Continue in your browser" not in says(view))
    assert made(port, "window.suppressBlur")[-1] == {"suppress": False}
    return view


def test_heptabase_sign_in(data):
    site = HeptaSite()
    with drive(data, "heptabase", site, site.secrets()) as port:
        # The text of the argument waits for the sign-in and is written once.
        session, view = port.open("append-to-journal", arguments={"content": "Мысль 🙂"})
        assert "Sign In to Heptabase" in says(view) and not site.calls
        view = press(port, session, view, "Sign In with Heptabase")
        view = press(port, session, view, "Cancel Sign-In")
        assert made(port, "window.suppressBlur") == [{"suppress": True}, {"suppress": False}]
        view = sign_in(port, session, view, site)
        assert "Added to today's journal" in says(view) and "Мысль 🙂" in says(view)
        assert site.sent("append_to_journal") == [{"content": "Мысль 🙂"}]
        port.refresh(session)
        view = press(port, session, view, "Add More")
        assert view["root"]["type"] == "Form" and len(site.asked) == 1
        # A closed window ends the wait, and a token that has run out is renewed without a question.
    with drive(data, "heptabase", site, site.secrets()) as port:
        site.good = "revoked"
        session, view = port.open("append-to-journal")
        view = press(port, session, view, "Add to Journal", **fill(view, content="one\n\ntwo"))
        assert "Added to the journal" in says(view) and site.issued == 2 and len(site.sent("append_to_journal")) == 2
        port.say["response"] = 0
        press(port, session, view, "Sign Out of Heptabase")
        assert site.good
        port.say["response"] = 1
        view = press(port, session, view, "Sign Out of Heptabase")
        assert "Signed out" in says(view) and "Sign In with Heptabase" in names(view) and site.good is None
        view = sign_in(port, session, view, site)
        # The service ended the access for good.
        site.good, site.ended = None, True
        view = wrong(port, session, view, "Add to Journal", "Sign In to Heptabase", **fill(view, content="kept"))
        site.ended = False
        view = sign_in(port, session, view, site)
        assert fields(view)["content"]["defaultValue"] == "kept"
        site.good, site.ended = None, True
        session, view = port.open("create-heptabase-card")
        view = quiet(press, port, session, view, "Save Card", **fill(view, content="x"))
        press(port, session, view, "Sign In with Heptabase")
        port.dispose(session)
        assert made(port, "window.suppressBlur")[-1] == {"suppress": False}
    assert not list((data / "ext").glob("*.protected"))


def test_heptabase_writes_once(data):
    site = HeptaSite()
    with drive(data, "heptabase", site, site.secrets(), clipboard_read={"text": "из буфера"}) as port:
        session, view = port.open("create-heptabase-card")
        view = sign_in(port, session, view, site)
        view = wrong(port, session, view, "Save Card", "A text is needed", **fill(view, content=" "))
        view = press(port, session, view, "Add Text from Clipboard", **fill(view, content="Заголовок"))
        assert fields(view)["content"]["defaultValue"] == "Заголовок\n\nиз буфера" and not site.asked
        site.tools["save_to_note_card"] = (503, "x")
        view = wrong(port, session, view, "Save Card", "No Confirmation", **fill(view, content="Заголовок\n\nиз буфера"))
        assert len(site.asked) == 1, "an unclear change was repeated"
        site.tools["save_to_note_card"] = "Saved"
        view = press(port, session, view, "Save Card", **fill(view, content="Заголовок\n\nиз буфера"))
        assert "Card created" in says(view) and site.sent("save_to_note_card")[-1] == {"content": "# Заголовок\n\nиз буфера"}
        assert fields(view)["content"]["defaultValue"] == ""
        # An unclear end of the text from the argument: nothing is sent again by itself.
        site.tools["append_to_journal"] = (503, "x")
        session, view = port.open("append-to-journal", arguments={"content": "once"})
        assert "No Confirmation" in says(view) and "Edit the Text" in names(view)
        view = press(port, session, view, "Refresh")
        assert fields(view)["content"]["defaultValue"] == "once" and len(site.sent("append_to_journal")) == 1


def test_heptabase_search(data):
    site = HeptaSite()
    site.tools["semantic_search_objects"] = '<card id="c1" title="Мост &amp; река"><chunk>Text of it</chunk></card><pdfCard id="p1" title="Paper"/><highlightElement id="h1">Marked words</highlightElement>'
    site.tools["get_object"] = '<card id="c1" title="Мост &amp; река"><chunk># Мост\n\nWhole **text**</chunk></card>'
    site.tools["get_pdf_pages"] = '<pdfCard id="p1" title="Paper" totalPages=12><chunk page="1">First page</chunk></pdfCard>'
    with drive(data, "heptabase", site, site.secrets()) as port:
        session, view = port.open("search-heptabase", preferences=SPACE)
        view = sign_in(port, session, view, site)
        assert "Search Your Knowledge Base" in says(view) and not site.asked
        view = port.search(session, "мост, река,,x,y")
        assert site.asked[-1] == ("semantic_search_objects", {"queries": ["мост", "река", "x"], "resultObjectTypes": []})
        assert titles(view) == ["Мост & река", "Paper", "Marked words"]
        press(port, session, view, "Open in Heptabase", "Мост & река")
        assert opened(port)[-1] == "https://app.heptabase.com/space-1/card/c1"
        view = choose(port, session, view, "card")
        assert site.asked[-1][1]["resultObjectTypes"] == ["card"]
        card = press(port, session, view, "View Full Content", "Мост & река")
        assert "Whole **text**" in markdown(card) and site.asked[-1] == ("get_object", {"objectId": "c1", "objectType": "card"})
        press(port, session, card, "Copy Content")
        assert "Whole **text**" in copied(port)
        near = press(port, session, card, "Find Similar Notes")
        assert near["root"]["props"]["searchText"] == "Мост & река"
        view = back(port, session, back(port, session, near))
        pdf = press(port, session, view, "View PDF Text", "Paper")
        assert "First page" in markdown(pdf) and facts(pdf) == {"Pages": "1 – 10", "Total Pages": "12"}
        pdf = press(port, session, pdf, "Next 10 Pages")
        assert site.asked[-1][1] == {"pdfCardId": "p1", "startPageNumber": 11, "endPageNumber": 20} and "Next 10 Pages" not in names(pdf)
        site.tools["get_pdf_pages"] = '<pdfCard id="p1" title="Paper">The PDF is not parsed yet</pdfCard>'
        pdf = press(port, session, pdf, "Previous 10 Pages")
        assert "has not read this PDF yet" in markdown(pdf)
        view = back(port, session, pdf)
        for down, words in [((503, "x"), "Service Trouble"), ((429, "x"), "Too Many Requests"), ((200, "<html>"), "Unexpected Answer")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view) and view["root"]["props"]["searchText"] == "мост, река,,x,y" and "searchBarAccessory" in view["root"]["props"], says(view)
        site.down = None
        site.tools["semantic_search_objects"] = ""
        assert "No Results Found" in says(press(port, session, view, "Refresh"))
        # The type is remembered.
        session, view = port.open("search-heptabase")
        port.search(session, "x")
        assert site.asked[-1][1]["resultObjectTypes"] == ["card"]


def test_heptabase_whiteboards(data):
    site = HeptaSite()
    site.tools["search_whiteboards"] = json.dumps([{"id": "w1", "name": "Доска", "description": "Ideas"}])
    site.tools["get_whiteboard_with_objects"] = ('<whiteboard id="w1" name="Доска"><card id="c1" title="Card"><chunk>words</chunk></card><section id="s1" title="Part"/>'
                                                 '<textElement id="t1">Free text</textElement><videoCard id="v1" title="Film"/></whiteboard>')
    site.tools["get_object"] = '<videoCard id="v1" title="Film"><chunk>Transcript</chunk></videoCard>'
    with drive(data, "heptabase", site, site.secrets()) as port:
        session, view = port.open("search-whiteboards", preferences=SPACE)
        view = sign_in(port, session, view, site)
        view = port.search(session, "доска")
        assert titles(view) == ["Доска"] and site.asked == [("search_whiteboards", {"keywords": ["доска"]})]
        press(port, session, view, "Open in Heptabase", "Доска")
        assert opened(port)[-1] == "https://app.heptabase.com/space-1/whiteboard/w1"
        board = press(port, session, view, "View Whiteboard Objects", "Доска")
        assert titles(board, "List.Section") == ["Sections", "Cards", "Text Elements", "Media"] and titles(board) == ["Part", "Card", "Free text", "Film"]
        press(port, session, board, "Copy Content", "Free text")
        assert copied(port) == "Free text"
        film = press(port, session, board, "View Media", "Film")
        assert "Transcript" in markdown(film) and site.asked[-1][1] == {"objectId": "v1", "objectType": "videoCard"}
        board = back(port, session, film)
        assert titles(port.search(session, "WORDS")) == ["Card"]
        site.tools["get_whiteboard_with_objects"] = "Nothing in tags"
        board = press(port, session, port.search(session, ""), "Refresh")
        assert "Nothing in tags" in markdown(board)
        assert titles(back(port, session, board)) == ["Доска"]


def test_heptabase_journals(data):
    site = HeptaSite()
    site.tools["get_journal_range"] = '<journal id="j1" title="2026-01-02">Утро 🙂</journal><journal id="j2" title="2026-01-03"></journal>'
    with drive(data, "heptabase", site, site.secrets()) as port:
        session, view = port.open("get-journal-range", preferences=SPACE)
        view = sign_in(port, session, view, site)
        assert (fields(view)["startDate"]["defaultValue"], fields(view)["endDate"]["defaultValue"]) == (day(-7), day())
        for start, end, words in [("soon", day(), "Write the day as"), (day(), day(-1), "after the start"), (day(-93), day(), "at most 92 days")]:
            view = wrong(port, session, view, "Get Journals", words, **fill(view, startDate=start, endDate=end))
        assert not site.asked
        view = press(port, session, view, "Get Journals", **fill(view, startDate="yesterday", endDate=day()))
        assert site.asked == [("get_journal_range", {"startDate": day(-1), "endDate": day()})]
        assert titles(view) == ["2026-01-02", "2026-01-03"] and item(view, "2026-01-03")["subtitle"] == "Empty journal"
        assert titles(port.search(session, "утро")) == ["2026-01-02"]
        entry = press(port, session, port.search(session, ""), "View Full Entry", "2026-01-02")
        assert markdown(entry) == "Утро 🙂"
        assert "startDate" in fields(back(port, session, back(port, session, entry)))

        session, view = port.open("review-journals")
        review = press(port, session, view, "Start Review", "Last 30 Days")
        assert site.asked[-1][1] == {"startDate": day(-30), "endDate": day()} and "## 2026-01-02\n\nУтро 🙂" in markdown(review)
        press(port, session, review, "Copy All for AI")
        assert copied(port) == markdown(review)
        site.down = (503, "x")
        review = press(port, session, review, "Refresh")
        assert "Service Trouble" in says(review)
        site.down = None
        review = press(port, session, review, "Refresh")
        view = back(port, session, review)
        form = press(port, session, view, "Select Dates", "Custom Date Range")
        review = press(port, session, form, "Start Review", **fill(form, startDate="2026-01-01", endDate="2026-01-31"))
        assert site.asked[-1][1] == {"startDate": "2026-01-01", "endDate": "2026-01-31"} and "Утро 🙂" in markdown(review)


# --- tasknotes --------------------------------------------------------------------------------

def vault(folder):
    folder.mkdir(parents=True)
    (folder / "Plain.md").write_text("no task", encoding="utf-8")
    return folder


def note(folder, name, **properties):
    lines = "".join(f"{key}: {value}\n" for key, value in {"tags": "[task]", **properties}.items())
    (folder / f"{name}.md").write_bytes(f"---\n{lines}---\nТекст заметки  \n".encode())
    return folder / f"{name}.md"


def test_tasknotes_quick_add(data):
    place = vault(data / "Мой & Vault")
    settings = {"vaultPath": str(place)}
    with drive(data, "tasknotes") as port:
        port.open("quick-add-task", arguments={"text": "x"}, error="Vault Needed")
        port.open("quick-add-task", arguments={"text": "x"}, preferences={"vaultPath": str(place / "nowhere")}, error="Vault Not Found")
        port.open("quick-add-task", arguments={"text": " "}, preferences=settings, error="Nothing to Add")
        _, reply = port.open("quick-add-task", arguments={"text": "Позвонить Ане by tomorrow #work @calls high priority -- Ask: why?"}, preferences=settings)
        assert "Created task: Позвонить Ане" in says(reply)
        written = list((place / "TaskNotes" / "Tasks").iterdir())
        assert [path.name for path in written] == ["Позвонить Ане.md"]
        text = written[0].read_text(encoding="utf-8")
        assert text.startswith("---\nstatus: open\n") and text.endswith("---\nAsk: why?\n") and day(1) in text and "- work\n" in text and "- calls\n" in text and "priority: high\n" in text, text
        port.open("quick-add-task", arguments={"text": "../../out: a/b?"}, preferences=settings)
        assert len(list((place / "TaskNotes" / "Tasks").iterdir())) == 2 and sorted(path.name for path in data.iterdir()) == ["ext", "Мой & Vault"]


def test_tasknotes_lists(data):
    place = vault(data / "My & Vault")
    late = note(place, "Старое 🙂", due=day(-2), priority="high")
    note(place, "Today", scheduled=day(), contexts="[home]")
    note(place, "Next", due=day(1))
    note(place, "Later", due=day(9))
    note(place, "Finished", status="done")
    note(place, "Other", tags="[else]")
    settings = {"vaultPath": str(place)}
    with drive(data, "tasknotes") as port:
        session, view = port.open("search-tasks", preferences=settings)
        assert titles(view) == ["Старое 🙂", "Next", "Later", "Today", "Finished"] and titles(view, "List.Section") == ["Open", "Completed"], titles(view)
        assert titles(port.search(session, "@home")) == ["Today"]
        view = port.search(session, "")
        press(port, session, view, "Open in Obsidian", "Старое 🙂")
        assert opened(port) == ["obsidian://open?vault=My%20%26%20Vault&file=%D0%A1%D1%82%D0%B0%D1%80%D0%BE%D0%B5%20%F0%9F%99%82"]
        press(port, session, view, "Show in Folder", "Старое 🙂")
        assert Path(made(port, "shell.reveal")[0]["path"]) == late
        press(port, session, view, "Open Markdown File", "Старое 🙂")
        assert Path(opened(port)[-1]) == late
        press(port, session, view, "Copy Markdown Link", "Старое 🙂")
        assert copied(port) == "[[Старое 🙂]]"
        view = press(port, session, view, "Complete Task", "Старое 🙂")
        text = late.read_bytes().decode()
        assert "Task completed" in says(view) and titles(view)[0] == "Next" and "Reopen Task" in names(view)
        assert text.endswith("---\nТекст заметки  \n") and "status: done\n" in text and f"completedDate: {day()}\n" in text and f"due: {day(-2)}\n" in text, text
        view = press(port, session, view, "Reopen Task", "Старое 🙂")
        assert "completedDate" not in late.read_text(encoding="utf-8")
        port.say["response"] = 0
        press(port, session, view, "Delete Task", "Finished")
        assert (place / "Finished.md").exists()
        port.say["response"] = 1
        view = press(port, session, view, "Delete Task", "Finished")
        assert "Task moved to the trash" in says(view) and not (place / "Finished.md").exists() and "Finished" not in titles(view)
        late.unlink()
        view = wrong(port, session, view, "Complete Task", "not there any more", "Старое 🙂")
        assert "Старое 🙂" not in titles(press(port, session, view, "Refresh"))

        late = note(place, "Old", due=day(-2))
        session, view = port.open("show-agenda", preferences=settings)
        assert titles(view, "List.Section") == ["Overdue", "Today", "Tomorrow", "Upcoming"] and titles(view) == ["Old", "Today", "Next", "Later"]
        assert notes(item(view, "Today")) == [f"Scheduled {day()}"] and notes(item(view, "Old")) == [f"Due {day(-2)}"]
        view = press(port, session, view, "Complete Task", "Old")
        assert titles(view) == ["Today", "Next", "Later"]
        place.rename(data / "moved")
        view = press(port, session, view, "Refresh")
        assert "Vault Not Found" in says(view) and "Open Settings" in names(view)
        (data / "moved").rename(place)
        assert titles(press(port, session, view, "Refresh")) == ["Today", "Next", "Later"]


def test_tasknotes_form_and_vaults(data):
    home, work = vault(data / "Vaults" / "Home"), vault(data / "Vaults" / "Работа")
    plugin = work / ".obsidian" / "plugins" / "tasknotes"
    plugin.mkdir(parents=True)
    (plugin / "data.json").write_text(json.dumps({"tasksFolder": "Дела", "taskTag": "todo", "defaultTaskStatus": "new"}), encoding="utf-8")
    settings = {"vaultPath": str(data / "Vaults"), "vaultMode": "multiple"}
    with drive(data, "tasknotes") as port:
        port.open("quick-add-task", arguments={"text": "x"}, preferences=settings, error="No Vault Chosen")
        session, view = port.open("switch-default-vault", preferences=settings)
        assert titles(view) == ["Home", "Работа"]
        view = press(port, session, view, "Set as Default Vault", "Работа")
        assert "Default vault updated" in says(view) and notes(item(view, "Работа")) == ["Default"]
        port.open("quick-add-task", arguments={"text": "Отчёт"}, preferences=settings)
        assert "status: new\n" in (work / "Дела" / "Отчёт.md").read_text(encoding="utf-8")

        session, view = port.open("create-task", preferences=settings)
        assert fields(view)["vaultName"]["defaultValue"] == "Работа"
        view = wrong(port, session, view, "Create Task", "A title is needed", **fill(view, vaultName="Home", title="", due="never"))
        assert "error" in fields(view)["due"] and "error" in fields(view)["title"]
        values = {"vaultName": "Home", "title": "Plan: 2027?", "details": "Много\nстрок", "status": "in-progress", "priority": "low", "due": "2027-01-31", "scheduled": "tomorrow", "contexts": "a, @b", "projects": "Plain", "tags": "#x"}
        view = press(port, session, view, "Create Task", **fill(view, **values))
        text = (home / "TaskNotes" / "Tasks" / "Plan 2027.md").read_text(encoding="utf-8")
        assert "Task created" in markdown(view) and facts(view) == {"Note": "TaskNotes/Tasks/Plan 2027.md", "Vault": "Home", "Due": "2027-01-31", "Scheduled": day(1)}
        assert "in-progress" in text and "Plan: 2027?" in text and "[[Plain]]" in text and "- b\n" in text and "- x\n" in text and text.endswith("---\nМного\nстрок\n"), text
        press(port, session, view, "Open in Obsidian")
        assert opened(port) == ["obsidian://open?vault=Home&file=TaskNotes%2FTasks%2FPlan%202027"]
        press(port, session, view, "Show in Folder")
        view = press(port, session, view, "Create Another Task")
        assert fields(view)["title"]["defaultValue"] == ""
        session, view = port.open("search-tasks", preferences=settings)
        assert sorted(titles(view)) == ["Plan: 2027?", "Отчёт"] and "Работа" in notes(item(view, "Отчёт"))


if __name__ == "__main__":
    run(globals())
