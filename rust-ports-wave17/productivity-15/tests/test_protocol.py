"""Protocol tests for the productivity-15 lane. Run through tools/verify.py.

Every web request goes to a local server, the journals of Pile are in the folder of the test, and every
link, copy, selection, menu and question comes to this file. Nothing here reaches a real account, a
browser, the clipboard or a journal of the user.
"""
from contextlib import contextmanager, redirect_stdout
from datetime import datetime, timedelta, timezone
from io import StringIO
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key, headers = f"{method} {host}{unquote(path)}", {name.lower(): value for name, value in headers.items()}
        body = body.decode(errors="replace")
        self.calls.append((key, unquote(query), headers, body))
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
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), "host.tray.set": True, "host.tray.remove": True,
            "host.background.retain": {"retained": True}, "host.background.release": {"retained": False}}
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


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def offers(view, row):
    ids = item(view, row)["actionIds"]
    return [entry["title"] for entry in view["actions"] if entry["id"] in ids]


def says(view):
    return json.dumps(view, ensure_ascii=False)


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
    return [params["text"] for params in made(port, "clipboard.write")]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def choose(port, session, view, value):
    """Chooses an entry of the menu beside the search field."""
    menu = view["root"]["props"]["searchBarAccessory"]
    assert value in [entry["props"]["value"] for entry in menu["children"]], says(menu)
    return port.act(session, menu["props"]["actionId"], value=value)


def fields(view):
    """The fields of a form by the names in the source; the app sees longer ones."""
    named = [node["props"] for node in nodes(view["root"]) if "~" in str((node.get("props") or {}).get("id"))]
    return {props["id"].split("~")[0]: props for props in named}


def options(view, field):
    node = next(n for n in nodes(view["root"]) if str((n.get("props") or {}).get("id")).split("~")[0] == field)
    return [(child["props"]["value"], child["props"]["title"]) for child in node["children"]]


def fill(view, **values):
    return {fields(view)[name]["id"]: value for name, value in values.items()}


def facts(view, kind="Detail.Metadata.Label"):
    return {props["title"]: props["text"] for props in items(view, kind)}


def markdown(view):
    return view["root"]["props"]["markdown"]


def day(offset=0):
    return (datetime.now() + timedelta(days=offset)).strftime("%Y-%m-%d")


# --- advice-slip ------------------------------------------------------------------------------

def test_advice_comes_and_changes(data):
    slips = [{"id": 1, "advice": "Не спеши 🙂"}, {"id": 1, "advice": "Не спеши 🙂"}, {"id": 2, "advice": "Sleep\u202e *well*"}]
    site = Site({"GET api.adviceslip.com/advice": lambda *_: {"slip": slips.pop(0)}})
    with drive(data, "advice-slip", site) as port:
        session, view = port.open("get-advice")
        assert markdown(view) == "# Не спеши 🙂"
        view = wrong(port, session, view, "New Advice Slip", "The Same Advice Again")
        assert markdown(view) == "# Не спеши 🙂", "the old advice stays"
        view = press(port, session, view, "New Advice Slip")
        assert "Sleep \\*well\\*" in markdown(view) and "\u202e" not in says(view)


def test_advice_problems_and_the_way_back(data):
    site = Site({"GET api.adviceslip.com/advice": {"slip": {"id": 5, "advice": "Ask"}}})
    site.down = (503, "x")
    with drive(data, "advice-slip", site) as port:
        session, view = port.open("get-advice")
        assert "Service Trouble" in says(view) and len(site.calls) == 2, "a read is tried twice"
        for down, words in [((200, "<html>"), "Unexpected Answer"), ((200, []), "No Advice"), ((200, {"message": {"type": "error", "text": "x"}}), "No Advice"), ((429, ""), "Too Many Requests")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view), (down, view)
        site.down = None
        assert markdown(press(port, session, view, "Refresh")) == "# Ask"


# --- share-a-quote ----------------------------------------------------------------------------

QUOTE = "copy-selected-text-as-quote-with-link"


def test_quote_is_copied_once(data):
    page = {"TEZBAR_PORT_FIXTURE_TAB": "https://example.com/статья?a=1#b"}
    with drive(data, "share-a-quote", env=page, selection_read={"text": " Первая\nsecond 🙂 "}) as port:
        _, reply = port.open("copy-selected-text-as-quote-with-link")
        assert "Copied the quote with its link" in says(reply) and len(copied(port)) == 1
        quote, link = copied(port)[0].split("\n\n")
        assert quote == '> "Первая\n> second 🙂"' and unquote(link) == "https://example.com/статья?a=1#b"


def test_quote_needs_text_and_a_page(data):
    page = {"TEZBAR_PORT_FIXTURE_TAB": "https://example.com/"}
    for selection, env, words in [({"text": "  "}, page, "No text is selected"), (RuntimeError("denied"), page, "could not be read"),
                                  ({"text": "a"}, {}, "No open web page"), ({"text": "a"}, {"TEZBAR_PORT_FIXTURE_TAB": "file:///srv/x"}, "no web address"),
                                  ({"text": "a" * 200_001}, page, "too long")]:
        with drive(data, "share-a-quote", env=env, selection_read=selection) as port:
            port.open(QUOTE, error=words)
            assert not copied(port)
    with drive(data, "share-a-quote", env=page, selection_read="a", clipboard_write=RuntimeError("busy")) as port:
        port.open(QUOTE, error="could not write to the clipboard")


# --- prisma-cli-commands ----------------------------------------------------------------------

def test_prisma_commands_are_copied_with_prefixes(data):
    with drive(data, "prisma-cli-commands") as port:
        session, view = port.open("index")
        assert len(titles(view)) == 42 and "prisma init" in titles(view)
        for title, prefix in [("Copy to Clipboard", ""), ("Copy with NPM Prefix", "npx "), ("Copy with Yarn Prefix", "yarn "), ("Copy with PNPM Prefix", "pnpm dlx ")]:
            press(port, session, view, title, "prisma init")
            assert copied(port)[-1] == prefix + "prisma init"
        detail = press(port, session, view, "Show Details", "prisma migrate status")
        assert "## Options" in markdown(detail) and "`--schema`" in markdown(detail)
        press(port, session, detail, "Copy with NPM Prefix")
        assert copied(port)[-1] == "npx prisma migrate status"
        press(port, session, detail, "Open Prisma CLI Reference")
        assert opened(port)[0].startswith("https://www.prisma.io/docs/")
        assert len(titles(back(port, session, detail))) == 42


# --- voicenotes -------------------------------------------------------------------------------

VOICE = "voice-token-for-tests"
RECORDINGS = "api.voicenotes.com/api/integrations/obsidian-sync/recordings"


