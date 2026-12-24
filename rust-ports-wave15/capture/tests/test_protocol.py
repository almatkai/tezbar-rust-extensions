"""Protocol tests for the capture lane. Run through tools/verify.py."""
import base64
import hashlib
import json
from pathlib import Path
import sys
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, urlsplit
from urllib.request import urlopen

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES = {"response": 1}


def port(slug, folder, origin=None, env=None, **effects):
    """The extension with harmless answers to the calls most of them make."""
    base = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": YES, "host.window.suppressBlur": True}
    base.update({"host." + name.replace("_", "."): value for name, value in effects.items()})
    return Port(BINS, LANE, slug, folder / "data", base, origin, env)


def clock(folder, text="2026-03-05T10:00:00Z Europe/Berlin"):
    file = folder / "clock.txt"
    file.write_text(text, encoding="utf-8")
    return {"TEZBAR_PORT_CLOCK": str(file), "TEZBAR_PORT_DOWNLOADS": str(folder / "downloads")}


def said(reply):
    return " ".join([*(e.get("title") or "" for e in reply.get("effects") or []), reply.get("message") or ""]).strip()


def text(view):
    return json.dumps(view, ensure_ascii=False)


def markdown(view):
    return view["root"]["props"]["markdown"]


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["props"].get("id") == name)


def empty(view, kind="List.EmptyView"):
    return items(view, kind)[0]


def called(running, method):
    return [params for name, params in running.calls if name == method]


def stored(folder):
    """Everything the extension wrote, to look for leaked secrets."""
    return b"".join(p.read_bytes() for p in sorted((folder / "data").rglob("*")) if p.is_file())


def missing_key(slug, folder, command):
    """Without a key every command says what to set and leads to the settings."""
    with port(slug, folder) as running:
        session, view = running.open(command)
        assert "extension settings" in markdown(view), view
        running.act(session, action(view, "Open Settings"))
        assert called(running, "host.settings.open"), running.calls
        again = running.act(session, action(view, "Check Again"))
        assert "extension settings" in markdown(again), again


# ------------------------------------------------------------------ memo-to-flomo

FLOMO = {"api": "https://flomoapp.com/iwh/abc/secret-path/"}


def test_flomo_sends_and_recovers(folder):
    mode = {"answer": (500, {"message": "down"})}

    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("POST", "flomoapp.com", "/iwh/abc/secret-path/"), (method, host, path)
        return mode["answer"]

    with web(routes) as (origin, seen), port("memo-to-flomo", folder, origin) as running:
        session, view = running.open("send-memo", preferences=FLOMO)
        send = action(view, "Send Memo")
        running.act(session, send, content="  ", error="Write a memo")
        assert not seen
        running.act(session, send, content="Привет 🎉", error="having problems")
        mode["answer"] = (200, {"code": -1, "message": "bad https://flomoapp.com/iwh/abc/secret-path/"})
        running.act(session, send, content="Привет 🎉", error="did not save the memo")
        mode["answer"] = (200, {"code": 0})
        done = running.act(session, send, content="Привет 🎉", tag="#работа books/2026 работа")
        assert "Memo sent" in said(done)
        assert json.loads(seen[-1][5]) == {"content": "Привет 🎉\n#работа #books/2026", "content_type": "markdown"}
        assert len(seen) == 3
        form = running.act(session, action(done, "Write Another Memo"))
        assert field(form, "content")["defaultValue"] == ""
        assert [i["value"] for i in items(form, "Form.TagPicker.Item")] == ["работа", "books/2026"]
        running.act(session, action(form, "Send Memo"), content="Next", tagHistory=["books/2026"])
        assert json.loads(seen[-1][5])["content"] == "Next\n#books/2026"
    assert b"secret-path" not in stored(folder)


def test_flomo_clears_tags_only_when_confirmed(folder):
    answer = {"response": 0}
    with web(lambda *_: (200, {"code": 0})) as (origin, _), \
            port("memo-to-flomo", folder, origin, dialog_confirm=lambda _: dict(answer)) as running:
        session, view = running.open("send-memo", preferences=FLOMO)
        done = running.act(session, action(view, "Send Memo"), content="x", tag="one")
        form = running.act(session, action(done, "Write Another Memo"))
        running.act(session, action(form, "Clear Tag History"))
        session, form = running.open("send-memo", preferences=FLOMO)
        assert items(form, "Form.TagPicker.Item")
        answer["response"] = 1
        form = running.act(session, action(form, "Clear Tag History"))
        assert not items(form, "Form.TagPicker.Item") and "cleared" in said(form)


def test_flomo_asks_for_the_address(folder):
    missing_key("memo-to-flomo", folder, "send-memo")


# ------------------------------------------------------------------ keep-md

KEEP = {"apiKey": "keep-secret-key"}


