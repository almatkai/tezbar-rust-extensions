"""Protocol tests for the connected-services lane. Run through tools/verify.py."""
import base64
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, parse_qsl

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES = {"host.dialog.confirm": {"response": 1}}
NO = {"host.dialog.confirm": {"response": 0}}
OPEN = {"host.shell.open": True}
COPY = {"host.clipboard.write": True}
SETTINGS = {"host.settings.open": True}


def row(view, title):
    """The row called `title`."""
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def text(view):
    return json.dumps(view, ensure_ascii=False)


def toast(reply):
    effects = reply.get("effects") or []
    assert effects, reply
    # The app shows one line, "title: message"; see common/src/reply.rs.
    title, _, message = effects[0]["title"].partition(": ")
    return {**effects[0], "title": title, "message": message}


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def stored(data):
    """Everything the extension wrote, to look for leaked secrets."""
    return b"".join(p.read_bytes() for p in Path(data).rglob("*") if p.is_file())


def fields(view):
    return {n["props"].get("id"): n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.")}


# Discord

TOKEN = "Tok3n-_" * 10
HOOK = f"https://discord.com/api/webhooks/123456789012345678/{TOKEN}"


def saved_hook(port, name="Команда 🚀"):
    session, view = port.open("addWebhook")
    view = port.act(session, action(view, "Save Webhook"), name=name, url=HOOK, color="red")
    assert toast(view)["style"] == "success", view
    return session, view


def test_discord_saves_masks_and_deletes_webhooks(data):
    with Port(BINS, LANE, "discord", data, dict(YES)) as port:
        session, view = port.open("sendMessage")
        assert titles(view, "List.EmptyView") == ["No webhooks yet"], view
        session, view = port.open("addWebhook")
        save = action(view, "Save Webhook")
        for bad in ["", "https://evil.example/api/webhooks/123456789012345678/" + TOKEN, "http" + HOOK[5:]]:
            assert toast(port.act(session, save, name="A", url=bad))["style"] == "failure"
        session, view = saved_hook(port)
        assert titles(view) == ["Команда 🚀"], view
        assert "ending in 5678" in text(view) and TOKEN not in text(view), view
        session, view = port.open("addWebhook")
        again = port.act(session, action(view, "Save Webhook"), name="Other", url=HOOK)
        assert "already saved" in toast(again)["message"], again
        assert TOKEN.encode() not in stored(data) and b"123456789012345678" not in stored(data)
    # A second start still knows it.
    with Port(BINS, LANE, "discord", data, dict(YES)) as port:
        session, view = port.open("sendMessage")
        port.effects.update(NO)
        port.act(session, action(view, "Delete Webhook", items(view)[0]))
        session, view = port.open("sendMessage")
        assert len(items(view)) == 1, view
        port.effects.update(YES)
        view = port.act(session, action(view, "Delete Webhook", items(view)[0]))
        assert items(view) == [], view


def test_discord_sends_once_and_recovers(data):
    answers = [(429, {"retry_after": 2.2}), (404, {"message": HOOK}), (200, {"id": "1"})]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with Port(BINS, LANE, "discord", data, dict(YES), origin) as port:
            session, view = saved_hook(port)
            view = port.act(session, action(view, "Compose Message", items(view)[0]))
            send = action(view, "Send Message")
            assert "Write a message" in toast(port.act(session, send, message=" "))["message"]
            assert "2001" in toast(port.act(session, send, message="x" * 2001))["message"]
            port.effects.update(NO)
            port.act(session, send, message="hi")
            assert seen == [], "Nothing may be sent without a yes"
            port.effects.update(YES)
            assert "Wait 3 s" in toast(port.act(session, send, message="hi"))["message"]
            gone = port.act(session, send, message="hi")
            assert "no longer works" in toast(gone)["message"] and TOKEN not in text(gone), gone
            view = port.act(session, send, message="Привет @everyone", userName="Бот", enableEmbed=True,
                            embeddedTitle="T", embeddedMessage="B")
            assert toast(view)["title"] == "Message sent", view
            assert len(seen) == 3, seen
            method, host, path, query, _, body = seen[-1]
            assert (method, host, query) == ("POST", "discord.com", "wait=true"), seen[-1]
            assert path == HOOK[len("https://discord.com"):], path
            body = json.loads(body)
            assert body["content"] == "Привет @everyone" and body["username"] == "Бот", body
            assert body["allowed_mentions"] == {"parse": ["users"]}, body
            assert body["embeds"] == [{"title": "T", "description": "B", "color": 0xED4245}], body
            assert "notifies nobody" in calls(port, "host.dialog.confirm")[-1]["message"]
            # A second click on the old form does not send again.
            port.act(session, send, message="Привет @everyone")
            assert len(seen) == 3, seen
            assert TOKEN not in json.dumps(port.calls), port.calls


def test_discord_mass_mentions_on_purpose(data):
    with web(lambda *_: (200, {"id": "1"})) as (origin, seen):
        with Port(BINS, LANE, "discord", data, dict(YES), origin) as port:
            session, view = saved_hook(port)
            view = port.act(session, action(view, "Compose Message", items(view)[0]))
            port.act(session, action(view, "Send Message"), message="@here", allowEveryone=True)
            assert "everyone" in json.loads(seen[0][5])["allowed_mentions"]["parse"], seen
            assert "will notify" in calls(port, "host.dialog.confirm")[-1]["message"]


# Miro

MIRO = {"accessToken": "miro-secret-token"}


def board(n, **extra):
    return {"id": f"b{n}=", "name": f"Доска {n}", "description": "d", "viewLink": f"https://miro.com/app/board/b{n}=/",
            "owner": {"name": "Ann"}, "modifiedAt": "2026-01-02T03:04:05Z", **extra}


def miro(method, host, path, query, headers, body):
    assert host == "api.miro.com" and headers["authorization"] == "Bearer miro-secret-token", (host, headers)
    q = parse_qs(query)
    if path == "/v1/oauth-token":
        return 200, {"team": {"id": "777"}}
    if path == "/v2/boards" and method == "GET":
        if "query" in q:
            return 200, {"data": [board(9, name="Found " + q["query"][0])], "total": 1}
        offset = int(q["offset"][0])
        return 200, {"data": [board(n) for n in range(offset, min(offset + 50, 60))], "total": 60}
    if path == "/v2/boards" and method == "POST":
        return 201, board(1, name=json.loads(body)["name"])
    if path.endswith("/members") and method == "GET":
        return 200, {"data": [{"id": "3", "name": "Боб", "role": "viewer"}], "total": 1}
    if path.endswith("/members") and method == "POST":
        return 201, {"successful": ["3"], "failed": []}
    if method in ("PATCH", "DELETE"):
        return (200, {"id": "3"}) if method == "PATCH" else (204, "")
    raise AssertionError((method, path))


def test_miro_asks_for_a_token(data):
    with Port(BINS, LANE, "miro", data, dict(SETTINGS)) as port:
        for command in ["create-board", "list-boards", "list-recent-boards"]:
            session, view = port.open(command)
            assert "access token" in view["root"]["props"]["markdown"], view
            port.act(session, action(view, "Open Settings"))
        assert calls(port, "host.settings.open") == [{"section": "extensions"}] * 3


def test_miro_lists_searches_and_opens_boards(data):
    with web(miro) as (origin, seen):
        with Port(BINS, LANE, "miro", data, {**OPEN, **COPY}, origin) as port:
            session, view = port.open("list-boards", preferences=MIRO)
            assert len(items(view)) == 50 and "team_id=777" in seen[-1][3], (titles(view), seen)
            view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(items(view)) == 60, len(items(view))
            assert view["root"]["props"]["pagination"] == {"hasMore": False}, view["root"]["props"]
            port.act(session, action(view, "Open in Browser", items(view)[0]))
            port.act(session, action(view, "Copy Board Link", items(view)[0]))
            assert port.calls[0][1] == {"target": "https://miro.com/app/board/b0=/"}, port.calls
            view = port.search(session, "план & co")
            assert titles(view) == ["Found план & co"], view
            session, view = port.open("list-recent-boards", preferences=MIRO)
            assert "sort=last_opened" in seen[-1][3] and "team_id" not in seen[-1][3], seen[-1]
            assert MIRO["accessToken"] not in text(view) and b"miro-secret" not in stored(data)


def test_miro_manages_members_and_boards(data):
    with web(miro) as (origin, seen):
        with Port(BINS, LANE, "miro", data, dict(YES), origin) as port:
            session, view = port.open("list-boards", preferences=MIRO)
            members = port.act(session, action(view, "Show Board Members", items(view)[0]))
            assert titles(members) == ["Боб"], members
            form = port.act(session, action(members, "Change Role", items(members)[0]))
            members = port.act(session, action(form, "Change Role"), role="editor")
            patch = [c for c in seen if c[0] == "PATCH"]
            assert patch[0][2] == "/v2/boards/b0%3D/members/3" and json.loads(patch[0][5]) == {"role": "editor"}, patch
            members = port.act(session, action(members, "Remove from Board", items(members)[0]))
            assert toast(members)["title"] == "Member removed", members
            back = port.act(session, members["root"]["props"]["backActionId"])
            form = port.act(session, action(back, "Invite to Board", items(back)[0]))
            send = action(form, "Send Invitation")
            assert "not an email" in toast(port.act(session, send, email="nobody", role="viewer"))["message"]
            view = port.act(session, send, email="a@b.co, c@d.co", role="commenter", message="Hi")
            invite = [c for c in seen if c[0] == "POST"]
            assert json.loads(invite[0][5]) == {"emails": ["a@b.co", "c@d.co"], "role": "commenter", "message": "Hi"}
            view = port.act(session, action(view, "Delete Board", items(view)[0]))
            assert "Доска 0" not in titles(view) and len(items(view)) == 49, titles(view)
            assert [c[2] for c in seen if c[0] == "DELETE"] == ["/v2/boards/b0%3D/members/3", "/v2/boards/b0%3D"], seen
            count = len(seen)
            port.effects.update(NO)
            port.act(session, action(view, "Delete Board", items(view)[0]))
            assert len(seen) == count


def test_miro_creates_a_board(data):
    with web(miro) as (origin, seen):
        with Port(BINS, LANE, "miro", data, dict(OPEN), origin) as port:
            session, view = port.open("create-board", preferences=MIRO)
            create = action(view, "Create Board")
            assert "61 characters" in toast(port.act(session, create, name="я" * 61))["message"]
            view = port.act(session, create, name="План 🗺", description="x")
            assert "План" in view["root"]["props"]["markdown"], view
            port.act(session, action(view, "Open in Browser"))
            posts = [json.loads(c[5]) for c in seen if c[0] == "POST"]
            assert posts == [{"name": "План 🗺", "teamId": "777", "description": "x"}], posts


def test_miro_recovers_after_failures(data):
    answers = [(401, "{}"), (429, "{}"), (503, "down"), (200, "not json"), (200, {"data": [], "total": 0}),
               (200, {"data": [board(1)], "total": 1})]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "miro", data, {}, origin) as port:
            session, view = port.open("list-recent-boards", preferences=MIRO)
            for expected in ["rejected the access token", "limiting requests", "503", "invalid JSON"]:
                assert expected in view["root"]["props"]["markdown"], (expected, view)
                view = port.act(session, action(view, "Refresh"))
            assert titles(view, "List.EmptyView") == ["No boards found"], view
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Доска 1"], view