def recordings(query, body, headers):
    assert headers["authorization"] == "Bearer " + VOICE and VOICE not in str(query)
    assert json.loads(body) == {"last_synced_note_updated_at": None, "obsidian_deleted_recording_ids": []}, "nothing is reported as deleted"
    if query.get("page") == "2":
        return {"data": [{"id": "c/3", "title": None, "transcript": None, "tags": []}], "links": {"next": None}}
    return {"data": [{"id": "a1", "title": "Идея", "transcript": "Купить<br>хлеб", "created_at": "2026-03-05T12:00:00Z", "duration": 61.4, "tags": [{"name": "дом"}]},
                     {"id": "b2", "title": "Plan", "transcript": "Paint the wall", "created_at": "2026-03-04T12:00:00Z", "duration": 5, "tags": [{"name": "work"}]}, None, {"title": "no id"}],
            "links": {"next": f"https://{RECORDINGS}?page=2"}}


def test_voicenotes_search_copy_and_open(data):
    site = Site({"POST " + RECORDINGS: recordings})
    with drive(data, "voicenotes", site, [VOICE]) as port:
        session, view = port.open("search-notes", preferences={"token": VOICE})
        assert titles(view) == ["Идея", "Plan", "Untitled Note"] and len(site.calls) == 2
        assert "Copy Transcript" not in offers(view, "Untitled Note")
        press(port, session, view, "Open in Browser", "Untitled Note")
        assert opened(port) == ["https://voicenotes.com/notes/c%2F3"]
        press(port, session, view, "Copy Transcript", "Идея")
        assert copied(port) == ["Купить\nхлеб"]
        detail = press(port, session, view, "Show Details", "Идея")
        assert "Купить  \nхлеб" in markdown(detail) and facts(detail)["Duration"] == "61s" and facts(detail)["Tags"] == "дом"
        press(port, session, detail, "Copy Transcript")
        view = back(port, session, detail)
        assert titles(port.search(session, "paint")) == ["Plan"]
        assert titles(port.search(session, "дом хлеб")) == ["Идея"]
        view = port.search(session, "")
        assert titles(choose(port, session, view, "#work")) == ["Plan"]
        # The tag is remembered.
        session, view = port.open("search-notes", preferences={"token": VOICE})
        assert titles(view) == ["Plan"] and titles(choose(port, session, view, "all")) == ["Идея", "Plan", "Untitled Note"]


def test_voicenotes_problems_and_the_way_back(data):
    site = Site({"POST " + RECORDINGS: recordings})
    with drive(data, "voicenotes", site, [VOICE]) as port:
        session, view = port.open("search-notes")
        assert "Voicenotes API Token Needed" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        assert made(port, "settings.open")
        session, view = port.open("search-notes", preferences={"token": VOICE})
        for down, words in [((401, {"message": VOICE}), "Token Not Accepted"), ((503, "x"), "Service Trouble"), ((200, "[" * 5000), "Unexpected Answer"), ((200, {"data": 5}), "Unexpected Answer"),
                            ((200, {"data": [], "links": {"next": "https://other.example.com/x"}}), "another place"), ((200, {"data": []}), "No Recordings")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view), (down, view)
        assert site.count("other.example.com") == 0
        before = len(site.calls)
        site.down = (302, "", {"Location": "/other.example.com/steal"})
        view = press(port, session, view, "Refresh")
        assert "HTTP 302" in says(view) and len(site.calls) == before + 1, "a redirect is not followed"
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["Идея", "Plan", "Untitled Note"]


# --- esa-search -------------------------------------------------------------------------------

ESA_TOKENS = ["esa-token-for-tests", "other-token-for-tests"]
ESA = {"primaryTeamName": "docs", "primaryToken": ESA_TOKENS[0], "secondaryTeamName": "https://other.esa.io", "secondaryToken": ESA_TOKENS[1]}


def esa_site():
    def docs(query, body, headers):
        assert headers["authorization"] == "Bearer " + ESA_TOKENS[0] and query["sort"] == "best_match" and query["per_page"] == "50"
        posts = [{"number": 7, "name": "Отпуск", "full_name": "дом/план/Отпуск", "url": "https://docs.esa.io/posts/7", "body_md": "# Едем\n<b>", "updated_at": "2026-03-05T12:00:00+09:00", "updated_by": {"name": "Аня"}, "tags": ["лето"]},
                 {"number": 8, "name": "Notes", "full_name": "Notes", "url": "https://docs.esa.io/posts/8", "body_md": None, "tags": None}]
        return {"posts": [post for post in posts if query["q"].lower() in post["full_name"].lower()]}

    def other(query, body, headers):
        assert headers["authorization"] == "Bearer " + ESA_TOKENS[1]
        return {"posts": [{"number": 1, "name": "Elsewhere", "full_name": "Elsewhere", "url": "https://other.esa.io/posts/1"}]}
    return Site({"GET api.esa.io/v1/teams/docs/posts": docs, "GET api.esa.io/v1/teams/other/posts": other})


def test_esa_search_detail_and_teams(data):
    site = esa_site()
    with drive(data, "esa-search", site, ESA_TOKENS) as port:
        session, view = port.open("searchPost", preferences=ESA, arguments={"keyword": "отпуск"})
        assert titles(view) == ["Отпуск"] and "дом/план" in says(view) and view["root"]["props"]["searchText"] == "отпуск"
        press(port, session, view, "Open in Browser", "Отпуск")
        press(port, session, view, "Copy URL", "Отпуск")
        assert opened(port) == copied(port) == ["https://docs.esa.io/posts/7"]
        view = press(port, session, view, "Toggle Detail", "Отпуск")
        assert view["root"]["props"]["isShowingDetail"] is True
        assert facts(view, "List.Item.Detail.Metadata.Label")["Updated By"] == "Аня"
        assert titles(port.search(session, "o")) == ["Notes"]
        view = port.search(session, "nothing like this")
        assert "No Posts" in says(view)
        view = choose(port, session, view, "1")
        assert titles(view) == ["Elsewhere"]
        before = len(site.calls)
        view = port.search(session, "")
        assert "starred:true" in titles(view) and len(site.calls) == before, "an empty search asks nobody"
        _, view = port.open("searchPost", preferences={**ESA, "isShowDetail": "true"}, arguments={"keyword": "отпуск"})
        assert view["root"]["props"]["isShowingDetail"] is True


def test_esa_new_post_opens_in_the_browser(data):
    with drive(data, "esa-search", secrets=ESA_TOKENS) as port:
        _, reply = port.open("createPost", preferences=ESA)
        assert "Opened a new post" in says(reply) and opened(port) == ["https://docs.esa.io/posts/new"]
        port.open("createPost", preferences={**ESA, "primaryTeamName": "evil.example/#"}, error="Enter the name of your esa team")
        assert len(opened(port)) == 1


