"""Protocol tests for the notes-services lane. Run through tools/verify.py."""
import base64
import json
import os
from pathlib import Path
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, MAC, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "sk-test-SECRET-123"
PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 40


class Host:
    """Synthetic host effects. Nothing here reaches the real clipboard, browser or screen."""

    def __init__(self, confirm=True, clipboard="", selection=""):
        self.confirm, self.asked, self.opened, self.copied, self.settings = confirm, [], [], [], []
        self.effects = {
            "host.dialog.confirm": self._confirm,
            "host.clipboard.read": lambda _: {"text": clipboard},
            "host.selection.read": lambda _: {"text": selection},
            "host.clipboard.write": lambda p: self.copied.append(p["text"]) or True,
            "host.shell.open": lambda p: self.opened.append(p["target"]) or True,
            "host.settings.open": lambda p: self.settings.append(p) or {},
        }

    def _confirm(self, params):
        self.asked.append(params)
        return {"response": 1 if self.confirm else 0}


class Server:
    """Answers `"METHOD path"` from a dictionary; a value may be a function of (query, body)."""

    def __init__(self, answers):
        self.answers, self.seen = answers, []

    def __call__(self, method, host, path, query, headers, body):
        try:
            data = json.loads(body) if body else None
        except ValueError:
            data = body
        headers = {k.lower(): v for k, v in headers.items()}
        self.seen.append((f"{method} {path}", host, {k: v[0] for k, v in parse_qs(query).items()}, headers, data))
        answer = self.answers.get(f"{method} {path}", (404, {"message": f"no route {path}"}))
        return answer(query, data) if callable(answer) else answer

    def sent(self, call):
        return [entry[4] for entry in self.seen if entry[0] == call]


def port(slug, data, host, origin=None, env=None):
    return Port(BINS, LANE, slug, data, host.effects, origin, env)


def markdown(view):
    return view["root"]["props"]["markdown"].replace("\\", "")


def shown(view):
    return json.dumps(view, ensure_ascii=False).replace("\\\\", "")


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id") == name)


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def needs_setup(slug, command, data, preferences, words):
    host = Host()
    with port(slug, data, host) as p:
        session, view = p.open(command, preferences=preferences)
        assert words in shown(view), view
        p.act(session, action(view, "Open Settings"))
        assert len(host.settings) == 1


# ---------------------------------------------------------------- capacities

CAP = {"communicationToken": SECRET}
SPACES = {"spaces": [{"id": "s1", "title": "Личное"}, {"id": "s2", "title": "Work"}]}


def test_capacities_needs_a_token(data):
    needs_setup("capacities", "open-spaces", data, {}, "communication token")


def test_capacities_open_spaces(data):
    server, host = Server({"GET /spaces": (200, SPACES)}), Host()
    with web(server) as (origin, _), port("capacities", data, host, origin) as p:
        session, view = p.open("open-spaces", preferences=CAP)
        assert titles(view) == ["Личное", "Work"], view
        row = items(view)[0]
        assert row["actionIds"][0] == action(view, "Open in Capacities", row)
        p.act(session, action(view, "Open in Capacities", row))
        p.act(session, action(view, "Open in Browser", row))
        assert host.opened == ["capacities://s1", "https://app.capacities.io/s1"], host.opened
        p.act(session, action(view, "Copy Space ID", row))
        assert host.copied == ["s1"]
        assert server.seen[0][1] == "localhost" and server.seen[0][3]["authorization"] == f"Bearer {SECRET}"


def test_capacities_search_content(data):
    hits = {"results": [
        {"id": "n1", "spaceId": "s1", "structureId": "RootPage", "title": "Кот 🙂",
         "highlights": [{"snippets": ["my <b>cat</b> [x]"]}]},
        {"id": "n2", "spaceId": "s2", "structureId": "own-type", "title": "", "highlights": []},
    ]}
    server = Server({
        "GET /spaces": (200, SPACES), "POST /search": (200, hits),
        "GET /space-info": (200, {"structures": [{"id": "own-type", "title": "Recipe"}]}),
    })
    host = Host()
    with web(server) as (origin, _), port("capacities", data, host, origin) as p:
        session, view = p.open("search-content", preferences=CAP)
        assert not items(view) and not server.sent("POST /search")
        view = p.search(session, "cat")
        assert titles(view) == ["Кот 🙂", "Untitled"], view
        assert "**cat**" in shown(view) and "Recipe" in shown(view)
        assert server.sent("POST /search") == [{"mode": "fullText", "searchTerm": "cat", "spaceIds": ["s1", "s2"]}]
        p.act(session, action(view, "Open in Capacities", items(view)[0]))
        assert host.opened == ["capacities://s1/n1"]
        choice = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = p.act(session, choice, value="s2")
        assert server.sent("POST /search")[-1]["spaceIds"] == ["s2"]
        server.answers["POST /search"] = (200, {"results": []})
        assert "Nothing found" in shown(p.search(session, "zzz"))


def test_capacities_create_weblink(data):
    server = Server({"GET /spaces": (200, SPACES), "POST /save-weblink": (200, "")})
    host = Host(clipboard="https://example.com/a")
    with web(server) as (origin, _), port("capacities", data, host, origin) as p:
        session, view = p.open("create-weblink", preferences=CAP)
        assert field(view, "url")["defaultValue"] == "https://example.com/a"
        view = p.act(session, action(view, "Save Weblink"), url="nope", tags="a, b", mdText="", space="s2")
        assert field(view, "url")["error"] and field(view, "tags")["defaultValue"] == "a, b"
        assert not server.sent("POST /save-weblink")
        view = p.act(session, action(view, "Save Weblink"), url="https://example.com/b", tags="a, b", mdText="Текст", space="s2")
        assert "# Saved" in markdown(view), view
        assert server.sent("POST /save-weblink") == [
            {"spaceId": "s2", "url": "https://example.com/b", "mdText": "Текст", "tags": ["a", "b"]}]


@mac_only
def test_mac_forms_start_with_the_open_browser_tab(data):
    tools = FakeTools(data, osascript="print('https://example.com/tab\\nA page')")
    server, host = Server({"GET /spaces": (200, SPACES)}), Host(clipboard="https://example.com/copied")
    with web(server) as (origin, _), port("capacities", data / "store", host, origin, tools.env) as p:
        _, view = p.open("create-weblink", preferences=CAP)
        assert field(view, "url")["defaultValue"] == "https://example.com/tab", view
        assert tools.calls()[0][1:4] == ["-l", "JavaScript", "-e"], tools.calls()
        tools.put("osascript", "sys.exit(1)")  # No browser is open, or macOS refused.
        _, view = p.open("create-weblink", preferences=CAP)
        assert field(view, "url")["defaultValue"] == "https://example.com/copied", view