# WakaTime

WAKA = {"apiKey": "waka_12345678-1234-1234-1234-123456789abc"}


def day(date, rust, go):
    parts = [{"name": "Rust", "total_seconds": rust}, {"name": "Go", "total_seconds": go}]
    return {"grand_total": {"total_seconds": rust + go}, "range": {"date": date}, "languages": parts,
            "projects": [{"name": "проект", "total_seconds": rust + go}]}


def leader(n):
    return {"rank": n, "user": {"id": f"u{n}", "display_name": f"Dev {n}", "username": f"dev{n}", "website": "javascript:1",
                                "city": {"country_code": "DE"}},
            "running_total": {"total_seconds": 7260, "daily_average": 3600, "languages": [{"name": "Rust"}]}}


def waka(method, host, path, query, headers, body):
    assert host == "api.wakatime.com" and method == "GET", (host, method)
    expected = "Basic " + base64.b64encode(WAKA["apiKey"].encode()).decode()
    assert headers["authorization"] == expected, headers
    q = parse_qs(query)
    path = path.removeprefix("/api/v1")
    if path == "/users/current":
        return 200, {"data": {"display_name": "Аня", "plan": "free", "has_premium_features": False,
                              "profile_url": "https://wakatime.com/@ann", "last_heartbeat_at": "2026-01-02T03:04:05Z"}}
    if path == "/users/current/projects":
        return 200, {"data": [{"name": "old", "last_heartbeat_at": "2020-01-01T00:00:00Z"},
                              {"name": "new one", "last_heartbeat_at": "2026-01-01T00:00:00Z"}]}
    if path == "/users/current/summaries":
        return 200, {"data": {"Today": [day("2026-01-02", 3600, 0)], "Yesterday": [day("2026-01-01", 1800, 0)],
                              "Last 7 Days": [day("2026-01-01", 1800, 0), day("2026-01-02", 3600, 1800)],
                              "Last 30 Days": []}[q["range"][0]]}
    if path == "/leaders" or path == "/users/current/leaderboards/abc":
        page = int(q["page"][0])
        return 200, {"data": [leader(n) for n in range(page * 2 - 1, page * 2 + 1)], "total_pages": 2,
                     "current_user": {"rank": 2, "user": {"id": "u2"}}}
    if path == "/users/current/leaderboards":
        return 200, {"data": [{"id": "abc", "name": "Наша", "members_count": 1}]}
    raise AssertionError(path)