def test_esa_problems_and_the_way_back(data):
    site = esa_site()
    with drive(data, "esa-search", site, ESA_TOKENS) as port:
        session, view = port.open("searchPost", arguments={"keyword": "notes"})
        assert "Team and Token Needed" in says(view)
        press(port, session, view, "Open Settings")
        assert made(port, "settings.open")
        _, view = port.open("searchPost", preferences={**ESA, "primaryTeamName": "a/b"}, arguments={"keyword": "notes"})
        assert "Check the Team Name" in says(view) and not site.calls
        session, view = port.open("searchPost", preferences=ESA, arguments={"keyword": "notes"})
        for down, words in [((401, {"message": ESA_TOKENS[0]}), "Team or Token Not Accepted"), ((404, {}), "Team or Token Not Accepted"), ((429, {}), "75 requests"), ((500, "x"), "Service Trouble"), ((200, "x"), "Unexpected Answer"), ((200, {"posts": {}}), "Unexpected Answer")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view) and view["root"]["type"] == "List", (down, view)
        assert view["root"]["props"].get("searchBarAccessory"), "another team can still be chosen"
        before = len(site.calls)
        site.down = (302, "", {"Location": "/other.example.com/steal"})
        view = press(port, session, view, "Refresh")
        assert "HTTP 302" in says(view) and len(site.calls) == before + 1, "a redirect is not followed"
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["Notes"]


# --- mound-for-pile ---------------------------------------------------------------------------

def journal(data):
    """A home folder with a journal as Pile writes it. Its lists have odd spaces on purpose."""
    home, pile = data / "home", data / "home" / "Мои журналы" / "Дневник"
    (pile / "2026" / "Jan").mkdir(parents=True)
    (home / "Piles").mkdir()
    (pile / "2026" / "Jan" / "260105-101500.md").write_text("---\ntitle: ''\nhighlight: New idea\n---\n<p>Первый <strong>день</strong></p><p>more</p>", encoding="utf-8")
    entry = '["2026/Jan/260105-101500.md", {"title":"", "highlight" : "New idea", "createdAt":"2026-01-05T10:15:00.000Z","odd":1.50}]'
    (pile / "index.json").write_text(f"[ {entry}, [\"../../Piles/piles.json\", {{}}] ]\n", encoding="utf-8")
    (home / "Piles" / "piles.json").write_text(json.dumps([{"name": "Дневник", "path": str(pile), "theme": "light"}, {"name": "Gone", "path": str(home / "gone")}], indent=1), encoding="utf-8")
    return home, pile


def files(folder):
    return {str(path.relative_to(folder)): path.read_bytes() for path in folder.rglob("*") if path.is_file()}


def test_mound_adds_a_post_and_changes_nothing_else(data):
    home, pile = journal(data)
    with drive(data, "mound-for-pile", env={"TEZBAR_PORT_FIXTURE_HOME": str(home)}) as port:
        session, view = port.open("index")
        assert titles(view) == ["Первый день"], "a path that leads out of the journal is not read"
        detail = press(port, session, view, "Open Post", "Первый день")
        assert "Первый **день**" in markdown(detail) and facts(detail)["Highlight"] == "New idea"
        view = back(port, session, detail)
        before = files(home)
        form = press(port, session, view, "Create Post", "Первый день")
        form = wrong(port, session, form, "Create Post", "Write something first", **fill(form, content="  ", highlight="None"))
        assert files(home) == before
        view = press(port, session, form, "Create Post", **fill(form, content="Вечер **был** тихим\n<script>", highlight="Do later"))
        assert titles(view) == ["Вечер был тихим", "Первый день"] and "Created the post" in says(view)
        after = files(home)
        index = str(Path("Мои журналы/Дневник/index.json"))
        new = [name for name in after if name not in before]
        assert len(new) == 1 and new[0].endswith(".md") and {name for name in before if before[name] != after[name]} == {index}
        assert after[index].endswith(before[index][1:].lstrip()) and "&lt;script&gt;" in after[new[0]].decode()
        path, about = json.loads(after[index])[0]
        assert (pile / path).read_bytes() == after[new[0]] and about["highlight"] == "Do later" and about["highlightColor"] == "#4de64d"
        assert titles(port.search(session, "вечер")) == ["Вечер был тихим"]


def test_mound_makes_a_journal_inside_the_chosen_folder(data):
    home, pile = journal(data)
    place = data / "place"
    (place / "Taken").mkdir(parents=True)
    (place / "Taken" / "index.json").write_text("[7]", encoding="utf-8")
    with drive(data, "mound-for-pile", env={"TEZBAR_PORT_FIXTURE_HOME": str(home)}) as port:
        session, view = port.open("index")
        form, before = press(port, session, view, "Create Pile", "Первый день"), files(data)
        for name, where, words in [("", [str(place)], "Enter a name"), ("../out", [str(place)], "cannot contain"), ("New", [], "Choose a folder"), ("Taken", [str(place)], "already"), ("Дневник", [str(place)], "already"), ("New", [str(place / "none")], "not a folder")]:
            form = wrong(port, session, form, "Create Pile", words, **fill(form, name=name, path=where, theme="dark"))
        assert files(data) == before
        view = press(port, session, form, "Create Pile", **fill(form, name="Работа", path=[str(place)], theme="dark"))
        assert "No Posts in Работа" in says(view) and (place / "Работа" / "index.json").read_text(encoding="utf-8") == "[]"
        known = json.loads((home / "Piles" / "piles.json").read_text(encoding="utf-8"))
        assert known[2] == {"name": "Работа", "path": str(place / "Работа"), "theme": "dark"} and len(known) == 3
        form = press(port, session, view, "Create Post")
        view = press(port, session, form, "Create Post", **fill(form, content="Hello", highlight="None"))
        assert titles(view) == ["Hello"]
        view = choose(port, session, view, str(pile))
        assert titles(view) == ["Первый день"]


