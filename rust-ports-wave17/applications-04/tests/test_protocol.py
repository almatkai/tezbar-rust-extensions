"""Protocol tests for the applications-04 lane. Run through tools/remote.py.

Every request goes to a local server, every link, copy and question to this file, and every program
to a stand-in, so nothing here can reach a player, a lamp, a server, a game or the clipboard.
"""
import base64
from contextlib import contextmanager, redirect_stdout
from datetime import date, datetime, timedelta, timezone
from io import StringIO
import json
import os
from pathlib import Path
import socket
import struct
import sys
from threading import Thread
import time
from urllib.parse import parse_qsl, unquote
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}
TILE = "Grid.Item"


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
def drive(data, slug, site, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.shell.reveal": True, "host.clipboard.write": True, "host.clipboard.writeImage": True,
            "host.settings.open": True, "host.window.visibility": True, "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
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


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, kind="List.Item", **values):
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def refused(port, session, action_id, words, **values):
    """Presses a button that has to fail with `words`. The view that comes with the notice."""
    with redirect_stdout(StringIO()):  # the harness reports notices that nobody expected
        reply = port.act(session, action_id, **values)
    said = " ".join(f"{e['title']} {e['message']}" for e in reply.get("effects") or [] if e.get("style") == "failure")
    assert words in said, (words, said)
    return reply


def notice(reply):
    return " ".join(f"{effect.get('title') or ''} {effect.get('message') or ''}".strip() for effect in reply.get("effects") or [])


def extras(row):
    return [e["text"] if "text" in e else e["tag"]["value"] for e in row.get("accessories") or [] if "text" in e or "tag" in e]