def test_capacities_create_task(data):
    server = Server({"GET /spaces": (200, {"spaces": SPACES["spaces"][:1]}), "POST /save-task": (200, {})})
    with web(server) as (origin, _), port("capacities", data, Host(), origin) as p:
        session, view = p.open("create-task", preferences=CAP)
        values = dict(title="Позвонить", mdText="", priority="high", date="2026-02-30", deadline="")
        view = p.act(session, action(view, "Create Task"), **values)
        assert field(view, "date")["error"] and field(view, "title")["defaultValue"] == "Позвонить"
        view = p.act(session, action(view, "Create Task"), **{**values, "date": "2026-02-03"})
        assert "# Saved" in markdown(view), view
        assert server.sent("POST /save-task") == [{
            "spaceId": "s1", "title": "Позвонить", "priority": "high",
            "date": {"dateResolution": "day", "startTime": "2026-02-03T00:00:00.000Z"}}]


def test_capacities_daily_note_keeps_text_after_failure(data):
    server = Server({"GET /spaces": (200, SPACES), "POST /save-to-daily-note": (504, "")})
    host = Host(confirm=False)
    with web(server) as (origin, _), port("capacities", data, host, origin) as p:
        session, view = p.open("save-to-daily-note", preferences=CAP)
        view = p.act(session, action(view, "Save"), mdText="важно", space="s1")
        assert "Not saved" in shown(view) and "may still have arrived" in shown(view), view
        p.dispose(session)
        # The text is still there after the command was closed.
        session, view = p.open("save-to-daily-note", preferences=CAP)
        assert field(view, "mdText")["defaultValue"] == "важно"
        server.answers["POST /save-to-daily-note"] = (200, "")
        view = p.act(session, action(view, "Save"), mdText="важно", space="s1")
        assert len(host.asked) == 1 and len(server.sent("POST /save-to-daily-note")) == 1
        host.confirm = True
        view = p.act(session, action(view, "Save"), mdText="важно", space="s1")
        assert "# Saved" in markdown(view)
        assert server.sent("POST /save-to-daily-note")[-1] == {"spaceId": "s1", "mdText": "важно"}
        session, view = p.open("save-to-daily-note", preferences=CAP)
        assert "defaultValue" not in field(view, "mdText")


def recovery(slug, command, data, preferences, route, good, sign, open_args=None):
    """Every kind of failure is readable, hides the key, and Refresh recovers from it."""
    failures = [(401, "no"), (404, {"message": f"bad {SECRET}"}), (429, "", {"Retry-After": "7"}),
                (503, "<html>down</html>"), (200, "not json"), (302, "", {"Location": "https://evil.example"})]
    words = ["did not accept your key", "could not find", "7 s", "having problems", "could not be read", "redirected"]
    server = Server({**good, route: failures[0]})
    with web(server) as (origin, _), port(slug, data, Host(), origin) as p:
        session, view = p.open(command, preferences=preferences, **(open_args or {}))
        for index, word in enumerate(words):
            server.answers[route] = failures[index]
            view = p.act(session, action(view, "Refresh"))
            assert word in shown(view), (word, view)
            assert SECRET not in shown(view) and "<html>" not in shown(view)
        server.answers[route] = good[route]
        view = p.act(session, action(view, "Refresh"))
        assert sign in shown(view), view


def test_capacities_recovers(data):
    recovery("capacities", "open-spaces", data, CAP, "GET /spaces", {"GET /spaces": (200, SPACES)}, "Личное")


# ---------------------------------------------------------------- supernotes

SN = {"apiKey": SECRET}


def card(key, name, markup="text", **more):
    return {"data": {"id": key, "name": name, "markup": markup, "html": f"<p>{markup}</p>", "tags": ["идея"],
                     "created_when": "2026-01-02T03:04:05Z", "modified_when": "2026-01-02T03:04:05Z", **more},
            "membership": {"perms": 8190}}


def test_supernotes_needs_a_key(data):
    needs_setup("supernotes", "search", data, {}, "API key")


def test_supernotes_search_view_and_junk(data):
    server = Server({
        "POST /v1/cards/get/select": (200, {"c1": card("c1", "Рецепт", "**soup** ![x](https://t.example/p.png)")}),
        "PATCH /v1/cards": (200, [{"card_id": "c1", "success": False, "payload": "No access"}]),
    })
    host = Host(confirm=False)
    with web(server) as (origin, _), port("supernotes", data, host, origin) as p:
        session, view = p.open("search", preferences=SN)
        assert "Search your cards" in shown(view)
        view = p.search(session, "суп")
        assert titles(view) == ["Рецепт"], view
        assert server.seen[0][1] == "api.supernotes.app" and server.seen[0][3]["api-key"] == SECRET
        assert server.sent("POST /v1/cards/get/select") == [{"search": "суп", "include_membership_statuses": [1, 2]}]
        row = items(view)[0]
        assert row["actionIds"][0] == action(view, "View Card", row)
        p.act(session, action(view, "Copy Markdown", row))
        assert host.copied == ["**soup** ![x](https://t.example/p.png)"]
        view = p.act(session, action(view, "View Card", row))
        text = view["root"]["props"]["markdown"]
        assert "**soup**" in text and "\\![x]" in text, text
        p.act(session, action(view, "Open in Supernotes"))
        assert host.opened == ["supernotes:/?preview=c1"]
        view = p.act(session, action(view, "Junk Card"))
        assert len(host.asked) == 1 and not server.sent("PATCH /v1/cards")
        host.confirm = True
        view = p.act(session, action(view, "Junk Card"))
        assert "No access" in shown(view), view
        server.answers["PATCH /v1/cards"] = (200, [{"card_id": "c1", "success": True}])
        view = p.act(session, action(view, "Junk Card"))
        assert server.sent("PATCH /v1/cards")[-1] == {"c1": {"membership": {"status": -2}}}
        assert "Рецепт" not in titles(view), view


def test_supernotes_recently_viewed(data):
    server = Server({"POST /v1/cards/get/select": (200, {"c1": card("c1", "One")})})
    with web(server) as (origin, _), port("supernotes", data, Host(), origin) as p:
        session, _ = p.open("search", preferences=SN)
        view = p.search(session, "one")
        p.act(session, action(view, "View Card"))
        session, view = p.open("search", preferences=SN)
        assert titles(view) == ["One"], view
        view = p.act(session, action(view, "Remove from Recently Viewed"))
        assert not items(view)


