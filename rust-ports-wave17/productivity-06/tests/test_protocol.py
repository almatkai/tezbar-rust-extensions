"""Protocol tests for the productivity-06 lane. Run through tools/verify.py.

Services answer from a local server that keeps what it was sent, so a test can count how often a
note or a page was really made. Nothing real is opened, copied, sent or changed.
"""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import functools
import json
from pathlib import Path
import re
import sys
from threading import Event
import time
import traceback
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, run, titles, web  # noqa: E402

BINS = sys.argv[1]


class Lost(Exception):
    """Raised by a pretend service: the connection breaks and the answer never arrives."""


def effects(more):
    names = ("shell.open", "shell.reveal", "settings.open", "clipboard.write", "clipboard.pasteText")
    known = {f"host.{name}": True for name in names}
    known["host.dialog.confirm"] = {"response": 1}
    known["host.clipboard.read"] = {"text": ""}
    return {**known, **more}


@contextmanager
def extension(slug, data, service=None, extra=None, env=None):
    """A running port. `service(method, host, path, query, headers, body)` answers its requests."""
    def answer(method, host, path, query, headers, body):
        query = {k: v[0] for k, v in parse_qs(query, keep_blank_values=True).items()}
        headers = {k.lower(): v for k, v in headers.items()}
        body = json.loads(body) if body else None
        return service(method, host, unquote(path), query, headers, body) if service else (500, "x")

    home = data / "home"
    home.mkdir(exist_ok=True)
    with web(answer) as (origin, _):
        env = {"TEZBAR_W17_HOME": str(home), **(env or {})}
        with Port(BINS, LANE, slug, data / "store", effects(extra or {}), origin, env) as port:
            yield port


def press(port, session, view, title, item=None, /, **values):
    return port.act(session, action(view, title, item), **values)


def named(view, title, kind="List.Item"):
    return next(item for item in items(view, kind) if item["title"] == title)


def names(view, item=None):
    return [a["title"] for a in view["actions"] if item is None or a["id"] in item["actionIds"]]