def offers(view, row, kind="List.Item"):
    ids = item(view, row, kind)["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def facts(view, row=None):
    root = view["root"]
    if row:
        root = next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def panel(view, row):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return next(n["props"]["markdown"] for n in nodes(root) if n["type"] == "List.Item.Detail").replace("\\", "")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{n['props']['title']} {n['props']['description']}" for n in nodes(root) if n["type"].endswith(".EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    menu = view["root"]["props"]["searchBarAccessory"]
    options = [n["props"]["value"] for n in nodes(menu) if n["type"] == "List.Dropdown.Item"]
    assert value in options, (value, options)
    return port.act(session, menu["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return calls(port, "host.dialog.confirm")


def opened(port):
    return [params.get("target") or params.get("url") for params in calls(port, "host.shell.open")]


def copied(port):
    return calls(port, "host.clipboard.write")[-1]["text"]


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view) and not titles(view, TILE), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def until(port, session, view, done, seconds=25):
    """Lets the view refresh itself, as the app does, until `done` is happy with it."""
    end = time.time() + seconds
    while not done(view):
        assert time.time() < end, f"never came: {json.dumps(view, ensure_ascii=False)[:1500]}"
        time.sleep(0.1)
        reply = port.refresh(session)
        view = reply if reply.get("root") else view
    return view


def nothing_listens(data, slug, command, words, **options):
    """The program or server is not running at all."""
    with Port(BINS, LANE, slug, data / "nobody", {}, "http://127.0.0.1:9") as port:
        _, view = port.open(command, **options)
        assert words in says(view) and not titles(view), says(view)
        return view


# --- Cider ------------------------------------------------------------------------------------
# The songs and their words are invented.

CIDER = "localhost/api/v1"
TOKEN = "cider-secret-token"
WITH_TOKEN = {"token": TOKEN}


def track(number, name, **more):
    return {"name": name, "artistName": f"Artist {number}", "albumName": f"Album {number}", "genreNames": ["Pop", "Test"], "durationInMillis": 200_900,
            "releaseDate": "2024-03-05", "artwork": {"url": "https://art.example/{w}x{h}bb.jpg"}, "playParams": {"id": f"s{number}"}, "hasLyrics": True, **more}


class Player:
    """A Cider that keeps a queue."""

    def __init__(self):
        self.queue = [{"id": f"s{n}", "attributes": track(n, name)} for n, name in [(1, "One"), (2, "Two"), (3, "Three")]]
        self.info, self.orders, self.fail = track(1, "One", currentPlaybackTime=65.4), [], ()
        lines = [{"start": 1.0, "text": "First *invented* line"}, {"start": 4.0, "text": ""}, {"start": 9.5, "text": "Last invented line"}]
        table = {f"GET {CIDER}/playback/now-playing": lambda *_: {"status": "ok", "info": self.info}, f"GET {CIDER}/playback/queue": lambda *_: self.queue,
                 f"GET {CIDER}/lyrics/s1": lines}
        for name in ["next", "previous", "toggle-autoplay", "playpause", "stop", "add-to-library", "set-rating", "volume", "seek",
                     "queue/change-to-index", "queue/remove-by-index", "queue/move-to-position", "queue/clear-queue"]:
            table[f"POST {CIDER}/playback/{name}"] = lambda _query, body, _headers, name=name: self.order(name, body)
        self.site = Site(table)

    def order(self, name, body):
        self.orders.append((name, body))
        if name in self.fail:
            return 500, {}
        if name.endswith("remove-by-index"):
            del self.queue[body["index"]]
        if name.endswith("move-to-position"):
            self.queue.insert(body["destinationIndex"], self.queue.pop(body["startIndex"]))
        if name.endswith("clear-queue"):
            self.queue = []
        return {"status": "ok"}


def test_cider_now_playing(data):
    player = Player()
    with drive(data, "cider", player.site, [TOKEN]) as port:
        session, view = fails_then_recovers(port, player.site, "now-playing", preferences=WITH_TOKEN)
        assert titles(view) == ["One", "Artist 1", "Album 1", "Pop, Test", "Album Art", "Lyrics", "1:05 / 3:20", "3/5/2024"], titles(view)
        assert panel(view, "Lyrics") == "First *invented* line\n\n\n\nLast invented line", panel(view, "Lyrics")
        assert "https://art.example/600x600bb.jpg" in panel(view, "One")
        assert all(call[3]["apptoken"] == TOKEN for call in player.site.calls)
        assert not port.refresh(session).get("root"), "nothing has changed"
        player.info["currentPlaybackTime"] = 70
        view = port.refresh(session)
        assert "1:10 / 3:20" in titles(view) and len(player.site.sent("/lyrics/")) == 1, "the words are asked for once per song"
        player.info = track(2, "Two", hasLyrics=False)
        assert "Lyrics" not in titles(port.refresh(session))
        player.info = {}
        assert "Not Playing" in says(port.refresh(session))
        # Cider reports a wrong token with a normal status.
        player.site.table[f"GET {CIDER}/playback/now-playing"] = {"error": "UNAUTHORIZED_APP_TOKEN"}
        view = port.refresh(session)
        assert "Cider Refused the Token" in says(view)
        press(port, session, view, "Open Settings")
        assert calls(port, "host.settings.open") == [{"section": "extensions"}]
    assert "running" in says(nothing_listens(data, "cider", "now-playing", "Couldn't Connect to Cider"))


def test_cider_buttons(data):
    player = Player()
    with drive(data, "cider", player.site, [TOKEN]) as port:
        for command, orders in [("next-track", ["next"]), ("previous-track", ["previous"]), ("toggle-autoplay", ["toggle-autoplay"]), ("play-pause", ["playpause"]),
                                ("stop-playback", ["stop"]), ("add-to-library", ["add-to-library"]), ("favorite-track", ["add-to-library", "set-rating"])]:
            player.orders.clear()
            _, reply = port.open(command, preferences=WITH_TOKEN)
            assert reply["mode"] == "no-view" and [name for name, _ in player.orders] == orders, (command, player.orders)
        assert player.orders[-1] == ("set-rating", {"rating": 1}) and not calls(port, "host.window.visibility")
        port.open("next-track", preferences={**WITH_TOKEN, "exitOnSuccess": True})
        assert calls(port, "host.window.visibility") == [{"visible": False}]
        port.open("adjust-volume", preferences=WITH_TOKEN, arguments={"volume": " 40% "})
        assert player.orders[-1] == ("volume", {"volume": 0.4})
        port.open("seek", preferences=WITH_TOKEN, arguments={"timestamp": "1:23"})
        assert player.orders[-1] == ("seek", {"position": 83})
        before = len(player.orders)
        for bad in ["101", "-1", "loud", "", "4.5"]:
            port.open("adjust-volume", preferences=WITH_TOKEN, arguments={"volume": bad}, error="Invalid Volume")
        for bad in ["9:00", "3:21", "1:2:3", "soon", ""]:
            port.open("seek", preferences=WITH_TOKEN, arguments={"timestamp": bad}, error="Invalid Timestamp")
        player.info = {}
        port.open("seek", preferences=WITH_TOKEN, arguments={"timestamp": "5"}, error="Nothing Is Playing")
        assert len(player.orders) == before, "wrong values are not sent"
        player.fail = ["set-rating"]
        port.open("favorite-track", preferences=WITH_TOKEN, error="Added to the Library, but Not to the Favorites")
        player.site.down = (401, {})
        port.open("play-pause", preferences=WITH_TOKEN, error="Cider Refused the Token")
        assert calls(port, "host.settings.open")
        player.site.down = (503, "x")
        port.open("play-pause", preferences=WITH_TOKEN, error="HTTP 503")


def test_cider_queue(data):
    player = Player()
    with drive(data, "cider", player.site, [TOKEN]) as port:
        session, view = fails_then_recovers(port, player.site, "show-queue", preferences=WITH_TOKEN)
        assert titles(view) == ["One", "Two", "Three"] and extras(item(view, "Two")) == ["3:20"]
        assert facts(view, "Two") == {"Name": "Two", "Artist": "Artist 2", "Album": "Album 2", "Genres": "Pop, Test", "Duration": "3:20", "Release Date": "3/5/2024"}
        assert "Move Up" not in offers(view, "One") and "Move Down" not in offers(view, "Three")
        view = press(port, session, view, "Move Up", "Three")
        assert player.orders[-1][1] == {"startIndex": 2, "destinationIndex": 1} and titles(view) == ["One", "Three", "Two"]
        # The first song has ended meanwhile, so the others have moved up.
        del player.queue[0]
        view = press(port, session, view, "Play", "Two")
        assert player.orders[-1] == ("queue/change-to-index", {"index": 1}) and "Playing: Two" in notice(view), (player.orders, notice(view), titles(view))
        view = press(port, session, view, "Remove", "Three")
        assert player.orders[-1] == ("queue/remove-by-index", {"index": 0}) and titles(view) == ["Two"]
        gone = action(view, "Play", item(view, "Two"))
        player.queue[0]["id"] = "s9"
        before = len(player.orders)
        view = refused(port, session, gone, "The Queue Has Changed")
        assert len(player.orders) == before
        port.say["response"] = 0
        press(port, session, view, "Clear Queue", "Two")
        assert len(asked(port)) == 1 and player.queue and len(player.orders) == before
        port.say["response"] = 1
        view = press(port, session, view, "Clear Queue", "Two")
        assert len(asked(port)) == 2 and player.orders[-1][0] == "queue/clear-queue" and "Nothing in the Queue" in says(view)
        player.queue = [{"id": f"s{n}", "attributes": track(n, f"Song {n}")} for n in range(400)]
        view = port.refresh(session)
        assert len(titles(view)) == 150 and titles(view, "List.Section") == ["First 150 of 400 songs"]


def test_cider_lyrics(data):
    player = Player()
    player.info["currentPlaybackTime"] = 4.0
    with drive(data, "cider", player.site, [TOKEN]) as port:
        session, view = fails_then_recovers(port, player.site, "synced-lyrics", preferences=WITH_TOKEN)
        now = lambda view: [row["title"] for row in items(view) if extras(row) == ["Now"]]
        assert titles(view) == ["First *invented* line", "...", "Last invented line"] and now(view) == ["..."]
        player.info["currentPlaybackTime"] = 9.3
        view = port.refresh(session)
        assert now(view) == ["Last invented line"], "a little ahead of the reported time"
        press(port, session, view, "Copy Lyric", "Last invented line")
        assert copied(port) == "Last invented line" and "Copy Lyric" not in offers(view, "...")
        press(port, session, view, "Jump to Lyric", "Last invented line")
        assert player.orders == [("seek", {"position": 9.25})]
        player.info = track(2, "Two")
        view = until(port, session, view, says)
        assert "No Lyrics Found" in says(view)


# --- Nippon Colors ----------------------------------------------------------------------------
# The names are invented.

COLORS = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/nippon-colors/assets/nipponColors.json"


def test_nippon_colors(data):
    site = Site({COLORS: [{"name": "TESTIRO", "colorCode": "#dc9fb4"}, {"name": "MIHON AO", "colorCode": "#112233"}, {"name": "BROKEN", "colorCode": "red"}]})
    with drive(data, "nippon-colors", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert [(i["title"], i["subtitle"], i["content"]) for i in items(view, TILE)] == [("TESTIRO", "#DC9FB4", {"color": "#DC9FB4"}), ("MIHON AO", "#112233", {"color": "#112233"})]
        press(port, session, view, "Copy Color Code", "TESTIRO", TILE)
        press(port, session, view, "Open in Nippon Colors", "MIHON AO", TILE)
        assert copied(port) == "#DC9FB4" and opened(port) == ["https://nipponcolors.com/#MIHON%20AO"]
    asked_before = len(site.calls)
    with drive(data, "nippon-colors", site) as port:
        assert titles(port.open("index")[1], TILE) == ["TESTIRO", "MIHON AO"] and len(site.calls) == asked_before, "kept for later"
        kept = next(data.rglob("cache/nippon-colors.json"))
        kept.write_text(json.dumps({"at": int(time.time()) - 91 * 86400, "value": [["OLD", "#000000"]]}), encoding="utf-8")
        assert "OLD" not in titles(port.open("index")[1], TILE) and len(site.calls) == asked_before + 1
        kept.write_text("{broken", encoding="utf-8")
        assert len(titles(port.open("index")[1], TILE)) == 2


# --- Hyper Focus ------------------------------------------------------------------------------

@mac_only
def test_hyper_focus(data):
    later, orders = time.time() + 3600, []
    status = {"schedule": {"name": "Work", "until": later}}

    def order(name):
        def answer(_query, body, _headers):
            orders.append((name, body))
            if name != "reload":
                status[name] = body
            return {"status": "ok"}
        return answer
    site = Site({"GET localhost/status": lambda *_: status, "GET localhost/schedules": [{"name": "Work"}, {"name": "Night", "description": "No news", "schedule_only": False}, {"name": "Internal", "schedule_only": True}],
                 **{f"POST localhost/{name}": order(name) for name in ["pause", "override", "reload"]}})
    home = data / "home"
    with drive(data, "hyper-focus", site, env={"TEZBAR_W17_HOME": str(home)}) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert titles(view) == ["Planned focus with “Work”", "Pause", "Override", "Configure"]
        view = press(port, session, view, "Show Options", "Pause")
        assert titles(view) == ["1 minute", "5 minutes", "10 minutes", "15 minutes"]
        view = press(port, session, view, "Pause", "5 minutes")
        assert orders[-1][0] == "pause" and abs(orders[-1][1]["until"] - time.time() - 300) < 30
        assert titles(view)[0] == "Focus is paused" and "Focus Paused" in notice(view)
        view = press(port, session, view, "Schedule Override", "Override")
        assert titles(view) == ["Work", "Night"] and item(view, "Night")["subtitle"] == "No news"
        view = press(port, session, view, "Set Override", "Night")
        assert titles(view)[-1] == "3 hours"
        status.pop("pause")
        view = press(port, session, view, "Override", "1 hour")
        assert orders[-1][1]["name"] == "Night" and abs(orders[-1][1]["until"] - time.time() - 3600) < 30 and titles(view)[0] == "Focusing with “Night”"
        view = press(port, session, view, "Reload Configuration", "Configure")
        assert orders[-1] == ("reload", {}) and "Configuration Reloaded" in notice(view)
        view = refused(port, session, action(view, "Show Configuration in Finder", item(view, "Configure")), "No Configuration Yet")
        (home / ".config/focus").mkdir(parents=True)
        press(port, session, view, "Show Configuration in Finder", "Configure")
        assert calls(port, "host.shell.reveal") == [{"path": str(home / ".config/focus")}]
        site.table["POST localhost/pause"] = {"status": "error", "message": "blocked"}
        view = press(port, session, view, "Show Options", "Pause")
        refused(port, session, action(view, "Pause", item(view, "15 minutes")), "The pause limit of the current schedule is used up")
    assert any(a["title"] == "Open the Hyper Focus Website" for a in nothing_listens(data, "hyper-focus", "index", "Hyper Focus Is Not Running")["actions"])


# --- Prism Launcher ---------------------------------------------------------------------------

def png(side, color):
    chunk = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + bytes(color) * side for _ in range(side))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def servers_dat(*servers):
    words = lambda text: struct.pack(">H", len(text.encode())) + text.encode()
    entries = b"".join(b"".join(b"\x08" + words(key) + words(value) for key, value in server.items()) + b"\0" for server in servers)
    return b"\x0a" + words("") + b"\x09" + words("servers") + b"\x0a" + struct.pack(">I", len(servers)) + entries + b"\0"


class Prism:
    """A launcher with instances in a home folder of the test, and stand-ins for macOS programs."""

    def __init__(self, data):
        self.home = data / "home"
        self.root = self.home / ("Library/Application Support/PrismLauncher/instances" if MAC else "AppData/Roaming/PrismLauncher/instances")
        self.app = self.home / ("Prism Launcher.app" if MAC else "prismlauncher.exe")
        self.home.mkdir(parents=True)
        self.tools = FakeTools(data, open="", osascript="import os\nos.remove(sys.argv[-1])")
        self.env = {**self.tools.env, "TEZBAR_W17_HOME": str(self.home)}
        self.settings = {"installPath": {"name": "Prism Launcher", "path": str(self.app)}}

    def install(self):
        self.app.mkdir() if MAC else self.app.write_bytes(b"MZ")

    def instance(self, folder, name, version, loader=None, servers=(), game="minecraft"):
        base = self.root / folder / game
        base.mkdir(parents=True)
        (self.root / folder / "instance.cfg").write_text(f"[General]\nname={name}\n", encoding="utf-8")
        parts = [{"uid": "net.minecraft", "version": version}] + ([{"uid": loader, "version": "1.2.3"}] if loader else [])
        (self.root / folder / "mmc-pack.json").write_text(json.dumps({"components": parts}), encoding="utf-8")
        if servers:
            (base / "servers.dat").write_bytes(servers_dat(*servers))
        return base

    def started(self):
        """The arguments of the last start."""
        if MAC:
            *_, last = self.tools.calls("open")
            assert last[:5] == ["open", "-n", "-a", str(self.app), "--args"], last
            return last[5:]
        program, arguments = json.loads((self.home / "started.json").read_text(encoding="utf-8"))
        assert program == "prismlauncher.exe"
        return arguments


def test_prism_instances(data):
    prism = Prism(data)
    with drive(data, "prism-launcher", Site({}), env=prism.env) as port:
        session, view = port.open("index", preferences=prism.settings)
        assert "Prism Launcher Was Not Found" in says(view) and prism.app.name in says(view)
        press(port, session, view, "Open Settings")
        assert calls(port, "host.settings.open")
        prism.install()
        view = press(port, session, view, "Refresh")
        assert "folder with instances" in says(view)
        prism.root.mkdir(parents=True)
        view = press(port, session, view, "Refresh")
        assert "No Instances Found" in says(view)
        prism.instance("a", "Alpha", "1.21", "net.fabricmc.fabric-loader")
        (prism.instance("b", "beta", "1.20.1", game=".minecraft") / "icon.png").write_bytes(png(16, (1, 200, 3)))
        (prism.root / "no instance").mkdir()
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Alpha", "beta"] and extras(item(view, "Alpha")) == ["1.21"]
        assert [i["subtitle"] for i in items(view)] == ["Fabric", "Vanilla"] and item(view, "beta")["icon"]["source"].startswith("data:image/png;base64,")
        view = press(port, session, view, "Launch Instance", "beta")
        assert prism.started() == ["--launch", "b"] and "Launching beta" in notice(view) and calls(port, "host.window.visibility") == [{"visible": False}]
        view = press(port, session, view, "Open Instance Window", "Alpha")
        assert prism.started() == ["--show", "a"]
        press(port, session, view, "Open Minecraft Folder in Finder" if MAC else "Open Minecraft Folder in File Explorer", "beta")
        assert opened(port) == [str(prism.root / "b/.minecraft")]
        view = press(port, session, view, "Add to Favorites", "beta")
        assert titles(view) == ["beta", "Alpha"] and "Added to Favorites" in notice(view)
    with drive(data, "prism-launcher", Site({}), env=prism.env) as port:
        session, view = port.open("index", preferences=prism.settings)
        assert titles(view) == ["beta", "Alpha"], "favorites are kept"
        assert titles(press(port, session, view, "Remove from Favorites", "beta")) == ["Alpha", "beta"]


class Minecraft:
    """Answers the status question of the server list."""

    def __init__(self):
        self.socket = socket.create_server(("127.0.0.1", 0))
        self.address = "127.0.0.1:%d" % self.socket.getsockname()[1]
        Thread(target=self.serve, daemon=True).start()

    @staticmethod
    def number(value):
        out = b""
        while value > 127:
            out, value = out + bytes([value & 127 | 128]), value >> 7
        return out + bytes([value])

    def serve(self):
        text = json.dumps({"players": {"online": 3, "max": 20}, "version": {"name": "Test 1.21"}, "description": "x" * 300}).encode()
        body = b"\0" + self.number(len(text)) + text
        while True:
            try:
                peer, _ = self.socket.accept()
            except OSError:
                return
            with peer:
                peer.recv(1000)
                # In two pieces, as a network may deliver it.
                answer = self.number(len(body)) + body
                peer.sendall(answer[:50])
                time.sleep(0.05)
                peer.sendall(answer[50:])


def test_prism_servers(data):
    prism, game = Prism(data), Minecraft()
    prism.install()
    icon = base64.b64encode(png(8, (9, 9, 9))).decode()
    here, away = {"name": "Мой сервер", "ip": game.address, "icon": icon}, {"name": "Away", "ip": "mc.example.org"}
    prism.instance("a", "Alpha", "1.21", servers=[here, away])
    prism.instance("b", "Beta", "1.20", servers=[here])
    prism.instance("c", "No List", "1.20")
    with drive(data, "prism-launcher", Site({}), env=prism.env) as port:
        session, view = port.open("join-server", preferences=prism.settings)
        assert titles(view) == ["Alpha", "Beta"]
        view = press(port, session, view, "View Servers", "Alpha")
        assert titles(view) == ["Away", "Мой сервер"] and item(view, "Away")["subtitle"] == "mc.example.org"
        view = until(port, session, view, lambda view: "Checking…" not in extras(item(view, "Away")) + extras(item(view, "Мой сервер")))
        assert extras(item(view, "Away")) == ["Offline"] and extras(item(view, "Мой сервер")) == ["3/20"]
        assert not port.refresh(session).get("root"), "nothing has changed"
        view = press(port, session, view, "Join Server", "Мой сервер")
        assert prism.started() == ["--launch", "a", "--server", game.address]
        press(port, session, view, "Copy Server Address", "Away")
        assert copied(port) == "mc.example.org"
        view = press(port, session, view, "Add to Favorites", "Мой сервер")
        assert titles(view)[0] == "Мой сервер"
        assert titles(back(port, session, view)) == ["Alpha", "Beta"]
        session, view = port.open("favorite-servers", preferences=prism.settings)
        assert titles(view) == ["Мой сервер"] and item(view, "Мой сервер")["subtitle"] == "Alpha", "shown once"
        view = until(port, session, view, lambda view: extras(items(view)[0]) == ["3/20"])
        game.socket.close()
        view = press(port, session, view, "Remove from Favorites", "Мой сервер")
        assert "No Favorite Servers" in says(view)


def test_prism_screenshots(data):
    prism = Prism(data)
    prism.install()
    folder = prism.instance("a", "Alpha", "1.21") / "screenshots"
    folder.mkdir()
    prism.instance("b", "Beta", "1.21")
    now = time.time()
    for number in range(33):
        path = folder / f"2024-01-01_10.00.{number:02}.png"
        path.write_bytes(b"\x89PNG broken" if number == 32 else png(4, (number, 0, 0)))
        os.utime(path, (now - 100 + number, now - 100 + number))
    (folder / "notes.txt").write_text("x")
    trash = "Move to Trash" if MAC else "Move to Recycle Bin"
    with drive(data, "prism-launcher", Site({}), env=prism.env) as port:
        session, view = port.open("minecraft-screenshots", preferences=prism.settings)
        assert titles(view) == ["Alpha"]
        view = press(port, session, view, "View Screenshots", "Alpha")
        shown = items(view, TILE)
        assert len(shown) == 30 and shown[0]["title"] == "2024-01-01_10.00.32" and view["root"]["props"]["pagination"]["hasMore"] is True
        assert not shown[0]["content"]["source"].startswith("data:") and shown[1]["content"]["source"].startswith("data:image/jpeg;base64,"), "a damaged file has no picture"
        view = more(port, session)
        assert len(items(view, TILE)) == 33 and view["root"]["props"]["pagination"]["hasMore"] is False
        view = port.search(session, "00.07")
        assert titles(view, TILE) == ["2024-01-01_10.00.07"]
        name, path = "2024-01-01_10.00.07", folder / "2024-01-01_10.00.07.png"
        press(port, session, view, "Copy Path", name, TILE)
        assert copied(port) == str(path)
        press(port, session, view, "Show in Finder" if MAC else "Show in File Explorer", name, TILE)
        press(port, session, view, "Open Screenshot", name, TILE)
        assert calls(port, "host.shell.reveal") == [{"path": str(path)}] and opened(port) == [str(path)]
        view = press(port, session, view, "Copy Image", name, TILE)
        assert calls(port, "host.clipboard.writeImage") == [{"path": str(path)}]
        for expected in [f"{name}.png", f"{name} (1).png"]:
            view = press(port, session, view, "Save to Downloads", name, TILE)
            assert (prism.home / "Downloads" / expected).read_bytes() == path.read_bytes() and expected in notice(view)
        port.say["response"] = 0
        press(port, session, view, trash, name, TILE)
        assert len(asked(port)) == 1 and name in asked(port)[0]["message"] and path.is_file()
        port.say["response"] = 1
        view = press(port, session, view, "Quick Look", name, TILE)
        assert "![Screenshot](data:image/jpeg;base64," in says(view)
        view = press(port, session, view, trash)
        assert not path.exists() and "No Screenshots Found" in says(view) and "Moved to the" in notice(view)
        if MAC:
            assert prism.tools.calls("osascript")[-1][-1] == str(path)
        else:
            assert (prism.home / "Trash" / path.name).is_file()
        view = port.search(session, "00.08")
        (folder / "2024-01-01_10.00.08.png").unlink()
        reveal = action(view, "Show in Finder" if MAC else "Show in File Explorer", items(view, TILE)[0])
        refused(port, session, reveal, "The Screenshot Is Gone")


# --- Sonarr -----------------------------------------------------------------------------------
# The series are invented.

TV, REMOTE = "localhost/api/v3", "tv.example/api/v3"
KEYS = {TV: "sonarr-first-key", REMOTE: "sonarr-second-key"}
ONE = {"apiKey": KEYS[TV]}
BOTH = {**ONE, "enableSecondaryInstance": True, "secondaryInstanceName": "Remote", "secondaryHost": "tv.example", "secondaryApiKey": KEYS[REMOTE]}


def moment(**ahead):
    return (datetime.now(timezone.utc) + timedelta(**ahead)).strftime("%Y-%m-%dT%H:%M:%SZ")


def show(number, title, **more):
    return {"id": number, "title": title, "sortTitle": title.lower().removeprefix("the "), "titleSlug": title.lower().replace(" ", "-"), "tvdbId": 1000 + number, "imdbId": f"tt{number:07}",
            "year": 2020 + number, "status": "continuing", "monitored": True, "network": "Test TV", "genres": ["Drama", "Test"], "ratings": {"value": 8.1, "votes": 12}, "path": f"/tv/{title}",
            "overview": "About *nothing*.", "images": [{"coverType": "poster", "remoteUrl": f"https://art.example/{number}.jpg", "url": "/secret/poster.jpg"}], "seasons": [{"seasonNumber": 1, "monitored": False}],
            "statistics": {"episodeFileCount": 3, "episodeCount": 10, "percentOfEpisodes": 30, "seasonCount": 1, "sizeOnDisk": 1 << 30}, **more}


def episode(number, title, series, airs, **more):
    return {"id": number, "title": title, "seriesId": series["id"], "series": series, "seasonNumber": 1, "episodeNumber": number, "airDateUtc": airs, "hasFile": False, "monitored": True, "overview": "Plot.", **more}


class Shows(Site):
    """One or two servers. Each takes only its own key."""

    def __init__(self, tables):
        self.orders = []
        super().__init__({f"{key.split(' ')[0]} {base}{key.split(' ')[1]}": self.keyed(KEYS[base], key, answer) for base, table in tables.items() for key, answer in table.items()})

    def keyed(self, key, name, answer):
        def check(query, body, headers):
            if headers.get("x-api-key") != key:
                return 401, {"error": "Unauthorized"}
            if not name.startswith("GET"):
                self.orders.append((name, query, body))
            return answer(query, body, headers) if callable(answer) else answer
        return check


def test_sonarr_upcoming(data):
    series = show(1, "Lantern Bay")
    file = {"size": 1536 << 20, "quality": {"quality": {"name": "WEBDL-1080p", "resolution": 1080}}, "mediaInfo": {"videoCodec": "h265", "audioCodec": "AAC"}}
    episodes = [episode(3, "Coming", series, moment(days=3)), episode(1, "Seen", series, moment(days=-2), hasFile=True, episodeFile=file), episode(2, "Missed", series, moment(days=-1))]
    site = Shows({TV: {"GET /calendar": episodes, "POST /command": {"status": "queued"}, "PUT /episode/monitor": lambda _q, body, _h: [e.update(monitored=body["monitored"]) for e in episodes if e["id"] in body["episodeIds"]]}})
    with drive(data, "sonarr", site, KEYS.values()) as port:
        session, view = fails_then_recovers(port, site, "index", preferences={**ONE, "futureDays": "30"})
        asked_for = site.sent("calendar")[-1][1]
        assert date.fromisoformat(asked_for["end"]) - date.fromisoformat(asked_for["start"]) == timedelta(days=30)
        assert [(row["title"], extras(row)[-1]) for row in items(view)] == [("Seen", "Available"), ("Missed", "Missing"), ("Coming", "Not Aired")]
        assert facts(view, "Seen")["Quality"] == "WEBDL-1080p (1080p)" and facts(view, "Seen")["Size"] == "1.5 GB" and "Search Episode" not in offers(view, "Seen")
        assert "https://art.example/1.jpg" in panel(view, "Missed") and "secret/poster" not in json.dumps(view)
        count = len(site.calls)
        assert titles(port.search(session, "MISS")) == ["Missed"] and "No Results" in says(port.search(session, "zzz"))
        view = port.search(session, "")
        assert len(site.calls) == count, "the search needs no request"
        view = press(port, session, view, "Search Episode", "Missed")
        assert site.orders == [("POST /command", {}, {"name": "EpisodeSearch", "episodeIds": [2]})] and "Episode Search Queued" in notice(view)
        view = press(port, session, view, "Search Season", "Missed")
        assert site.orders[-1][2] == {"name": "SeasonSearch", "seriesId": 1, "seasonNumber": 1}
        press(port, session, view, "Open Series in Sonarr", "Missed")
        press(port, session, view, "Open in TheTVDB", "Missed")
        press(port, session, view, "Open in IMDb", "Missed")
        assert opened(port) == ["http://localhost:8989/series/lantern-bay", "https://thetvdb.com/?tab=series&id=1001", "https://www.imdb.com/title/tt0000001"]
        port.say["response"] = 0
        press(port, session, view, "Disable Monitoring", "Coming")
        assert len(asked(port)) == 1 and "Coming" in asked(port)[0]["message"] and len(site.orders) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Disable Monitoring", "Coming")
        assert site.orders[2:] == [("PUT /episode/monitor", {}, {"episodeIds": [3], "monitored": False})]
        view = press(port, session, view, "Enable Monitoring", "Coming")
        assert site.orders[-1][2]["monitored"] is True and "Disable Monitoring" in offers(view, "Coming")
        _, view = port.open("index", preferences={"apiKey": "another"})
        assert "Wrong API Key" in says(view)
        _, view = port.open("index")
        assert "Sonarr Is Not Set Up" in says(view)
    nothing_listens(data, "sonarr", "index", "Sonarr Cannot Be Reached", preferences=ONE)


def test_sonarr_library(data):
    empty = {"episodeFileCount": 0, "episodeCount": 4, "percentOfEpisodes": 0, "seasonCount": 1, "sizeOnDisk": 0}
    full = {"episodeFileCount": 4, "episodeCount": 4, "percentOfEpisodes": 100, "seasonCount": 1, "sizeOnDisk": 5}
    site = Shows({TV: {"GET /series": [show(1, "Zebra Road"), show(2, "The Apple Case", statistics=full), show(3, "Mill", monitored=False, statistics=empty), show(4, "Oak", monitored=False)]}})
    with drive(data, "sonarr", site, KEYS.values()) as port:
        session, view = fails_then_recovers(port, site, "series-library", preferences=ONE)
        assert titles(view, TILE) == ["The Apple Case", "Mill", "Oak", "Zebra Road"] and item(view, "Mill", TILE)["content"] == {"source": "https://art.example/3.jpg"}
        view = choose(port, session, view, "missing")
        assert titles(view, TILE) == ["Mill", "Oak", "Zebra Road"]
        view = choose(port, session, view, "available")
        assert titles(view, TILE) == ["The Apple Case", "Oak", "Zebra Road"]
        press(port, session, view, "Copy Path", "Oak", TILE)
        assert copied(port) == "/tv/Oak"
        view = press(port, session, view, "View Details", "Zebra Road", TILE)
        assert "Zebra Road (2021)" in says(view) and facts(view)["Episodes"] == "3/10 (30%)" and facts(view)["Size on Disk"] == "1 GB"
        assert len(titles(back(port, session, view), TILE)) == 3, "the filter is still set"
        session, view = fails_then_recovers(port, site, "unmonitored-series", preferences=ONE)
        assert titles(view, TILE) == ["Mill", "Oak"]
        assert titles(choose(port, session, view, "missing"), TILE) == ["Mill"]


def test_sonarr_adds_to_the_server_that_found_it(data):
    library = {TV: [show(1, "Lantern Bay")], REMOTE: []}
    results = [show(1, "Lantern Bay"), show(2, "Lantern Hill", status="ended")]

    def server(base):
        def add(_query, body, _headers):
            if body["qualityProfileId"] == 5:
                return 400, [{"errorMessage": "Profile is taken"}]
            library[base].append(body)
            return 201, {}
        return {"GET /series": lambda *_: library[base], "GET /series/lookup": results, "POST /series": add, "GET /rootfolder": [{"path": f"/{base[:2]}"}, {"path": "/other"}], "GET /qualityprofile": [{"id": 4, "name": "HD"}, {"id": 5, "name": "SD"}]}
    site = Shows({TV: server(TV), REMOTE: server(REMOTE)})
    with drive(data, "sonarr", site, KEYS.values()) as port:
        session, view = port.open("search-series", preferences=BOTH)
        assert "at least 3 characters" in says(view)
        port.search(session, "la")
        assert not site.sent("lookup"), "too short"
        site.down = (503, "x")
        view = port.search(session, "lantern")
        assert "HTTP 503" in says(view) and view["root"]["props"]["__hasServerSearch"] is True, "the search field stays"
        site.down = None
        view = port.search(session, "lantern")
        assert titles(view) == ["Lantern Bay", "Lantern Hill"] and site.sent("lookup")[-1][1] == {"term": "lantern"}
        assert "Configure & Add" not in offers(view, "Lantern Bay") and extras(item(view, "Lantern Hill")) == ["Drama", "Test", "Ended"]
        view = press(port, session, view, "Switch to Remote")
        assert titles(view) == ["Lantern Bay", "Lantern Hill"] and "on Remote" in view["root"]["props"]["searchBarPlaceholder"]
        assert "Configure & Add" in offers(view, "Lantern Bay"), "the other server does not have it"
        view = press(port, session, view, "Configure & Add", "Lantern Hill")
        shown = fields(view)
        assert shown["rootFolderPath"]["defaultValue"] == "/tv" and shown["qualityProfileId"]["defaultValue"] == "4" and "Add Series to Remote" in json.dumps(view)
        form = {"rootFolderPath": "/other", "qualityProfileId": "5", "monitored": True, "seasonFolder": False, "searchOnAdd": True}
        view = refused(port, session, action(view, "Add Series"), "Profile is taken", **form)
        assert fields(view)["rootFolderPath"]["defaultValue"] == "/other" and fields(view)["seasonFolder"]["defaultValue"] is False, "the input is kept"
        view = refused(port, session, action(view, "Add Series"), "Choose a root folder", **{**form, "rootFolderPath": "/elsewhere"})
        view = press(port, session, view, "Add Series", **{**form, "qualityProfileId": "4"})
        added = library[REMOTE][0]
        assert (added["title"], added["tvdbId"], added["rootFolderPath"], added["qualityProfileId"], added["monitored"], added["seasonFolder"]) == ("Lantern Hill", 1002, "/other", 4, True, False)
        assert added["seasons"] == [{"seasonNumber": 1, "monitored": True}] and added["addOptions"]["searchForMissingEpisodes"] is True
        assert len(library[TV]) == 1 and not site.sent(f"POST {TV}"), "the first server got nothing"
        assert "Series Added" in notice(view) and "Configure & Add" not in offers(view, "Lantern Hill")
        _, view = port.open("series-library", preferences=BOTH)
        assert titles(view, TILE) == ["Lantern Hill"], "the choice counts for every command"
        _, view = port.open("series-library", preferences={**BOTH, "activeInstance": "secondary"})
        assert titles(view, TILE) == ["Lantern Hill"]
        _, view = port.open("series-library", preferences={**BOTH, "activeInstance": "primary", "enableSecondaryInstance": False})
        assert titles(view, TILE) == ["Lantern Bay"]


def test_sonarr_queue(data):
    series = show(1, "Lantern Bay")
    entry = lambda number, title, **more: {"id": number, "title": title, "series": series, "episode": episode(1, "Pilot", series, moment(days=-1)), "size": 2 << 30, "sizeleft": 1 << 29, "timeleft": "00:12:00", "protocol": "torrent", "downloadClient": "Box", **more}
    records = [entry(7, "Bay.S01E01", status="downloading"), entry(8, "Bay.S01E02", status="warning", trackedDownloadStatus="warning", statusMessages=[{"title": "Bay", "messages": ["No files found"]}])]

    def remove(number):
        def answer(*_):
            records[:] = [record for record in records if record["id"] != number]
            return {}
        return answer
    site = Shows({TV: {"GET /queue": lambda *_: {"records": records}, "DELETE /queue/7": remove(7), "DELETE /queue/8": remove(8)}})
    with drive(data, "sonarr", site, KEYS.values()) as port:
        session, view = fails_then_recovers(port, site, "download-queue", preferences=ONE)
        assert titles(view) == ["Bay.S01E01", "Bay.S01E02"] and extras(item(view, "Bay.S01E01")) == ["2 GB", "75%", "00:12:00"] and "- No files found" in panel(view, "Bay.S01E02")
        assert facts(view, "Bay.S01E01")["Remaining"] == "512 MB"
        assert not port.refresh(session).get("root")
        records[0]["sizeleft"] = 0
        view = port.refresh(session)
        assert "100%" in extras(item(view, "Bay.S01E01")), "it follows a download"
        port.say["response"] = 0
        press(port, session, view, "Remove from Queue", "Bay.S01E01")
        assert not site.orders and "Bay.S01E01" in asked(port)[0]["message"] and "files downloaded so far are deleted" in asked(port)[0]["message"]
        assert asked(port)[0]["defaultId"] == asked(port)[0]["cancelId"] == 0
        port.say["response"] = 1
        view = press(port, session, view, "Remove from Queue", "Bay.S01E01")
        assert site.orders == [("DELETE /queue/7", {"blocklist": "false"}, None)] and titles(view) == ["Bay.S01E02"]
        view = press(port, session, view, "Remove and Blocklist", "Bay.S01E02")
        assert "will not grab this release again" in asked(port)[-1]["message"] and site.orders[1:] == [("DELETE /queue/8", {"blocklist": "true"}, None)]
        assert "Queue is Empty" in says(view)
        count = len(site.calls)
        port.refresh(session)
        assert len(site.calls) == count, "without a download it does not ask again and again"


def test_sonarr_lists(data):
    series = show(1, "Lantern Bay")
    pilot, late = episode(1, "Pilot", series, moment(days=-9), lastSearchTime=moment(hours=-5, minutes=-5)), episode(2, "Later", series, moment(days=40, hours=1))
    past = [{"id": 1, "eventType": "grabbed", "sourceTitle": "Bay.One", "date": moment(days=-3), "series": series, "episode": pilot, "data": {"indexer": "Index"}},
            {"id": 2, "eventType": "downloadFolderImported", "sourceTitle": "Bay.Two", "date": moment(days=-1), "series": series, "episode": pilot},
            {"id": 3, "eventType": "downloadFailed", "date": "never"}]
    blocked = [{"id": 1, "sourceTitle": "Bay.Bad", "protocol": "torrent", "date": moment(days=-1), "series": series, "message": "Too *small*", "languages": [{"name": "English"}]}, {"id": 2, "sourceTitle": "Bay.Worse", "protocol": 1, "date": moment(days=-2), "series": series}]
    site = Shows({TV: {"GET /history": {"records": past}, "GET /blocklist": {"records": blocked}, "GET /wanted/missing": {"records": [pilot, late, episode(3, "Someday", series, None)]}, "POST /command": {"status": "started"}}})
    with drive(data, "sonarr", site, KEYS.values()) as port:
        session, view = fails_then_recovers(port, site, "history", preferences=ONE)
        assert [extras(row)[-1] for row in items(view)] == ["Download Folder Imported", "Grabbed", "Download Failed"] and titles(view)[-1] == "Unknown Series"
        assert items(view)[1]["subtitle"] == "S01E01 • Pilot" and site.sent("history")[-1][1]["sortDirection"] == "descending"
        view = choose(port, session, view, "grabbed")
        assert len(titles(view)) == 1
        press(port, session, view, "Copy Source Title", "Lantern Bay")
        press(port, session, view, "Open History in Sonarr", "Lantern Bay")
        assert copied(port) == "Bay.One" and opened(port)[-1] == "http://localhost:8989/activity/history"

        session, view = fails_then_recovers(port, site, "blocklist", preferences=ONE)
        assert titles(view) == ["Bay.Bad", "Bay.Worse"] and "Too *small*" in panel(view, "Bay.Bad") and facts(view, "Bay.Bad")["Languages"] == "English"
        view = choose(port, session, view, "Usenet")
        press(port, session, view, "Copy Release Title", "Bay.Worse")
        assert titles(view) == ["Bay.Worse"] and copied(port) == "Bay.Worse"

        session, view = fails_then_recovers(port, site, "missing-episodes", preferences=ONE)
        assert [extras(row)[-1] for row in items(view)] == ["Missing", "Upcoming", "Not Released"]
        assert facts(view, "Pilot")["Relative"] == "9 days ago" and facts(view, "Pilot")["Last Search"] == "5 hours ago" and facts(view, "Later")["Relative"] == "in 1 month"
        assert "Search Episode" not in offers(view, "Later")
        view = press(port, session, view, "Search Episode", "Pilot")
        assert site.orders[-1][2] == {"name": "EpisodeSearch", "episodeIds": [1]} and "Status: started" in notice(view)
        assert titles(choose(port, session, view, "upcoming")) == ["Later"]


def test_sonarr_status(data):
    fine = {"GET /system/status": {"version": "4.0.1", "osName": "debian"}, "GET /health": []}
    sick = {"GET /system/status": {"version": "3.0", "osName": "x"}, "GET /health": [{"type": "warning", "message": "Slow disk", "source": "Disk"}, {"type": "error", "message": "No indexer", "source": "Indexer"}, {"type": "ok", "message": "fine"}]}
    site = Shows({TV: fine, REMOTE: sick})
    with drive(data, "sonarr", site, KEYS.values()) as port:
        session, view = port.open("instance-status", preferences=BOTH)
        first, second = [n for n in nodes(view["root"]) if n["type"] == "List.Section"]
        rows = lambda section: {n["props"]["title"]: n["props"] for n in section["children"]}
        assert (first["props"]["title"], first["props"]["subtitle"], second["props"]["title"]) == ("Main", "Active", "Remote") and extras(rows(first)["Health Status"]) == ["Healthy"]
        assert rows(second)["Health Status"]["subtitle"] == "1 error, 1 warning" and list(rows(second))[-2:] == ["No indexer", "Slow disk"]
        view = port.act(session, action(view, "Test Connection", rows(second)["Instance URL"]))
        assert "Connected to Remote" in notice(view)
        site.table[f"GET {REMOTE}/system/status"] = (503, "x")
        view = press(port, session, view, "Refresh")
        first, second = [n for n in nodes(view["root"]) if n["type"] == "List.Section"]
        assert extras(rows(first)["Connection Status"]) == ["Connected (v4.0.1)"] and extras(rows(second)["Connection Status"]) == ["Connection Failed"]
        view = refused(port, session, action(view, "Test Connection", rows(second)["Instance URL"]), "HTTP 503")
        press(port, session, view, "Open Queue")
        press(port, session, view, "Copy URL")
        assert opened(port) == ["http://localhost:8989/activity/queue"] and copied(port) == "http://localhost:8989"
        _, view = port.open("instance-status", preferences={**ONE, "enableSecondaryInstance": True})
        assert "Missing Second Instance Host and Second Instance API Key" in item(view, "Second Instance Not Usable")["subtitle"]


# --- Govee ------------------------------------------------------------------------------------
# The lights are invented.

CLOUD = "openapi.api.govee.com/router/api/v1"
GOVEE = "govee-secret-key"
WITH_KEY = {"goveeApiKey": GOVEE}


def lamp(number, name, segments=0, snapshots=(), music=()):
    options = lambda pairs: [{"name": title, "value": value} for title, value in pairs]
    parts = [{"instance": "powerSwitch"}, {"instance": "brightness"}, {"instance": "colorRgb"}, {"instance": "colorTemperatureK", "parameters": {"range": {"min": 2700, "max": 6500}}}]
    if segments:
        parts.append({"instance": "segmentedColorRgb", "parameters": {"fields": [{"fieldName": "segment", "elementRange": {"min": 0, "max": segments - 1}}]}})
    if snapshots:
        parts.append({"instance": "snapshot", "parameters": {"options": options(snapshots)}})
    if music:
        parts.append({"instance": "musicMode", "parameters": {"fields": [{"fieldName": "musicMode", "options": options(music)}]}})
    return {"sku": "H6009", "device": number, "deviceName": name, "capabilities": parts}


class Lamps:
    """The Govee cloud."""

    def __init__(self, *lamps):
        self.lamps, self.orders, self.refuse = list(lamps), [], None
        self.states = {one["device"]: {"powerSwitch": 1, "brightness": 40, "colorRgb": 0xFF0000} for one in lamps}
        self.site = Site({f"GET {CLOUD}/user/devices": self.keyed(lambda _: self.lamps, "data"), f"POST {CLOUD}/device/state": self.keyed(self.state, "payload"), f"POST {CLOUD}/device/control": self.keyed(self.control, "capability")})

    def keyed(self, work, part):
        def answer(_query, body, headers):
            if headers.get("govee-api-key") != GOVEE:
                return 401, {"message": "Unauthorized"}
            found = work(body)
            return found if isinstance(found, tuple) else {"code": 200, "message": "success", part: found}
        return answer

    def state(self, body):
        assert body["requestId"]
        return {"capabilities": [{"instance": name, "state": {"value": value}} for name, value in self.states[body["payload"]["device"]].items()]}

    def control(self, body):
        if self.refuse:
            return self.refuse
        order, light = body["payload"]["capability"], body["payload"]["device"]
        assert order["type"].startswith("devices.capabilities.")
        self.orders.append((light, order["instance"], order["value"]))
        if order["instance"] in self.states[light]:
            self.states[light][order["instance"]] = order["value"]
        return {}

    def controls(self):
        return len(self.site.sent("/device/control"))


def two_lamps():
    return Lamps(lamp("BB:02", "Strip", 15, [("Sky Blue", {"id": 5}), ("Movie Night", {"id": 6})], [("Calm", 2)]), lamp("AA:01", "Desk"))


def test_govee_cloud(data):
    lamps = two_lamps()
    site = lamps.site
    with drive(data, "govee", site, [GOVEE]) as port:
        session = view = None
        for down, words in [((503, "<h1>x</h1>"), "code 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"API-RateLimit-Reset": "30"}), "Try again in 31 seconds"), ((401, {}), "Check the key")]:
            site.down = down
            session, view = (session, press(port, session, view, "Refresh")) if session else port.open("control-govee-lights", preferences=WITH_KEY)
            assert "Couldn't Reach Your Govee Lights" in says(view) and words in says(view), says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Desk", "Strip", "Sky Blue", "Movie Night", "Calm"] and titles(view, "List.Section") == ["Devices", "Snapshots", "Music Modes"]
        assert item(view, "Desk")["subtitle"] == "H6009 - Cloud" and extras(item(view, "Desk")) == ["40%"] and "Subsection Coloring" not in offers(view, "Desk")
        count = len(site.calls)
        for _ in range(5):
            reply = port.refresh(session)
            view = reply if reply.get("root") else view
        assert not reply.get("root") and len(site.calls) == count, "the cloud is not asked again and again"

        view = press(port, session, view, "Toggle (Turn Off)", "Desk")
        assert lamps.orders == [("AA:01", "powerSwitch", 0)] and "Desk is off" in notice(view) and "Toggle (Turn On)" in offers(view, "Desk")
        view = press(port, session, view, "Increase Brightness", "Desk")
        assert lamps.orders[-1] == ("AA:01", "brightness", 50) and extras(item(view, "Desk")) == ["50%"]
        view = press(port, session, view, "Set Brightness", "Desk")
        assert len(titles(view, TILE)) == 21
        view = port.search(session, "7")
        assert titles(view, TILE) == ["75%", "70%"]
        view = press(port, session, view, "Set Brightness", "75%", TILE)
        assert lamps.orders[-1] == ("AA:01", "brightness", 75) and extras(item(view, "Desk")) == ["75%"] and "Desk: 75%" in notice(view)
        view = press(port, session, view, "Set Color", "Desk")
        view = choose(port, session, view, "32")
        assert len(items(view, TILE)) == 32
        assert "No Matching Color" in says(port.search(session, "nothing like that"))
        view = port.search(session, "peach")
        view = press(port, session, view, "Test Color", "peach", TILE)
        assert lamps.orders[-1] == ("AA:01", "colorRgb", 0xFFC8A0) and titles(view, TILE) == ["peach"], "testing stays"
        view = press(port, session, view, "Set Color", "peach", TILE)
        assert "Desk" in titles(view) and "Desk: #FFC8A0" in notice(view)
        view = press(port, session, view, "Set White Temperature", "Desk")
        assert titles(view, TILE)[0] == "3000K" and titles(view, TILE)[-1] == "6500K"
        view = press(port, session, port.search(session, "4200"), "Set White", "4200K", TILE)
        assert lamps.orders[-1] == ("AA:01", "colorTemperatureK", 4200)

        view = press(port, session, view, "Rename", "Desk")
        view = press(port, session, view, "Save", name="Lamp by the window")
        assert "Name saved" in notice(view)
        view = press(port, session, view, "Hide", "Strip")
        assert titles(view, "List.Section")[0] == "Devices" and "Strip" not in titles(view)
        view = press(port, session, view, "Show Hidden Items")
        assert "Hidden Devices" in titles(view, "List.Section")
        view = press(port, session, view, "Unhide", "Strip")
        view = press(port, session, view, "Move Up", "Strip")
        assert titles(view)[:2] == ["Strip", "Lamp by the window"]

        view = press(port, session, view, "Apply Snapshot", "Sky Blue")
        assert lamps.orders[-1] == ("BB:02", "snapshot", {"id": 5}) and "Sky Blue applied" in notice(view)
        view = press(port, session, view, "Set Custom Color Tag", "Sky Blue")
        view = press(port, session, port.search(session, "lime"), "Tick", "lime", TILE)
        view = press(port, session, view, "Save 2 Color Tags")
        assert "Reset Custom Color Tag" in offers(view, "Sky Blue") and "Reset Custom Color Tag" not in offers(view, "Movie Night")
        view = press(port, session, view, "Reset Custom Color Tag", "Sky Blue")
        assert "Reset Custom Color Tag" not in offers(view, "Sky Blue")
        view = press(port, session, view, "Snapshots", "Strip")
        assert titles(view) == ["Sky Blue", "Movie Night"]
        view = back(port, session, view)

        view = press(port, session, view, "Set Mic Sensitivity to 50% (Now 75%)", "Calm")
        view = press(port, session, view, "Start Music Mode", "Calm")
        assert lamps.orders[-1] == ("BB:02", "musicMode", {"musicMode": 2, "sensitivity": 50})
        view = choose(port, session, press(port, session, view, "Music Mode", "Strip"), "25")
        press(port, session, view, "Start Music Mode", "Calm")
        assert lamps.orders[-1][2]["sensitivity"] == 25
    with drive(data, "govee", site, [GOVEE]) as port:
        session, view = port.open("control-govee-lights", preferences={**WITH_KEY, "musicPosition": "1", "snapshotsPosition": "hidden"})
        assert titles(view) == ["Strip", "Lamp by the window", "Calm"], "two sections in one place keep their usual order"
        view = press(port, session, view, "Reset Name", "Lamp by the window")
        assert "Desk" in titles(view)


def test_govee_limit(data):
    lamps = two_lamps()
    with drive(data, "govee", lamps.site, [GOVEE]) as port:
        session, view = port.open("control-govee-lights", preferences=WITH_KEY)
        for _ in range(10):
            view = press(port, session, view, "Turn On", "Desk")
        view = refused(port, session, action(view, "Turn On", item(view, "Desk")), "10 commands per light and minute")
        assert lamps.controls() == 10, "the eleventh is not sent"
        press(port, session, view, "Turn Off", "Strip")
        assert lamps.orders[-1] == ("BB:02", "powerSwitch", 0), "every light counts for itself"
    with drive(data, "govee", lamps.site, [GOVEE]) as port:
        session, view = port.open("control-govee-lights", preferences=WITH_KEY)
        view = refused(port, session, action(view, "Turn Off", item(view, "Desk")), "Too Many Commands")
        assert lamps.controls() == 11, "a restart does not start a new count"
        # Another program has used up the commands of the other light.
        lamps.refuse = (429, {"message": "Too Many Requests"}, {"API-RateLimit-Reset": str(int(time.time()) + 40)})
        view = refused(port, session, action(view, "Turn On", item(view, "Strip")), "Try again in 4")
        lamps.refuse = None
        refused(port, session, action(view, "Turn On", item(view, "Strip")), "Too Many Commands")
        assert lamps.controls() == 12, "nothing is sent before the time Govee named"


def test_govee_scenarios(data):
    lamps = two_lamps()
    with drive(data, "govee", lamps.site, [GOVEE]) as port:
        session, view = port.open("control-govee-lights", preferences=WITH_KEY)
        view = press(port, session, view, "Create Scenario", "Desk")
        form = {"title": "", "icon": "star", "power": "on", "brightness": "150", "color": "red", "fade": True, "devices": []}
        view = refused(port, session, action(view, "Save"), "Check the Form", **form)
        shown = fields(view)
        assert all(shown[name].get("error") for name in ["title", "brightness", "color"]) and shown["brightness"]["defaultValue"] == "150"
        form.update(title="Movie", brightness="50", color="")
        view = port.act(session, action(view, "Choose Color"), **form)
        view = press(port, session, port.search(session, "#ff8000"), "Set Color", "#FF8000", TILE)
        assert (fields(view)["color"]["defaultValue"], fields(view)["title"]["defaultValue"]) == ("#FF8000", "Movie")
        form["color"] = "#FF8000"
        view = port.act(session, action(view, "Select All Devices"), **form)
        assert fields(view)["devices"]["value"] == ["aa:01", "bb:02"]
        form["devices"] = ["aa:01", "bb:02"]
        view = port.act(session, action(view, "Own Setting: Strip"), **form)
        view = refused(port, session, action(view, "Save"), "whole number", ownPower="ignore", ownBrightness="much", ownColor="")
        view = press(port, session, view, "Save", ownPower="ignore", ownBrightness="10", ownColor="")
        assert action(view, "Change Own Setting: Strip") and not lamps.orders
        view = port.act(session, action(view, "Save"), **form)
        assert "Scenario saved" in notice(view) and extras(item(view, "Movie")) == ["50% / 10%", "Desk", "Strip"]
        view = press(port, session, view, "Execute", "Movie")
        assert lamps.orders == [("AA:01", "powerSwitch", 1), ("AA:01", "brightness", 50), ("AA:01", "colorRgb", 0xFF8000), ("BB:02", "powerSwitch", 1), ("BB:02", "colorRgb", 0xFF8000), ("BB:02", "brightness", 10)], lamps.orders
        assert "Movie done" in notice(view) and extras(item(view, "Strip")) == ["10%"]
        view = press(port, session, view, "Show Debug Info", "Movie")
        press(port, session, view, "Copy Data")
        assert "Scenario Debug" in says(view) and json.loads(copied(port))["title"] == "Movie"
        view = press(port, session, back(port, session, view), "Duplicate", "Movie")
        view = press(port, session, view, "Edit", "Movie (Copy)")
        shown = fields(view)
        assert (shown["title"]["defaultValue"], shown["brightness"]["defaultValue"], shown["fade"]["defaultValue"], shown["devices"]["value"]) == ("Movie (Copy)", "50", True, ["aa:01", "bb:02"])
        view = port.act(session, action(view, "Save"), **{**form, "title": "Reading", "devices": ["aa:01"]})
        assert {"Movie", "Reading"} <= set(titles(view)) and "Movie (Copy)" not in titles(view) and extras(item(view, "Reading")) == ["50%", "Desk"]
        port.say["response"] = 0
        press(port, session, view, "Delete", "Reading")
        assert len(asked(port)) == 1 and "Reading" in asked(port)[0]["message"]
        view = press(port, session, view, "Refresh")
        assert "Reading" in titles(view)
        port.say["response"] = 1
        view = press(port, session, view, "Delete", "Reading")
        assert "Reading" not in titles(view) and "Movie" in titles(view) and len(asked(port)) == 2
        view = press(port, session, view, "Save Current as Scenario", "Desk")
        assert (fields(view)["power"]["defaultValue"], fields(view)["brightness"]["defaultValue"], fields(view)["color"]["defaultValue"]) == ("on", "50", "#FF8000")
        view = back(port, session, view)
        lamps.refuse = (500, {})
        view = refused(port, session, action(view, "Execute", item(view, "Movie")), "2 of 2 failed")
        lamps.lamps.clear()
        view = press(port, session, view, "Refresh")
        assert extras(item(view, "Movie"))[1:] == ["Offline device", "Offline device"]
        refused(port, session, action(view, "Execute", item(view, "Movie")), "No Lights")


def test_govee_segments_in_the_cloud(data):
    lamps = Lamps(lamp("AA:01", "Band", 15), lamp("BB:02", "Strip", 15))
    hint = lambda view: items(view, "Grid.Section")[0]["subtitle"]
    with drive(data, "govee", lamps.site, [GOVEE]) as port:
        session, view = port.open("control-govee-lights", preferences=WITH_KEY)

        def tick(view, *names):
            for name in names:
                view = press(port, session, port.search(session, name), "Tick", name, TILE)
            return view
        view = press(port, session, view, "Subsection Coloring", "Strip")
        view = refused(port, session, action(view, "Apply as Split"), "Tick at least one color")
        view = tick(view, "ruby", "navy")
        assert items(view, "Grid.Section")[0]["title"] == "Ticked (2)"
        view = press(port, session, view, "Apply as Split (2)")
        view = until(port, session, view, lambda view: hint(view) == "Split applied")
        assert lamps.orders == [("BB:02", "segmentedColorRgb", {"segment": list(range(8)), "rgb": 0xD21450}), ("BB:02", "segmentedColorRgb", {"segment": list(range(8, 15)), "rgb": 0x0F1E78})]
        view = press(port, session, back(port, session, view), "Subsection Coloring", "Band")
        view = press(port, session, tick(view, "ruby", "navy"), "Apply as Gradient (2)")
        view = back(port, session, view)
        assert titles(view)[0].startswith("Band: Gradient: ") and "of 9 colors sent" in titles(view)[0], titles(view)
        view = until(port, session, view, lambda view: titles(view) == ["Band", "Strip"])
        sent = [order for order in lamps.orders if order[0] == "AA:01"]
        assert len(sent) == 9 and sorted(s for order in sent for s in order[2]["segment"]) == list(range(15)) and (sent[0][2]["rgb"], sent[-1][2]["rgb"]) == (0xD21450, 0x0F1E78)
        view = press(port, session, view, "Turn Off", "Band")
        assert lamps.orders[-1] == ("AA:01", "powerSwitch", 0), "one command is left over"
        refused(port, session, action(view, "Turn On", item(view, "Band")), "Too Many Commands")


class Bulb:
    """A light with LAN Control, on this computer."""

    def __init__(self):
        self.search, self.control = self.socket(), self.socket()
        spare = self.socket()
        self.listen = spare.getsockname()[1]
        spare.close()
        self.silent, self.orders, self.state = True, [], {"onOff": 0, "brightness": 30, "color": {"r": 0, "g": 0, "b": 255}, "colorTemInKelvin": 0}
        self.env = {"TEZBAR_W17_GOVEE": f"{self.search.getsockname()[1]},{self.listen},{self.control.getsockname()[1]}"}
        for one in [self.search, self.control]:
            Thread(target=self.serve, args=[one], daemon=True).start()

    @staticmethod
    def socket():
        one = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        one.bind(("127.0.0.1", 0))
        return one

    def answer(self, kind, data):
        self.control.sendto(json.dumps({"msg": {"cmd": kind, "data": data}}).encode(), ("127.0.0.1", self.listen))

    def serve(self, one):
        while True:
            try:
                message = json.loads(one.recv(4096))["msg"]
            except ConnectionResetError:  # Windows: the program at the other end has closed its port
                continue
            except OSError:
                return
            kind, data = message["cmd"], message["data"]
            if self.silent:
                continue
            if kind == "scan":
                self.control.sendto(b"\xff junk", ("127.0.0.1", self.listen))
                self.answer("scan", {"ip": "10.9.9.9", "device": "CC:03", "sku": "H6072"})
            elif kind == "devStatus":
                self.answer("devStatus", self.state)
            else:
                if kind == "turn":
                    self.state["onOff"] = data["value"]
                elif kind == "brightness":
                    self.state["brightness"] = data["value"]
                elif kind == "colorwc":
                    self.state.update(data)
                self.orders.append((kind, data))

    def last(self, count):
        """The newest order, once there are `count`."""
        end = time.time() + 5
        while len(self.orders) < count and time.time() < end:
            time.sleep(0.02)
        assert len(self.orders) == count, self.orders
        return self.orders[-1]

    def close(self):
        self.search.close()
        self.control.close()


def test_govee_on_the_network(data):
    bulb, site = Bulb(), Site({})
    rgb = lambda r, g, b, kelvin=0: ("colorwc", {"color": {"r": r, "g": g, "b": b}, "colorTemInKelvin": kelvin})
    with drive(data, "govee", site, env=bulb.env) as port:
        session, view = port.open("control-govee-lights", preferences={"deviceDiscoveryTimeout": "1000"})
        assert "No Lights Found" in says(view)
        bulb.silent = False
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["H6072"] and item(view, "H6072")["subtitle"] == "H6072 - 127.0.0.1" and extras(item(view, "H6072")) == ["30%"]
        view = press(port, session, view, "Toggle (Turn On)", "H6072")
        assert bulb.last(1) == ("turn", {"value": 1}) and "H6072 is on" in notice(view)
        view = press(port, session, view, "Decrease Brightness", "H6072")
        assert bulb.last(2) == ("brightness", {"value": 20})
        view = press(port, session, view, "Set Color", "H6072")
        view = press(port, session, port.search(session, "peach"), "Set Color", "peach", TILE)
        assert bulb.last(3) == rgb(255, 200, 160)
        view = press(port, session, view, "Set White Temperature", "H6072")
        view = press(port, session, view, "Set White", "4000K", TILE)
        assert bulb.last(4) == rgb(0, 0, 0, 4000)

        view = press(port, session, view, "Subsection Coloring", "H6072")
        view = press(port, session, port.search(session, "red"), "Tick", "red", TILE)
        view = press(port, session, view, "Apply as Split (1)")
        kind, order = bulb.last(5)
        packet = base64.b64decode(order["command"][0])
        assert "Split applied" in notice(view) and kind == "ptReal" and len(packet) == 20 and packet[4:7] == bytes([0xFF, 0x19, 0x19]) and packet[12:14] == b"\xff\0"
        view = back(port, session, view)

        view = press(port, session, view, "Create Scenario", "H6072")
        view = port.act(session, action(view, "Save"), title="Slow", icon="circle", power="ignore", brightness="", color="#000AFF", fade=True, devices=["cc:03"])
        view = press(port, session, view, "Execute", "Slow")
        assert bulb.last(15) == rgb(0, 10, 255) and len({json.dumps(order) for order in bulb.orders[5:]}) == 10, "ten steps"
        # Somebody uses the app of the phone.
        bulb.state["brightness"] = 77
        view = until(port, session, view, lambda view: extras(item(view, "H6072")) == ["77%"])
        bulb.silent = True
        port.refresh(session)
        port.refresh(session)
        assert not site.calls, "the cloud is not needed"
        view = press(port, session, view, "Turn Off", "H6072")
        assert "H6072 is off" in notice(view)
    bulb.close()


def trays(port):
    return calls(port, "host.tray.set")


def click(port, title):
    menu = trays(port)[-1]
    entry = next(i for i in menu["items"] if i["title"] == title)
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def pump(port, count):
    """Serves host calls of background work until the menu was drawn `count` times."""
    while len(trays(port)) < count:
        frame = port._frame(20)
        if frame["type"] == "request":
            port._serve(frame)


def test_govee_menu_bar(data):
    lamps = two_lamps()
    lamps.states["BB:02"]["powerSwitch"] = 0
    lines = lambda port: [i["title"] for i in trays(port)[-1]["items"]]
    with drive(data, "govee", lamps.site, [GOVEE], TRAY) as port:
        _, reply = port.open("govee-menu-bar", preferences={**WITH_KEY, "snapshotsPosition": "1", "devicesPosition": "2"})
        assert reply["mode"] == "no-view" and "Govee is now in the" in reply["message"], reply
        shown = lines(port)
        assert [line for line in shown if line in ("Snapshots", "Devices", "Desk — On · 40%", "Strip — Off", "Sky Blue — Strip")] == ["Snapshots", "Sky Blue — Strip", "Devices", "Desk — On · 40%", "Strip — Off"], shown
        assert any(i.get("commandName") == "control-govee-lights" for i in trays(port)[-1]["items"]) and "Music Modes" not in shown
        assert calls(port, "host.background.retain")[0]["key"] == "govee-menu-bar"
        click(port, "Desk — On · 40%")
        assert lamps.orders == [("AA:01", "powerSwitch", 0)]
        pump(port, 2)
        assert "Desk — Off" in lines(port)
        click(port, "Sky Blue — Strip")
        assert lamps.orders[-1] == ("BB:02", "snapshot", {"id": 5})
        pump(port, 3)
        assert "Strip — On · 40%" in lines(port)
        click(port, "Open Settings")
        assert calls(port, "host.settings.open")
    secret = next(data.rglob("cloud.protected"))
    with drive(data, "govee", lamps.site, [GOVEE], TRAY) as port:
        lamps.site.down = (503, "x")
        port.request("background.activate", key="govee-menu-bar", data={})
        pump(port, 1)
        assert any("code 503" in line for line in lines(port))
        lamps.site.down = None
        click(port, "Refresh Now")
        assert "Desk — Off" in lines(port), "the key is kept"
        click(port, "Remove This Item")
        assert calls(port, "host.background.release") == [{"key": "govee-menu-bar"}] and calls(port, "host.tray.remove") and not secret.exists(), "the key is gone with the item"


if __name__ == "__main__":
    run(globals())