def test_supernotes_create(data):
    refused = (200, [{"success": False, "payload": "Card limit reached"}])
    server = Server({"POST /v1/cards/simple": refused})
    with web(server) as (origin, _), port("supernotes", data, Host(), origin) as p:
        session, view = p.open("create", preferences=SN)
        view = p.act(session, action(view, "Create Card"), name=" ", markup="x")
        assert field(view, "name")["error"] and not server.seen
        view = p.act(session, action(view, "Create Card"), name="Имя", markup="Текст")
        assert "Card limit reached" in shown(view) and field(view, "markup")["defaultValue"] == "Текст", view
        server.answers["POST /v1/cards/simple"] = (200, [{"success": True, "card_id": "n1", "payload": card("n1", "Имя", "Текст")}])
        view = p.act(session, action(view, "Create Card"), name="Имя", markup="Текст")
        assert "# Имя" in markdown(view), view
        assert server.sent("POST /v1/cards/simple")[-1] == {"name": "Имя", "markup": "Текст"}


def test_supernotes_daily(data):
    server = Server({"PUT /v1/cards/daily": (200, {})})
    with web(server) as (origin, _), port("supernotes", data, Host(), origin) as p:
        _, reply = p.open("daily", preferences=SN, arguments={"content": "Привет"})
        assert reply["mode"] == "no-view" and "today" in reply["message"], reply
        sent = server.sent("PUT /v1/cards/daily")
        assert [s["markup"] for s in sent] == ["Привет"] and len(sent[0]["local_date"]) == 10
        server.answers["PUT /v1/cards/daily"] = (503, "")
        session, view = p.open("daily", preferences=SN, arguments={"content": "Второй"})
        assert field(view, "content")["defaultValue"] == "Второй" and "having problems" in shown(view), view
        server.answers["PUT /v1/cards/daily"] = (200, {})
        # A new text joins the one that waits, and nothing is sent before the user looks.
        session, view = p.open("daily", preferences=SN, arguments={"content": "Третий"})
        assert field(view, "content")["defaultValue"] == "Второй\n\nТретий", view
        assert len(server.sent("PUT /v1/cards/daily")) == 2
        view = p.act(session, action(view, "Add to Daily Card"), content="Второй\n\nТретий")
        assert "# Saved" in markdown(view)


def test_supernotes_daily_text_survives_missing_key(data):
    server = Server({"PUT /v1/cards/daily": (200, {})})
    with web(server) as (origin, _), port("supernotes", data, Host(), origin) as p:
        _, view = p.open("daily", arguments={"content": "не потерять"})
        assert "API key" in shown(view)
        _, reply = p.open("daily", preferences=SN, arguments={"content": "не потерять"})
        assert reply["mode"] == "no-view" and len(server.sent("PUT /v1/cards/daily")) == 1, reply


def test_supernotes_send(data):
    server = Server({
        "PUT /v1/cards/daily": (200, {}), "PUT /v1/cards/simple/c1/append": (504, ""),
        "POST /v1/cards/get/select": (200, {"c1": card("c1", "Target")}),
        "POST /v1/cards/simple": (200, [{"success": True, "card_id": "n1", "payload": card("n1", "Selected")}]),
    })
    host = Host(selection="Selected #тег", clipboard="Copied")
    with web(server) as (origin, _), port("supernotes", data, host, origin) as p:
        session, view = p.open("send", preferences=SN)
        assert titles(view) == ["Today's Card", "New Card"], view
        view = p.act(session, action(view, "Create Card"))
        assert "New card: Selected" in markdown(view), view
        assert server.sent("POST /v1/cards/simple") == [
            {"name": "Selected #тег", "markup": "Selected #тег", "tags": ["raycast", "тег"]}]
        view = p.act(session, view["root"]["props"]["backActionId"])
        source = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"] if items(view) else None
        assert source, "Back must return to the targets"
        view = p.act(session, source, value="clipboard")
        view = p.act(session, action(view, "Add to Daily Card"))
        assert server.sent("PUT /v1/cards/daily")[0]["markup"] == "Copied"
        view = p.act(session, view["root"]["props"]["backActionId"])
        view = p.search(session, "target")
        view = p.act(session, action(view, "Add to This Card", item(view, "Target")))
        assert "# Not sent" in markdown(view) and "may still have arrived" in markdown(view), view
        host.confirm = False
        view = p.act(session, action(view, "Try Again"))
        assert len(host.asked) == 1 and len(server.sent("PUT /v1/cards/simple/c1/append")) == 1
        host.confirm = True
        server.answers["PUT /v1/cards/simple/c1/append"] = (200, {})
        view = p.act(session, action(view, "Try Again"))
        assert "Added to: Target" in markdown(view), view
        assert server.sent("PUT /v1/cards/simple/c1/append")[-1] == "Copied"


def test_supernotes_send_without_text(data):
    with port("supernotes", data, Host()) as p:
        _, view = p.open("send", preferences=SN)
        assert "Nothing to send" in shown(view)


def test_supernotes_search_recovers(data):
    failures = {"POST /v1/cards/get/select": (500, "x")}
    server = Server(failures)
    with web(server) as (origin, _), port("supernotes", data, Host(), origin) as p:
        session, _ = p.open("search", preferences=SN)
        for answer, word in [((500, "x"), "having problems"), ((401, "x"), "did not accept your key"),
                             ((429, "x"), "limiting"), ((200, "x"), "could not be read")]:
            server.answers["POST /v1/cards/get/select"] = answer
            view = p.search(session, "a")
            assert word in shown(view), view
        server.answers["POST /v1/cards/get/select"] = (200, {"c1": card("c1", "Back")})
        assert titles(p.act(session, action(view, "Refresh"))) == ["Back"]


# ---------------------------------------------------------------- memos

ME = {"host": "http://notes.example:5230/sub/", "token": SECRET}


def memo(key, content, **more):
    return {"name": f"memos/{key}", "content": content, "visibility": "PRIVATE", "state": "NORMAL",
            "createTime": "2026-01-02T03:04:05Z", "tags": ["дом"], **more}


def test_memos_needs_an_address_and_a_token(data):
    needs_setup("memos", "memosList", data / "a", {}, "address of your Memos server")
    needs_setup("memos", "memosList", data / "b", {"host": "notes.example"}, "must start with http")
    needs_setup("memos", "memosList", data / "c", {"host": "https://notes.example"}, "access token")


def test_memos_open_website(data):
    host = Host()
    with port("memos", data, host) as p:
        p.open("openMemoWebsite", preferences={"host": ME["host"]})
        assert host.opened == ["http://notes.example:5230/sub"], host.opened