def again(port, session):
    """What is on screen now, drawn again without doing anything."""
    return port.act(session, "nothing")


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def choose(port, session, view, value):
    node = menu(view)
    assert value in [option["props"]["value"] for option in node["children"]]
    return port.act(session, node["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def said(view):
    """The message on a screen without rows, or the text of a page."""
    empty = items(view, "List.EmptyView")
    return f"{empty[0]['title']} | {empty[0]['description']}" if empty else view["root"]["props"].get("markdown", "")


def facts(view):
    kinds = ("Detail", "List.Item.Detail")
    return {n["title"]: n["text"] for kind in kinds for n in items(view, f"{kind}.Metadata.Label")}


def toast(reply):
    return " | ".join(e.get("title") or "" for e in reply.get("effects") or [])


def sent(port, method):
    return [params for name, params in port.calls if name == f"host.{method}"]


def filled(view, **values):
    """The values of the form on screen as the app sends them: the defaults, and what was entered.
    Fields are named without the number of the form, `page_name` for `page-name-3`."""
    form = {n["props"]["id"]: n["props"].get("defaultValue") for n in view["root"]["children"] if n["props"].get("id")}
    for name, value in values.items():
        fits = [key for key in form if key.rsplit("-", 1)[0] == name.replace("_", "-")]
        assert len(fits) == 1, (name, list(form))
        form[fits[0]] = value
    return form


def finished(port, session, view):
    """Waits until the work behind a live screen is over."""
    limit = time.time() + 40
    while "Stop" in names(view):
        assert time.time() < limit, view
        time.sleep(0.05)
        reply = port.refresh(session)
        view = reply if reply.get("root") else view
    return view


def located(test):
    """A failed check without a message says at least where it is."""
    @functools.wraps(test)
    def wrapped(data):
        try:
            test(data)
        except AssertionError as error:
            places = [f"{f.lineno}: {f.line}" for f in traceback.extract_tb(error.__traceback__) if f.filename == __file__]
            raise AssertionError(f"line {places[-1]} {error}") from error
    return wrapped


def stamp(minutes=0):
    return (datetime.now(timezone.utc) - timedelta(minutes=minutes)).strftime("%Y-%m-%dT%H:%M:%S.000Z")


# ---- Cron ----

class Sky:
    """Weather, place and holidays."""
    down = False

    def __call__(self, method, host, path, query, headers, body):
        if self.down:
            raise Lost
        if host == "wttr.in":
            return 200, "+7°C" if query["format"] == "%t" else "+7°C ←11km/h"
        if host == "ipapi.co":
            return 200, {"city": "Алматы", "country_code": "KZ"}
        assert (host, path) == ("date.nager.at", "/api/v3/PublicHolidays/2027/KZ"), (host, path)
        return 200, [{"date": "2027-01-01", "name": "New Year's Day"}, {"date": "2027-03-08", "name": "Women's Day"}]


def days(view):
    return [item["id"] for item in items(view, "Grid.Item") if item["id"].startswith("day-")]


@located
def test_cron_month(data):
    with extension("cron", data, Sky()) as port:
        session, view = port.open("index")
        root, today = view["root"], datetime.now()
        assert root["type"] == "Grid" and root["props"]["columns"] == 8 and f"day-{today:%Y-%m-}01" in days(view)
        assert any(item["id"].startswith("local-") for item in items(view, "Grid.Item"))
        limit = time.time() + 20
        while "+7°C" not in view["title"]:
            assert time.time() < limit, view["title"]
            time.sleep(0.1)
            reply = port.refresh(session)
            view = reply if reply.get("root") else view
        assert "Week" in view["title"] and str(today.year) in view["title"]
        view = port.search(session, "feb 2027")
        assert days(view)[0] == "day-2027-02-01" and len(days(view)) == 28
        assert not any(item["id"].startswith("local-") for item in items(view, "Grid.Item")), "the clock gives way to the search"
        view = press(port, session, view, "Previous Month")
        assert days(view)[0] == "day-2027-01-01"
        view = press(port, session, view, "Previous Month")
        assert days(view)[0] == "day-2026-12-01"
        view = press(port, session, view, "Next Year")
        assert days(view)[0] == "day-2027-12-01"
        view = choose(port, session, view, "1")
        assert days(view)[0] == "day-2027-01-01" and menu(view)["props"]["value"] == "1"
        first = next(item for item in items(view, "Grid.Item") if item["id"] == "day-2027-01-01")
        assert first["title"] == "Fri" and first["content"]["dark"].startswith("data:image/svg+xml;base64,")
        press(port, session, view, "Copy Date", first)
        assert sent(port, "clipboard.write")[-1]["text"] == "Friday 1, January 2027", "the form of the original"
        view = press(port, session, view, "Toggle Week")
        assert view["root"]["props"]["columns"] == 7
        view = press(port, session, view, "Toggle Weekdays")
        assert all(not item["title"] for item in items(view, "Grid.Item") if item["id"].startswith("day-"))
        press(port, session, view, "Open Settings")
        assert sent(port, "settings.open")
        small = items(view, "Grid.Item")[10]["content"]
        view = press(port, session, view, "Change Density")
        assert items(view, "Grid.Item")[10]["content"] != small
        port.dispose(session)
        session, view = port.open("index", preferences={"navTitle": "Mine", "weekFormat": "sunday", "enableTime": False, "monthDropdown": False})
        assert view["title"] == "Mine" and not view["root"]["props"].get("searchBarAccessory")
        kept = view["root"]["children"]
        session, other = port.open("index", preferences={"navTitle": "Mine", "weekFormat": "sunday", "enableTime": False, "monthDropdown": False, "monthViewMode": "comfortable"})
        assert kept != other["root"]["children"], "a new setting counts more than the density chosen before"


@located
def test_cron_day(data):
    sky = Sky()
    with extension("cron", data, sky) as port:
        session, view = port.open("index", preferences={"navWeather": False})
        view = port.search(session, "1 2027")
        first = next(item for item in items(view, "Grid.Item") if item["id"] == "day-2027-01-01")
        sky.down = True
        view = press(port, session, view, "Show Details", first)
        assert "holidays are not known" in said(view) and facts(view)["Location"] == "Unknown"
        sky.down = False
        view = press(port, session, view, "Try Again")
        assert "New Year's Day" in said(view) and "Women" not in said(view) and "Try Again" not in names(view)
        assert facts(view)["Location"] == "Алматы, KZ" and "11km/h" in facts(view)["Weather"]
        press(port, session, view, "Open in Google Calendar")
        assert "calendar.google.com/calendar/u/0/r/day/2027/1/1" in json.dumps(sent(port, "shell.open"))
        assert days(back(port, session, view))[0] == "day-2027-01-01"


@located
def test_cron_time(data):
    with extension("cron", data) as port:
        session, view = port.open("time", preferences={"enableTimeSecondary": "Delhi", "enableTimeSecondaryOffset": "4.5"})
        shown = titles(view, "Grid.Item")
        assert shown == ["Hours", "Minutes", "Seconds", "AM/PM"] * 2, shown
        assert [n["props"]["title"] for n in view["root"]["children"]] == ["Time", "Delhi"]
        limit = time.time() + 10
        while not (reply := port.refresh(session)).get("root"):
            assert time.time() < limit
            time.sleep(0.2)
        assert reply["root"] != view["root"]
        _, view = port.open("time", preferences={"enableTimeFormat": False, "enableTimeSeconds": False, "enableTimeTitle": False})
        assert titles(view, "Grid.Item") == ["Hours", "Minutes"]


# ---- Quick Web ----

CONFIGS = {"urlConfigs": {"Board": {"urlPattern": "https://e.org/${team}?tab=${tab}&q=$$", "args": ["tab", "team"]}, "Home": {"urlPattern": "https://e.org/", "args": []}},
           "argConfigs": {"tab": ["open", "done"], "team": ["Команда", "web"]}}


@located
def test_quick_web_from_nothing_to_an_open_page(data):
    with extension("quick-web", data) as port:
        session, view = port.open("index")
        assert "No URLs Yet" in said(view)
        session, view = port.open("edit_arg_list")
        view = press(port, session, view, "Add New Arg")
        save, form = action(view, "Save"), filled(view, text="team")
        view = port.act(session, save, **form)
        assert toast(view) == "Arg saved" and titles(view) == ["Add New Arg", "team"]
        assert titles(port.act(session, save, **form)) == ["Add New Arg", "team"], "a second press saves nothing"
        view = press(port, session, view, "Edit Arg", named(view, "team"))
        for value in ("web", "Команда"):
            view = press(port, session, view, "Add Arg Value")
            view = press(port, session, view, "Save", **filled(view, text=value))
        assert titles(view) == ["Add New Arg Value", "web", "Команда"]
        form = press(port, session, view, "Add Arg Value")
        press(port, session, form, "Save", error="already exists", **filled(form, text="web"))

        session, view = port.open("add_url")
        press(port, session, view, "Save URL Config", error="that arg is not chosen", **filled(view, name="Board", pattern="https://e.org/${team}?q=$$"))
        save, form = action(view, "Save URL Config"), filled(view, name="Board", pattern="https://e.org/${team}?q=$$", args=["team"])
        view = port.act(session, save, **form)
        assert toast(view) == "URL config saved"
        port.act(session, save, **form)
        press(port, session, view, "Save URL Config", error="already exists", **filled(view, name="Board", pattern="https://e.org/"))

        session, view = port.open("index", arguments={"customizedInput": "a b"})
        assert titles(view) == ["Board"]
        view = press(port, session, view, "Next")
        assert titles(port.search(session, "кома")) == ["Команда"]
        view = port.search(session, "")
        press(port, session, view, "Open in Browser", named(view, "web"))
        assert "https://e.org/web?q=a%2520b" in json.dumps(sent(port, "shell.open"))


@located
def test_quick_web_import_export_edit_delete(data):
    answer = {"response": 0}
    with extension("quick-web", data, extra={"host.dialog.confirm": lambda _: dict(answer)}) as port:
        session, view = port.open("import_configs")
        press(port, session, view, "Import Configs", error="not valid JSON", **filled(view, text="nope"))
        text = json.dumps(CONFIGS, ensure_ascii=False)
        press(port, session, view, "Import Configs", **filled(view, text=text))
        assert "No URLs Yet" in said(port.open("index")[1]), "Cancel changes nothing"
        answer["response"] = 1
        session, view = port.open("import_configs")
        assert toast(press(port, session, view, "Import Configs", **filled(view, text=text))) == "Imported 2 URLs and 2 args"
        session, view = port.open("export_configs")
        press(port, session, view, "Copy to Clipboard")
        copied = sent(port, "clipboard.write")[-1]["text"]
        assert json.loads(copied) == CONFIGS and copied.index("Board") < copied.index("Home")

        session, view = port.open("index", arguments={"customizedInput": ""})
        view = press(port, session, view, "Next", named(view, "Board"))
        view = press(port, session, view, "Next Arg", named(view, "done"))
        press(port, session, view, "Open in Browser", named(view, "web"))
        assert "https://e.org/web?tab=done&q=" in json.dumps(sent(port, "shell.open")[-1])

        session, view = port.open("edit_url_list")
        view = press(port, session, view, "Edit URL Config", named(view, "Home"))
        view = press(port, session, view, "Save URL Config", **filled(view, name="Start"))
        assert titles(view) == ["Board", "Start"]
        view = press(port, session, view, "Delete URL Config", named(view, "Board"))
        assert toast(view) == "Deleted" and titles(view) == ["Start"]
        session, view = port.open("edit_arg_list")
        view = press(port, session, view, "Rename Arg", named(view, "tab"))
        view = press(port, session, view, "Save", **filled(view, text="part"))
        view = press(port, session, view, "Delete Arg", named(view, "team"))
        assert titles(view) == ["Add New Arg", "part"]
        view = press(port, session, view, "Edit Arg")
        press(port, session, view, "Copy Arg Value", named(view, "open"))
        assert sent(port, "clipboard.write")[-1]["text"] == "open"
        view = press(port, session, view, "Delete Arg Value", named(view, "open"))
        assert titles(view) == ["Add New Arg Value", "done"]


# ---- RapidCap ----

@located
def test_rapidcap_cards(data):
    file, answer = data / "карты.json", {"response": 0}
    file.write_text("", encoding="utf-8")
    settings = {"dataFile": str(file)}
    cards = lambda: json.loads(file.read_text(encoding="utf-8"))  # noqa: E731
    with extension("rapidcap", data, extra={"host.dialog.confirm": lambda _: dict(answer)}) as port:
        assert "Choose a Data File" in said(port.open("create-card")[1])
        session, view = port.open("create-card", preferences=settings)
        press(port, session, view, "Create Card", error="Enter an answer", **filled(view, question="Кто?"))
        press(port, session, view, "Create Card", error="no spaces", **filled(view, question="Кто?", answer="a", tag="a b"))
        create, form = action(view, "Create Card"), filled(view, question="Кто?", answer="**Я**\nи ты", tag="люди")
        view = port.act(session, create, **form)
        assert toast(view) == "Card created"
        port.act(session, create, **form)
        assert cards() == [{"question": "Кто?", "answer": "**Я**\nи ты", "tag": "люди"}], "a second press adds nothing"

        # Another program adds a card with a field of its own.
        file.write_text(json.dumps([{"question": "Q", "answer": "A", "tag": "", "id": 7}, *cards()]), encoding="utf-8")
        session, view = port.open("view-all-cards", preferences=settings)
        assert titles(view) == ["Q", "Кто?", "Create Card"]
        assert titles(port.search(session, "люди")) == ["Кто?", "Create Card"]
        view = port.search(session, "")
        page = press(port, session, view, "View Card", named(view, "Кто?"))
        assert "**Я**" in said(page) and facts(page) == {"Tag": "люди"}
        view = back(port, session, page)
        form = press(port, session, view, "Edit Card", named(view, "Q"))
        view = press(port, session, form, "Update Card", **filled(form, answer="B"))
        assert toast(view) == "Card updated" and cards()[0] == {"question": "Q", "answer": "B", "tag": "", "id": 7}
        press(port, session, view, "Delete Card", named(view, "Q"))
        assert len(cards()) == 2, "Cancel deletes nothing"
        answer["response"] = 1
        view = press(port, session, view, "Delete Card", named(view, "Q"))
        assert toast(view) == "Card deleted" and [card["question"] for card in cards()] == ["Кто?"]

        file.write_text('{"other": 1}', encoding="utf-8")
        session, view = port.open("create-card", preferences=settings)
        assert "left as it is" in said(view) and file.read_text(encoding="utf-8") == '{"other": 1}'
        file.write_text("[]", encoding="utf-8")
        assert press(port, session, view, "Try Again")["root"]["type"] == "Form"


# ---- Laravel Tips ----

class Tips:
    status, asked, token = 200, 0, None
    files = {"db-models.md": "## Models\n\n### Use exists\n\nНе count.\n\n```php\n### no tip\n```\n\n### Second\n\nb\n", "views/x y.md": "## V\n### Blade\n\nraw\n"}

    def __call__(self, method, host, path, query, headers, body):
        self.asked += 1
        self.token = headers.get("authorization", self.token)
        if self.status != 200:
            return self.status, {"message": "x"}
        if host == "api.github.com":
            assert path == "/repos/LaravelDaily/laravel-tips/git/trees/master" and query["recursive"] == "1"
            return 200, {"tree": [{"type": "blob", "path": name} for name in ["README.md", *self.files]]}
        assert host == "raw.githubusercontent.com"
        return 200, self.files[path.removeprefix("/LaravelDaily/laravel-tips/master/")]


@located
def test_laravel_tips(data):
    tips = Tips()
    with extension("laravel-tips", data, tips) as port:
        tips.status = 403
        session, view = port.open("random")
        assert "The Tips Could Not Be Loaded" in said(view) and "limit of requests" in said(view)
        search, failed = port.open("search")
        assert "Search Failed" in said(failed)
        port.open("sync", error="limit of requests")
        tips.status = 200
        view = press(port, session, view, "Try Again")
        for _ in range(4):
            before, view = said(view), press(port, session, view, "Next Tip")
            assert said(view) != before
        asked = tips.asked
        view = press(port, search, failed, "Try Again")
        assert titles(view) == ["Use exists", "Second", "Blade"] and view["root"]["children"][0]["props"]["title"] == "Found 3 tips"
        view = port.search(search, "COUNT")
        assert titles(view) == ["Use exists"]
        view = press(port, search, view, "Toggle Details")
        assert "### no tip" in items(view, "List.Item.Detail")[0]["markdown"]
        assert "No Tips Found" in said(port.search(search, "нет такого"))
        assert tips.asked == asked, "saved tips are not loaded again"
        _, reply = port.open("sync", preferences={"githubToken": "abc", "storagePath": str(data / "own")})
        assert "All tips have been synced" in json.dumps(reply) and tips.token == "Bearer abc"
        assert len(json.loads((data / "own" / "laravel-tips.json").read_text(encoding="utf-8"))) == 3
        tips.status = 500
        port.open("sync", error="500")
        assert titles(port.open("search")[1]), "a failed download leaves the saved tips"


@mac_only
@located
def test_laravel_tips_with_an_own_program(data):
    tools = FakeTools(data, laraveltips="""
words = sys.argv[1:]
assert words[:4] == ["-o", "json", "-q", "--path"], words
if words[5] == "sync":
    open(words[4] + "/.laraveltips.db3", "w").close()
elif words[-1] == "bad":
    sys.exit("no such table")
else:
    print(json.dumps([{"id": 1, "title": "Own " + words[-1], "content": "c"}]))
""")
    (data / "tips").mkdir()
    settings = {"binaryPath": str(tools.folder / "laraveltips"), "storagePath": str(data / "tips")}
    with extension("laravel-tips", data) as port:
        assert "Own random" in said(port.open("random", preferences=settings)[1])
        session, _ = port.open("search", preferences=settings)
        assert titles(port.search(session, "a 'b")) == ["Own a 'b"]
        assert "no such table" in said(port.search(session, "bad"))
        assert [call[6] for call in tools.calls()].count("sync") == 1


# ---- Inkdrop ----

class Inkdrop:
    def __init__(self):
        self.notes, self.down, self.lose, self.posts = {}, False, "", 0
        self.queries = []

    def __call__(self, method, host, path, query, headers, body):
        if self.down:
            raise Lost
        if headers.get("authorization") != "Basic bWU6c2VjcmV0":  # me:secret
            return 401, {"error": "Unauthorized"}
        assert host == "127.0.0.1", host
        if path == "/books":
            return 200, [{"_id": "book:b", "name": "Работа"}, {"_id": "book:a", "name": "Home"}]
        if path == "/tags":
            return 200, [{"_id": "tag:t", "name": "idea", "color": "teal"}]
        if path == "/notes" and method == "GET":
            self.queries.append(query)
            return 200, [note for note in self.notes.values() if query["keyword"].lower() in (note["title"] + note["body"]).lower()]
        if path == "/notes":
            self.posts += 1
            if self.lose == "before":
                raise Lost
            if body["_id"] in self.notes and "_rev" not in body:
                return 409, {"error": "conflict"}
            self.notes[body["_id"]] = {**body, "_rev": f"{self.posts}-x", "createdAt": 1_700_000_000_000, "updatedAt": 1_700_000_000_000}
            if self.lose == "after":
                raise Lost
            return 200, {"ok": True, "id": body["_id"]}
        if path == "/file:pic":
            return 200, {"_id": "file:pic", "_attachments": {"index": {"content_type": "image/png", "data": "QUJD"}}}
        note = path.strip("/")
        if note not in self.notes:
            return 404, {"error": "not_found"}
        if method == "DELETE":
            del self.notes[note]
            return 200, {"ok": True}
        return 200, self.notes[note]


INKDROP = {"address": "127.0.0.1", "port": "19840", "username": "me", "password": "secret"}


@located
def test_inkdrop_search(data):
    server, answer = Inkdrop(), {"response": 0}
    server.notes["note:one"] = {"_id": "note:one", "title": "Чай", "body": "# Чай\n![p](inkdrop://file:pic)", "bookId": "book:b", "tags": ["tag:t"], "updatedAt": 1_700_000_000_000, "createdAt": 1}
    with extension("inkdrop", data, server, {"host.dialog.confirm": lambda _: dict(answer)}) as port:
        assert "Connect to Inkdrop" in said(port.open("search-notes")[1])
        assert "rejected the user name" in said(port.open("search-notes", preferences={**INKDROP, "password": "x"})[1])
        server.down = True
        session, view = port.open("search-notes", preferences=INKDROP)
        assert "Inkdrop does not answer" in said(view) and "secret" not in json.dumps(view)
        server.down = False
        view = press(port, session, view, "Try Again")
        assert titles(view) == ["Чай"] and "data:image/png;base64,QUJD" in items(view, "List.Item.Detail")[0]["markdown"]
        assert facts(view)["Notebook"] == "Работа" and items(view, "List.Item.Detail.Metadata.TagList.Item")[0]["text"] == "idea"
        view = choose(port, session, view, "title-asc")
        assert server.queries[-1]["sort"] == "title" and "descending" not in server.queries[-1]
        assert "No notes found" in said(port.search(session, "кофе & сок")) and server.queries[-1]["keyword"] == "кофе & сок"
        view = port.search(session, "чай")
        for title, text in [("Copy Note Title", "Чай"), ("Copy Markdown Link", "[Чай](inkdrop://note/one)"), ("Copy Inkdrop Link", "inkdrop://note/one"), ("Copy Note Content", server.notes["note:one"]["body"])]:
            press(port, session, view, title)
            assert sent(port, "clipboard.write")[-1]["text"] == text
        press(port, session, view, "Paste Note Content")
        assert sent(port, "clipboard.pasteText")[-1]["text"].startswith("# Чай")
        page = press(port, session, view, "Quick Look")
        assert "# Чай" in said(page)
        press(port, session, page, "Open in Inkdrop")
        assert "inkdrop://note/one" in json.dumps(sent(port, "shell.open"))
        press(port, session, page, "Delete Note")
        assert server.notes, "Cancel deletes nothing"
        answer["response"] = 1
        view = press(port, session, page, "Delete Note")
        assert toast(view) == "Note deleted" and not server.notes and "No notes found" in said(view)


@located
def test_inkdrop_creates_a_note_once(data):
    server = Inkdrop()
    with extension("inkdrop", data, server) as port:
        server.down = True
        session, view = port.open("create-note", preferences=INKDROP)
        assert "Could Not Be Reached" in said(view)
        server.down = False
        view = press(port, session, view, "Try Again")
        press(port, session, view, "Create Note", error="Select a notebook", **filled(view, title="Чай"))
        create, form = action(view, "Create Note"), filled(view, title="Чай", body="  - a\n", book="book:b", tags=["tag:t"], status="onHold")
        server.lose = "before"
        port.act(session, create, error="Inkdrop does not answer", **form)
        assert not server.notes
        # The note is saved, but the answer is lost.
        server.lose = "after"
        view = port.act(session, create, **form)
        assert "Saved New Note" in said(view) and len(server.notes) == 1
        server.lose = ""
        port.act(session, create, **form)
        note = next(iter(server.notes.values()))
        assert len(server.notes) == 1 and server.posts == 2
        assert (note["title"], note["body"], note["bookId"], note["tags"], note["status"]) == ("Чай", "  - a\n", "book:b", ["tag:t"], "onHold")
        press(port, session, view, "Open in Inkdrop")
        assert note["_id"].replace("note:", "inkdrop://note/") in json.dumps(sent(port, "shell.open"))
        view = press(port, session, view, "Create Another Note")
        view = press(port, session, view, "Create Note", **filled(view, title="Чай", book="book:a"))
        assert len(server.notes) == 2


# ---- Ollama Mind Map Generator ----

class Ollama:
    def __init__(self):
        self.down, self.status, self.go, self.prompts = False, 200, Event(), []
        self.go.set()

    def __call__(self, method, host, path, query, headers, body):
        if self.down:
            raise Lost
        assert host == "localhost", host
        if path == "/api/tags":
            return 200, {"models": [{"name": "qwen3:8b"}, {"name": "gemma3"}]}
        assert path == "/api/generate" and body["stream"] is False and body["model"] == "qwen3:8b"
        self.prompts.append(body["prompt"])
        self.go.wait(30)
        if self.status != 200:
            return self.status, {"error": "out of memory"}
        return 200, {"response": "Чай Tea!" if "single word" in body["prompt"] else "<think>x</think># 🍵 Чай\n## Сорта\n- **зелёный** </script>\n"}


@located
def test_ollama_mind_map(data):
    ollama, copied = Ollama(), {"text": ""}
    settings = {"outputDirectory": str(data / "карты")}
    with extension("ollama-mind-map-generator", data, ollama, {"host.clipboard.read": lambda _: dict(copied)}) as port:
        ollama.down = True
        session, view = port.open("generate-mind-map", preferences=settings)
        assert "Ollama does not answer" in said(view)
        ollama.down = False
        view = press(port, session, view, "Try Again")
        assert titles(view) == ["qwen3:8b", "gemma3"]
        press(port, session, view, "Generate Mind Map", error="clipboard has no text")
        copied["text"] = "О сортах чая"
        ollama.go.clear()
        start = action(view, "Generate Mind Map")
        view = port.act(session, start)
        port.act(session, start)
        view = press(port, session, view, "Stop")
        assert "Stopped" in said(view) and not (data / "карты").exists()
        ollama.go.set()
        ollama.status = 500
        view = finished(port, session, press(port, session, view, "Try Again"))
        assert "out of memory" in said(view)
        ollama.status = 200
        view = finished(port, session, press(port, session, view, "Try Again"))
        [file] = (data / "карты").iterdir()
        assert re.fullmatch(r"markmap-tea-[\dT-]+Z\.html", file.name) and "Mind Map Generated" in said(view)
        page = file.read_text(encoding="utf-8")
        assert "Сорта" in page and "зелёный" in page and page.count("</script>") == 4
        assert sent(port, "clipboard.write")[-1]["text"].startswith("# 🍵 Чай") and "О сортах чая" in ollama.prompts[-1]
        press(port, session, view, "Open in Browser")
        press(port, session, view, "Show in Folder")
        press(port, session, view, "Copy Path")
        assert file.name in json.dumps(sent(port, "shell.open")) and file.name in json.dumps(sent(port, "shell.reveal"))
        assert Path(sent(port, "clipboard.write")[-1]["text"]).name == file.name
        assert titles(press(port, session, view, "Back to Model Selection")) == ["qwen3:8b", "gemma3"]


# ---- Notion Researcher ----

DATABASE, SOURCE, PARENT = "d" * 32, "5" * 32, "a" * 32


class Notion:
    """Notion, arXiv, Semantic Scholar, OpenAI and Readwise."""

    def __init__(self):
        self.pages, self.databases, self.added = [], [], []
        self.token, self.down, self.lose, self.busy = "ntn_ok", False, "", 0
        self.keys, self.linked, self.prompts = set(), [], []

    def made(self, rows, row):
        if self.lose == "before":
            raise Lost
        rows.append(row)
        if self.lose == "after":
            raise Lost
        return 200, {"id": row["id"]}

    def notion(self, method, path, body, headers):
        if headers.get("authorization") != f"Bearer {self.token}":
            return 401, {"message": "API token is invalid."}
        assert headers["notion-version"] == "2026-03-11"
        if self.busy:
            self.busy -= 1
            return 429, {"message": "slow"}, {"Retry-After": "0"}
        if path == "search":
            title = {"title": {"type": "title", "title": [{"plain_text": "Учёба"}]}}
            return 200, {"results": [{"id": PARENT, "properties": title, "icon": {"emoji": "📚"}}] if body["query"] in "Учёба" else []}
        if path == f"databases/{DATABASE}":
            return 200, {"data_sources": [{"id": SOURCE}]}
        if path == f"data_sources/{SOURCE}":
            return 200, {"properties": {"URL": {"type": "url"}, "Name": {"type": "title"}}}
        if path == f"data_sources/{SOURCE}/query":
            wanted = body["filter"]
            if "or" in wanted:
                urls = [part["url"]["equals"] for part in wanted["or"]]
                return 200, {"results": [page for page in self.pages if page.get("url") in urls]}
            (how, text), = wanted["title"].items()
            assert wanted["property"] == "Name"
            fits = [page for page in self.pages if (page["title"] == text if how == "equals" else text in page["title"])]
            return 200, {"results": [{"id": page["id"], "created_time": page["time"], "properties": {"Name": {"type": "title", "title": [{"plain_text": page["title"]}]}}} for page in reversed(fits)]}
        if path == "pages":
            assert body["parent"] == {"type": "data_source_id", "data_source_id": SOURCE}
            properties = body["properties"]
            title = "".join(part["text"]["content"] for part in properties["Name"]["title"])
            return self.made(self.pages, {"id": f"{len(self.pages) + 1:032x}", "title": title, "url": properties.get("URL", {}).get("url"), "time": stamp(), "body": body})
        if path == f"blocks/{PARENT}/children":
            return 200, {"results": [{"id": row["id"], "created_time": stamp(), "child_database": {"title": "Research Papers"}} for row in self.databases]}
        if path == "databases":
            assert body["parent"]["page_id"] == PARENT and "Reader Url" in body["initial_data_source"]["properties"]
            return self.made(self.databases, {"id": f"{len(self.databases) + 1:032x}"})
        assert method == "PATCH", path
        self.added.append((path, body))
        return 200, {}

    def __call__(self, method, host, path, query, headers, body):
        if self.down:
            raise Lost
        self.keys.add((host, headers.get("authorization")))
        if host == "api.notion.com":
            return self.notion(method, path.removeprefix("/v1/"), body, headers)
        if host == "export.arxiv.org":
            entry = '<entry><id>http://arxiv.org/abs/{0}v1</id><title>Paper {0}</title><summary>We use $x^2$.</summary><published>2017-06-12T17:57:34Z</published><category term="cs.CL"/><author><name>А. Автор</name></author></entry>'
            return 200, "<feed>" + "".join(entry.format(one) for one in query["id_list"].split(",") if one != "0000.00000") + "</feed>"
        if host == "api.semanticscholar.org":
            assert path.startswith("/graph/v1/paper/URL:https://arxiv.org/pdf/"), path
            paper = lambda title, count: {"citedPaper": {"title": title, "url": "https://www.semanticscholar.org/paper/x", "citationCount": count}}  # noqa: E731
            return 200, {"data": [paper("Few", 1), paper("Many", 90)]}
        if host == "api.openai.com":
            self.prompts.append(body)
            return 200, {"choices": [{"message": {"content": '{"terms": [{"title": "RNN", "explanation": "A network"}]}'}}]}
        assert host == "readwise.io" and body["category"] == "pdf", host
        return 201, {"url": "https://read.readwise.io/read/1"}


PAPERS = {"notionApiKey": "ntn_ok", "databaseKey": DATABASE}


@located
def test_notion_papers_are_added_once(data):
    notion = Notion()
    with extension("notion_researcher", data, notion) as port:
        assert "Connect Notion" in said(port.open("addPaper")[1])
        assert "Choose a Database" in said(port.open("addPaper", preferences={"notionApiKey": "ntn_ok"})[1])
        session, view = port.open("addPaper", preferences={**PAPERS, "openaiApiKey": "sk-1", "readerApiKey": "rw-1"})
        assert "Paste a Link" in said(view)
        notion.down = True
        view = port.search(session, "https://arxiv.org/abs/1706.03762")
        assert "arXiv Could Not Be Reached" in said(view)
        notion.down = False
        view = press(port, session, view, "Try Again")
        assert titles(view) == ["Paper 1706.03762"]
        notion.busy = 1
        add = action(view, "Add Paper")
        view = port.act(session, add)
        port.act(session, add)
        view = finished(port, session, view)
        assert "Added 1 Paper" in said(view) and "No references" not in said(view) and "No explanations" not in said(view), said(view)
        assert len(notion.pages) == 1
        page = notion.pages[0]["body"]
        assert page["properties"]["Category"]["multi_select"] == [{"name": "Computation and Language"}] and page["properties"]["Date"]["date"] == {"start": "2017-06-12"}
        texts = json.dumps(notion.added, ensure_ascii=False)
        assert texts.index("Many") < texts.index("Few") and "RNN: " in texts and "https://read.readwise.io/read/1" in texts
        assert {("api.openai.com", "Bearer sk-1"), ("readwise.io", "Token rw-1"), ("api.semanticscholar.org", None), ("export.arxiv.org", None)} <= notion.keys
        assert notion.prompts[0]["model"] == "gpt-6-luna"

        view = press(port, session, view, "Add Other Papers")
        # One paper is there already; the answer about the other one is lost after it was saved.
        view = port.search(session, "arxiv.org/pdf/1706.03762 arxiv.org/abs/2005.14165")
        notion.lose = "after"
        view = finished(port, session, press(port, session, view, "Add All Papers"))
        assert "already in the database" in said(view) and "Added 1 Paper" in said(view) and len(notion.pages) == 2, said(view)
        view = press(port, session, view, "Add Other Papers")
        view = port.search(session, "arxiv.org/abs/2101.00001")
        notion.lose = "before"
        view = finished(port, session, press(port, session, view, "Add Paper"))
        assert "Look in Notion before you try again" in said(view) and len(notion.pages) == 2
        press(port, session, view, "Add Other Papers")
        assert "No Papers Found" in said(port.search(session, "arxiv.org/abs/0000.00000"))


@located
def test_notion_database_is_created_once(data):
    notion = Notion()
    with extension("notion_researcher", data, notion) as port:
        session, view = port.open("createDatabase", preferences={"notionApiKey": "ntn_bad"})
        assert "did not accept the token" in said(view) and "ntn_bad" not in json.dumps(view)
        notion.down = True
        session, view = port.open("createDatabase", preferences={"notionApiKey": "ntn_ok"})
        assert "Your Pages Could Not Be Loaded" in said(view)
        notion.down = False
        view = press(port, session, view, "Try Again")
        assert titles(view) == ["Учёба"]
        create = action(view, "Create Database")
        notion.lose = "before"
        port.act(session, create, error="Look at the page in Notion")
        notion.lose = "after"
        view = port.act(session, create)
        assert "Database Created" in said(view) and len(notion.databases) == 1
        notion.lose = ""
        port.act(session, create)
        # Also from a new session the wish of a moment ago is not carried out again.
        other, view = port.open("createDatabase", preferences={"notionApiKey": "ntn_ok"})
        view = press(port, other, view, "Create Database")
        assert len(notion.databases) == 1
        press(port, other, view, "Copy and Open Settings")
        assert sent(port, "clipboard.write")[-1]["text"] == notion.databases[0]["id"] and sent(port, "settings.open")


@located
def test_notion_concepts_are_added_once(data):
    notion, copied = Notion(), {"text": "# Attention\n\nA **key** idea.\n\n- one"}
    notion.pages.append({"id": "9" * 32, "title": "Attention is old", "time": stamp(60)})
    settings = {"notionApiKey": "ntn_ok", "conceptDatabaseKey": DATABASE}
    with extension("notion_researcher", data, notion, {"host.clipboard.read": lambda _: dict(copied)}) as port:
        notion.down = True
        session, view = port.open("addConcept", preferences=settings)
        assert "The Concepts Could Not Be Loaded" in said(view)
        notion.down = False
        view = press(port, session, view, "Try Again")
        press(port, session, view, "Add Concept", error="Type a name")
        view = port.search(session, "Attention")
        assert titles(view) == ["Attention", "Attention is old"] and "A **key** idea" in items(view, "List.Item.Detail")[0]["markdown"]
        add = action(view, "Add Concept")
        notion.lose = "after"
        view = port.act(session, add)
        assert toast(view) == "Concept added" and len(notion.pages) == 2
        notion.lose = ""
        port.act(session, add)
        kinds = [block["type"] for block in notion.pages[1]["body"]["children"]]
        assert kinds == ["heading_1", "paragraph", "bulleted_list_item"]
        view = port.search(session, "Attention")
        assert "was added a moment ago" in toast(press(port, session, view, "Add Concept", items(view)[0])) and len(notion.pages) == 2
        copied["text"] = ""
        session, view = port.open("addConcept", preferences=settings)
        view = port.search(session, "New")
        press(port, session, view, "Add Concept", error="clipboard is empty")
        assert len(notion.pages) == 2


# ---- Roam Research ----

TOKEN = "roam-graph-token-abc"
TEA = {":block/uid": "tea", ":block/string": "Зелёный чай ((pot))", ":edit/time": 1_700_000_000_000, ":create/time": 1_700_000_000_000,
       ":block/refs": [{":block/uid": "pot", ":block/string": "в чайнике"}], ":block/_refs": [{":db/id": 1}],
       ":block/_children": [{":block/uid": "k", ":node/title": "Kitchen"}]}
KITCHEN = {":block/uid": "k", ":node/title": "Kitchen"}


class Roam:
    def __init__(self):
        self.notes, self.down, self.lose, self.status, self.read, self.hidden = [], False, "", 200, True, False

    def texts(self, graph="garden"):
        return [note["text"] for note in self.notes if note["graph"] == graph and "from Tezbar on" not in note["text"]]

    def query(self, body):
        find, args = body["query"], body.get("args")
        if "?page-title" in find:
            return [["k", "Kitchen", 5], ["i", "Ideas", 9]]
        if "rand 50" in find:
            return ["tea", "k"]
        if "?block-uid ..." in find:
            return [block for block in (TEA, KITCHEN) if block[":block/uid"] in args[0]]
        if ":block/refs ?page" in find:
            return [KITCHEN | {":node/title": None, ":block/string": "about [[tea]]"}]
        if "?since" in find:
            text, since = args
            known = not self.hidden and any(note["text"].removeprefix("- ").strip() == text for note in self.notes)
            return "uid" if known and since <= time.time() * 1000 else None
        return 1

    def __call__(self, method, host, path, query, headers, body):
        if self.down:
            raise Lost
        if host == "append-api.roamresearch.com" and path == "/":
            return 404, "x"
        assert headers["authorization"] == f"Bearer {TOKEN}"
        _, _, _, graph, what = path.split("/")
        if host == "append-api.roamresearch.com":
            assert what == "append-blocks"
            if self.lose == "before":
                raise Lost
            if self.status != 200:
                return self.status, {"message": "Too much"}
            [block], place = body["append-data"], body["location"]
            self.notes.append({"graph": graph, "text": block["string"], "page": place["page"]["title"], "nest": place.get("nest-under", {}).get("string")})
            if self.lose == "after":
                raise Lost
            return 200, {}
        assert host == "proxy.api.roamresearch.com", host
        if not self.read:
            return 401, {"message": "no"}
        if what == "search":
            return 200, {"result": [block for block in (TEA, KITCHEN) if body["search-str"].lower() in json.dumps(block, ensure_ascii=False).lower()]}
        return 200, {"result": self.query(body)}


def connect(port, name):
    session, view = port.open("new-graph")
    view = press(port, session, view, "Add Graph", **filled(view, name=name, token=TOKEN))
    assert f'Graph "{name}" is connected' in said(view)
    port.dispose(session)


@located
def test_roam_graphs(data):
    roam, answer = Roam(), {"response": 0}
    with extension("roam-research", data, roam, {"host.dialog.confirm": lambda _: dict(answer)}) as port:
        for command in ("random", "search", "quick-capture"):
            session, view = port.open(command)
            assert "Add a Graph First" in said(view) and press(port, session, view, "Add New Graph")["root"]["type"] == "Form"
        session, view = port.open("new-graph")
        for name, token, reason in [("", TOKEN, "Enter the name"), ("a@b.c", TOKEN, "email"), ("https://x", TOKEN, "address"), ("a b", TOKEN, "only letters"), ("garden", "x", "starts with")]:
            press(port, session, view, "Add Graph", error=reason, **filled(view, name=name, token=token))
        add, form = action(view, "Add Graph"), filled(view, name="garden", token=TOKEN)
        roam.down = True
        port.act(session, add, error="Could not reach", **form)
        assert not roam.notes
        roam.down = False
        view = port.act(session, add, **form)
        assert "Full Access" in said(view) and TOKEN not in json.dumps(view)
        port.act(session, add, **form)
        assert len(roam.notes) == 1 and roam.notes[0]["page"] == "Tezbar"
        assert TOKEN not in "".join(p.read_text(errors="replace") for p in (data / "store").rglob("*") if p.is_file())
        roam.read = False
        connect(port, "vault")
        session, view = port.open("index")
        assert titles(view) == ["garden", "vault", "Getting Started", "Add New Graph"]
        assert named(view, "vault")["accessories"] == [{"text": "Append Only"}]
        inner = press(port, session, view, "Available Commands", named(view, "vault"))
        assert "Search" not in titles(inner) and "Quick Capture" in titles(inner)
        view = back(port, session, inner)
        view = press(port, session, view, "Move Up", named(view, "vault"))
        assert titles(view)[:2] == ["vault", "garden"]
        roam.read = True
        view = press(port, session, view, "Recheck Permissions & Refresh Caches", named(view, "vault"))
        assert toast(view) == "vault: Full Access"
        press(port, session, view, "Remove Graph", named(view, "garden"))
        answer["response"] = 1
        view = press(port, session, again(port, session), "Remove Graph", named(view, "vault"))
        assert toast(view) == "Graph removed" and titles(view)[0] == "garden"
        assert "Tezbar" in said(press(port, session, view, "Getting Started"))


@located
def test_roam_reading(data):
    roam = Roam()
    with extension("roam-research", data, roam) as port:
        connect(port, "garden")
        session, view = port.open("search")
        assert "Type at Least Two Characters" in said(view)
        roam.down = True
        view = port.search(session, "чай")
        assert "The Search Failed" in said(view)
        roam.down = False
        view = press(port, session, view, "Try Again")
        assert titles(view) == ["Зелёный чай ((pot))"]
        shown = items(view, "List.Item.Detail")[0]["markdown"]
        assert "Kitchen" in shown and "в ***чай***нике" in shown or "***чай***" in shown
        page = press(port, session, view, "Quick Look")
        assert "в чайнике" in said(page) and facts(page)["Linked References"] == "1"
        press(port, session, page, "Open in Browser")
        press(port, session, page, "Open in App")
        opened = json.dumps(sent(port, "shell.open"))
        assert "https://roamresearch.com/#/app/garden/page/tea" in opened and "roam://#/app/garden/page/tea" in opened
        view = press(port, session, page, "Show Linked References (1)")
        assert titles(view) == ["about [[tea]]"] and "Nothing Found" in said(port.search(session, "coffee"))

        roam.down = True
        session, view = port.open("random")
        assert "No Random Note" in said(view)
        roam.down = False
        view = press(port, session, view, "Try Again")
        seen = said(view)
        view = press(port, session, view, "Another Random Block")
        assert said(view) != seen
        connect(port, "vault")
        session, view = port.open("random")
        view = press(port, session, view, "Random Block", named(view, "vault"))
        assert "Another Random Block" in names(view) and "Kitchen" in said(view)
        session, view = port.open("search")
        assert titles(view) == ["garden", "vault"]
        view = port.search(session, "kitchen")
        assert named(view, "vault")["accessories"] == [{"text": "1 page"}, {"text": "1 block"}]
        view = press(port, session, view, "Search Graph", named(view, "vault"))
        assert sorted(titles(view)) == ["Kitchen", "Зелёный чай ((pot))"]


@located
def test_roam_capture(data):
    roam = Roam()
    with extension("roam-research", data, roam) as port:
        connect(port, "garden")
        session, view = port.open("quick-capture")
        press(port, session, view, "Continue", error="Type what you want")
        view = port.search(session, "Купить чай")
        capture = action(view, "Capture with Defaults")
        view = port.act(session, capture)
        assert toast(view) == "Added to the daily note in garden"
        port.act(session, capture, error="Type what you want")
        [note] = [note for note in roam.notes if "чай" in note["text"]]
        assert re.fullmatch(r"- \d\d:\d\d Купить чай ?", note["text"]) and note["nest"] == "[[Tezbar]]"
        assert re.fullmatch(r"\d\d-\d\d-\d{4}", note["page"]["daily-note-page"])

        view = port.search(session, "Идея")
        view = press(port, session, view, "Continue")
        assert view["root"]["type"] == "Form"
        send, form = action(view, "Capture"), filled(view, page="Ideas", nest="", tags=["Kitchen"], text="- {{[[TODO]]}} {content} {tags}")
        view = port.act(session, send, **form)
        assert toast(view) == "Appended to [[Ideas]] in garden"
        port.act(session, send, **form)
        assert len(roam.texts()) == 2
        note = roam.notes[-1]
        assert note["text"].startswith("- {{[[TODO]]}} Идея #[[Kitchen]] #[[") and note["page"] == "Ideas" and note["nest"] is None
        assert "1 note" not in json.dumps(port.open("outbox-retry")[1])

        _, reply = port.open("instant-capture-default-graph", arguments={"text": "Сразу"})
        assert "Added to the daily note in garden" in json.dumps(reply) and len(roam.texts()) == 3
        connect(port, "vault")
        port.open("instant-capture-default-graph", arguments={"text": "x"}, error="No template is set")
        view = port.open("quick-capture")[1]
        assert titles(view) == ["Continue after typing above"], "with two graphs the user chooses"


@located
def test_roam_outbox(data):
    roam, answer = Roam(), {"response": 0}
    with extension("roam-research", data, roam, {"host.dialog.confirm": lambda _: dict(answer)}) as port:
        connect(port, "garden")
        capture = lambda text, error: port.open("instant-capture-default-graph", arguments={"text": text}, error=error)  # noqa: E731
        section = lambda view: [node["props"]["title"] for node in view["root"]["children"] if node["type"] == "List.Section"]  # noqa: E731
        # Without a connection the note waits, and is sent once.
        roam.down = True
        capture("offline", "Saved to the outbox")
        roam.down = False
        assert "1 note sent" in json.dumps(port.open("outbox-retry")[1]) and len(roam.texts()) == 1
        assert "Nothing is waiting" in json.dumps(port.open("outbox-retry")[1]) and len(roam.texts()) == 1
        # Roam saved the note, but its answer is lost: nothing sends it again by itself.
        roam.lose = "after"
        capture("lost", "did not confirm")
        roam.lose = ""
        assert "Nothing is waiting" in json.dumps(port.open("outbox-retry")[1]) and len(roam.texts()) == 2
        session, view = port.open("outbox-view")
        assert section(view) == ["Not Confirmed", "Synced"]
        view = press(port, session, view, "Retry", named(view, "lost"))
        assert toast(view) == "The note is already in Roam" and section(view) == ["Synced"] and len(roam.texts()) == 2
        # Neither Roam nor Tezbar knows: the user decides.
        roam.lose, roam.hidden = "before", True
        capture("doubt", "did not confirm")
        roam.lose = ""
        session, view = port.open("outbox-view")
        press(port, session, view, "Retry", named(view, "doubt"))
        assert len(roam.texts()) == 2, "Cancel sends nothing"
        answer["response"] = 1
        view = again(port, session)
        retry = action(view, "Retry", named(view, "doubt"))
        view = port.act(session, retry)
        assert toast(view) == "Added to the daily note in garden" and len(roam.texts()) == 3
        port.act(session, retry)
        assert len(roam.texts()) == 3
        # A refusal is told and kept; a busy service gets the note later.
        roam.status = 400
        capture("refused", "Roam: Too much")
        roam.status = 503
        capture("busy", "Saved to the outbox")
        session, view = port.open("outbox-view")
        assert section(view) == ["Pending", "Failed", "Synced"] and "Too much" in json.dumps(view)
        press(port, session, view, "Copy Content", named(view, "refused"))
        assert sent(port, "clipboard.write")[-1]["text"] == "refused"
        view = press(port, session, view, "Delete", named(view, "refused"))
        assert section(view) == ["Pending", "Synced"]
        assert titles(choose(port, session, view, "pending")) == ["busy"]
        roam.status = 200
        view = press(port, session, again(port, session), "Retry All Pending")
        assert toast(view) == "1 sent, 0 waiting, 0 not delivered" and "No Captures" in said(view) and len(roam.texts()) == 4
        view = choose(port, session, view, "all")
        view = press(port, session, view, "Clear Synced History")
        assert "Notes appear here" in said(view)


@located
def test_roam_templates(data):
    roam = Roam()
    with extension("roam-research", data, roam) as port:
        connect(port, "garden")
        connect(port, "vault")
        session, view = port.open("manage-templates")
        assert titles(view) == ["Default Template", "Create New Template"]
        view = press(port, session, view, "Create New Template")
        press(port, session, view, "Create Template", error="Enter a name", **filled(view))
        view = press(port, session, view, "Change Scope", **filled(view, name="Дела", text="- [ ] {content}"))
        view = press(port, session, view, "Select", named(view, "vault"))
        form = filled(view)
        assert "Дела" in form.values() and "- [ ] {content}" in form.values(), "what was typed stays"
        create, form = action(view, "Create Template"), filled(view, instant=True, page_name="Tasks", nest="Now")
        view = port.act(session, create, **form)
        assert toast(view) == 'Created "Дела"' and titles(view) == ["Дела", "Create New Template"]
        port.act(session, create, **form)
        assert titles(again(port, session)) == ["Дела", "Create New Template"]
        _, reply = port.open("instant-capture-default-graph", arguments={"text": "дело"}, preferences={"quickCaptureTagTodayDnp": False})
        assert "Appended to [[Tasks]] in vault" in json.dumps(reply)
        assert roam.notes[-1] == {"graph": "vault", "text": "- [ ] дело", "page": "Tasks", "nest": "Now"}
        view = press(port, session, view, "Create New Template")
        press(port, session, view, "Create Template", error="has this name", **filled(view, name="дела"))
        view = press(port, session, view, "Create Template", **filled(view, name="Second"))
        view = press(port, session, view, "Move Up", named(view, "Second"))
        assert titles(view)[:2] == ["Second", "Дела"]
        view = press(port, session, view, "Remove as Instant Capture Template")
        view = press(port, session, view, "Edit Template", named(view, "Second"))
        view = press(port, session, view, "Save Template", **filled(view, name="Third"))
        view = press(port, session, view, "Delete Template", named(view, "Third"))
        assert toast(view) == "Template deleted" and titles(view) == ["Дела", "Create New Template"]
        # Without a template of its own, a capture asks for the template and the graph.
        capture, _ = port.open("quick-capture")
        view = port.search(capture, "ещё")
        view = press(port, capture, view, "Continue")
        assert view["root"]["type"] == "Form" and "vault" in view["title"]
    # A template from the retired setting is taken over once.
    with extension("roam-research", data / "home", Roam()) as port:
        _, view = port.open("manage-templates", preferences={"quickCaptureTemplate": "- mine {content}"})
        assert titles(view) == ["Default Template", "Create New Template"] and "Delete Template" in names(view)


@located
def test_roam_quicklink(data):
    made = {"status": "created"}
    with extension("roam-research", data, Roam(), {"host.quicklinks.create": lambda _: dict(made)}) as port:
        session, view = port.open("create-graph-quicklink")
        press(port, session, view, "Create Graph Quicklink", error="Enter the name", **filled(view, name="a b"))
        view = press(port, session, view, "Create Graph Quicklink", **filled(view, name="other"))
        assert toast(view) == "Quicklink created"
        connect(port, "garden")
        session, view = port.open("create-graph-quicklink", preferences={"openIn": "desktop-app"})
        press(port, session, view, "Create Graph Quicklink", error='no page called "Nope"', **filled(view, page_name="Nope"))
        made["status"] = "cancelled"
        assert not toast(press(port, session, view, "Create Graph Quicklink", **filled(view, page="k")))
        calls = sent(port, "quicklinks.create")
        assert calls[0] == {"name": 'Open Roam Graph "other"', "link": "https://roamresearch.com/#/app/other"}
        assert calls[1] == {"name": 'Open Roam Graph "garden"\'s page "Kitchen"', "link": "roam://#/app/garden/page/k"}
        view = press(port, session, again(port, session), "Use Another Graph")
        view = press(port, session, view, "Select", named(view, "Another Graph"))
        assert any(key.startswith("name-") for key in filled(view))


# ---- Focus Anchor ----

@mac_only
@located
def test_focus_anchor(data):
    apps = [{"name": "Safari", "bundleId": "com.apple.Safari"}]
    with extension("focus-anchor", data, extra={"host.apps.list": lambda _: list(apps)}) as port:
        port.open("index", arguments={"commitment": "Write"}, error="Focus Anchor is not installed")
        apps.append({"name": "Focus Anchor", "bundleId": "com.ashleyhindle.focusanchor"})
        port.open("index", arguments={"commitment": " "}, error="Enter what needs your focus")
        port.open("index", arguments={"commitment": "Отчёт"}, error="only Latin letters")
        assert not sent(port, "shell.open")
        _, reply = port.open("index", arguments={"commitment": "Write the report"})
        assert "Sent to Focus Anchor" in json.dumps(reply)
        assert "focusanchor://setCommitment/V3JpdGUgdGhlIHJlcG9ydA==" in json.dumps(sent(port, "shell.open"))


if __name__ == "__main__":
    run(globals())