def test_mound_problems_and_the_way_back(data):
    home = data / "home"
    home.mkdir()
    with drive(data, "mound-for-pile", env={"TEZBAR_PORT_FIXTURE_HOME": str(home)}) as port:
        session, view = port.open("index")
        assert "No Piles Yet" in says(view)
        (home / "Piles").mkdir()
        (home / "Piles" / "piles.json").write_text("{broken", encoding="utf-8")
        view = press(port, session, view, "Refresh")
        assert "Pile Cannot Be Read" in says(view)
        gone = home / "gone"
        (home / "Piles" / "piles.json").write_text(json.dumps([{"name": "Gone", "path": str(gone)}]), encoding="utf-8")
        view = press(port, session, view, "Refresh")
        assert "No Journal in This Folder" in says(view)
        gone.mkdir()
        (gone / "index.json").write_text("[]", encoding="utf-8")
        view = press(port, session, view, "Refresh")
        assert "No Posts in Gone" in says(view)
        form = press(port, session, view, "Create Post")
        (gone / "index.json").write_text("[[", encoding="utf-8")
        form = wrong(port, session, form, "Create Post", "It was left as it is", **fill(form, content="x", highlight="None"))
        assert fields(form)["content"]["defaultValue"] == "x" and list(files(gone)) == ["index.json"]


# --- kimai ------------------------------------------------------------------------------------

KIMAI_TOKEN = "kimai-token-for-tests"
KIMAI = {"domain": "time.example.com", "token": KIMAI_TOKEN, "duration": "30"}