def test_memos_send(data):
    server = Server({"POST /sub/api/v1/memos": (200, memo("m1", "Привет"))})
    with web(server) as (origin, _), port("memos", data, Host(), origin) as p:
        _, reply = p.open("sendMemo", preferences=ME, arguments={"text": "Привет 🙂"})
        assert reply["mode"] == "no-view" and reply["message"] == "Memo sent", reply
        assert server.sent("POST /sub/api/v1/memos") == [{"content": "Привет 🙂", "visibility": "PRIVATE"}]
        assert server.seen[0][3]["authorization"] == f"Bearer {SECRET}"
        server.answers["POST /sub/api/v1/memos"] = (401, "x")
        session, view = p.open("sendMemo", preferences=ME, arguments={"text": "важно"})
        assert field(view, "content")["defaultValue"] == "важно" and "did not accept your key" in shown(view)
        server.answers["POST /sub/api/v1/memos"] = (200, memo("m2", "важно"))
        view = p.act(session, action(view, "Send Memo"), content="важно", visibility="PRIVATE")
        assert "# Memo sent" in markdown(view)


def test_memos_form_uploads_files_once(data):
    file = data / "Фото.png"
    file.write_bytes(PNG)
    server = Server({
        "GET /sub/api/v1/auth/me": (200, {"user": {"name": "users/1"}}),
        "GET /sub/api/v1/memos": (200, {"memos": [memo("m0", "old")]}),
        "POST /sub/api/v1/attachments": (200, {"name": "attachments/f1"}),
        "POST /sub/api/v1/memos": (500, "x"),
        "PATCH /sub/api/v1/memos/m1/attachments": (500, "x"),
    })
    host = Host(confirm=False)
    with web(server) as (origin, _), port("memos", data / "store", host, origin) as p:
        session, view = p.open("sendMemoForm", preferences=ME)
        assert "дом" in titles(view, "Form.TagPicker.Item"), view
        values = dict(content="Текст", files=[str(file)], tags=["дом"], visibility="PUBLIC")
        view = p.act(session, action(view, "Send Memo"), **values)
        assert len(host.asked) == 1 and not server.sent("POST /sub/api/v1/attachments")
        host.confirm = True
        view = p.act(session, action(view, "Send Memo"), **values)
        assert "having problems" in shown(view) and field(view, "content")["defaultValue"] == "Текст", view
        server.answers["POST /sub/api/v1/memos"] = (200, memo("m1", "Текст"))
        view = p.act(session, action(view, "Send Memo"), **values)
        uploads = server.sent("POST /sub/api/v1/attachments")
        assert len(uploads) == 1 and base64.b64decode(uploads[0]["content"]) == PNG, len(uploads)
        assert (uploads[0]["filename"], uploads[0]["type"]) == ("Фото.png", "image/png")
        assert server.sent("POST /sub/api/v1/memos")[-1] == {"content": "Текст #дом", "visibility": "PUBLIC"}
        assert "not attached" in markdown(view), view
        server.answers["PATCH /sub/api/v1/memos/m1/attachments"] = (200, {})
        view = p.act(session, action(view, "Attach Files Again"))
        assert "not attached" not in markdown(view) and len(server.sent("POST /sub/api/v1/memos")) == 2
        assert server.sent("PATCH /sub/api/v1/memos/m1/attachments")[-1]["attachments"][0]["name"] == "attachments/f1"


def test_memos_missing_file_sends_nothing(data):
    server = Server({"POST /sub/api/v1/memos": (200, memo("m1", "x"))})
    with web(server) as (origin, _), port("memos", data, Host(), origin) as p:
        session, view = p.open("sendMemoForm", preferences=ME)
        view = p.act(session, action(view, "Send Memo"), content="x", files=[str(data / "none.txt")], visibility="PRIVATE")
        assert "none.txt" in shown(view) and not server.sent("POST /sub/api/v1/memos"), view


def test_memos_list(data):
    picture = {"name": "attachments/p1", "filename": "a b.png", "type": "image/png"}

    def page(query, _):
        args = parse_qs(query)
        if args["state"] == ["ARCHIVED"]:
            return 200, {"memos": [memo("z", "Архив", state="ARCHIVED")]}
        assert args["parent"] == ["users/1"]
        if "pageToken" in args:
            return 200, {"memos": [memo("m2", "second")], "nextPageToken": ""}
        return 200, {"memos": [memo("m1", "# Первый <b>\nbody", attachments=[picture])], "nextPageToken": "t+/="}

    server = Server({
        "GET /sub/api/v1/auth/sessions/current": (200, {"user": {"name": "users/1"}}),
        "GET /sub/api/v1/memos": page, "PATCH /sub/api/v1/memos/m1": (200, {}),
        "DELETE /sub/api/v1/memos/z": (200, {}), "GET /sub/file/attachments/p1/a%20b.png": (200, PNG),
    })
    host = Host(confirm=False)
    with web(server) as (origin, _), port("memos", data, host, origin) as p:
        session, view = p.open("memosList", preferences=ME)
        assert titles(view) == ["Первый <b>"] and view["root"]["props"]["pagination"]["hasMore"], view
        view = p.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view) == ["Первый <b>", "second"] and not view["root"]["props"]["pagination"]["hasMore"]
        assert titles(p.search(session, "ПЕРВЫЙ")) == ["Первый <b>"]
        view = p.search(session, "")
        row = items(view)[0]
        p.act(session, action(view, "Open in Browser", row))
        assert host.opened == ["http://notes.example:5230/sub/memos/m1"]
        view = p.act(session, action(view, "View Memo", row))
        assert "data:image/png;base64," in view["root"]["props"]["markdown"], view
        view = p.act(session, view["root"]["props"]["backActionId"])
        view = p.act(session, action(view, "Archive Memo", items(view)[0]))
        assert server.sent("PATCH /sub/api/v1/memos/m1") == [{"state": "ARCHIVED"}] and titles(view) == ["second"]
        view = p.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="ARCHIVED")
        assert titles(view) == ["Архив"]
        view = p.act(session, action(view, "Delete Memo"))
        assert not server.sent("DELETE /sub/api/v1/memos/z") and titles(view) == ["Архив"]
        host.confirm = True
        view = p.act(session, action(view, "Delete Memo"))
        assert len(server.sent("DELETE /sub/api/v1/memos/z")) == 1 and not items(view)