def keep_server(mode):
    rows = [{"id": n, "title": f"Статья {n}", "url": f"https://example.com/{n}", "tags": ["чтение"]} for n in range(70)]

    def routes(method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        assert host == "keep.md" and given["authorization"] == "Bearer keep-secret-key", (host, headers)
        if mode.get("status"):
            return mode["status"], {"error": "keep-secret-key refused"}
        asked = {k: v[0] for k, v in parse_qs(query).items()}
        if method == "GET" and path == "/api/items":
            start = int(asked.get("offset", 0))
            return 200, {"items": rows[start:start + int(asked["limit"])]}
        if path == "/api/items/search":
            return 200, {"items": [r for r in rows if asked["q"] in r["title"]]}
        if path == "/api/me":
            return 200, {"id": "me"}
        if path == "/api/ingest":
            return 200, {"id": "new/1"}
        if path == "/api/items/archive":
            ids = json.loads(body)["ids"]
            rows[:] = [r for r in rows if r["id"] not in [int(i) for i in ids]]
            return 200, {"archived": 1}
        if method == "POST" and path.startswith("/api/items/"):
            return mode.get("details", 200), {}
        raise AssertionError((method, path))
    return routes


def test_keep_lists_searches_edits_and_archives(folder):
    mode = {"status": 503}
    with web(keep_server(mode)) as (origin, seen), port("keep-md", folder, origin) as running:
        session, view = running.open("search-bookmarks", preferences=KEEP)
        assert "having problems" in empty(view)["description"] and "keep-secret" not in text(view)
        mode["status"] = 401
        view = running.refresh(session)
        assert "did not accept your key" in empty(view)["description"], view
        mode["status"] = None
        checked = running.act(session, action(view, "Diagnose Connection"))
        assert markdown(checked).count("works") == 2, checked
        view = running.act(session, action(checked, "Back to Bookmarks"))
        view = running.act(session, action(view, "Refresh Bookmarks"))
        assert len(items(view)) == 50 and view["root"]["props"]["pagination"]["hasMore"]
        view = running.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 70 and not view["root"]["props"]["pagination"]["hasMore"]
        view = running.search(session, "Статья 6")
        assert titles(view)[0] == "Статья 6" and len(items(view)) == 11
        row = items(view)[0]
        running.act(session, action(view, "Open Original Page", row))
        running.act(session, action(view, "Copy Address", row))
        assert called(running, "host.shell.open") == [{"target": "https://example.com/6"}], running.calls
        form = running.act(session, action(view, "Edit Bookmark", row))
        assert field(form, "tags")["defaultValue"] == "чтение"
        save = action(form, "Save Changes")
        running.act(session, save, title="", error="title cannot be empty")
        view = running.act(session, save, title="Новое", tags="a, b, a")
        assert json.loads([c for c in seen if c[2] == "/api/items/6"][0][5]) == {"title": "Новое", "tags": ["a", "b"]}
        running.effects["host.dialog.confirm"] = {"response": 0}
        running.act(session, action(view, "Archive Bookmark", items(view)[0]))
        assert not [c for c in seen if c[2].endswith("archive")]
        running.effects["host.dialog.confirm"] = YES
        view = running.act(session, action(view, "Archive Bookmark", items(view)[0]))
        assert len([c for c in seen if c[2].endswith("archive")]) == 1 and "Статья 6" not in titles(view)
    assert b"keep-secret" not in stored(folder)


def test_keep_saves_once(folder):
    mode = {"details": 500}
    with web(keep_server(mode)) as (origin, seen), \
            port("keep-md", folder, origin, clipboard_read={"text": "https://example.com/new"}) as running:
        session, form = running.open("save-bookmark", preferences=KEEP)
        assert field(form, "url")["defaultValue"] == "https://example.com/new"
        save = action(form, "Save to Keep.md")
        running.act(session, save, url="javascript:alert(1)", error="starts with http")
        running.act(session, save, url="https://example.com/new", title="T", error="not its title")
        mode["details"] = 200
        done = running.act(session, save, url="https://example.com/new", title="T", tags="x")
        assert "Saved" in said(done)
        assert len([c for c in seen if c[2] == "/api/ingest"]) == 1
        assert seen[-1][2] == "/api/items/new%2F1"
        running.effects["host.clipboard.read"] = {"text": "a private note"}
        _, form = running.open("save-bookmark", preferences=KEEP)
        assert field(form, "url")["defaultValue"] == "" and "private" not in text(form)


def test_keep_asks_for_the_key(folder):
    missing_key("keep-md", folder, "search-bookmarks")
    missing_key("keep-md", folder, "save-bookmark")


# ------------------------------------------------------------------ cognimemo

COGNI = {"apiKey": "cogni-secret-key"}


def cogni_server(mode):
    def routes(method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        assert host == "api.cognimemo.com" and given["authorization"] == "Bearer cogni-secret-key"
        if mode.get("status"):
            return mode["status"], {"detail": "no"}
        if path == "/v1/me/banks":
            return 200, {"banks": [{"bank_id": "default", "name": "Default"},
                                   {"bank_id": "работа 1", "name": "Работа", "last_write_at": "2026-01-01T00:00:00Z"}]}
        if path.endswith("/memories/recall"):
            if "default" in path and mode.get("half"):
                return 500, {}
            score = 0.4 if "default" in path else 0.9
            return 200, {"results": [{"text": f"Memory from {score}", "scores": {"final": score},
                                      "metadata": {"url": "https://example.com/m"}, "created_at": "2026-01-02T00:00:00Z"}]}
        assert path.endswith("/memories"), path
        return 200, {"success": True}
    return routes


def test_cognimemo_searches_and_recovers(folder):
    mode = {"status": 429}
    with web(cogni_server(mode)) as (origin, seen), port("cognimemo", folder, origin) as running:
        session, view = running.open("search-memories", preferences=COGNI)
        assert "limiting requests" in markdown(view), view
        mode["status"] = None
        view = running.act(session, action(view, "Refresh"))
        assert empty(view)["title"] == "Search your memories"
        view = running.search(session, "что я писал")
        assert titles(view) == ["Memory from 0.9", "Memory from 0.4"], view
        assert json.loads(seen[-1][5]) == {"query": "что я писал"}
        page = running.act(session, action(view, "View Details", items(view)[0]))
        assert "Memory from 0\\.9" in markdown(page)
        running.act(session, action(page, "Copy Content"))
        running.act(session, action(page, "Open Link"))
        view = running.act(session, action(page, "Back to Results"))
        mode["half"] = True
        view = running.refresh(session)
        assert titles(view) == ["Memory from 0.9", "Some projects could not be searched"], view
        chosen = view["root"]["props"]["searchBarAccessory"]["props"]
        assert chosen["tooltip"] == "Project"
        view = running.act(session, chosen["actionId"], value="работа 1")
        assert titles(view) == ["Memory from 0.9"]


def test_cognimemo_adds_a_memory_once(folder):
    mode = {}
    with web(cogni_server(mode)) as (origin, seen), port("cognimemo", folder, origin) as running:
        session, form = running.open("add-memory", preferences=COGNI)
        add = action(form, "Add Memory")
        running.act(session, add, content="", error="Write something")
        mode["status"] = 401
        running.act(session, add, content="Идея", error="did not accept your API key")
        mode["status"] = None
        done = running.act(session, add, content="Идея", project="работа 1")
        assert "Memory added" in said(done)
        assert json.loads(seen[-1][5]) == {"items": [{"content": "Идея"}], "async": True}
        assert seen[-1][2] == "/v1/me/banks/%D1%80%D0%B0%D0%B1%D0%BE%D1%82%D0%B0%201/memories", seen[-1]
        form = running.act(session, action(done, "Add Another"))
        assert field(form, "project")["defaultValue"] == "работа 1"
    assert b"cogni-secret" not in stored(folder)


def test_cognimemo_asks_for_the_key(folder):
    missing_key("cognimemo", folder, "add-memory")
    missing_key("cognimemo", folder, "search-memories")


# ------------------------------------------------------------------ luma

def luma_event(name, **event):
    return {"event": {"name": name, "url": "ev-" + name[:2], "start_at": "2026-04-01T16:00:00.000Z",
                      "timezone": "Europe/Berlin", "cover_url": "https://images.example.com/a(1).png",
                      "geo_address_info": {"city_state": "Berlin"}, **event},
            "calendar": {"name": "Клуб", "slug": "club"}, "hosts": [{"name": "Аня"}], "guest_count": 7,
            "ticket_info": {"is_free": True}}


def luma_server(mode):
    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "api2.luma.com"), host
        if mode.get("answer"):
            return mode["answer"]
        if path == "/discover/bootstrap-page":
            place = lambda slug, area: {"place": {"slug": slug, "name": slug.title(), "geo_continent": area}, "event_count": 3}
            return 200, {"places": [place("berlin", "europe"), place("tokyo", "apac")]}
        if path == "/url":
            assert query == "url=berlin", query
            return 200, {"data": {"events": [luma_event("Design *night*"), luma_event("Встреча 🎉")]}}
        assert path == "/discover/get-paginated-events", path
        found = [luma_event("AI Dinner")] if "dinner" in query else []
        return 200, {"entries": found}
    return routes


def test_luma_discovers_events(folder):
    mode = {"answer": (200, "<html>")}
    with web(luma_server(mode)) as (origin, _), port("luma", folder, origin) as running:
        session, view = running.open("discover-events")
        assert empty(view)["title"] == "Could not load places"
        mode["answer"] = None
        view = running.act(session, action(view, "Refresh"))
        assert titles(view) == ["Tokyo", "Berlin"]
        view = running.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="europe")
        assert titles(view) == ["Berlin"]
        events = running.act(session, action(view, "View Events", items(view)[0]))
        assert titles(events) == ["Design *night*", "Встреча 🎉"]
        assert titles(running.search(session, "встреча")) == ["Встреча 🎉"]
        events = running.search(session, "")
        page = running.act(session, action(events, "View Details", items(events)[0]))
        assert "Design \\*night\\*" in markdown(page) and "Wed, Apr 1, 18:00 CEST" in text(page), page
        running.act(session, action(page, "Open Event Page"))
        running.act(session, action(page, "Copy Event Link"))
        assert called(running, "host.shell.open") == [{"target": "https://luma.com/ev-De"}], running.calls
        events = running.act(session, action(page, "Back to Events"))
        view = running.act(session, events["root"]["props"]["backActionId"])
        assert titles(view) == ["Berlin"]
        _, view = running.open("discover-events")
        assert titles(view) == ["Berlin"], "the area is remembered"