def test_wakatime_asks_for_a_key(data):
    with Port(BINS, LANE, "wakatime", data, dict(SETTINGS)) as port:
        for command in ["summary", "coding-insights", "leaderboard", "private-leaderboards"]:
            session, view = port.open(command)
            assert "Add your WakaTime key" in view["root"]["props"]["markdown"], view
            port.act(session, action(view, "Open Settings"))


def test_wakatime_summary_and_insights(data):
    with web(waka) as (origin, _):
        with Port(BINS, LANE, "wakatime", data, dict(OPEN), origin) as port:
            session, view = port.open("summary", preferences=WAKA)
            assert titles(view) == ["Аня", "Today", "Yesterday", "Last 7 days", "new one", "old"], titles(view)
            assert "100% more than yesterday" in text(view), view
            assert row(view, "Last 7 days")["accessories"] == [{"text": "2 h"}], view
            port.act(session, action(view, "Open Project", row(view, "new one")))
            assert port.calls[-1][1] == {"target": "https://wakatime.com/projects/new%20one"}, port.calls
            session, view = port.open("coding-insights", preferences=WAKA)
            assert titles(view)[:2] == ["Coding time", "Languages"], titles(view)
            assert "Rust" in text(view) and "75%" in text(view), view
            full = port.act(session, action(view, "Expand Chart", row(view, "Languages")))
            assert "# Languages" in full["root"]["props"]["markdown"], full
            view = port.act(session, full["root"]["props"]["backActionId"])
            dropdown = view["root"]["props"]["searchBarAccessory"]["props"]
            view = port.act(session, dropdown["actionId"], value="Yesterday")
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "Yesterday", view
            assert "25%" not in text(view), view
            assert WAKA["apiKey"] not in text(view) and b"waka_" not in stored(data)


def test_wakatime_leaderboards(data):
    with web(waka) as (origin, _):
        with Port(BINS, LANE, "wakatime", data, dict(OPEN), origin) as port:
            session, view = port.open("leaderboard", preferences=WAKA)
            assert titles(view) == ["#1  Dev 1", "#2  Dev 2 (you)"], titles(view)
            assert "Open Website" not in text(view), "A javascript link must not become an action"
            port.act(session, action(view, "Open Profile", items(view)[0]))
            assert port.calls[-1][1] == {"target": "https://wakatime.com/@dev1"}, port.calls
            view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(items(view)) == 4 and view["root"]["props"]["pagination"] == {"hasMore": False}, view
            session, view = port.open("private-leaderboards", preferences=WAKA)
            assert titles(view) == ["Наша"], view
            port.act(session, action(view, "Open in Browser", items(view)[0]))
            assert port.calls[-1][1] == {"target": "https://wakatime.com/leaders/sec/abc"}, port.calls
            view = port.act(session, action(view, "View Leaderboard", items(view)[0]))
            assert view["title"] == "Наша" and len(items(view)) == 2, view
            view = port.act(session, view["root"]["props"]["backActionId"])
            assert titles(view) == ["Наша"], view