def test_memos_recovers(data):
    good = {"GET /sub/api/v1/auth/me": (200, {"user": {"name": "users/1"}}),
            "GET /sub/api/v1/memos": (200, {"memos": [memo("m1", "Снова")]})}
    recovery("memos", "memosList", data, ME, "GET /sub/api/v1/memos", good, "Снова")


# ---------------------------------------------------------------- fabric

FA = {"apiKey": SECRET}
FOLDERS = {"resources": [{"id": "f1", "name": "Проекты", "parent": None}], "hasMore": False}
TAGS = {"data": {"tags": [{"id": "t1", "name": "Rust"}]}}


def test_fabric_needs_a_key(data):
    needs_setup("fabric", "search-fabric", data, {}, "fabric.so/settings/api-keys")


def test_fabric_search(data):
    recent = {"resources": [{"id": "r1", "kind": "notepad", "name": "Недавнее"}], "hasMore": True, "nextCursor": "c1"}

    def search(_, body):
        page = body["pagination"]["page"]
        return 200, {"hits": [{"id": f"h{page}", "kind": "bookmark", "name": f"Hit {page}",
                               "data": {"url": "https://example.com/x"}}], "hasMore": page == 1}

    server, host = Server({"POST /v2/resources/filter": (200, recent), "POST /v2/search": search}), Host()
    with web(server) as (origin, _), port("fabric", data, host, origin) as p:
        session, view = p.open("search-fabric", preferences=FA)
        assert titles(view) == ["Недавнее"], view
        assert server.seen[0][1] == "api.fabric.so" and server.seen[0][3]["x-api-key"] == SECRET
        view = p.search(session, "ы" * 300)
        assert server.sent("POST /v2/search")[0]["text"] == "ы" * 255
        view = p.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view) == ["Hit 1", "Hit 2"], view
        row = items(view)[0]
        p.act(session, action(view, "Open in Fabric", row))
        p.act(session, action(view, "Open Web Page", row))
        assert host.opened == ["https://fabric.so/home?expandedFdocId=h1", "https://example.com/x"], host.opened
        p.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="image")
        assert server.sent("POST /v2/search")[-1]["filters"] == {"kinds": ["image"]}


def test_fabric_create_note(data):
    server = Server({"POST /v2/resources/filter": (200, FOLDERS), "GET /v2/tags": (200, TAGS),
                     "POST /v2/notepads": (403, {"error": "exceeds_storage_limit"})})
    host = Host()
    with web(server) as (origin, _), port("fabric", data, host, origin) as p:
        session, view = p.open("create-notepad", preferences=FA)
        assert "Проекты" in titles(view, "Form.Dropdown.Item"), view
        values = dict(name="", text="Текст", folder="f1", tags=["Rust"], newTags="rust, новый")
        view = p.act(session, action(view, "Create Note"), **values)
        assert "no storage left" in shown(view) and field(view, "text")["defaultValue"] == "Текст", view
        server.answers["POST /v2/notepads"] = (200, {"id": "n1"})
        view = p.act(session, action(view, "Create Note"), **values)
        assert server.sent("POST /v2/notepads")[-1] == {
            "text": "Текст", "parentId": "f1", "tags": [{"id": "t1"}, {"name": "новый"}]}
        p.act(session, action(view, "Open in Fabric"))
        assert host.opened == ["https://fabric.so/home?expandedFdocId=n1"]


def test_fabric_create_bookmark(data):
    server = Server({"POST /v2/resources/filter": (200, FOLDERS), "GET /v2/tags": (200, TAGS),
                     "POST /v2/bookmarks": (200, {"id": "b1"})})
    with web(server) as (origin, _), port("fabric", data, Host(clipboard="https://example.com/c"), origin) as p:
        session, view = p.open("create-bookmark", preferences=FA)
        assert field(view, "url")["defaultValue"] == "https://example.com/c"
        view = p.act(session, action(view, "Create Bookmark"), url="javascript:alert(1)", folder="@alias::inbox")
        assert field(view, "url")["error"] and not server.sent("POST /v2/bookmarks")
        view = p.act(session, action(view, "Create Bookmark"), url="https://example.com/c", comment="да", folder="@alias::inbox")
        assert "# Saved" in markdown(view)
        assert server.sent("POST /v2/bookmarks") == [
            {"url": "https://example.com/c", "comment": {"content": "да"}, "parentId": "@alias::inbox", "tags": []}]


def test_fabric_recovers(data):
    route = "POST /v2/resources/filter"
    good = {route: (200, {"resources": [{"id": "r1", "name": "Снова"}], "hasMore": False})}
    recovery("fabric", "search-fabric", data, FA, route, good, "Снова")


# ---------------------------------------------------------------- karakeep

KA = {"apiUrl": "http://keep.example:3000/", "apiKey": SECRET, "customHeaders": "X-Proxy: proxy-secret"}
V1 = "/api/v1"


def mark(key, title, **more):
    content = more.pop("content", {"type": "link", "url": f"https://example.com/{key}"})
    return {"id": key, "title": title, "content": content, "tags": [{"id": "t1", "name": "Rust"}],
            "favourited": False, "archived": False, "createdAt": "2026-01-02T03:04:05Z", **more}


def note(key, text):
    return mark(key, None, content={"type": "text", "text": text})


LISTS = {"lists": [{"id": "l1", "name": "Чтение", "icon": "📚", "type": "manual"},
                   {"id": "l2", "name": "Auto", "icon": "⭐", "type": "smart", "query": "#a"}]}
KTAGS = {"tags": [{"id": "t1", "name": "Rust", "numBookmarks": 3}, {"id": "t2", "name": "Go", "numBookmarks": 9}]}


def keep(**extra):
    return Server({
        f"GET {V1}/bookmarks": (200, {"bookmarks": [mark("b1", "Первый"), mark("b2", "Second")], "nextCursor": None}),
        f"GET {V1}/lists": (200, LISTS), f"GET {V1}/tags": (200, KTAGS), **extra})


def test_karakeep_needs_an_address_and_a_key(data):
    needs_setup("karakeep", "bookmarks", data / "a", {}, "address of your Karakeep server")
    needs_setup("karakeep", "bookmarks", data / "b", {"apiUrl": "http://keep.example"}, "API key")
    needs_setup("karakeep", "bookmarks", data / "c", {**KA, "customHeaders": "nonsense"}, "Custom Headers")