def test_luma_searches_events(folder):
    mode = {}
    with web(luma_server(mode)) as (origin, seen), port("luma", folder, origin) as running:
        session, view = running.open("search-events")
        assert not seen and empty(view)["title"] == "Search for events"
        assert titles(running.search(session, "dinner")) == ["AI Dinner"]
        assert empty(running.search(session, "ничего"))["title"] == "No events found"
        mode["answer"] = (500, {})
        assert empty(running.search(session, "dinner"))["title"] == "Could not load events"
        mode["answer"] = None
        assert titles(running.refresh(session)) == ["AI Dinner"]


# ------------------------------------------------------------------ fleeting

def test_fleeting_opens_and_remembers_meetings(folder):
    with port("fleeting", folder, env=clock(folder)) as running:
        session, view = running.open("start-meeting")
        assert len(items(view)) == 14
        row = next(i for i in items(view) if i["id"] == "incident")
        running.act(session, action(view, "Open Meeting", row))
        running.act(session, action(view, "Copy Meeting Link", row))
        assert called(running, "host.shell.open") == [{"target": "https://iminafleeting.com/?m=incident&v=en-US"}]
        view = running.act(session, action(view, "Add to Favorites", row))
        assert items(view)[0]["id"] == "incident" and items(view, "List.Section")[0]["title"] == "Favorites"
        view = running.act(session, action(view, "Remove from Favorites", items(view)[0]))
        assert len(items(view, "List.Section")) == 1
        row = next(i for i in items(view) if i["id"] == "incident")
        form = running.act(session, action(view, "Block Calendar", row))
        assert field(form, "meeting")["defaultValue"] == "incident"
        assert len(items(running.act(session, action(form, "Back to Meetings")))) == 14


def test_fleeting_blocks_the_calendar(folder):
    values = {"meeting": "api", "title": "Обзор, API", "start": "2026-03-28 14:30", "duration": "45",
              "repeat": "weekly", "includeJoinLink": True, "isPrivate": True}
    with port("fleeting", folder, env=clock(folder)) as running:
        session, form = running.open("block-calendar", preferences={"preferredCalendar": "outlook"})
        assert field(form, "start")["defaultValue"] == "2026-03-05 11:30"
        assert form["actions"][0]["title"] == "Open in Outlook"
        google = action(form, "Open in Google Calendar")
        running.act(session, google, **{**values, "start": "скоро"}, error="date and time")
        assert not running.calls
        assert "Opened Google Calendar" in said(running.act(session, google, **values))
        target = parse_qs(urlsplit(called(running, "host.shell.open")[0]["target"]).query)
        assert target["dates"] == ["20260328T133000Z/20260328T141500Z"] and target["ctz"] == ["Europe/Berlin"], target
        assert target["text"] == ["Обзор, API"] and target["recur"] == ["RRULE:FREQ=WEEKLY"]
        running.act(session, action(form, "Open in Outlook"), **{**values, "repeat": "none"})
        assert called(running, "host.shell.open")[1]["target"].startswith("https://outlook.office.com/calendar/")
        running.act(session, action(form, "Save Calendar File (.ics)"), **values)
        running.act(session, action(form, "Save Calendar File (.ics)"), **values)
        files = sorted((folder / "downloads").iterdir())
        assert len(files) == 2, files
        saved = files[0].read_bytes().decode()
        assert "SUMMARY:Обзор\\, API\r\n" in saved and "DTSTART:20260328T143000\r\n" in saved, saved
        assert "RRULE:FREQ=WEEKLY\r\n" in saved and "CLASS:PRIVATE\r\n" in saved
        running.act(session, action(form, "Copy Meeting Link"), **values)
        assert "m=api" in text(called(running, "host.clipboard.write"))


def test_fleeting_quick_meeting(folder):
    with port("fleeting", folder) as running:
        _, reply = running.open("quick-meeting", preferences={"preferredMeeting": "pilots"})
        assert reply["mode"] == "no-view" and "m=pilots" in called(running, "host.shell.open")[0]["target"]
        running.open("quick-meeting", preferences={"quickLaunchMode": "random"})
        assert len(called(running, "host.shell.open")) == 2
        running.effects["host.shell.open"] = RuntimeError("no browser")
        running.open("quick-meeting", error="no browser")


# ------------------------------------------------------------------ napkin