def test_wakatime_recovers_after_failures(data):
    state = {"bad": (401, {"error": "bad key " + WAKA["apiKey"]})}
    with web(lambda *call: state["bad"] or waka(*call)) as (origin, _):
        with Port(BINS, LANE, "wakatime", data, {}, origin) as port:
            session, view = port.open("summary", preferences=WAKA)
            assert "rejected the key" in text(view) and WAKA["apiKey"] not in text(view), view
            for bad, expected in [((429, "{}"), "limiting"), ((500, "x"), "500"), ((200, "no json"), "invalid JSON")]:
                state["bad"] = bad
                view = port.act(session, action(view, "Refresh"))
                assert expected in text(view), (expected, view)
            state["bad"] = None
            view = port.act(session, action(view, "Refresh"))
            assert "Аня" in titles(view), view
            session, view = port.open("summary", preferences={**WAKA, "apiBaseUrl": "http://api.wakatime.com/x"})
            assert "not a valid web address" in text(view), view


def test_wakatime_tray(data):
    effects = {"host.tray.set": {"ok": True}, "host.tray.remove": {"ok": True}, "host.background.release": {"ok": True},
               "host.background.retain": lambda p: {"retained": True, "key": p["key"]}, **SETTINGS}
    with web(waka) as (origin, _):
        with Port(BINS, LANE, "wakatime", data, effects, origin) as port:
            port.open("today-summary", preferences=WAKA)
            tray = calls(port, "host.tray.set")[-1]
            assert tray["title"] == "1 h" and tray["items"][0]["title"] == "Today: 1 h", tray
            assert calls(port, "host.background.retain") == [{"key": "today-summary", "durable": True, "data": {}}]
            assert WAKA["apiKey"] not in json.dumps(port.calls) and b"waka_" not in stored(data)
            port.request("background.event", resourceId="today-summary", actionId="refresh")
            assert len(calls(port, "host.tray.set")) == 2, port.calls
            port.request("background.event", resourceId="today-summary", actionId="settings")
            port.request("background.event", resourceId="today-summary", actionId="remove")
            assert calls(port, "host.tray.remove") and calls(port, "host.background.release"), port.calls
            assert not list(Path(data).rglob("*.protected"))
            port.open("today-summary", preferences={})
            assert "Add your WakaTime key" in calls(port, "host.tray.set")[-1]["tooltip"], port.calls


# Hue