def test_karakeep_bookmarks(data):
    server = keep(**{
        f"PATCH {V1}/bookmarks/b1": (200, {}), f"DELETE {V1}/bookmarks/b1": (204, ""),
        f"GET {V1}/bookmarks/b1": (200, mark("b1", "Первый", note="моя заметка")),
        "GET /api/trpc/bookmarks.searchBookmarks":
            (200, [{"result": {"data": {"json": {"bookmarks": [mark("b9", "Far away")]}}}}]),
    })
    host = Host(confirm=False)
    with web(server) as (origin, _), port("karakeep", data, host, origin) as p:
        session, view = p.open("bookmarks", preferences=KA)
        assert titles(view) == ["Первый", "Second"], view
        assert server.seen[0][3]["x-proxy"] == "proxy-secret" and server.seen[0][3]["authorization"] == f"Bearer {SECRET}"
        row = items(view)[0]
        assert row["actionIds"][0] == action(view, "Open in Browser", row)
        p.act(session, row["actionIds"][0])
        assert host.opened == ["https://example.com/b1"]
        view = p.act(session, action(view, "Add to Favorites", row))
        assert server.sent(f"PATCH {V1}/bookmarks/b1") == [{"favourited": True}]
        assert action(view, "Remove from Favorites", items(view)[0])
        view = p.act(session, action(view, "View Details", items(view)[0]))
        assert "моя заметка" in markdown(view), view
        view = p.act(session, view["root"]["props"]["backActionId"])
        view = p.search(session, "far")
        view = p.act(session, action(view, "Search All Bookmarks"))
        assert "Far away" in titles(view), view
        asked = next(e for e in server.seen if "searchBookmarks" in e[0])
        assert json.loads(asked[2]["input"]) == {"0": {"json": {"text": "far"}}}
        view = p.search(session, "")
        view = p.act(session, action(view, "Delete", items(view)[0]))
        assert len(host.asked) == 1 and not server.sent(f"DELETE {V1}/bookmarks/b1")
        host.confirm = True
        view = p.act(session, action(view, "Delete", items(view)[0]))
        assert titles(view) == ["Second"] and len(server.sent(f"DELETE {V1}/bookmarks/b1")) == 1


def test_karakeep_preferences_and_edit(data):
    server = keep(**{
        f"PATCH {V1}/bookmarks/b1": (200, {}), f"POST {V1}/bookmarks/b1/tags": (200, {}),
        f"DELETE {V1}/bookmarks/b1/tags": (200, {}), f"GET {V1}/bookmarks/b1": (200, mark("b1", "Новое")),
    })
    with web(server) as (origin, _), port("karakeep", data, Host(), origin) as p:
        session, view = p.open("bookmarks", preferences={**KA, "linkMainAction": "edit", "displayTags": False})
        assert '"Rust"' not in shown(view)
        view = p.act(session, items(view)[0]["actionIds"][0])
        assert field(view, "tags")["defaultValue"] == "Rust", view
        view = p.act(session, action(view, "Save Changes"), title="Новое", note="", tags="Книги")
        assert titles(view)[0] == "Новое", view
        assert server.sent(f"PATCH {V1}/bookmarks/b1") == [{"title": "Новое"}]
        assert server.sent(f"POST {V1}/bookmarks/b1/tags") == [{"tags": [{"tagName": "Книги", "attachedBy": "human"}]}]
        assert server.sent(f"DELETE {V1}/bookmarks/b1/tags") == [{"tags": [{"tagId": "t1"}]}]


def test_karakeep_notes(data):
    server, host = keep(**{f"GET {V1}/bookmarks": (200, {"bookmarks": [note("n1", "# Заметка\nтекст")]})}), Host()
    with web(server) as (origin, _), port("karakeep", data, host, origin) as p:
        session, view = p.open("notes", preferences={**KA, "textMainAction": "copy"})
        assert titles(view) == ["Заметка"] and server.seen[0][2]["type"] == "text", view
        p.act(session, items(view)[0]["actionIds"][0])
        assert host.copied == ["# Заметка\nтекст"]


def test_karakeep_lists(data):
    server = keep(**{
        f"GET {V1}/lists/l1/bookmarks": (200, {"bookmarks": [mark("b1", "In list")]}),
        f"DELETE {V1}/lists/l1/bookmarks/b1": (204, ""), f"PUT {V1}/lists/l1/bookmarks/b1": (204, ""),
        f"PATCH {V1}/lists/l2": (200, {}), f"DELETE {V1}/lists/l1": (204, ""),
    })
    host = Host()
    with web(server) as (origin, _), port("karakeep", data, host, origin) as p:
        session, view = p.open("lists", preferences=KA)
        assert titles(view) == ["Favorites", "Archive", "Auto", "Чтение"], view
        view = p.act(session, action(view, "Show Bookmarks", item(view, "Чтение")))
        view = p.act(session, action(view, "Add to List", item(view, "In list")))
        assert titles(view) == ["Чтение"], "Smart lists cannot be filled by hand"
        view = p.act(session, action(view, "Add to This List"))
        assert len(server.sent(f"PUT {V1}/lists/l1/bookmarks/b1")) == 1 and titles(view) == ["In list"]
        view = p.act(session, action(view, "Remove from This List"))
        assert not items(view) and len(server.sent(f"DELETE {V1}/lists/l1/bookmarks/b1")) == 1
        view = p.act(session, view["root"]["props"]["backActionId"])
        view = p.act(session, action(view, "Edit List", item(view, "Auto")))
        view = p.act(session, action(view, "Save Changes"), name="Auto", icon="⭐", description="", parent="", query="(#a")
        assert field(view, "query")["error"] and not server.sent(f"PATCH {V1}/lists/l2")
        view = p.act(session, action(view, "Save Changes"), name="Auto", icon="⭐", description="", parent="l1", query="#b")
        assert server.sent(f"PATCH {V1}/lists/l2") == [
            {"name": "Auto", "icon": "⭐", "description": None, "parentId": "l1", "query": "#b"}]
        view = p.act(session, action(view, "Delete List", item(view, "Чтение")))
        assert len(host.asked) == 1 and len(server.sent(f"DELETE {V1}/lists/l1")) == 1


def test_karakeep_tags(data):
    server = keep(**{f"POST {V1}/tags": (201, {"id": "t3"}), f"PATCH {V1}/tags/t2": (200, {}),
                     f"GET {V1}/tags/t2/bookmarks": (200, {"bookmarks": [mark("b1", "Tagged")]})})
    with web(server) as (origin, _), port("karakeep", data, Host(), origin) as p:
        session, view = p.open("tags", preferences=KA)
        assert titles(view) == ["Go (9)", "Rust (3)"], view
        view = p.act(session, action(view, "Show Bookmarks", items(view)[0]))
        assert titles(view) == ["Tagged"]
        view = p.act(session, view["root"]["props"]["backActionId"])
        view = p.act(session, action(view, "Rename Tag", items(view)[0]))
        view = p.act(session, action(view, "Save Changes"), name="Golang")
        assert server.sent(f"PATCH {V1}/tags/t2") == [{"name": "Golang"}]
        view = p.act(session, action(view, "Create Tag", items(view)[0]))
        p.act(session, action(view, "Create Tag"), name="Новый")
        assert server.sent(f"POST {V1}/tags") == [{"name": "Новый"}]