NAPKIN = {"napkinApiKey": "napkin-secret-key"}
PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 64
SVG = b"<svg xmlns='http://www.w3.org/2000/svg'/>"


def napkin_server(mode):
    def routes(method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        if host == "cdn.example.com":
            assert "authorization" not in given, "the key goes to Napkin only"
            return 200, mode["file"]
        assert host == "api.napkin.ai" and given["authorization"] == "Bearer napkin-secret-key"
        if method == "POST":
            return mode.get("create", (201, {"id": "job/1", "status": "pending"}))
        if path.endswith("/status"):
            return mode["status"]
        return mode.get("file_status", 200), mode["file"]
    return routes


def napkin_wait(running, session, until):
    for _ in range(60):
        view = running.refresh(session)
        if view.get("root") and until(view):
            return view
        time.sleep(0.25)
    raise AssertionError("the result did not open")


def napkin_done(*addresses):
    return 200, {"status": "completed", "generated_files": [{"url": a} for a in addresses]}


def test_napkin_generates_saves_and_copies(folder):
    mode = {"create": (402, {"message": "Not enough credits"}), "status": (200, {"status": "pending"}), "file": PNG}
    with web(napkin_server(mode)) as (origin, seen), \
            port("napkin", folder, origin, clock(folder), clipboard_writeImage=True, shell_reveal=True) as running:
        session, form = running.open("generate-visual", preferences=NAPKIN)
        make = action(form, "Generate Visual")
        values = {"content": "Кофе → вода", "format": "png", "color_mode": "both", "style_id": "CDQPRVVJCSTPRBBKDXK78",
                  "language": "en-US", "transparent_background": True}
        running.act(session, make, content=" ", error="Enter the text")
        running.act(session, make, **values, error="credits are used up")
        del mode["create"]
        view = running.act(session, make, **values)
        assert "working on it" in markdown(view)
        sent = json.loads(seen[-1][5])
        assert sent["content"] == "Кофе → вода" and sent["transparent_background"] is True and "visual_query" not in sent
        mode["status"] = (503, {})
        assert "root" not in running.act(session, action(view, "Check Now")), "a short outage does not end the wait"
        mode["status"] = napkin_done("https://api.napkin.ai/v1/visual/job/file/a", "https://cdn.example.com/b.png")
        view = napkin_wait(running, session, lambda v: v["title"] == "Your Visual")
        assert markdown(view).count("data:image/png;base64,") == 2 and "ready" in said(view)
        view = running.act(session, action(view, "Save All Images"))
        files = sorted(p.name for p in (folder / "downloads").iterdir())
        assert files == ["napkin-visual-dark-20260305-110000.png", "napkin-visual-light-20260305-110000.png"], files
        running.act(session, action(view, "Show Saved File"))
        running.act(session, action(view, "Copy Light Image"))
        assert len(called(running, "host.clipboard.writeImage")) == 1
        form = running.act(session, action(view, "Change the Text"))
        assert field(form, "content")["defaultValue"] == "Кофе → вода"
        assert field(form, "color_mode")["defaultValue"] == "both"
        running.dispose(session)
    assert b"napkin-secret" not in stored(folder) and not list((folder / "data").glob("napkin-*"))


def test_napkin_shows_failures_and_other_formats(folder):
    mode = {"status": (200, {"status": "failed", "error": {"message": "text too short"}}), "file": SVG}
    with web(napkin_server(mode)) as (origin, _), \
            port("napkin", folder, origin, clock(folder), clipboard_writeFiles=True) as running:
        session, form = running.open("generate-visual", preferences=NAPKIN)
        working = running.act(session, action(form, "Generate Visual"), content="x", format="svg")
        view = running.act(session, action(working, "Check Now"))
        assert "text too short" in markdown(view)
        form = running.act(session, action(view, "Back to the Text"))
        mode["status"] = napkin_done("https://api.napkin.ai/f.svg")
        mode["file_status"] = 500
        working = running.act(session, action(form, "Generate Visual"), content="x", format="svg")
        view = running.act(session, action(working, "Check Now"))
        assert "could not be loaded" in markdown(view)
        mode["file_status"] = 200
        view = running.act(session, action(view, "Keep Waiting"))
        assert "data:image/svg+xml" in markdown(view), view
        running.act(session, action(view, "Copy Image"))
        copied = Path(called(running, "host.clipboard.writeFiles")[0]["paths"][0])
        assert copied.read_bytes() == SVG
        form = running.act(session, action(view, "Create Another Visual"))
        assert field(form, "content")["defaultValue"] == ""
        mode["file"] = b"PK\x03\x04slides"
        working = running.act(session, action(form, "Generate Visual"), content="x", format="ppt")
        view = running.act(session, action(working, "Check Now"))
        assert "PowerPoint file saved" in said(view)
        assert [p.suffix for p in (folder / "downloads").iterdir()] == [".pptx"]


def test_napkin_asks_for_the_key(folder):
    missing_key("napkin", folder, "generate-visual")


# ------------------------------------------------------------------ fibery-quick-capture

FIBERY = {"workspace": "acme", "apiToken": "fibery-secret-token"}


def fibery_field(name, kind, **meta):
    return {"fibery/name": name, "fibery/type": kind, "fibery/meta": {f"fibery/{k}": v for k, v in meta.items()}}


def fibery_server(mode):
    required = {"required?": True}
    schema = {"fibery/types": [
        {"fibery/name": "Work/Task", "fibery/meta": {"fibery/domain?": True}, "fibery/fields": [
            fibery_field("Work/Name", "fibery/text"),
            fibery_field("Work/Points", "fibery/int", **required),
            fibery_field("Work/Due", "fibery/date-time"),
            fibery_field("Work/People", "Work/Person", **{"collection?": True})]},
        {"fibery/name": "Work/Person", "fibery/meta": {"fibery/domain?": True}, "fibery/fields": [
            fibery_field("Work/Name", "fibery/text")]}]}

    def routes(method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        assert (method, host, path) == ("POST", "acme.fibery.io", "/api/commands"), (host, path)
        assert given["authorization"] == "Token fibery-secret-token"
        if mode.get("status"):
            return mode["status"], {}
        sent = json.loads(body)
        if sent["command"] == "fibery.schema/query":
            return 200, {"success": True, "result": schema}
        if sent["command"] == "fibery.entity/query":
            return 200, {"success": True, "result": [{"fibery/id": "p1", "Work/Name": "Аня"}, {"fibery/id": "p2", "Work/Name": "Bob"}]}
        if sent["command"] == "fibery.entity/create":
            return 200, {"success": True, "result": {"fibery/id": "t1"}}
        assert sent["command"] == "fibery.entity/add-collection-items", sent
        return 200, mode.get("links", {"success": True, "result": "ok"})
    return routes


def test_fibery_creates_a_task(folder):
    mode = {"status": 404}
    with web(fibery_server(mode)) as (origin, seen), \
            port("fibery-quick-capture", folder, origin, clock(folder)) as running:
        session, view = running.open("create-task", preferences=FIBERY)
        assert "does not know this workspace" in markdown(view)
        mode["status"] = None
        form = running.act(session, action(view, "Refresh"))
        form = running.act(session, field(form, "database")["actionId"], value="Work/Task")
        points = "additional:Work/Task:Work/Points"
        assert field(form, points)["info"] == "Fibery requires this field."
        form = running.act(session, field(form, "enabledFields")["actionId"], value=["Due", "People"])
        assert field(form, "enabledFields")["value"] == ["Points", "Due", "People"]
        due, people = "additional:Work/Task:Work/Due", "additional:Work/Task:Work/People"
        save = action(form, "Save Task")
        running.act(session, save, title="Задача", error="Points is required")
        running.act(session, save, title="Задача", **{points: "two"}, error="whole number")
        values = {"title": "Задача", points: "3", due: "2026-03-06 09:00", people: ["Аня"]}
        mode["links"] = {"success": False, "result": {"message": "no access"}}
        done = running.act(session, save, **values)
        created = [json.loads(c[5]) for c in seen if b"entity/create" in c[5]]
        assert len(created) == 1 and created[0]["args"]["entity"] == {
            "Work/Name": "Задача", "Work/Points": 3, "Work/Due": "2026-03-06T08:00:00.000Z"}, created
        assert "something missing" in said(done) and "no access" in markdown(done)
        del mode["links"]
        form = running.act(session, action(done, "Add Another Task"))
        assert field(form, "database")["value"] == "Work/Task", "the last database is remembered"
        done = running.act(session, action(form, "Save Task"), title="B", **{points: "1"})
        assert "Task saved to Fibery" in said(done)
    assert b"fibery-secret" not in stored(folder)


def test_fibery_asks_for_workspace_and_token(folder):
    missing_key("fibery-quick-capture", folder, "create-task")


# ------------------------------------------------------------------ morgen-calendar

MORGEN = {"apiKey": "morgen-secret-key"}


def morgen_server(mode):
    data = {"tasks": [{"id": "t1", "title": "Отчёт", "due": "2026-03-06T00:00:00", "priority": 1, "description": "a"},
                      {"id": "t2", "title": "Later"}]}

    def routes(method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        assert host == "api.morgen.so" and given["authorization"] == "ApiKey morgen-secret-key", host
        if mode.get("status"):
            return mode["status"], {"message": "morgen-secret-key"}
        sent = json.loads(body) if body else {}
        if path == "/v3/calendars/list":
            rights = {"mayReadItems": True, "mayWriteAll": True}
            return 200, {"data": {"calendars": [{"id": "c1", "accountId": "a1", "name": "Работа", "myRights": rights},
                                                {"id": "c2", "accountId": "a2", "name": "Read", "myRights": {}}]}}
        if path == "/v3/events/list":
            asked = {k: v[0] for k, v in parse_qs(query).items()}
            if asked["accountId"] == "a2":
                return mode.get("second", (200, {"data": {"events": []}}))
            assert asked["start"] == "2026-03-04T23:00:00Z", asked
            return 200, {"data": {"events": [] if mode.get("gone") else [
                {"id": "e1", "accountId": "a1", "calendarId": "c1", "title": "Созвон 🎉", "start": "2026-03-05T15:00:00",
                 "duration": "PT30M", "timeZone": "Europe/Berlin", "description": "agenda"}]}}
        if path == "/v3/tasks/list":
            return 200, {"data": data}
        if path in ("/v3/tasks/close", "/v3/tasks/delete"):
            data["tasks"] = [t for t in data["tasks"] if t["id"] != sent["id"]]
            return 204, b""
        if path == "/v3/events/delete":
            mode["gone"] = True
        assert path.split("/")[-1] in ("create", "update", "delete"), path
        return 200, {"data": {"id": "new"}}
    return routes


def sent_to(seen, path):
    return [json.loads(c[5]) for c in seen if c[2] == path]


def test_morgen_shows_and_changes_events(folder):
    mode = {"status": 401, "second": (403, {})}
    with web(morgen_server(mode)) as (origin, seen), port("morgen-calendar", folder, origin, clock(folder)) as running:
        session, view = running.open("events", preferences=MORGEN)
        assert "did not accept your key" in empty(view)["description"] and "morgen-secret" not in text(view)
        mode["status"] = None
        view = running.act(session, action(view, "Refresh"))
        assert titles(view) == ["Созвон 🎉", "Some events are missing"], view
        assert "15:00 to 15:30" in text(view) and "Today" in text(view)
        count = len(seen)
        assert "root" not in running.refresh(session) and len(seen) == count, "Morgen's request limit is spared"
        page = running.act(session, action(view, "View Event", items(view)[0]))
        assert "agenda" in markdown(page)
        form = running.act(session, action(page, "Edit Event"))
        view = running.act(session, action(form, "Save Event"), title="Новое", description="agenda")
        assert sent_to(seen, "/v3/events/update") == [{"id": "e1", "accountId": "a1", "calendarId": "c1", "title": "Новое"}]
        running.effects["host.dialog.confirm"] = {"response": 0}
        running.act(session, action(view, "Delete Event", items(view)[0]))
        assert not sent_to(seen, "/v3/events/delete")
        running.effects["host.dialog.confirm"] = YES
        view = running.act(session, action(view, "Delete Event", items(view)[0]))
        assert len(sent_to(seen, "/v3/events/delete")) == 1 and "Созвон 🎉" not in titles(view)


def test_morgen_creates_an_event(folder):
    mode = {}
    with web(morgen_server(mode)) as (origin, seen), port("morgen-calendar", folder, origin, clock(folder)) as running:
        session, form = running.open("create-event", preferences=MORGEN)
        assert field(form, "start")["defaultValue"] == "2026-03-05 12:00"
        choices = [n["props"]["value"] for n in nodes(form["root"]) if n["props"].get("title") == "Работа"]
        assert len(choices) == 1 and "Read" not in text(form)
        create = action(form, "Create Event")
        values = {"title": "Встреча", "calendar": choices[0], "start": "2026-03-07 10:15", "duration": "90"}
        running.act(session, create, **{**values, "start": "2026-03-07"}, error="Add the time")
        mode["status"] = 429
        running.act(session, create, **values, error="limiting requests")
        mode["status"] = None
        done = running.act(session, create, **values)
        assert "Event created" in said(done)
        assert sent_to(seen, "/v3/events/create")[-1] == {
            "accountId": "a1", "calendarId": "c1", "title": "Встреча", "start": "2026-03-07T10:15:00",
            "duration": "PT1H30M", "timeZone": "Europe/Berlin", "showWithoutTime": False}


def test_morgen_tasks(folder):
    mode = {"status": 502}
    with web(morgen_server(mode)) as (origin, seen), port("morgen-calendar", folder, origin, clock(folder)) as running:
        session, view = running.open("tasks", preferences=MORGEN)
        assert empty(view)["title"] == "Could not load tasks"
        mode["status"] = None
        view = running.act(session, action(view, "Refresh"))
        assert titles(view) == ["Отчёт", "Later"] and "Tomorrow" in text(view)
        page = running.act(session, action(view, "View Task", items(view)[0]))
        form = running.act(session, action(page, "Edit Task"))
        view = running.act(session, action(form, "Save Task"), title="Отчёт", description="a", priority="5")
        assert sent_to(seen, "/v3/tasks/update") == [{"id": "t1", "priority": 5}]
        view = running.act(session, action(view, "Complete Task", items(view)[0]))
        assert titles(view) == ["Later"] and sent_to(seen, "/v3/tasks/close") == [{"id": "t1"}]
        view = running.act(session, action(view, "Delete Task", items(view)[0]))
        assert empty(view)["title"] == "No open tasks" and len(called(running, "host.dialog.confirm")) == 1
        session, form = running.open("create-task", preferences=MORGEN)
        running.act(session, action(form, "Create Task"), title="", error="Enter a title")
        done = running.act(session, action(form, "Create Task"), title="Купить хлеб", due="2026-03-08", priority="3", duration="30")
        assert "Task created" in said(done)
        assert sent_to(seen, "/v3/tasks/create") == [{"title": "Купить хлеб", "priority": 3, "due": "2026-03-08T00:00:00",
                                                      "timeZone": "Europe/Berlin", "estimatedDuration": "PT30M"}]
    assert b"morgen-secret" not in stored(folder)


def test_morgen_asks_for_the_key(folder):
    for command in ("events", "tasks", "create-event", "create-task"):
        missing_key("morgen-calendar", folder, command)


# ------------------------------------------------------------------ signing in to Google

CLIENT = "12-ab.apps.googleusercontent.com"
SECRETS = ("google-client-secret", "refresh-one", "access-1", "access-2")


def google_server(mode, api):
    """Google's token service. `api` answers everything else and gets (method, host, path, query, body)."""
    mode.update(grants=0, challenge=None)

    def routes(method, host, path, query, headers, body):
        given = {k.lower(): v for k, v in headers.items()}
        if host == "oauth2.googleapis.com":
            form = {k: v[0] for k, v in parse_qs(body.decode()).items()}
            if path == "/revoke":
                assert form == {"token": "refresh-one"}, form
                return 200, {}
            assert form["client_id"] == CLIENT and form["client_secret"] == "google-client-secret", form
            mode["grants"] += 1
            if form["grant_type"] == "authorization_code":
                digest = hashlib.sha256(form["code_verifier"].encode()).digest()
                assert base64.urlsafe_b64encode(digest).decode().rstrip("=") == mode["challenge"]
                assert form["code"] == "4/code", form
            elif mode.get("withdrawn"):
                return 400, {"error": "invalid_grant"}
            else:
                assert form["refresh_token"] == "refresh-one"
            answer = {"access_token": f"access-{mode['grants']}", "expires_in": 3600, "scope": mode["scope"]}
            if form["grant_type"] == "authorization_code":
                answer["refresh_token"] = "refresh-one"
            return 200, answer
        if given["authorization"] != f"Bearer access-{mode['grants']}" or mode.get("expired") == mode["grants"]:
            return 401, {"error": {"code": 401, "message": "expired"}}
        if mode.get("status"):
            return mode["status"], mode.get("error", {"error": {"message": "no"}})
        return api(method, host, path, query, body)
    return routes


def sign_in(running, session, view, mode, answer="code=4%2Fcode"):
    """Plays the browser. Returns the first screen after the sign-in."""
    view = running.act(session, action(view, "Sign In with Google"), clientSecret="google-client-secret")
    assert "Continue in your browser" in markdown(view)
    target = urlsplit(called(running, "host.shell.open")[-1]["target"])
    assert (target.scheme, target.netloc) == ("https", "accounts.google.com")
    asked = {k: v[0] for k, v in parse_qs(target.query).items()}
    mode["challenge"], mode["scope"] = asked["code_challenge"], asked["scope"]
    assert asked["redirect_uri"].startswith("http://127.0.0.1:") and asked["code_challenge_method"] == "S256"
    try:
        urlopen(f"{asked['redirect_uri']}?state=wrong&{answer}", timeout=10)
        raise AssertionError("an answer with another state was taken")
    except HTTPError as error:
        assert error.code == 404
    page = urlopen(f"{asked['redirect_uri']}?state={asked['state']}&{answer}", timeout=10).read().decode()
    assert "Tezbar" in page
    for _ in range(80):
        view = running.refresh(session)
        if "root" in view:
            return view
        time.sleep(0.1)
    raise AssertionError("the sign-in did not finish")


def test_google_setup_and_cancel(folder):
    with port("otp-inbox", folder) as running:
        session, view = running.open("otp-inbox")
        assert "Desktop app" in markdown(view) and "Gmail API" in markdown(view)
        _, view = running.open("otp-inbox", preferences={"clientId": "nonsense"})
        assert "has to end with" in markdown(view)
        session, view = running.open("otp-inbox", preferences={"clientId": CLIENT})
        start = action(view, "Sign In with Google")
        running.act(session, start, clientSecret="", error="Paste the client secret")
        view = running.act(session, start, clientSecret="google-client-secret")
        running.act(session, action(view, "Copy Sign-In Address"))
        view = running.act(session, action(view, "Cancel Sign-In"))
        assert [c["suppress"] for c in called(running, "host.window.suppressBlur")] == [True, False]
        view = running.act(session, action(view, "Sign In with Google"))
        running.dispose(session)
        assert [c["suppress"] for c in called(running, "host.window.suppressBlur")] == [True, False, True, False]
    assert b"google-client-secret" not in stored(folder)


# ------------------------------------------------------------------ otp-inbox

def mail(name, subject, body, minutes=1):
    data = base64.urlsafe_b64encode(body.encode()).decode().rstrip("=")
    return {"id": name, "internalDate": str(int((time.time() - minutes * 60) * 1000)), "payload": {
        "mimeType": "text/plain", "body": {"data": data},
        "headers": [{"name": "From", "value": f"{name} <{name}@example.com>"}, {"name": "Subject", "value": subject}]}}


def gmail(box):
    def api(method, host, path, query, body):
        assert (method, host) == ("GET", "gmail.googleapis.com"), (method, host)
        if path == "/gmail/v1/users/me/messages":
            return 200, {"messages": [{"id": m["id"]} for m in box]} if box else {"resultSizeEstimate": 0}
        return 200, next(m for m in box if path.endswith("/" + m["id"]))
    return api


def test_otp_inbox_reads_codes(folder):
    box = [mail("Bank", "Код входа", "Ваш код: 482913. Login 🎉"), mail("Shop", "Please verify", "Welcome to the *shop*"),
           mail("News", "Weekly", "Nothing here"), mail("Old", "Login", "Your code is 111222", minutes=30)]
    mode = {}
    with web(google_server(mode, gmail(box))) as (origin, seen), \
            port("otp-inbox", folder, origin, clipboard_pasteText=True) as running:
        session, view = running.open("otp-inbox", preferences={"clientId": CLIENT})
        view = sign_in(running, session, view, mode, "error=access_denied")
        assert "not allowed" in markdown(view), view
        view = sign_in(running, session, view, mode)
        assert titles(view) == ["Bank", "Shop"], view
        assert "482913" in text(view)
        bank, shop = items(view)
        running.act(session, action(view, "Copy Code", bank))
        page = running.act(session, action(view, "Show Email", shop))
        assert "\\*shop\\*" in markdown(page) and "root" not in running.refresh(session)
        view = running.act(session, action(page, "Back to Inbox"))
        pasted = running.act(session, action(view, "Paste Code", items(view)[0]))
        assert called(running, "host.clipboard.pasteText") == [{"text": "482913"}] and "Bank" in said(pasted)

        mode["status"] = 500
        view = running.refresh(session)
        assert "having problems" in markdown(view)
        mode.update(status=403, error={"error": {"details": [{"reason": "SERVICE_DISABLED"}]}})
        assert "Gmail API is not enabled" in markdown(running.act(session, action(view, "Refresh")))
        mode["status"] = None
        assert titles(running.refresh(session)) == ["Bank", "Shop"]
        mode["expired"] = mode["grants"]
        assert titles(running.refresh(session)) == ["Bank", "Shop"], "an expired token is renewed"
        assert mode["grants"] == 2

        _, view = running.open("otp-inbox", preferences={"clientId": CLIENT, "hideVerificationCodes": True})
        shown = json.dumps(view["root"], ensure_ascii=False)
        assert "482913" not in shown and "••••••" in shown
        session, view = running.open("otp-inbox", preferences={"clientId": CLIENT, "emailFilterKeywords": "weekly"})
        assert titles(view) == ["News"]
        box.clear()
        assert empty(running.refresh(session))["title"] == "No codes yet"
        for secret in SECRETS:
            assert secret not in json.dumps(running.calls) and secret not in text(view)
    kept = stored(folder)
    assert not any(secret.encode() in kept for secret in (*SECRETS, "482913", "Bank"))


def test_otp_inbox_signs_out(folder):
    mode = {}
    with web(google_server(mode, gmail([]))) as (origin, seen), port("otp-inbox", folder, origin) as running:
        session, view = running.open("otp-inbox", preferences={"clientId": CLIENT})
        view = sign_in(running, session, view, mode)
        running.effects["host.dialog.confirm"] = {"response": 0}
        running.act(session, action(view, "Sign Out"))
        assert not [c for c in seen if c[2] == "/revoke"]
        running.effects["host.dialog.confirm"] = YES
        view = running.act(session, action(view, "Sign Out"))
        assert "Signed out" in said(view) and len([c for c in seen if c[2] == "/revoke"]) == 1
        view = sign_in(running, session, view, mode)
        mode.update(expired=mode["grants"], withdrawn=True)
        view = running.refresh(session)
        assert "no longer accepts" in markdown(view), view


# ------------------------------------------------------------------ google-contacts

def person(name, given, family="", email="", phone="", groups=("contactGroups/myContacts",)):
    found = {"resourceName": "people/" + name, "etag": "e-" + name, "names": [{"givenName": given, "familyName": family}],
             "metadata": {"sources": [{"type": "CONTACT", "id": name, "etag": "s-" + name}]},
             "memberships": [{"contactGroupMembership": {"contactGroupResourceName": g}} for g in groups]}
    if email:
        found["emailAddresses"] = [{"value": email, "type": "work"}]
    if phone:
        found["phoneNumbers"] = [{"value": phone}]
    return found


def people(book, writes):
    def api(method, host, path, query, body):
        assert host == "people.googleapis.com", host
        asked, sent = {k: v[0] for k, v in parse_qs(query).items()}, json.loads(body) if body else None
        if method == "GET":
            if path == "/v1/people/me/connections":
                start = int(asked.get("pageToken", 0))
                more = {"nextPageToken": str(start + 100)} if start + 100 < len(book) else {}
                return 200, {"connections": book[start:start + 100], **more}
            if path == "/v1/contactGroups":
                return 200, {"contactGroups": [
                    {"resourceName": "contactGroups/w", "name": "Работа", "groupType": "USER_CONTACT_GROUP"},
                    {"resourceName": "contactGroups/starred", "name": "starred", "groupType": "SYSTEM_CONTACT_GROUP"}]}
            if path == "/v1/people:searchContacts":
                found = [{"person": p} for p in book if asked.get("query") and p["names"][0]["givenName"] in asked["query"]]
                return 200, {"results": found}
            return 200, next(p for p in book if path == "/v1/" + p["resourceName"])
        writes.append((method, path, asked.get("updatePersonFields"), sent))
        if path == "/v1/people:createContact":
            return 200, {"resourceName": f"people/new{len(writes)}", **sent}
        if path.endswith(":updateContact"):
            old = next(p for p in book if path == f"/v1/{p['resourceName']}:updateContact")
            return 200, {**old, **sent}
        return 200, {}
    return api


CONTACTS = {"googleClientId": CLIENT}


def test_contacts_search_and_change(folder):
    book = [person("c1", "José", "Álvarez", "jose@example.com", "+34 600 123", ("contactGroups/myContacts", "contactGroups/w")),
            person("c2", "Мария"), person("c3", "Zed", phone="1 2")]
    mode, writes = {}, []
    with web(google_server(mode, people(book, writes))) as (origin, seen), \
            port("google-contacts", folder, origin) as running:
        session, view = running.open("search-contacts", preferences=CONTACTS)
        mode["status"] = 503
        view = sign_in(running, session, view, mode)
        assert "having problems" in markdown(view), view
        mode["status"] = None
        view = running.act(session, action(view, "Refresh"))
        assert titles(view) == ["José Álvarez", "Zed", "Мария"], titles(view)
        assert view["root"]["props"]["isShowingDetail"] and "Работа" in text(view)
        view = running.search(session, "alvarez")
        jose = items(view)[0]
        assert len(items(view)) == 1
        running.act(session, action(view, "Compose Email", jose))
        running.act(session, action(view, "Call", jose))
        running.act(session, action(view, "Copy Email (work)", jose))
        targets = [c["target"] for c in called(running, "host.shell.open")][1:]
        assert targets == ["mailto:jose@example.com", "tel:+34600123"], targets

        view = running.act(session, action(view, "Star Contact", jose))
        assert writes.pop() == ("POST", "/v1/contactGroups/starred/members:modify", None, {"resourceNamesToAdd": ["people/c1"]})
        action(view, "Unstar Contact", items(view)[0])
        form = running.act(session, action(view, "Edit Contact", items(view)[0]))
        assert field(form, "labels")["defaultValue"] == ["Работа"]
        values = {"firstName": "José", "lastName": "Álvarez", "email": "jose@example.com", "phone": "+34 600 123", "labels": ["Работа"]}
        save = action(form, "Update Contact")
        running.act(session, save, **{**values, "birthday": "tomorrow"}, error="YYYY-MM-DD")
        running.act(session, save, **{**values, "email": "nope"}, error="not an email")
        mode.update(status=400, error={"error": {"message": "person.etag is outdated"}})
        running.act(session, save, **values, company="Acme", error="changed somewhere else")
        mode["status"] = None
        view = running.act(session, save, **values, company="Acme")
        method, path, mask, sent = writes.pop()
        assert (method, path, mask) == ("PATCH", "/v1/people/c1:updateContact", "organizations"), mask
        assert sent["organizations"] == [{"name": "Acme"}] and sent["etag"] == "e-c1" and "names" not in sent, sent
        assert "Acme" in text(view) and "Contact updated" in said(view)

        view = running.search(session, "")
        labels = running.act(session, action(view, "Filter by Label"))
        assert titles(labels) == ["All Contacts", "Starred", "Работа"]
        view = running.act(session, action(labels, "Show Contacts", items(labels)[2]))
        assert titles(view) == ["José Álvarez"], titles(view)
        labels = running.act(session, action(view, "Filter by Label"))
        view = running.act(session, action(labels, "Show Contacts", items(labels)[0]))
        view = running.act(session, action(view, "Switch to Grid View"))
        assert titles(view, "Grid.Item") == ["José Álvarez", "Zed", "Мария"]
        view = running.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="list")
        zed = items(view)[1]
        running.effects["host.dialog.confirm"] = {"response": 0}
        running.act(session, action(view, "Delete Contact", zed))
        assert not writes
        running.effects["host.dialog.confirm"] = YES
        view = running.act(session, action(view, "Delete Contact", zed))
        assert writes == [("DELETE", "/v1/people/c3:deleteContact", None, None)] and titles(view) == ["José Álvarez", "Мария"]
        view = running.act(session, action(view, "Sign Out"))
        assert "José" not in text(view)
    kept = stored(folder)
    assert not any(secret.encode() in kept for secret in (*SECRETS, "jose@example.com", "José"))


def test_contacts_page_through_a_large_book(folder):
    book = [person(f"n{n}", f"Имя {n}", "🎉" * 20, f"n{n}@example.com") for n in range(450)]
    mode = {}
    with web(google_server(mode, people(book, []))) as (origin, seen), \
            port("google-contacts", folder, origin) as running:
        session, view = running.open("search-contacts", preferences=CONTACTS)
        view = sign_in(running, session, view, mode)
        more = lambda: running.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 100 and titles(view)[2].startswith("Имя 2")
        assert len(items(more())) == 200
        view = more()
        assert len(items(view)) == 300 and not view["root"]["props"]["pagination"]["hasMore"] and "450" in view["title"]
        assert titles(running.search(session, "имя 449"))[0].startswith("Имя 449")


def test_contacts_are_created(folder):
    mode, writes = {}, []
    with web(google_server(mode, people([person("c1", "Ann", "Lee")], writes))) as (origin, seen), \
            port("google-contacts", folder, origin) as running:
        arguments = {"firstName": "Ann", "lastName": "Lee", "email": "ann@example.com"}
        running.open("quick-add-contact", preferences=CONTACTS, arguments=arguments, error="sign in with Google")
        session, view = running.open("create-contact", preferences=CONTACTS)
        form = sign_in(running, session, view, mode)
        create = action(form, "Create Contact")
        running.act(session, create, firstName="", error="first name")
        mode["status"] = 429
        running.act(session, create, firstName="Мария", error="limiting requests")
        mode["status"] = None
        done = running.act(session, create, firstName="Мария", birthday="02-29", labels=["Работа"], email2="m@example.com")
        assert "Contact created" in said(done)
        members = [{"contactGroupMembership": {"contactGroupResourceName": g}} for g in ("contactGroups/w", "contactGroups/myContacts")]
        assert writes == [("POST", "/v1/people:createContact", None, {
            "names": [{"givenName": "Мария"}], "birthdays": [{"date": {"month": 2, "day": 29}}],
            "emailAddresses": [{"value": "m@example.com"}], "memberships": members})], writes
        form = running.act(session, action(done, "Create Another Contact"))
        assert field(form, "firstName")["defaultValue"] == ""

        _, reply = running.open("quick-add-contact", preferences=CONTACTS, arguments=arguments)
        assert reply["mode"] == "no-view" and "already existed" in said(reply), reply
        assert writes[-1][3]["names"] == [{"givenName": "Ann", "familyName": "Lee"}] and len(writes) == 2
        _, reply = running.open("quick-add-contact", preferences=CONTACTS, arguments={"firstName": "Боб"})
        assert said(reply) == "Added Боб", reply
        running.open("quick-add-contact", preferences=CONTACTS, arguments={"firstName": "A", "email": "x"}, error="email address")
        mode["status"] = 500
        running.open("quick-add-contact", preferences=CONTACTS, arguments={"firstName": "A"}, error="having problems")
        assert len(writes) == 3


if __name__ == "__main__":
    run(globals())