class Home:
    """A pretend bridge. Its state changes the way a real one does."""

    def __init__(self):
        self.linked, self.presses, self.fail = {"key-1"}, [False, True], None
        self.lights = {
            "l1": {"name": "Лампа", "on": True, "dimming": {"brightness": 80.0}, "device": "d1", "white": True, "colour": True},
            "l2": {"name": "Desk", "on": False, "dimming": {"brightness": 40.0}, "device": "d2", "white": True, "colour": False},
            "l3": {"name": "Away", "on": False, "dimming": {"brightness": 40.0}, "device": "d3", "white": False, "colour": False},
        }
        self.puts = []

    def light(self, key):
        light = self.lights[key]
        out = {"id": key, "owner": {"rid": light["device"], "rtype": "device"}, "metadata": {"name": light["name"]},
               "on": {"on": light["on"]}, "dimming": light["dimming"]}
        if light["white"]:
            out["color_temperature"] = {"mirek": 300, "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 454}}
        if light["colour"]:
            out["color"] = {"xy": {"x": 0.4, "y": 0.4}}
        return out

    def __call__(self, method, host, path, query, headers, body):
        if host == "discovery.meethue.com":
            return 200, [{"id": "001788fffe123456", "internalipaddress": "192.168.1.4", "port": 443}]
        assert host == "192.168.1.4", host
        if self.fail:
            return self.fail
        if path == "/api":
            assert json.loads(body) == {"devicetype": "tezbar#desktop"}, body
            if self.presses.pop(0):
                return 200, [{"success": {"username": "key-1"}}]
            return 200, [{"error": {"type": 101, "description": "link button not pressed"}}]
        if headers.get("hue-application-key") not in self.linked:
            return 403, "<html>"
        kind = path.removeprefix("/clip/v2/resource/").split("/")
        if method == "PUT":
            change = json.loads(body)
            self.puts.append(("/".join(kind), change))
            if kind[0] == "light" and "on" in change:
                self.lights[kind[1]]["on"] = change["on"]["on"]
            soft = [{"description": 'device (grouped_light) is "soft off", command (.on) may not have effect'}]
            return (207 if kind[0] == "grouped_light" else 200), {
                "errors": soft if kind[0] == "grouped_light" else [], "data": [{"rid": kind[1]}]}
        rows = {
            "light": [self.light(key) for key in self.lights],
            "zigbee_connectivity": [{"owner": {"rid": "d3"}, "status": "connectivity_issue"},
                                    {"owner": {"rid": "d1"}, "status": "connected"}],
            "room": [{"id": "r1", "metadata": {"name": "Кухня"}, "children": [{"rid": "d1"}, {"rid": "d2"}],
                      "services": [{"rid": "g1", "rtype": "grouped_light"}]}],
            "zone": [{"id": "z1", "metadata": {"name": "Upstairs"}, "children": [{"rid": "l2"}],
                      "services": [{"rid": "g2", "rtype": "grouped_light"}]}],
            "scene": [{"id": "s1", "metadata": {"name": "Relax"}, "group": {"rid": "r1"}, "status": {"active": "inactive"},
                       "actions": [{"target": {"rid": "l2"}, "action": {"on": {"on": True}, "dimming": {"brightness": 20}}}]}],
        }[kind[0]]
        return 200, {"errors": [], "data": rows}


HUE = {"bridgeIpAddress": "192.168.1.4", "bridgeUsername": "key-1"}


def test_hue_links_with_the_button_and_unlinks(data):
    home = Home()
    with web(home) as (origin, seen):
        with Port(BINS, LANE, "hue", data, dict(YES), origin) as port:
            session, view = port.open("controlLights")
            assert "Press the button" in text(view) and view["refreshMs"] == 2000, view
            view = port.refresh(session)
            assert "Press the button" in text(view), view
            view = port.refresh(session)
            assert toast(view)["title"] == "Bridge linked" and "Лампа" in titles(view), view
            assert view["refreshMs"] is None, view["refreshMs"]
            assert "key-1" not in text(view) and b"key-1" not in stored(data)
            count = len(seen)
            port.refresh(session)
            assert len(seen) == count, "A linked view must not poll"
        with Port(BINS, LANE, "hue", data, dict(YES), origin) as port:
            session, view = port.open("controlGroups")
            assert titles(view) == ["Кухня", "Upstairs"], view
            view = port.act(session, action(view, "Unlink Bridge", items(view)[0]))
            assert "Bridge unlinked" in text(view) and not list(Path(data).rglob("*.protected")), view


def test_hue_controls_lights(data):
    home = Home()
    with web(home) as (origin, _):
        with Port(BINS, LANE, "hue", data, {}, origin) as port:
            session, view = port.open("controlLights", preferences=HUE)
            assert row(view, "Лампа")["accessories"] == [{"text": "80%"}], view
            assert row(view, "Away")["accessories"] == [{"text": "Unreachable"}], view
            view = port.act(session, action(view, "Turn Off", row(view, "Лампа")))
            assert home.puts[-1] == ("light/l1", {"on": {"on": False}}), home.puts
            assert row(view, "Лампа")["accessories"] == [{"text": "Off"}], view
            view = port.act(session, action(view, "Increase Brightness", row(view, "Desk")))
            assert home.puts[-1] == ("light/l2", {"on": {"on": True}, "dimming": {"brightness": 50}}), home.puts
            pick = port.act(session, action(view, "Set Brightness", row(view, "Desk")))
            assert titles(pick)[0] == "100%" and row(pick, "50%")["accessories"] == [{"text": "Current"}], pick
            view = port.act(session, action(pick, "Set Brightness", row(pick, "1%")))
            assert row(view, "Desk")["accessories"] == [{"text": "1%"}], view
            view = port.act(session, action(view, "Warmer White", row(view, "Desk")))
            assert home.puts[-1][1]["color_temperature"] == {"mirek": 335}, home.puts
            pick = port.act(session, action(view, "Set Color", row(view, "Лампа")))
            port.act(session, action(pick, "Set Color", row(pick, "Red")))
            assert home.puts[-1] == ("light/l1", {"on": {"on": True}, "color": {"xy": {"x": 0.6401, "y": 0.33}}}), home.puts
            names = [a["title"] for a in view["actions"] if a["id"] in row(view, "Away")["actionIds"]]
            assert "Set Color" not in names and "Warmer White" not in names, names


def test_hue_groups_and_scenes(data):
    home = Home()
    with web(home) as (origin, _):
        with Port(BINS, LANE, "hue", data, {}, origin) as port:
            session, view = port.open("controlGroups", preferences=HUE)
            assert row(view, "Кухня")["subtitle"] == "1 of 2 on", view
            view = port.act(session, action(view, "Turn Off", row(view, "Кухня")))
            assert home.puts[-1] == ("grouped_light/g1", {"on": {"on": False}}), home.puts
            assert row(view, "Кухня")["subtitle"] == "Off", view
            scenes = port.act(session, action(view, "Set Scene", row(view, "Кухня")))
            assert titles(scenes) == ["Relax"], scenes
            view = port.act(session, scenes["root"]["props"]["backActionId"])
            session, view = port.open("setScene", preferences=HUE)
            view = port.act(session, action(view, "Set Scene", row(view, "Relax")))
            assert home.puts[-1] == ("scene/s1", {"recall": {"action": "active"}}), home.puts
            assert row(view, "Relax")["accessories"] == [{"text": "Active"}], view


def test_hue_toggles_everything(data):
    home = Home()
    with web(home) as (origin, _):
        with Port(BINS, LANE, "hue", data, {}, origin) as port:
            port.open("toggleAllLights", error="Link your Hue bridge first")
            _, reply = port.open("toggleAllLights", preferences=HUE)
            assert reply["message"] == "Turned 1 light off" and home.puts == [("light/l1", {"on": {"on": False}})], home.puts
            home.lights["l1"]["on"], home.puts = True, []
            _, reply = port.open("toggleAllLights", preferences={**HUE, "toggleAllLights": "on"})
            assert home.puts == [("light/l2", {"on": {"on": True}})], home.puts


def test_hue_recovers_after_failures(data):
    home = Home()
    with web(home) as (origin, _):
        with Port(BINS, LANE, "hue", data, {}, origin) as port:
            home.fail = (500, "x")
            session, view = port.open("controlLights", preferences=HUE)
            assert "HTTP 500" in text(view), view
            for fail, expected in [((503, "x"), "busy"), ((200, "no json"), "unexpected format"), ((403, "x"), "username in the settings")]:
                home.fail = fail
                view = port.act(session, action(view, "Refresh"))
                assert expected in text(view), (expected, view)
            home.fail = None
            view = port.act(session, action(view, "Refresh"))
            assert "Лампа" in titles(view), view
            home.fail = (500, {"errors": [{"description": "no"}], "data": []})
            failed = port.act(session, action(view, "Turn Off", row(view, "Лампа")))
            assert toast(failed)["style"] == "failure", failed
            _, view = port.open("controlLights", preferences={"bridgeIpAddress": "1.2.3.4/x"})
            assert "not valid" in text(view), view


# Stripe

LIVE, TEST = "sk_live_1234567890", "sk_test_1234567890"
KEYS = {"stripeLiveApiKey": LIVE}
CHARGE = {"id": "ch_1", "amount": 5000, "amount_captured": 5000, "amount_refunded": 1000, "currency": "jpy", "status": "succeeded",
          "refunded": False, "captured": True, "created": 1700000000, "customer": "cus_1", "payment_intent": "pi_1",
          "description": "Заказ 1", "receipt_url": "https://pay.stripe.com/r/1", "billing_details": {"email": "a@b.co"},
          "payment_method_details": {"card": {"brand": "visa", "last4": "4242", "exp_month": 4, "exp_year": 2030}}}
PRICE = {"unit_amount": 1200, "currency": "usd", "recurring": {"interval": "month", "interval_count": 1}}


def stripe(method, host, path, query, headers, body):
    assert host == "api.stripe.com" and headers["stripe-version"] == "2025-02-24.acacia", headers
    assert headers["authorization"] in (f"Bearer {LIVE}", f"Bearer {TEST}"), headers
    path = path.removeprefix("/v1")
    if method != "GET":
        form = dict(parse_qsl(body.decode()))
        if path == "/coupons":
            return 200, {"id": form.get("id", "MADE")}
        if path == "/payment_links":
            return 200, {"id": "plink_1", "url": "https://buy.stripe.com/x"}
        return 200, {"id": "re_1", "status": "succeeded"}
    rows = {
        "/balance_transactions": [{"id": "txn_1", "amount": 1234, "fee": 34, "net": 1200, "currency": "usd", "type": "charge",
                                   "status": "available", "source": "ch_1", "created": 1700000000, "available_on": 1700000000}],
        "/charges": [CHARGE],
        "/payment_intents": [{"id": "pi_1", "amount": 1234567, "currency": "kwd", "status": "requires_action", "created": 1700000000}],
        "/events": [{"id": "evt_1", "type": "charge.dispute.created", "created": 1700000000,
                     "data": {"object": {"id": "dp_1", "amount": 1000, "currency": "eur"}}}],
        "/accounts": [{"id": "acct_1", "email": "x@y.co", "charges_enabled": True, "payouts_enabled": False}],
        "/customers": [{"id": "cus_1", "name": "Анна", "email": "a@b.co", "subscriptions": {"data": [{"status": "active"}]}}],
        "/customers/search": [{"id": "cus_2", "name": "Found"}],
        "/subscriptions": [{"id": "sub_1", "status": "active", "customer": {"email": "a@b.co"}, "current_period_end": 1800000000,
                            "items": {"data": [{"quantity": 1, "price": PRICE}]},
                            "latest_invoice": {"id": "in_1", "status": "paid", "amount_paid": 1200, "currency": "usd"}}],
        "/prices": [{"id": "price_1", **PRICE, "product": {"id": "prod_1", "name": "Курс", "active": True, "default_price": "price_1"}},
                    {"id": "price_2", **PRICE, "product": {"id": "prod_2", "name": "Gone", "active": False}}],
    }
    if path in rows:
        return 200, {"object": "list", "data": rows[path]}
    return 200, {
        "/balance": {"available": [{"amount": 123456, "currency": "usd", "source_types": {"card": 123456}}],
                     "pending": [{"amount": 500, "currency": "jpy"}]},
        "/charges/ch_1": CHARGE,
        "/invoices/in_1": {"id": "in_1", "charge": {**CHARGE, "id": "ch_9", "amount": 1200, "amount_captured": 1200,
                                                    "amount_refunded": 0, "currency": "usd"}},
    }[path]


def test_stripe_asks_for_a_key(data):
    with Port(BINS, LANE, "stripe", data, dict(SETTINGS)) as port:
        for command in ["balance-transactions", "balance", "charges", "connected-accounts", "events", "payment-intents",
                        "manage-customers", "create-coupon", "create-payment-link"]:
            session, view = port.open(command)
            assert "Add a Stripe API key" in view["root"]["props"]["markdown"], (command, view)
        port.act(session, action(view, "Open Settings"))
        port.open("create-coupon-quick", arguments={"percentage": "25"}, error="No Stripe API key")
        session, view = port.open("charges", preferences={"stripeLiveApiKey": TEST})
        assert "must start with sk_live_" in view["root"]["props"]["markdown"].replace("\\", ""), view


def test_stripe_read_only_lists(data):
    expected = {
        "balance": "1,234.56 USD", "balance-transactions": "12.34 USD", "charges": "5,000 JPY",
        "payment-intents": "1,234.567 KWD", "events": "Dispute: created", "connected-accounts": "x@y.co",
    }
    with web(stripe) as (origin, seen):
        with Port(BINS, LANE, "stripe", data, {**OPEN, **COPY}, origin) as port:
            for command, title in expected.items():
                session, view = port.open(command, preferences=KEYS)
                assert titles(view)[0] == title, (command, titles(view))
                assert LIVE not in text(view), command
            session, view = port.open("balance", preferences=KEYS)
            assert titles(view) == ["1,234.56 USD", "500 JPY"], view
            session, view = port.open("charges", preferences=KEYS)
            assert "Partially refunded" in text(view) and "Visa ending in 4242" in text(view), view
            port.act(session, action(view, "View in Stripe Dashboard", items(view)[0]))
            port.act(session, action(view, "Copy Charge ID", items(view)[0]))
            assert port.calls == [("host.shell.open", {"target": "https://dashboard.stripe.com/payments/ch_1"}),
                                  ("host.clipboard.write", {"text": "ch_1"})], port.calls
            assert all(c[0] == "GET" for c in seen), seen


def test_stripe_recovers_after_failures(data):
    state = {"bad": (401, {"error": {"message": "Invalid API Key provided: sk_live_******7890"}})}
    with web(lambda *call: state["bad"] or stripe(*call)) as (origin, _):
        with Port(BINS, LANE, "stripe", data, {}, origin) as port:
            session, view = port.open("charges", preferences=KEYS)
            assert "rejected the API key" in text(view) and "7890" not in text(view), view
            for bad, expected in [((404, {"error": {"message": "No such thing"}}), "No such thing"), ((429, "{}"), "limiting"),
                                  ((502, "x"), "502"), ((200, "no json"), "invalid JSON")]:
                state["bad"] = bad
                view = port.act(session, action(view, "Refresh"))
                assert expected in text(view), (expected, view)
            state["bad"] = (200, {"data": []})
            view = port.act(session, action(view, "Refresh"))
            assert titles(view, "List.EmptyView") == ["Nothing here yet"], view
            state["bad"] = None
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["5,000 JPY"], view


def test_stripe_opens_the_creation_pages(data):
    with Port(BINS, LANE, "stripe", data, dict(OPEN)) as port:
        for command in ["create-a-new-invoice", "create-a-new-payment", "create-a-new-product", "create-a-new-subscription"]:
            _, reply = port.open(command)
            assert reply["mode"] == "no-view", reply
        assert [c["target"] for c in calls(port, "host.shell.open")] == [
            "https://invoice.new/", "https://payment.new/", "https://product.new/", "https://subscription.new/"], port.calls


def test_stripe_profiles(data):
    with web(stripe) as (origin, seen):
        with Port(BINS, LANE, "stripe", data, {**COPY, **YES}, origin) as port:
            session, view = port.open("manage-profiles", preferences=KEYS)
            assert titles(view) == ["Default", "Add another account"], view
            form = port.act(session, action(view, "Add New Profile", items(view)[1]))
            save = action(form, "Create Profile")
            bad = port.act(session, save, name="Работа", testApiKey=LIVE)
            assert "sk_test_" in toast(bad)["message"] and LIVE not in text(bad), bad
            view = port.act(session, save, name="Работа", testApiKey=TEST, accountId="acct_9", color="#0A84FF")
            assert "Работа" in titles(view) and TEST not in text(view), view
            assert b"sk_test" not in stored(data) and b"sk_live" not in stored(data)
            form = port.act(session, action(view, "Edit Profile", row(view, "Работа")))
            assert TEST not in text(form) and "Saved" in fields(form)["testApiKey"]["placeholder"], form
            view = port.act(session, action(form, "Save Profile"), name="Работа 2", testApiKey="", accountId="acct_9")
            port.act(session, action(view, "Copy Test API Key", row(view, "Работа 2")))
            assert calls(port, "host.clipboard.write") == [{"text": TEST}], port.calls
            view = port.act(session, action(view, "Use in Test Mode", row(view, "Работа 2")))
            assert row(view, "Работа 2")["accessories"] == [{"text": "Active, test"}], view
            lists, view = port.open("charges", preferences=KEYS)
            assert seen[-1][4]["authorization"] == f"Bearer {TEST}", seen[-1]
            dropdown = view["root"]["props"]["searchBarAccessory"]["props"]
            assert len(view["root"]["props"]["searchBarAccessory"]["children"]) == 2, dropdown
            port.act(lists, dropdown["actionId"], value="default|live")
            assert seen[-1][4]["authorization"] == f"Bearer {LIVE}", seen[-1]
            session, view = port.open("manage-profiles", preferences=KEYS)
            view = port.act(session, action(view, "Delete Profile", row(view, "Работа 2")))
            assert titles(view) == ["Default", "Add another account"], view


def test_stripe_customers_and_refunds(data):
    with web(stripe) as (origin, seen):
        with Port(BINS, LANE, "stripe", data, dict(NO), origin) as port:
            session, view = port.open("manage-customers", preferences=KEYS)
            assert row(view, "Анна")["accessories"] == [{"text": "1 subscription"}], view
            found = port.search(session, 'a"nn')
            assert titles(found) == ["Found"], found
            assert parse_qs(seen[-1][3])["query"] == ['email~"a\\"nn" OR name~"a\\"nn"'], seen[-1]
            view = port.search(session, "")
            view = port.act(session, action(view, "View Payments", row(view, "Анна")))
            assert "customer=cus_1" in seen[-1][3], seen[-1]
            refund = action(view, "Refund Payment", items(view)[0])
            port.act(session, refund)
            assert not [c for c in seen if c[0] != "GET"], "No refund without a yes"
            asked = calls(port, "host.dialog.confirm")[-1]
            assert asked["title"] == "Refund 4,000 JPY?" and "LIVE" in asked["message"], asked
            port.effects.update(YES)
            done = port.act(session, refund)
            assert toast(done)["title"] == "Refund sent", done
            sent = [c for c in seen if c[0] != "GET"]
            assert len(sent) == 1 and dict(parse_qsl(sent[0][5].decode())) == {"charge": "ch_1", "amount": "4000"}, sent
            assert sent[0][4]["idempotency-key"].startswith("tezbar-"), sent
            view = port.act(session, done["root"]["props"]["backActionId"])
            view = port.act(session, action(view, "View Subscriptions", row(view, "Анна")))
            assert titles(view) == ["12.00 USD every month"], view
            details = port.act(session, action(view, "View Details", items(view)[0]))
            assert "sub_1" in text(details), details
            view = port.act(session, details["root"]["props"]["backActionId"])
            view = port.act(session, action(view, "Refund Last Payment", items(view)[0]))
            sent = [c for c in seen if c[0] != "GET"]
            assert dict(parse_qsl(sent[-1][5].decode())) == {"charge": "ch_9", "amount": "1200"}, sent
            view = port.act(session, action(view, "Cancel Subscription", items(view)[0]))
            sent = [c for c in seen if c[0] != "GET"]
            assert sent[-1][0] == "DELETE" and sent[-1][2] == "/v1/subscriptions/sub_1" and len(sent) == 3, sent


def test_stripe_repeats_an_unclear_request_with_the_same_key(data):
    state = {"bad": (500, "{}")}

    def routes(method, *rest):
        return state["bad"] if state["bad"] and method == "POST" else stripe(method, *rest)

    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "stripe", data, {**COPY, **YES}, origin) as port:
            session, view = port.open("create-coupon", preferences=KEYS)
            create = action(view, "Create Coupon")
            values = {"id": "SPRING", "discountType": "fixed", "amountOff": "10.50", "currency": "usd", "duration": "once"}
            assert "safe" in toast(port.act(session, create, **values))["message"]
            state["bad"] = None
            view = port.act(session, create, **values)
            assert "SPRING" in view["root"]["props"]["markdown"], view
            keys = [c[4]["idempotency-key"] for c in seen]
            assert len(keys) == 2 and keys[0] == keys[1], keys
            assert dict(parse_qsl(seen[-1][5].decode())) == {
                "id": "SPRING", "amount_off": "1050", "currency": "usd", "duration": "once"}, seen[-1]
            assert calls(port, "host.clipboard.write") == [{"text": "SPRING"}], port.calls
            form = port.act(session, action(view, "Create Another Coupon"))
            port.act(session, action(form, "Create Coupon"), **values)
            assert seen[-1][4]["idempotency-key"] != keys[0], "A new coupon needs a new key"
            bad = port.act(session, action(form, "Create Coupon"), percentOff="101", duration="once")
            assert bad.get("root") or toast(bad)["style"] == "failure", bad
            assert len(seen) == 3, seen