def test_karakeep_create_bookmark_repeats_only_what_failed(data):
    server = keep(**{f"POST {V1}/bookmarks": (201, {"id": "n1"}), f"PUT {V1}/lists/l1/bookmarks/n1": (500, "x"),
                     f"POST {V1}/bookmarks/n1/tags": (200, {})})
    with web(server) as (origin, _), port("karakeep", data, Host(clipboard="https://example.com/z"), origin) as p:
        session, view = p.open("createBookmark", preferences=KA)
        assert field(view, "url")["defaultValue"] == "https://example.com/z"
        view = p.act(session, action(view, "Create Bookmark"), url="https://example.com/z", title="Имя",
                     list="l1", tags=["Rust"], newTags="новый")
        assert "not added to the list" in markdown(view) and "tags were" not in markdown(view), view
        body = server.sent(f"POST {V1}/bookmarks")[0]
        assert (body["type"], body["url"], body["title"]) == ("link", "https://example.com/z", "Имя")
        server.answers[f"PUT {V1}/lists/l1/bookmarks/n1"] = (204, "")
        view = p.act(session, action(view, "Try the Rest Again"))
        assert "not added" not in markdown(view) and len(server.sent(f"POST {V1}/bookmarks")) == 1
        assert len(server.sent(f"POST {V1}/bookmarks/n1/tags")) == 1
        session, view = p.open("createBookmark", preferences={**KA, "prefillUrlFromBrowser": False})
        assert not field(view, "url").get("defaultValue"), view


def test_karakeep_create_note(data):
    server = keep(**{f"POST {V1}/bookmarks": (503, "x")})
    with web(server) as (origin, _), port("karakeep", data, Host(), origin) as p:
        session, view = p.open("createNote", preferences=KA)
        view = p.act(session, action(view, "Create Note"), text="Мысль", title="")
        assert field(view, "text")["defaultValue"] == "Мысль" and "having problems" in shown(view)
        server.answers[f"POST {V1}/bookmarks"] = (201, {"id": "n1"})
        view = p.act(session, action(view, "Create Note"), text="Мысль", title="")
        assert "# Note saved" in markdown(view), view
        body = server.sent(f"POST {V1}/bookmarks")[-1]
        assert (body["type"], body["text"]) == ("text", "Мысль") and "title" not in body


def test_karakeep_create_list(data):
    server = keep(**{f"POST {V1}/lists": (201, {"id": "l9"})})
    with web(server) as (origin, _), port("karakeep", data, Host(), origin) as p:
        session, view = p.open("createList", preferences=KA)
        view = p.act(session, action(view, "Create List"), name="Книги", icon="ab", type="manual", parent="", query="", description="")
        assert field(view, "icon")["error"] and not server.sent(f"POST {V1}/lists")
        view = p.act(session, action(view, "Create List"), name="Книги", icon="📚", type="manual", parent="", query="", description="")
        assert "# List created" in markdown(view), view
        assert server.sent(f"POST {V1}/lists") == [{"name": "Книги", "icon": "📚", "parentId": None, "type": "manual"}]


def test_karakeep_highlights(data):
    server = keep(**{
        f"GET {V1}/highlights": (200, {"highlights": [{"id": "h1", "bookmarkId": "b1", "text": "Цитата", "color": "red"}]}),
        f"PATCH {V1}/highlights/h1": (200, {}), f"DELETE {V1}/highlights/h1": (200, {}),
        f"GET {V1}/bookmarks/b1": (200, mark("b1", "Источник")),
    })
    host = Host()
    with web(server) as (origin, _), port("karakeep", data, host, origin) as p:
        session, view = p.open("highlights", preferences=KA)
        assert titles(view) == ["Цитата"], view
        view = p.act(session, action(view, "View Bookmark"))
        assert "Источник" in markdown(view), view
        view = p.act(session, view["root"]["props"]["backActionId"])
        view = p.act(session, action(view, "Edit Highlight"))
        view = p.act(session, action(view, "Save Changes"), note="моё", color="blue")
        assert server.sent(f"PATCH {V1}/highlights/h1") == [{"note": "моё", "color": "blue"}]
        assert items(view)[0]["subtitle"] == "моё", view
        view = p.act(session, action(view, "Copy Text"))
        assert host.copied == ["Цитата"]
        p.act(session, action(view, "Delete Highlight"))
        assert len(host.asked) == 1 and len(server.sent(f"DELETE {V1}/highlights/h1")) == 1


def test_karakeep_stats(data):
    stats = {"numBookmarks": 12, "numTags": 3, "topDomains": [{"domain": "a|b.example", "count": 5}],
             "bookmarksByType": {"link": 10, "text": 2, "asset": 0}, "totalAssetSize": 1536,
             "assetsByType": [{"type": "screenshot", "count": 1, "totalSize": 1536}],
             "bookmarkingActivity": {"byDayOfWeek": [{"day": 1, "count": 4}, {"day": 9, "count": 1}], "byHour": []}}
    server = keep(**{f"GET {V1}/users/me/stats": (200, stats)})
    with web(server) as (origin, _), port("karakeep", data, Host(), origin) as p:
        _, view = p.open("stats", preferences=KA)
        text = view["root"]["props"]["markdown"]
        assert "| Bookmarks | 12 |" in text and "a\\|b\\.example" in text and "| Monday | 4 |" in text and "1.5 KB" in text, text


def test_karakeep_backups(data):
    ready = {"id": "k1", "createdAt": "2026-01-02T03:04:05Z", "size": 2048, "status": "success"}
    server = keep(**{f"GET {V1}/backups": (200, {"backups": [ready]}), f"POST {V1}/backups": (201, {}),
                     f"DELETE {V1}/backups/k1": (204, "")})
    host = Host(confirm=False)
    with web(server) as (origin, _), port("karakeep", data, host, origin) as p:
        session, view = p.open("backups", preferences=KA)
        assert items(view)[0]["subtitle"] == "Ready" and "2.0 KB" in shown(view), view
        p.act(session, action(view, "Download"))
        assert host.opened == ["http://keep.example:3000/api/v1/backups/k1/download"]
        server.answers[f"GET {V1}/backups"] = (200, {"backups": [{**ready, "id": "k2", "status": "pending"}, ready]})
        view = p.act(session, action(view, "Create Backup"))
        assert len(server.sent(f"POST {V1}/backups")) == 1 and "In progress" in shown(view), view
        p.act(session, action(view, "Delete Backup", item(view, items(view)[0]["title"])))
        assert len(host.asked) == 1 and not any(e[0].startswith("DELETE") for e in server.seen)