class Kimai(Site):
    """Answers with pages of two rows, so that every list needs more than one request."""

    def __init__(self):
        super().__init__()
        now = datetime.now().astimezone()
        self.entries = [
            {"id": 1, "project": 1, "activity": 10, "begin": now.strftime("%Y-%m-%dT%H:%M:%S%z"), "end": None, "duration": 0, "description": None},
            {"id": 2, "project": 2, "activity": 12, "begin": day() + "T09:00:05+0200", "end": day() + "T10:30:45+0200", "duration": 5440, "description": "Отчёт"},
            {"id": 3, "project": 99, "activity": 98, "begin": day(-1) + "T09:00:00+0200", "end": day(-1) + "T11:00:00+0200", "duration": 7200, "description": ""}]
        self.projects = [{"id": 1, "name": "Дом"}, {"id": 2, "name": "Work"}, {"id": 3, "name": "Zoo"}]
        self.activities = [{"id": 10, "name": "Any", "project": None}, {"id": 11, "name": "Paint", "project": 1}, {"id": 12, "name": "Code", "project": 2}]
        self.changes, self.login = [], {"authorization": "Bearer " + KIMAI_TOKEN}

    def answer(self, key, query, body, headers):
        for name, value in self.login.items():
            assert headers.get(name) == value, name
        method, path = key.split(" ", 1)
        path = path.removeprefix("time.example.com/api/")
        if method != "GET":
            self.changes.append((method, path, json.loads(body) if body else None))
            return self.change(method, path)
        if path == "timesheets":
            rows = [entry for entry in self.entries if (entry["end"] is None if query.get("active") else entry["begin"] >= query["begin"])]
        else:
            assert query["visible"] == "1"
            rows = {"projects": self.projects, "activities": self.activities}[path]
        page = int(query["page"])
        assert page <= max(1, (len(rows) + 1) // 2), "Kimai answers 404 beyond the last page"
        return 200, rows[2 * page - 2:2 * page], {"X-Total-Pages": str((len(rows) + 1) // 2)}

    def change(self, method, path):
        data = self.changes[-1][2]
        if method == "POST":
            ends = [datetime.fromisoformat(data[key]) for key in ("begin", "end") if data[key]]
            self.entries.insert(0, {"id": 50, **data, "duration": (ends[-1] - ends[0]).seconds})
            return self.entries[0]
        id = int(path.split("/")[1])
        if method == "DELETE":
            self.entries = [entry for entry in self.entries if entry["id"] != id]
            return 204, b""
        entry = next(entry for entry in self.entries if entry["id"] == id)
        entry.update(data or {"end": entry["begin"]})
        return entry


def test_kimai_logs_time(data):
    site = Kimai()
    with drive(data, "kimai", site, [KIMAI_TOKEN]) as port:
        session, form = port.open("log-time", preferences=KIMAI)
        assert fields(form)["activityDate"]["defaultValue"] == day() and fields(form)["duration"]["defaultValue"] == "30"
        assert [title for _, title in options(form, "project")] == ["Дом", "Work", "Zoo"]
        assert [title for _, title in options(form, "activity1")] == ["Any", "Paint"]
        form = port.act(session, fields(form)["project"]["actionId"], value="2")
        assert [title for _, title in options(form, "activity2")] == ["Any", "Code"], "only what fits the project"
        good = {"activityDate": day(-1), "duration": "90", "project": "2", "activity2": "12", "description": " Отчёт 🙂 "}
        for bad, words in [({"activityDate": "gestern"}, "Enter a day"), ({"duration": "1.5"}, "whole minutes"), ({"activity2": ""}, "Choose an activity")]:
            form = wrong(port, session, form, "Save", words, **fill(form, **{**good, **bad}))
        assert not site.changes and fields(form)["duration"]["defaultValue"] == "90", "what was typed stays"
        form = press(port, session, form, "Save", **fill(form, **good))
        assert site.changes == [("POST", "timesheets", {"begin": day(-1) + "T00:00:00", "end": day(-1) + "T01:30:00", "project": 2, "activity": 12, "description": "Отчёт 🙂"})]
        assert "Saved the time log" in says(form) and options(form, "project")[0][1] == "Work", "what was used comes first"
        assert [title for _, title in options(form, "activity2")] == ["Code", "Any"]
        form = press(port, session, form, "Save", **fill(form, activityDate=day(-2) + " 14:30", duration="0", project="2", activity2="10", description=""))
        body = site.changes[-1][2]
        assert (body["begin"], body["end"]) == (day(-2) + "T14:30:00", None) and "Started the timer" in says(form)
        press(port, session, form, "Save", **fill(form, activityDate=day(), duration="", project="2", activity2="10", description=""))
        begin = datetime.fromisoformat(site.changes[-1][2]["begin"])
        assert timedelta(0) <= datetime.now() - begin < timedelta(minutes=2), "today means now"


def test_kimai_entries_are_shown_and_edited(data):
    site = Kimai()
    with drive(data, "kimai", site, [KIMAI_TOKEN]) as port:
        session, view = port.open("timesheets", preferences=KIMAI)
        assert titles(view) == ["Дом", "Work", "Project #99"]
        sections = titles(view, "List.Section")
        assert sections[0] == "Running · 1 active" and sections[1].endswith(" · 01:30 total") and sections[2].endswith(" · 02:00 total")
        assert "Stop Timer" in offers(view, "Дом") and "Stop Timer" not in offers(view, "Work")
        assert titles(port.search(session, "отчёт code")) == ["Work"]
        view = port.search(session, "")

        form = press(port, session, view, "Edit Time Entry", "Work")
        assert [fields(form)[name]["defaultValue"] for name in ("begin", "end0", "duration0", "activity2", "description")] == [day() + " 09:00", day() + " 10:30", "01:30", "12", "Отчёт"]
        form = port.act(session, fields(form)["duration0"]["actionId"], value="02:00")
        assert fields(form)["end1"]["defaultValue"] == day() + " 11:00", "the end follows the duration"
        form = port.act(session, fields(form)["end1"]["actionId"], value=day() + " 10:00")
        assert fields(form)["duration1"]["defaultValue"] == "01:00", "the duration follows the end"
        values = {"begin": day() + " 09:00", "end1": day() + " 08:00", "duration1": "01:00", "project": "2", "activity2": "12", "description": "Отчёт 2"}
        form = wrong(port, session, form, "Save Changes", "after the start", **fill(form, **values))
        form = wrong(port, session, form, "Save Changes", "for example 08:00", **fill(form, **{**values, "end1": day() + " 10:00", "duration1": "1h"}))
        assert not site.changes
        view = press(port, session, form, "Save Changes", **fill(form, **{**values, "end1": day() + " 10:00"}))
        assert site.changes == [("PATCH", "timesheets/2", {"begin": day() + "T09:00:05", "end": day() + "T10:00:00", "project": 2, "activity": 12, "description": "Отчёт 2"})]
        assert "Updated the time entry" in says(view)

        form = press(port, session, view, "Edit Time Entry", "Project #99")
        assert options(form, "project")[0] == ("99", "Project #99") and options(form, "activity99")[0] == ("98", "Activity #98")
        view = back(port, session, form)

        port.say["response"] = 0
        press(port, session, view, "Stop Timer", "Дом")
        press(port, session, view, "Delete Time Entry", "Work")
        assert len(made(port, "dialog.confirm")) == 2 and len(site.changes) == 1
        port.say["response"] = 1
        view = press(port, session, view, "Stop Timer", "Дом")
        assert site.changes[1:] == [("PATCH", "timesheets/1/stop", None)] and "Stopped the timer" in says(view)
        view = press(port, session, view, "Delete Time Entry", "Project #99")
        assert site.changes[2:] == [("DELETE", "timesheets/3", None)] and titles(view) == ["Дом", "Work"]
        site.down, before = (500, "x"), site.count("DELETE")
        wrong(port, session, view, "Delete Time Entry", "may have arrived", "Work")
        assert site.count("DELETE") == before + 1, "sent once, also without a good answer"


def test_kimai_stop_timer(data):
    site = Kimai()
    with drive(data, "kimai", site, [KIMAI_TOKEN]) as port:
        port.say["response"] = 0
        port.open("stop-timer", preferences=KIMAI)
        assert len(made(port, "dialog.confirm")) == 1 and not site.changes
        port.say["response"] = 1
        _, reply = port.open("stop-timer", preferences=KIMAI)
        assert site.changes == [("PATCH", "timesheets/1/stop", None)] and "Stopped the timer" in says(reply)
        _, reply = port.open("stop-timer", preferences=KIMAI)
        assert "No timer is running" in says(reply) and len(site.changes) == 1
        port.open("stop-timer", error="Kimai Domain Needed")
        site.down = (503, "x")
        port.open("stop-timer", preferences=KIMAI, error="Service Trouble")


def test_kimai_problems_and_the_way_back(data):
    site = Kimai()
    with drive(data, "kimai", site, [KIMAI_TOKEN, "api-password-for-tests"]) as port:
        for preferences, words in [({}, "Kimai Domain Needed"), ({"domain": "a b"}, "Check the Kimai Domain"), ({"domain": "u:p@time.example.com", "token": "x"}, "Check the Kimai Domain"), ({"domain": "time.example.com", "email": "a@b.c"}, "API Token Needed")]:
            session, view = port.open("timesheets", preferences=preferences)
            assert words in says(view) and not site.calls, words
        press(port, session, view, "Open Settings")
        assert made(port, "settings.open")
        for command, good in [("log-time", "Save"), ("timesheets", "Edit Time Entry")]:
            session, view = port.open(command, preferences={**KIMAI, "domain": "https://time.example.com/api/"})
            for down, words in [((401, {"message": KIMAI_TOKEN + " is wrong"}), "Not Accepted"), ((503, "x"), "Service Trouble"), ((200, "[" * 5000), "Unexpected Answer"), ((200, {"a": 1}), "Unexpected Answer"), ((404, "x"), "Not Found")]:
                site.down = down
                view = press(port, session, view, "Refresh")
                assert words in says(view), (down, view)
            site.down = (302, "", {"Location": "/other.example.com/steal"})
            view = press(port, session, view, "Refresh")
            assert "HTTP 302" in says(view) and site.count("other.example.com") == 0, "a redirect is not followed"
            site.down = None
            assert good in says(press(port, session, view, "Refresh"))
        # A home server without https and an older version with a password.
        site.login = {"x-auth-user": "a@b.c", "x-auth-token": "api-password-for-tests"}
        _, view = port.open("timesheets", preferences={"protocol": "http", "domain": "time.example.com", "email": "a@b.c", "password": "api-password-for-tests"})
        assert titles(view) == ["Дом", "Work", "Project #99"]
        site.projects = []
        site.login = {}
        _, view = port.open("log-time", preferences=KIMAI)
        assert "Your Kimai shows no project" in says(view)


def menu(port):
    """The menu bar item as it is now: (title, titles of the entries)."""
    last = made(port, "tray.set")[-1]
    return last["title"], [entry["title"] for entry in last["items"]]


def click(port, title, error=None):
    entry = next(e for e in made(port, "tray.set")[-1]["items"] if e["title"] == title)
    return port.request("background.event", resourceId="logged-hours", actionId=entry["id"], error=error)


def until(port, ready):
    """Serves the background work until `ready()`."""
    end = time.time() + 15
    while not ready():
        assert time.time() < end, f"nothing happened: {port.calls[-3:]}"
        port.request("background.event", resourceId="logged-hours", actionId="old", error="no longer available")
        time.sleep(0.05)


def test_kimai_hours_in_the_menu_bar(data):
    site, today = Kimai(), datetime.now()
    week = "03:30" if today.weekday() != 6 else "01:30"
    month = "03:30" if today.day != 1 else "01:30"
    with drive(data, "kimai", site, [KIMAI_TOKEN]) as port:
        port.open("logged-hours", preferences=KIMAI)
        entries = ["Today: 01:30", f"This Week: {week}", f"This Month: {month}", "-", "Add Time Log", "Stop Active Timer", "-", "Refresh Now", "Open Settings", "Remove This Item"]
        assert menu(port) == ("01:30", entries) and made(port, "background.retain")[0]["durable"] is True
        assert next(e for e in made(port, "tray.set")[-1]["items"] if e["title"] == "Add Time Log")["commandName"] == "log-time"
        port.say["response"] = 0
        click(port, "Stop Active Timer")
        assert made(port, "dialog.confirm") and not site.changes
        port.say["response"] = 1
        click(port, "Stop Active Timer")
        assert site.changes == [("PATCH", "timesheets/1/stop", None)]
        click(port, "Stop Active Timer", error="No timer is running")
        site.down = (503, "x")
        click(port, "Refresh Now")
        assert "Service Trouble" in menu(port)[1][0]
        site.down = None
        # A new entry reaches the item without a click.
        session, form = port.open("log-time", preferences=KIMAI)
        press(port, session, form, "Save", **fill(form, activityDate=day() + " 00:00", duration="60", project="1", activity1="10", description=""))
        until(port, lambda: menu(port)[0] == "02:30")
    # The app starts again and hands the item back.
    with drive(data, "kimai", site, [KIMAI_TOKEN]) as port:
        port.request("background.activate", key="logged-hours", data={})
        until(port, lambda: made(port, "tray.set"))
        assert menu(port)[0] == "02:30"
        click(port, "Remove This Item")
        assert made(port, "tray.remove") and made(port, "background.release")
    assert not list((data / "ext").glob("*.protected"))


# --- promptnote -------------------------------------------------------------------------------

PASSWORD, PIN = "password-for-tests", "pin-for-tests"
BASE = "tafnybfhwybgijozwfyq.supabase.co"
PROMPT_SECRETS = [PASSWORD, PIN, "access-token-1", "access-token-2", "refresh-token-1", "refresh-token-2"]
# Made with another implementation: PBKDF2 and AES-256-GCM of Node.js, as the web app does it.
SEALED = {"iv": "aXYtZm9yLXRlc3Rz", "snippetIds": ["s9"], "ciphertext": "+mRkXVJK+DPYBTliyfh2iwGwzeR9sdSF9jgba9WawtDkllFE1H0l/+bOpFt5zUqxJQtzmki6w4RRDZDn4c77+eFzF0UO0cBOM8zMiHYMPGffsA=="}


def note(id, title, updated, tags=(), **more):
    return {"id": id, "user_id": "u-1", "title": title, "tags": list(tags), "updated_at": f"2026-12-{updated:02}T10:00:00+00:00", "deleted": False,
            "archived": False, "archived_at": None, "pinned": False, "pinned_at": None, "is_protected": False, "encrypted_content": None, **more}


def snippet(id, note, version, content, **more):
    return {"id": id, "note_id": note, "user_id": "u-1", "version": version, "title": "", "content": content, "favorite": False, "upvotes": 0, "downvotes": 0,
            "created_at": f"2026-12-0{version}T10:00:00+00:00", **more}


class Prompts(Site):
    """A small stand-in for the tables behind PromptNote."""

    def __init__(self):
        super().__init__()
        self.tables = {
            "notes": [note("n1", "Идея", 1, ["ai/work", "home"], pinned=True, pinned_at="2026-12-01T10:00:00+00:00"), note("n2", "Plan", 3, ["ai/work/deep"]), note("n3", "Old", 2, ["old"], archived=True, archived_at="2026-12-02T10:00:00+00:00"),
                      note("n4", "Trash", 4, deleted=True), note("n9", "Vault", 2, is_protected=True, encrypted_content=SEALED)],
            "snippets": [snippet("s1", "n1", 1, "first"), snippet("s2", "n1", 2, "second **text**\n🙂", favorite=True), snippet("s3", "n2", 1, "paint"), snippet("s9", "n9", 1, "")],
            "user_pin_settings": [{"user_id": "u-1", "pin_salt": "c2FsdC1mb3ItdGVzdHMtMQ==", "pin_hash": "72ron+6AgFnrxoeK0Svof9SiS2R0L26q3EIJietl45c=", "pin_hint": "Как обычно"}]}
        self.round, self.alive, self.lost, self.changes = 0, True, False, []

    def row(self, table, id):
        return next(row for row in self.tables[table] if row["id"] == id)

    def session(self):
        self.round += 1
        return {"access_token": f"access-token-{self.round}", "refresh_token": f"refresh-token-{self.round}", "expires_in": 3600, "user": {"id": "u-1"}}

    def answer(self, key, query, body, headers):
        method, path = key.split(" ", 1)
        path, data = path.removeprefix(BASE), json.loads(body) if body else None
        assert headers["apikey"].count(".") == 2
        if path == "/auth/v1/token":
            if query["grant_type"] == "password":
                right = data == {"email": "anna@example.com", "password": PASSWORD}
            else:
                right = self.alive and data == {"refresh_token": f"refresh-token-{self.round}"}
            return self.session() if right else (400, {"error_code": "invalid", "msg": "Invalid login credentials"})
        if path == "/auth/v1/logout":
            assert query == {"scope": "local"}
            return 204, b""
        if not self.alive or headers["authorization"] != f"Bearer access-token-{self.round}":
            return 401, {"message": "JWT expired"}
        table = path.removeprefix("/rest/v1/")
        return self.work(method, self.tables[table], table, query, data)

    def work(self, method, rows, table, query, data):
        wanted = {name: value[3:] for name, value in query.items() if value.startswith("eq.")}
        found = [row for row in rows if all(str(row.get(name)).lower() == value.lower() for name, value in wanted.items()) and not ("or" in query and row.get("deleted"))]
        if method == "GET":
            assert query["limit"] == "1000"
            if "order" in query:
                key, _, way = query["order"].split(",")[0].partition(".")
                found = sorted(found, key=lambda row: str(row[key]), reverse=way == "desc")
            return found[int(query["offset"]):][:1000]
        self.changes.append((method, table, wanted.get("id") or data["id"], data))
        if method == "POST":
            assert data["user_id"] == "u-1"
            if any(row["id"] == data["id"] for row in rows):
                return 409, {"message": "duplicate key value violates unique constraint"}
            rows.append({**(note("", "", 9) if table == "notes" else {}), **data})
            return (500, {"message": "x"}) if self.lost else (201, b"")
        for row in found:
            row.update(data)
        return [{"id": row["id"]} for row in found]


def signed(port, command="search-notes"):
    """Logs in and opens the command."""
    session, view = port.open(command)
    form = press(port, session, view, "Log In with Email", "Log In with Email")
    return session, press(port, session, form, "Log In", **fill(form, email="anna@example.com", password=PASSWORD))


def test_promptnote_login_renewal_and_logout(data):
    site = Prompts()
    with drive(data, "promptnote", site, [*PROMPT_SECRETS, "another-password"]) as port:
        session, view = port.open("search-notes")
        assert titles(view) == ["Log In with Email", "Set Password on Web", "Create Account"] and not site.calls
        press(port, session, view, "Set Password on Web", "Set Password on Web")
        press(port, session, view, "Create Account", "Create Account")
        assert opened(port) == ["https://app.promptnoteapp.com/?action=set-password", "https://app.promptnoteapp.com/"], opened(port)
        form = press(port, session, view, "Log In with Email", "Log In with Email")
        form = wrong(port, session, form, "Log In", "Enter your password", **fill(form, email="anna@example.com", password=""))
        form = wrong(port, session, form, "Log In", "Invalid login credentials", **fill(form, email="anna@example.com", password="another-password"))
        assert fields(form)["email"]["defaultValue"] == "anna@example.com" and fields(form)["password"]["defaultValue"] == ""
        view = press(port, session, form, "Log In", **fill(form, email="anna@example.com", password=PASSWORD))
        assert titles(view) == ["Идея", "Plan", "Vault"] and "Logged in" in says(view)
    with drive(data, "promptnote", site, PROMPT_SECRETS) as port:
        session, view = port.open("search-notes")
        assert titles(view) == ["Идея", "Plan", "Vault"], "the login is kept"
        site.round = 1.5  # The first token is refused, and its renewal gives the second.
        renew = site.answer

        def answer(key, query, body, headers):
            if "refresh_token" in body:
                assert json.loads(body) == {"refresh_token": "refresh-token-1"}
                site.round = 1
                return site.session()
            return renew(key, query, body, headers)
        site.answer = answer
        view = press(port, session, view, "Refresh", "Plan")
        assert titles(view) == ["Идея", "Plan", "Vault"] and site.round == 2
        site.answer, before = renew, len(site.calls)
        view = press(port, session, view, "Refresh", "Plan")
        assert len(site.calls) == before + 2, "a good token is not renewed"
        view = press(port, session, view, "Logout", "Plan")
        assert "Log In with Email" in titles(view) and site.calls[-1][0].endswith("/auth/v1/logout")
        assert "Log In with Email" in titles(port.open("favorites")[1])
        assert not list((data / "ext").glob("session*")), "no token is left"
        _, view = signed(port)
        # The service ended the session.
        site.alive = False
        _, view = port.open("search-notes")
        assert "Log In with Email" in titles(view)


def test_promptnote_notes_are_found_and_changed(data):
    site = Prompts()
    with drive(data, "promptnote", site, PROMPT_SECRETS) as port:
        session, view = signed(port)
        assert titles(view, "List.Section") == ["Pinned · 1 note", "Recent · 2 notes"] and "2 snippets" in says(view)
        assert titles(port.search(session, "deep")) == ["Plan"]
        assert "No Results" in says(port.search(session, "trash"))
        view = port.search(session, "")
        press(port, session, view, "Copy Latest Snippet", "Идея")
        assert copied(port) == ["second **text**\n🙂"]
        view = wrong(port, session, view, "Copy Latest Snippet", "enter your PIN first", "Vault")
        press(port, session, view, "Open in Web", "Plan")
        press(port, session, view, "Send Feedback", "Plan")
        assert opened(port)[0] == "https://app.promptnoteapp.com/note/n2" and "featurebase" in opened(port)[1]

        view = press(port, session, view, "Pin", "Plan")
        method, table, id, body = site.changes.pop()
        assert (method, table, id, body["pinned"]) == ("PATCH", "notes", "n2", True) and body["pinned_at"] == body["updated_at"]
        assert titles(view) == ["Plan", "Идея", "Vault"], "the last pinned one is first"
        view = press(port, session, view, "Unpin", "Plan")
        assert site.changes.pop()[3]["pinned_at"] is None

        form = press(port, session, view, "Edit Note", "Идея")
        assert options(form, "tags") == [(tag, tag) for tag in ("ai/work", "ai/work/deep", "home", "old")] and fields(form)["tags"]["defaultValue"] == ["ai/work", "home"]
        view = press(port, session, form, "Save Changes", **fill(form, title="Идея", tags=["home"], newTag=" new/one "))
        _, _, id, body = site.changes.pop()
        assert id == "n1" and set(body) == {"tags", "updated_at"} and body["tags"] == ["home", "new/one"]
        form = press(port, session, view, "Edit Note", "Идея")
        view = press(port, session, form, "Save Changes", **fill(form, title="Мысль", tags=["home"], newTag=""))
        assert site.changes.pop()[3]["title"] == "Мысль" and "Мысль" in titles(view)

        view = press(port, session, view, "Archive", "Plan")
        assert site.changes.pop()[3]["archived"] is True and titles(view) == ["Мысль", "Vault"]
        port.say["response"] = 0
        press(port, session, view, "Delete", "Мысль")
        assert made(port, "dialog.confirm") and not site.changes
        port.say["response"] = 1
        view = press(port, session, view, "Delete", "Мысль")
        assert site.changes.pop()[3]["deleted"] is True and titles(view) == ["Vault"] and not site.changes

        session, view = port.open("archive")
        assert titles(view) == ["Plan", "Old"]
        view = press(port, session, view, "Unarchive", "Old")
        assert site.changes.pop()[3]["archived_at"] is None and titles(view) == ["Plan"]
        view = press(port, session, view, "Delete Permanently", "Plan")
        assert len(made(port, "dialog.confirm")) == 3 and "No Archived Notes" in says(view)
        site.tables["notes"] = [row for row in site.tables["notes"] if row["id"] != "n3"]


def test_promptnote_versions(data):
    site = Prompts()
    with drive(data, "promptnote", site, PROMPT_SECRETS) as port:
        session, view = signed(port)
        view = press(port, session, view, "View Snippets", "Идея")
        assert titles(view) == ["Version 2", "Version 1"] and "second \\*\\*text\\*\\*" in says(view).replace("\\\\", "\\")
        press(port, session, view, "Copy to Clipboard", "Version 1")
        assert copied(port) == ["first"]
        view = press(port, session, view, "Add to Favorites", "Version 1")
        assert site.changes.pop() == ("PATCH", "snippets", "s1", {"favorite": True}) and "Remove from Favorites" in offers(view, "Version 1")
        view = press(port, session, view, "Upvote", "Version 1")
        assert site.changes.pop()[3] == {"upvotes": 1, "downvotes": 0}
        view = press(port, session, view, "Downvote", "Version 1")
        assert site.changes.pop()[3] == {"downvotes": 1, "upvotes": 0}
        view = press(port, session, view, "Downvote", "Version 1")
        assert site.changes.pop()[3] == {"downvotes": 0} and not site.changes

        form = press(port, session, view, "Create New Version", "Version 2")
        form = wrong(port, session, form, "Create Snippet", "Enter the text", **fill(form, title="", content=" "))
        site.lost = True
        form = wrong(port, session, form, "Create Snippet", "cannot make a second one", **fill(form, title="T", content="third"))
        site.lost = False
        view = press(port, session, form, "Create Snippet", **fill(form, title="T", content="third!"))
        third = [row for row in site.tables["snippets"] if row["note_id"] == "n1" and row["version"] == 3]
        assert [row["content"] for row in third] == ["third!"] and titles(view) == ["Version 3", "Version 2", "Version 1"]
        assert site.changes[-1][:3] == ("PATCH", "notes", "n1") and list(site.changes[-1][3]) == ["updated_at"]

        site.changes.clear()
        form = press(port, session, view, "Edit Snippet", "Version 2")
        assert fields(form)["content"]["defaultValue"] == "second **text**\n🙂"
        view = press(port, session, form, "Save Changes", **fill(form, title="", content="better"))
        assert site.changes[0] == ("PATCH", "snippets", "s2", {"content": "better"}) and "better" in says(view)
        assert titles(port.search(session, "better")) == ["Version 2"]
        view = port.search(session, "")
        site.tables["snippets"] = [row for row in site.tables["snippets"] if row["id"] != "s1"]
        wrong(port, session, view, "Upvote", "not there any more", "Version 1")


def test_promptnote_new_notes_are_made_once(data):
    site = Prompts()
    with drive(data, "promptnote", site, PROMPT_SECRETS) as port:
        session, form = signed(port, "create-note")
        assert options(form, "tags")[0] == ("ai/work", "ai/work")
        form = wrong(port, session, form, "Create Note", "Enter the text", **fill(form, title="x", content="", tags=[], newTag=""))
        assert not site.changes
        site.lost = True
        good = {"title": "Письмо", "content": "Напиши письмо", "tags": ["home"], "newTag": "mail"}
        form = wrong(port, session, form, "Create Note", "may have arrived", **fill(form, **good))
        site.lost = False
        form = press(port, session, form, "Create Note", **fill(form, **good))
        new = [row for row in site.tables["notes"] if row["title"] == "Письмо"]
        assert len(new) == 1 and new[0]["tags"] == ["home", "mail"] and len(new[0]["id"]) == 36
        assert [(row["version"], row["content"]) for row in site.tables["snippets"] if row["note_id"] == new[0]["id"]] == [(1, "Напиши письмо")]
        assert "Created the note" in says(form) and fields(form)["content"]["defaultValue"] == ""

        session, form = port.open("quick-capture")
        assert options(form, "noteId")[0] == ("new", "Create New Note") and "Vault" not in says(form) and "Old" not in says(form)
        form = press(port, session, form, "Save Snippet", **fill(form, content="more", noteId="n2", newNoteTitle=""))
        assert [row["version"] for row in site.tables["snippets"] if row["note_id"] == "n2"] == [1, 2] and "Saved the snippet" in says(form)
        before = len(site.tables["notes"])
        press(port, session, form, "Save Snippet", **fill(form, content="fresh", noteId="new", newNoteTitle=""))
        assert len(site.tables["notes"]) == before + 1 and site.tables["notes"][-1]["title"].startswith("Note 20")
        assert site.tables["snippets"][-1]["content"] == "fresh"


def test_promptnote_tags_and_favorites(data):
    site = Prompts()
    with drive(data, "promptnote", site, PROMPT_SECRETS) as port:
        session, view = signed(port, "browse-tags")
        assert titles(view) == ["ai", "\u2003work", "\u2003\u2003deep", "home", "old"]
        assert [props.get("subtitle") or "" for props in items(view)] == ["", "1 note", "1 note", "1 note", ""]
        found = press(port, session, view, "View Notes", "\u2003work")
        assert titles(found) == ["Идея"]
        view = back(port, session, found)
        assert "No note has exactly this tag" in says(press(port, session, view, "View Notes", "ai"))
        session, view = port.open("favorites")
        assert titles(view) == ["Идея"] and titles(view, "List.Section") == ["Notes with Favorite Snippets · 1 note"]


def test_promptnote_protected_notes(data):
    site = Prompts()
    with drive(data, "promptnote", site, PROMPT_SECRETS) as port:
        session, view = signed(port)
        form = press(port, session, view, "View Snippets", "Vault")
        assert "Как обычно" in says(form) and "Version" not in says(form)
        form = wrong(port, session, form, "Unlock", "Enter your PIN", **fill(form, pin=""))
        old = fields(form)["pin"]["id"]
        form = wrong(port, session, form, "Unlock", "This is not your PIN", **fill(form, pin="1111"))
        assert "1 failed attempt" in says(form) and fields(form)["pin"]["id"] != old, "the field is empty again"
        view = press(port, session, form, "Unlock", **fill(form, pin=PIN))
        assert titles(view) == ["Version 1"] and "Hidden words 🙂" in says(view) and "Секрет" in says(view)
        assert not {"Edit Snippet", "Create New Version"} & set(offers(view, "Version 1")), "they would be stored readable"
        press(port, session, view, "Copy to Clipboard", "Version 1")
        assert copied(port) == ["Hidden words 🙂"]
        view = back(port, session, view)
        press(port, session, view, "Copy Latest Snippet", "Vault")
        assert len(copied(port)) == 2
        view = press(port, session, view, "View Snippets", "Vault")
        form = press(port, session, view, "Lock Protected Notes", "Version 1")
        assert "Hidden words" not in says(form) and "pin" in fields(form)
        assert not list((data / "ext").glob("pin*"))
        assert not site.changes


def test_promptnote_problems_and_the_way_back(data):
    site = Prompts()
    with drive(data, "promptnote", site, PROMPT_SECRETS) as port:
        session, view = signed(port)
        for down, words in [((503, "x"), "Service Trouble"), ((429, ""), "Too Many Requests"), ((200, "[" * 5000), "Unexpected Answer"), ((200, {"a": 1}), "Unexpected Answer"), ((403, {"message": "access-token-1"}), "No Access")]:
            site.down = down
            view = press(port, session, view, "Refresh")
            assert words in says(view) and view["root"]["type"] == "List", (down, view)
        before = len(site.calls)
        site.down = (302, "", {"Location": "/other.example.com/steal"})
        view = press(port, session, view, "Refresh")
        assert "HTTP 302" in says(view) and site.count("other.example.com") == 0 and len(site.calls) <= before + 2, "a redirect is not followed"
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Идея", "Plan", "Vault"]
        site.down, before = (500, "x"), site.count("PATCH")
        wrong(port, session, view, "Archive", "may have arrived", "Plan")
        assert site.count("PATCH") == before + 1, "sent once, also without a good answer"


if __name__ == "__main__":
    run(globals())