def test_stripe_quick_coupon(data):
    with web(stripe) as (origin, seen):
        with Port(BINS, LANE, "stripe", data, {**COPY, **NO}, origin) as port:
            port.open("create-coupon-quick", preferences=KEYS, arguments={"percentage": "0"}, error="more than 0")
            _, reply = port.open("create-coupon-quick", preferences=KEYS, arguments={"percentage": "25"})
            assert reply["message"] == "Cancelled" and seen == [], (reply, seen)
            port.effects.update(YES)
            _, reply = port.open("create-coupon-quick", preferences=KEYS, arguments={"percentage": "12.5%"})
            form = dict(parse_qsl(seen[0][5].decode()))
            assert form["percent_off"] == "12.5" and len(form["id"]) == 8 and form["id"] in reply["message"], (form, reply)
            assert calls(port, "host.clipboard.write") == [{"text": form["id"]}], port.calls


def test_stripe_payment_link(data):
    with web(stripe) as (origin, seen):
        with Port(BINS, LANE, "stripe", data, {**COPY, **YES, **OPEN}, origin) as port:
            session, view = port.open("create-payment-link", preferences={"stripeTestApiKey": TEST})
            assert titles(view) == ["12.00 USD every month"] and "Gone" not in text(view), view
            form = port.act(session, action(view, "Create Payment Link", items(view)[0]))
            create = action(form, "Create Payment Link")
            bad = port.act(session, create, quantity="1", afterCompletionType="redirect", redirectUrl="nope")
            assert "web address" in toast(bad)["message"], bad
            view = port.act(session, create, quantity="2", allowPromotionCodes=True, afterCompletionType="hosted_confirmation",
                            customMessage="Спасибо")
            assert dict(parse_qsl(seen[-1][5].decode())) == {
                "line_items[0][price]": "price_1", "line_items[0][quantity]": "2", "allow_promotion_codes": "true",
                "after_completion[type]": "hosted_confirmation",
                "after_completion[hosted_confirmation][custom_message]": "Спасибо"}, seen[-1]
            assert calls(port, "host.clipboard.write") == [{"text": "https://buy.stripe.com/x"}], port.calls
            assert "test mode" in calls(port, "host.dialog.confirm")[-1]["message"], port.calls
            port.act(session, action(view, "View in Stripe Dashboard"))
            assert calls(port, "host.shell.open")[-1]["target"].endswith("/test/payment-links/plink_1"), port.calls


def test_stripe_fill_checkout(data):
    with Port(BINS, LANE, "stripe", data, {**COPY, "host.window.visibility": {"ok": True}}) as port:
        session, view = port.open("fill-checkout")
        amex = row(view, "American Express")
        port.act(session, action(view, "Fill Checkout", amex))
        assert port.calls == [("host.window.visibility", {"visible": False})], port.calls
        typed = json.loads((Path(data) / "typed.json").read_text())
        assert typed[0] == "378282246310005" and typed[4] == "1234" and typed[-1] == "12345", typed
        assert len(typed[2]) == 5 and typed.count("<tab>") == 4, typed
        session, view = port.open("fill-checkout")
        assert view["root"]["children"][0]["props"]["title"] == "Used most", view["root"]["children"][0]
        assert items(view)[0]["title"] == "American Express", items(view)[0]
        port.act(session, action(view, "Copy Card Number", row(view, "Visa")))
        assert calls(port, "host.clipboard.write") == [{"text": "4242424242424242"}], port.calls
        view = port.act(session, action(view, "Reset Ranking", items(view)[0]))
        assert titles(view)[0] == "Visa", titles(view)[:3]


if __name__ == "__main__":
    run(globals())