def test_karakeep_quick_bookmark(data):
    server = keep(**{f"POST {V1}/bookmarks": (201, {"id": "q1"})})
    with web(server) as (origin, _):
        with port("karakeep", data / "a", Host(selection="https://example.com/sel"), origin) as p:
            _, reply = p.open("quickBookmark", preferences=KA)
            assert reply["mode"] == "no-view" and reply["message"] == "Bookmark saved", reply
            assert server.sent(f"POST {V1}/bookmarks")[-1]["url"] == "https://example.com/sel"
            server.answers[f"POST {V1}/bookmarks"] = (200, {"id": "q1"})
            assert "already" in p.open("quickBookmark", preferences=KA)[1]["message"]
        host = Host(confirm=False, clipboard="https://example.com/copied")
        with port("karakeep", data / "b", host, origin) as p:
            _, reply = p.open("quickBookmark", preferences=KA)
            assert reply["message"] == "Nothing was saved" and len(server.sent(f"POST {V1}/bookmarks")) == 2
            host.confirm = True
            server.answers[f"POST {V1}/bookmarks"] = (500, "x")
            _, view = p.open("quickBookmark", preferences=KA)
            assert field(view, "url")["defaultValue"] == "https://example.com/copied", view
        with port("karakeep", data / "c", Host(clipboard="no link"), origin) as p:
            p.open("quickBookmark", preferences=KA, error="No link found")


def test_karakeep_recovers(data):
    route = f"GET {V1}/bookmarks"
    good = {route: (200, {"bookmarks": [mark("b1", "Снова")]}), f"GET {V1}/lists": (200, LISTS)}
    recovery("karakeep", "bookmarks", data, KA, route, good, "Снова")


def test_karakeep_speaks_chinese(data):
    with web(keep()) as (origin, _), port("karakeep", data, Host(), origin) as p:
        _, view = p.open("bookmarks", preferences={**KA, "language": "zh"})
        assert action(view, "刷新") and titles(view) == ["Первый", "Second"], view


FAKE_DOCKER = '''
import json, pathlib, sys
here = pathlib.Path(__file__).parent
args = sys.argv[1:]
with (here / "calls.jsonl").open("a", encoding="utf-8") as log:
    log.write(json.dumps(args) + "\\n")
state = json.loads((here / "state.json").read_text(encoding="utf-8"))
if args[0] == "info":
    sys.exit(0 if state["daemon"] else 1)
elif args[0] == "ps":
    print("abc123")
elif args[0] == "inspect":
    print(json.dumps([state["container"]]))
elif args[0] == "compose":
    if state["fail"]:
        print("write /x: no space left on device", file=sys.stderr)
        sys.exit(1)
    state["container"]["Image"] = "sha256:new"
    state["container"]["State"]["Status"] = "running"
    (here / "state.json").write_text(json.dumps(state), encoding="utf-8")
else:
    sys.exit(9)
'''


class PatientPort(Port):
    """Waits as long as the manifest allows updateKarakeep: it starts several programs in a row,
    which takes longer than the harness's 30 s on a busy computer."""

    def _frame(self, timeout):
        return super()._frame(300)


def test_karakeep_update(data):
    tools = data / "bin"
    tools.mkdir()
    compose = data / "docker-compose.yml"
    compose.write_text("services: {}", encoding="utf-8")
    (tools / "docker.py").write_text(FAKE_DOCKER, encoding="utf-8")
    if MAC:
        (tools / "docker").write_text(f"#!{sys.executable}\n{FAKE_DOCKER}", encoding="utf-8")
        (tools / "docker").chmod(0o755)
    else:
        (tools / "docker.cmd").write_text(f'@"{sys.executable}" "%~dp0docker.py" %*\n', encoding="ascii")
    label = "com.docker.compose."
    state = {"daemon": False, "fail": True, "container": {
        "Id": "abc123", "Image": "sha256:old", "State": {"Status": "running"},
        "HostConfig": {"PortBindings": {"3000/tcp": [{"HostIp": "", "HostPort": "3000"}]}},
        "Config": {"Image": "ghcr.io/karakeep-app/karakeep:release", "Labels": {
            label + "project": "keep", label + "service": "web", label + "project.working_dir": str(data),
            label + "project.config_files": str(compose)}}}}

    def save():
        (tools / "state.json").write_text(json.dumps(state), encoding="utf-8")

    def composed():
        lines = (tools / "calls.jsonl").read_text(encoding="utf-8").splitlines()
        return [c for c in map(json.loads, lines) if c[0] == "compose"]

    env = {"PATH": f"{tools}{os.pathsep}{os.environ['PATH']}"}
    server = keep(**{"GET /repos/karakeep-app/karakeep/releases/latest": (200, {"tag_name": "v9.9", "body": "Faster"})})
    host, local = Host(confirm=False), {**KA, "apiUrl": "http://localhost:3000"}
    save()
    with web(server) as (origin, _), PatientPort(BINS, LANE, "karakeep", data / "store", host.effects, origin, env) as p:
        _, view = p.open("updateKarakeep", preferences=KA)
        assert "not on this computer" in shown(view), view
        session, view = p.open("updateKarakeep", preferences=local)
        assert "not running" in shown(view), view
        state["daemon"] = True
        save()
        view = p.act(session, action(view, "Refresh"))
        assert "Karakeep is running" in markdown(view) and "v9.9" in markdown(view) and "Faster" in markdown(view), view
        view = p.act(session, action(view, "Update Karakeep"))
        assert len(host.asked) == 1 and not composed()
        host.confirm = True
        view = p.act(session, action(view, "Update Karakeep"))
        assert "disk is full" in markdown(view), view
        state["fail"] = False
        save()
        view = p.act(session, action(view, "Check Again"))
        view = p.act(session, action(view, "Update Karakeep"))
        assert "Karakeep was updated" in markdown(view) and "New images: web" in markdown(view), view
        assert len(composed()) == 2 and composed()[-1] == [
            "compose", "--project-name", "keep", "--project-directory", str(data), "--file", str(compose),
            "up", "--detach", "--pull", "always"], composed()


if __name__ == "__main__":
    run(globals())
