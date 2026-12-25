"""Protocol tests for the productivity-10 lane. Run through tools/verify.py.

Web requests go to a local server, the logs of Roblox are files in a temporary folder, and every
link, copy, question and menu ends in this file. So nothing here can reach an account, a device in a
home, a DNS profile, a topic, a browser or the clipboard.
"""
from collections import namedtuple
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import base64
import hashlib
import hmac
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}, "host.window.launchCommand": True}


# --- helpers ----------------------------------------------------------------------------------

Call = namedtuple("Call", "key query headers sent raw")
DROP = object()


class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or a
    function of the call that returns one of these. DROP closes the connection without an answer."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        try:
            sent = json.loads(body)
        except ValueError:
            sent = None
        call = Call(f"{method} {host}{unquote(path)}", dict(parse_qsl(query, keep_blank_values=True)),
                    {name.lower(): value for name, value in headers.items()}, sent, body)
        self.calls.append(call)
        answer = self.down or self.table.get(call.key, (404, "nothing here"))
        if callable(answer):
            answer = answer(call)
        if answer is DROP:
            raise ConnectionError("dropped on purpose")
        return answer if isinstance(answer, tuple) else (200, answer)

    def of(self, key):
        return [call for call in self.calls if call.key == key]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.clipboard.read": "", "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    store = data / "store"
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, store, host, origin, env) as port:
        port.say, port.now, port.replies, inner = say, {}, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            port.replies.append(reply)
            if isinstance(reply, dict) and "root" in reply:
                port.now[params["sessionId"]] = reply
            return reply
        port.request = request
        yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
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


def press(port, session, title, row=None, /, **values):
    """Uses an action. Every drawing gives its actions new ids, so like a user this presses what is
    on the screen now."""
    view = port.now[session]
    return port.act(session, action(view, title, row and item(view, row)), **values)


def choose(port, session, value):
    dropdown = next(n for n in nodes(port.now[session]["root"]) if n["type"] == "List.Dropdown")
    return port.act(session, dropdown["props"]["actionId"], value=value)


def change(port, session, field, value):
    """Changes a form field that reports its changes."""
    return port.act(session, fields(port.now[session])[field]["actionId"], value=value)


def back(port, session):
    return port.act(session, port.now[session]["root"]["props"]["backActionId"])


def notice(reply):
    return " ".join(f"{e.get('title') or ''} {e.get('message') or ''}" for e in reply.get("effects") or [])


def failed(reply):
    return any(e.get("style") == "failure" for e in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def offers(view, row=None):
    ids = item(view, row)["actionIds"] if row else view["root"]["props"]["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def facts(view, row=None):
    root = view["root"] if row is None else next(n for n in nodes(view["root"]) if n["props"].get("title") == row and n["type"] == "List.Item")
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", f"{view['root']['type']}: {says(view)}"
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def errors(view):
    return {name for name, props in fields(view).items() if props.get("error")}


def options(view, field):
    node = next(n for n in nodes(view["root"]) if n["props"].get("id") == field)
    return {child["props"]["value"]: child["props"]["title"] for child in node["children"]}


def host(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return host(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] for params in host(port, "host.shell.open")]


def copied(port):
    return host(port, "host.clipboard.write")[-1]["text"]


TROUBLE = [(503, "<h1>down"), (429, "", {"Retry-After": "9"}), (404, "no"), (200, "<html>not json"), DROP]


def readable(view):
    text = says(view)
    assert "Refresh" in [a["title"] for a in view["actions"]] and len(text) > 20 and "<h" not in text, view["root"]


def recover(port, site, command, **given):
    """Opens the command while the service fails in every way, then the last try works."""
    for down in TROUBLE:
        site.down = down
        session, view = port.open(command, **given)
        readable(view)
    site.down = None
    return session, press(port, session, "Refresh")


def refused(port, session, title, row=None, /, **values):
    """Presses the action and says no to its question. Returns the question."""
    before = len(asked(port))
    port.say["response"] = 0
    reply = press(port, session, title, row, **values)
    port.say["response"] = 1
    assert len(asked(port)) == before + 1 and not failed(reply), notice(reply)
    return asked(port)[-1]


def trays(port):
    return host(port, "host.tray.set")


def entries(port):
    return [entry["title"] for entry in trays(port)[-1]["items"]]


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


def saved(data, store):
    return json.loads((data / "store" / store / "storage.json").read_text(encoding="utf-8"))


# --- ntfy ---------------------------------------------------------------------------------------

NTFY, NTFY_TOKEN = "POST ntfy.sh/", "tk_geheim1"
TOPIC = {"defaultTopic": "my-topic"}


def test_ntfy_sends_what_is_given(data):
    site = Site({NTFY: {"id": "x1", "event": "message"}, "POST nas.local/": {"id": "x2"}})
    selected = {}
    with drive(data, "ntfy", site, [NTFY_TOKEN], {"host.selection.read": lambda _: selected or RuntimeError("nothing selected")}) as port:
        def send(own=None, **given):
            count = len(site.calls)
            _, reply = port.open("ntfy", preferences={**TOPIC, **(own or {})}, arguments=given)
            assert len(site.calls) == count + 1 and reply["mode"] == "no-view"
            return reply["message"], site.calls[-1]
        said, call = send(message="Привет *all*")
        assert "message" in said and "my-topic" in said and not host(port, "host.selection.read")
        assert (call.sent["topic"], call.sent["message"], call.headers["cache"]) == ("my-topic", "Привет *all*", "no")
        assert "authorization" not in call.headers and "actions" not in call.sent
        said, call = send({"cache": True, "access_token": NTFY_TOKEN}, message="Look", url="example.com/a?b=c", topic="other")
        assert call.sent["topic"] == "other" and call.sent["actions"][0]["url"] == "https://example.com/a?b=c"
        assert "cache" not in call.headers and call.headers["authorization"] == f"Bearer {NTFY_TOKEN}"
        assert send()[1].sent["message"] == "Pong!"
        selected["text"] = "Marked words"
        assert send()[1].sent["message"] == "Marked words"
        assert send({"defaultServer": "http://nas.local"}, message="x")[1].key == "POST nas.local/"


def test_ntfy_sends_once_and_keeps_the_token(data):
    site = Site({NTFY: {"id": "x1"}})
    with drive(data, "ntfy", site, [NTFY_TOKEN], {"host.selection.read": {"text": ""}}) as port:
        def fails(error, own=None, **given):
            count = len(site.calls)
            port.open("ntfy", preferences={**TOPIC, "access_token": NTFY_TOKEN, **(own or {})}, arguments=given, error=error)
            return len(site.calls) - count
        for down, error in [(DROP, "may still have been sent"), ((503, "x"), "Service Trouble"), ((429, ""), "Too Many"), ((403, {}), "Not Allowed"),
                            ((200, "<html>router"), "Not an ntfy Server"), ((413, ""), "too large"),
                            ((307, "", {"Location": "https://evil.example/"}), "Server Has Moved")]:
            site.down = down
            assert fails(error, message="Hi") == 1, error
        site.down = None
        assert all(call.key == NTFY for call in site.calls), "the token stays with its server"
        assert fails("No Topic", {"defaultTopic": " "}) == 0
        assert fails("Not a Topic", topic="a/b") == 0
        assert fails("Not a Web Address", url="file:///etc/passwd") == 0
        assert fails("Not a Server", {"defaultServer": "ftp://x"}) == 0
        assert fails("Too Long", message="x" * 5000) == 0


# --- Control D ----------------------------------------------------------------------------------

CD, CD_KEY = "api.controld.com/", "api.geheim2"
PROFILES = f"GET {CD}profiles"


def body(**answer):
    return {"success": True, "body": answer}


def form(call):
    return parse_qsl(call.raw.decode())


def control_d():
    def profile(key, name):
        return {"PK": key, "name": name, "profile": {"flt": {"count": 2}, "rule": {"count": 1}}}

    def profiles(call):
        assert call.headers["authorization"] == f"Bearer {CD_KEY}"
        return body(profiles=[profile("p1", "Home"), profile("p2", "Дети"), 7])
    filters = {"ads": 1, "porn": 0}
    site = Site({
        PROFILES: profiles,
        f"GET {CD}profiles/p1/filters": lambda _: body(filters=[{"PK": name, "name": name.title(), "status": on} for name, on in filters.items()]),
        f"GET {CD}profiles/p1/filters/external": body(filters=[{"PK": "x-list", "name": "Outside", "status": 0}]),
        f"GET {CD}profiles/p2/filters": body(filters=[{"PK": "ads", "name": "Ads", "status": 0}]),
        f"GET {CD}profiles/p2/filters/external": body(filters=[]),
        f"GET {CD}devices": body(devices=[{"PK": "d1", "name": "Router"}]),
        "GET api-v4.controld.com/ip": body(ip="203.0.113.5", org="ISP", country="DE"),
        "GET verify.controld.com/ip": {},
    })
    site.filters = filters
    return site


def test_control_d_profiles(data):
    site = control_d()
    own = {"preferences": {"api-key": CD_KEY}}
    with drive(data, "control-d", site, [CD_KEY]) as port:
        session, view = port.open("list-profiles")
        assert "API Key Missing" in says(view) and not site.calls
        press(port, session, "Open Settings")
        site.down = (400, {"success": False, "error": {"message": "Invalid token", "code": 40001}})
        view = port.open("list-profiles", **own)[1]
        assert "Invalid token" in says(view) and "Open Settings" in offers(view)

        session, view = recover(port, site, "list-profiles", **own)
        assert titles(view) == ["Home", "Дети"] and "Filters 2" in item(view, "Home")["subtitle"]
        gone = f"DELETE {CD}profiles/p2"
        assert "Дети" in refused(port, session, "Delete", "Дети")["message"] and not site.of(gone)
        site.table[gone] = DROP
        assert failed(press(port, session, "Delete", "Дети")) and len(site.of(gone)) == 1, "not sent again"
        site.table[gone] = body()
        assert "Deleted" in notice(press(port, session, "Delete", "Дети")) and len(site.of(gone)) == 2

        session, view = recover(port, site, "modify-profile", **own)
        assert options(view, "profile") == {"p1": "Home", "p2": "Дети"} and fields(view)["name"]["value"] == "Home"
        assert fields(change(port, session, "profile", "p2"))["name"]["value"] == "Дети"
        assert errors(press(port, session, "Submit", profile="p2", name=" ")) == {"name"}
        site.table[f"PUT {CD}profiles/p2"] = body()
        assert "Renamed" in notice(press(port, session, "Submit", profile="p2", name="Kids"))
        assert [form(call) for call in site.of(f"PUT {CD}profiles/p2")] == [[("name", "Kids")]]


def test_control_d_filters(data):
    site = control_d()
    own = {"preferences": {"api-key": CD_KEY}}
    put = f"PUT {CD}profiles/p1/filters/filter/"

    def switch(name):
        def answer(call):
            site.filters[name] = int(dict(form(call))["status"])
            return body()
        return answer
    site.table.update({put + name: switch(name) for name in site.filters})
    with drive(data, "control-d", site, [CD_KEY]) as port:
        session, view = recover(port, site, "change-filters", **own)
        assert fields(view)["nativeFilters"]["value"] == ["ads"] and fields(view)["3rdPartyFilters"]["value"] == []
        kept = {"profile": "p1", "3rdPartyFilters": []}
        assert "Nothing to Change" in notice(press(port, session, "Submit", nativeFilters=["ads"], **kept))
        # A choice survives another drawing, and another profile brings its own filters.
        assert fields(change(port, session, "nativeFilters", ["porn"]))["nativeFilters"]["value"] == ["porn"]
        assert "2 changes" in notice(press(port, session, "Submit", nativeFilters=["porn"], **kept))
        changes = [(call.key.rsplit("/", 1)[1], form(call)) for call in site.calls if call.key.startswith("PUT")]
        assert changes == [("porn", [("status", "1")]), ("ads", [("status", "0")])], "first on, then off"
        # The second change fails: say so and show what the service has.
        site.table[put + "porn"] = DROP
        reply = press(port, session, "Submit", nativeFilters=["ads"], **kept)
        assert failed(reply) and "1 of 2 changes" in notice(reply) and fields(reply)["nativeFilters"]["value"] == ["ads", "porn"]
        assert len(site.of(put + "porn")) == 2, "each change is sent once"
        assert fields(change(port, session, "profile", "p2"))["nativeFilters"]["value"] == []


def test_control_d_addresses_and_status(data):
    site = control_d()
    own = {"preferences": {"api-key": CD_KEY}}
    with drive(data, "control-d", site, [CD_KEY]) as port:
        session, view = recover(port, site, "learn-my-ip", **own)
        assert options(view, "device") == {"d1": "Router"} and errors(press(port, session, "Learn", device="")) == {"device"}
        site.table[f"POST {CD}access"] = body()
        assert "203.0.113.5" in notice(press(port, session, "Learn", device="d1"))
        [call] = site.of(f"POST {CD}access")
        assert form(call) == [("device_id", "d1"), ("ips[]", "203.0.113.5")]
        others = [call for call in site.calls if not call.key.split(" ")[1].startswith(CD)]
        assert others and all("authorization" not in call.headers for call in others)
        ip = site.table.pop("GET api-v4.controld.com/ip")
        assert failed(press(port, session, "Learn", device="d1")) and len(site.of(f"POST {CD}access")) == 1

        site.table["GET api-v4.controld.com/ip"] = ip
        session, view = port.open("status")
        assert item(view, "Connection Status")["subtitle"] == "Connected" and item(view, "IPv4")["subtitle"] == "203.0.113.5"
        assert item(view, "IPv6")["subtitle"] == "N/A"
        del site.table["GET verify.controld.com/ip"]
        assert item(press(port, session, "Refresh"), "Connection Status")["subtitle"] == "Disconnected"
        site.down = DROP
        readable(press(port, session, "Refresh"))


# --- Roblox -------------------------------------------------------------------------------------

PIC = "https://tr.rbxcdn.com/1/Png"
GAMES, OMNI = "GET games.roblox.com/v1/games", "GET apis.roblox.com/search-api/omni-search"
USER = "GET users.roblox.com/v1/users/7"


def roblox():
    def games(call):
        ids = [int(i) for i in call.query["universeIds"].split(",")]
        return {"data": [{"id": i, "rootPlaceId": i * 10, "name": f"Игра {i}", "creator": {"name": "Studio", "type": "Group"}, "playing": 1250,
                          "visits": 1000000, "favoritedCount": 5, "updated": "2026-01-01T00:00:00Z", "genre_l1": "Fun"} for i in ids if i != 404]}

    def found(call):
        if call.query.get("verticalType") == "user":
            return {"searchResults": [{"contentGroupType": "User", "contents": [{"contentId": 7, "username": "jane", "displayName": "Jane", "hasVerifiedBadge": True}]}]}
        return {"searchResults": [{"contentGroupType": "Game", "contents": [{"universeId": 13, "name": "Tower", "rootPlaceId": 130, "playerCount": 9}, {"universeId": 14, "name": "Ad", "isSponsored": True}]}, 5]}
    return Site({
        GAMES: games, OMNI: found,
        "GET thumbnails.roblox.com/v1/games/multiget/thumbnails": {"data": [{"universeId": 13, "thumbnails": [{"state": "Completed", "imageUrl": PIC}]}]},
        "POST thumbnails.roblox.com/v1/batch": {"data": [{"targetId": 7, "state": "Completed", "imageUrl": PIC}]},
        "GET apis.roblox.com/universes/v1/places/130/universe": {"universeId": 13},
        "GET develop.roblox.com/v1/universes/13/places": {"data": [{"id": 130, "name": "Start"}]},
        "POST users.roblox.com/v1/usernames/users": lambda call: {"data": [{"id": 7}] if call.sent["usernames"] == ["jane"] else []},
        USER: {"id": 7, "name": "jane", "displayName": "J_ane", "created": "2020-01-02T12:00:00Z", "hasVerifiedBadge": True},
        "GET thumbnails.roblox.com/v1/users/avatar": {"data": [{"state": "Completed", "imageUrl": PIC}]},
        "GET friends.roblox.com/v1/users/7/followers/count": {"count": 12345},
        "GET apis.rovalra.com/v1/datacenters/list": [{"dataCenterIds": [369], "location": {"city": "Dallas", "country": "US"}}],
    })


def test_roblox_users(data):
    site = roblox()
    with drive(data, "roblox", site) as port:
        session, view = recover(port, site, "show-user", arguments={"username": "@jane"})
        assert "J_ane (@jane)" in says(view) and PIC in says(view)
        shown = facts(view)
        assert (shown["Followers"], shown["Account Created"], shown["Others"]) == ("12,345", "2020-01-02", "Verified")
        press(port, session, "Copy User ID")
        assert copied(port) == "7"
        press(port, session, "Open in Browser")
        assert opened(port) == ["https://www.roblox.com/users/7/profile"]
        assert "No User Found" in says(port.open("show-user", arguments={"username": "nobody"})[1])
        assert "No User Found" in says(port.open("show-user", arguments={"id": "../8"})[1])
        assert "Enter a username" in says(port.open("show-user")[1])
        assert "Copy Username" in offers(port.open("show-user", arguments={"id": "7"})[1])

        assert "Open Settings" in offers(port.open("get-my-account")[1])
        assert "jane" in says(port.open("get-my-account", preferences={"myUserId": "7"})[1])

        session, view = recover(port, site, "search-users", arguments={"startingQuery": "ja"})
        assert titles(view) == ["jane"] and extras(item(view, "jane")) == ["Verified"] and view["root"]["props"]["searchText"] == "ja"
        assert "(@jane)" in says(press(port, session, "View", "jane"))
        assert titles(back(port, session)) == ["jane"]
        assert "Type a user name" in says(port.search(session, ""))


def test_roblox_games(data):
    site = roblox()
    with drive(data, "roblox", site, effects=TRAY) as port:
        session, view = recover(port, site, "show-game", arguments={"placeId": "130"})
        shown = facts(view)
        assert (shown["Playing"], shown["Creator"], shown["Universe ID"], shown["Genre"]) == ("1,250 players", "Studio (Group)", "13", "Fun")
        press(port, session, "Play with Roblox")
        press(port, session, "Open in Roblox Studio")
        assert opened(port)[0] == "roblox://experiences/start?placeId=130" and "placeId:130" in opened(port)[1]
        assert "Added" in notice(press(port, session, "Add to Favourites"))
        assert failed(press(port, session, "Add to Favourites")), "only once"
        view = press(port, session, "View Places")
        assert titles(view) == ["Start"]
        assert "No Game Found" in says(port.open("show-game", arguments={"universeId": "404"})[1])
        assert "Enter a valid" in says(port.open("show-game", arguments={"placeId": "x"})[1])

        session, view = recover(port, site, "search-games", arguments={"startingQuery": "tower"})
        assert titles(view) == ["Tower"] and facts(view, "Tower")["Playing"] == "9 players"
        assert "Remove from Favourites" in offers(view, "Tower")
        press(port, session, "Remove from Favourites", "Tower")
        for game in ("13", "14", "404"):
            other, _ = port.open("show-game", arguments={"universeId": game}) if game != "404" else (None, None)
            if other:
                press(port, other, "Add to Favourites")
        session, view = recover(port, site, "favourite-games")
        assert titles(view) == ["Игра 13", "Игра 14"]
        assert titles(press(port, session, "Move Down", "Игра 13")) == ["Игра 14", "Игра 13"]
        assert titles(press(port, session, "Remove from Favourites", "Игра 14")) == ["Игра 13"]
        assert "No Favourites" in says(press(port, session, "Remove from Favourites", "Игра 13"))


def test_roblox_playing_game(data):
    logs, site = data / "logs", roblox()
    logs.mkdir()
    at = (datetime.now(timezone.utc) - timedelta(seconds=90)).strftime("%Y-%m-%dT%H:%M:%S.000Z")
    lines = ["[FLog::Output] ! Joining game 'x' place 130 at 10.1.2.3",
             "[FLog::GameJoinLoadTime] Report game_join_loadtime: placeid:130, userid:7, universeid:13,",
             "[FLog::Network] UDMUX Address = 128.116.1.2, Port = 5 | RCC Server Address = 10.1.2.3, Port = 6",
             "[DFLog::NetworkClient] Transport selection: DatacenterId=369 x",
             "[FLog::Network] serverId: 128.116.1.2|5"]
    with drive(data, "roblox", site, effects=TRAY, env={"TEZBAR_PORT_FIXTURE_ROBLOX_LOGS": str(logs)}) as port:
        session, view = port.open("playing-game")
        assert "Not in a Game" in says(view) and not site.calls
        press(port, session, "Favourite Games")
        assert host(port, "host.window.launchCommand")[0]["commandName"] == "favourite-games"
        (logs / "0.600_20260102_Player_AB_last.log").write_text("".join(f"{at},1.5,1a,6,Info {line}\n" for line in lines), encoding="utf-8")
        view = press(port, session, "Refresh")
        shown = facts(view)
        assert shown["Server Location (Datacenter)"] == "Dallas, US" and shown["Server IP"] == "128.116.1.2 (US-CENTRAL)"
        assert shown["Session Time"].startswith("1:3") and shown["Server Type"] == "Regular" and view["refreshMs"] == 1000
        count = len(site.calls)
        time.sleep(1.1)
        assert facts(port.refresh(session))["Session Time"] != shown["Session Time"] and len(site.calls) == count, "the clock needs no request"
        site.down = (503, "x")
        readable(press(port, session, "Refresh"))
        site.down = None
        assert "Игра 13" in says(press(port, session, "Refresh"))


def test_roblox_picture_and_counter(data):
    site = roblox()
    asset = "GET assetdelivery.roblox.com/v1/asset/"
    with drive(data, "roblox", site, effects=TRAY) as port:
        site.table[asset] = (200, b"\x89PNG\r\n\x1a\nxyz")
        session, view = port.open("show-image", arguments={"id": "55"})
        assert "data:image/png;base64," + base64.b64encode(b"\x89PNG\r\n\x1a\nxyz").decode() in says(view)
        for answer, said in [((200, b"<roblox xml"), "not a picture"), ((404, ""), "no asset"), ((403, ""), "everyone"), ((200, b"\x89PNG" + b"x" * 1_500_000), "too large"), (DROP, "")]:
            site.table[asset] = answer
            view = press(port, session, "Refresh")
            readable(view)
            assert said in says(view), says(view)
        assert "Enter the number" in says(port.open("show-image", arguments={"id": "x"})[1])

        port.open("favourite-game-players", error="Universe ID")
        _, reply = port.open("favourite-game-players", preferences={"gameId": "13"})
        assert reply["mode"] == "no-view" and trays(port)[-1]["title"] == "1.3K" and host(port, "host.background.retain")[0]["durable"] is True
        assert entries(port)[:4] == ["Игра 13", "View Game", "Play Game", "Edit Game"]
        click(port, "View Game")
        assert host(port, "host.window.launchCommand")[-1] == {"commandName": "show-game", "launchContext": {"universeId": 13}}
        click(port, "Play Game")
        assert opened(port)[-1] == "roblox://experiences/start?placeId=130"
        site.down = (503, "x")
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "⚠"
        click(port, "Remove This Item")
        assert host(port, "host.background.release") and host(port, "host.tray.remove")


# --- Tuya Smart ---------------------------------------------------------------------------------

CLOUD = "openapi.tuyaeu.com/v1.0/"
TUYA = {"accessId": "id-geheim3", "accessSecret": "secret-geheim4", "region": "https://openapi.tuyaeu.com", "temperatureUnit": "device"}
LOCAL_KEY = "lokal-geheim5678"
DEVICES = f"GET {CLOUD}iot-01/associated-users/devices"


def point(code, value):
    return {"code": code, "value": value}


class Home:
    """Tuya with a few devices. Every request has to carry a signature that fits."""

    def __init__(self):
        self.tokens, self.refusal = 0, None
        self.devices = [
            {"id": "lamp", "name": "Lamp", "online": True, "category": "dj", "local_key": LOCAL_KEY, "ip": "192.168.1.9",
             "status": [point("switch_led", False), point("bright_value_v2", 10)]},
            {"id": "strip", "name": "Strip", "online": True, "category": "cz", "status": [point("switch_1", True), point("switch_2", False)]},
            {"id": "door", "name": "Дверь", "online": True, "category": "ms", "status": [point("lock_motor_state", False), point("beep_volume", "low"), point("residual_electricity", 10)]},
            {"id": "air", "name": "Climate", "online": False, "category": "wsdcg", "status": [point("va_temperature", 215), point("va_humidity", 40)]},
        ]
        self.site = Site(self)
        self.orders = []
        self.obey = True

    def get(self, key, default):
        method, _, path = key.partition(" ")
        assert path.startswith(CLOUD), key
        return lambda call: self.answer(method, path[len(CLOUD):], call)

    def signed(self, method, path, call, token):
        query = "?" + "&".join(f"{name}={value}" for name, value in sorted(call.query.items())) if call.query else ""
        head = call.headers
        text = TUYA["accessId"] + token + head["t"] + head["nonce"] + "\n".join([method, hashlib.sha256(call.raw).hexdigest(), "", f"/v1.0/{path}{query}"])
        assert head["sign"] == hmac.new(TUYA["accessSecret"].encode(), text.encode(), "sha256").hexdigest().upper(), "wrong signature"
        assert head["client_id"] == TUYA["accessId"] and head["sign_method"] == "HMAC-SHA256" and head.get("access_token", "") == token

    def answer(self, method, path, call):
        ok = lambda result: {"success": True, "result": result}
        if path == "token":
            self.signed(method, path, call, "")
            self.tokens += 1
            return ok({"access_token": f"token-geheim{self.tokens}", "expire_time": 7200})
        self.signed(method, path, call, f"token-geheim{self.tokens}")
        if self.refusal:
            refusal = self.refusal(method, path) if callable(self.refusal) else self.refusal
            if refusal:
                return refusal if refusal is DROP else {"success": False, "code": refusal, "msg": "raw"}
        if path == "iot-01/associated-users/devices":
            # Two pages.
            first = "last_row_key" not in call.query
            return ok({"devices": self.devices[:2] if first else self.devices[2:], "has_more": first, "last_row_key": "next/1" if first else ""})
        if path == "devices/functions":
            return ok([{"devices": ["lamp"], "functions": [{"code": "bright_value_v2", "type": "Integer", "values": "{\"min\":10,\"max\":1000,\"step\":1}"}]},
                       {"devices": ["door"], "functions": [{"code": "beep_volume", "type": "Enum", "values": "{\"range\":[\"low\",\"mute\"]}"}]}])
        if path == "iot-03/device-categories":
            return ok([{"code": "dj", "name": "Light"}])
        device = next(d for d in self.devices if f"iot-03/devices/{d['id']}/commands" == path)
        [command] = call.sent["commands"]
        self.orders.append((device["id"], command["code"], command["value"]))
        if self.obey:
            next(p for p in device["status"] if p["code"] == command["code"])["value"] = command["value"]
        return ok(True)


SECRETS = [TUYA["accessId"], TUYA["accessSecret"], LOCAL_KEY, "token-geheim"]


def test_tuya_devices(data):
    home = Home()
    site = home.site
    own = {"preferences": TUYA}
    with drive(data, "tuya-smart", site, SECRETS, TRAY) as port:
        session, view = port.open("index")
        assert "Keys Missing" in says(view) and not site.calls
        press(port, session, "Open Settings")
        assert "Region Missing" in says(port.open("index", preferences={**TUYA, "region": "https://evil.example"})[1]) and not site.calls
        session, view = recover(port, site, "index", **own)
        assert sections(view) == ["Controls (2)", "Sensors (1)", "Locks (1)"]
        assert extras(item(view, "Climate")) == ["21.5°C · 40%", "Offline"] and extras(item(view, "Дверь"))[0] == "Low battery"
        assert "Light" in item(view, "Lamp")["keywords"] and extras(item(view, "Strip")) == ["1/2 on"]

        # On, once, and then what Tuya reports.
        view = press(port, session, "Turn On", "Lamp")
        assert home.orders == [("lamp", "switch_led", True)] and "On" in notice(view) and extras(item(view, "Lamp")) == ["On"]
        press(port, session, "Brightness: 50%", "Lamp")
        assert home.orders[-1] == ("lamp", "bright_value_v2", 505)
        home.obey = False
        view = press(port, session, "Turn Off", "Lamp")
        assert "still reported as On" in notice(view) and extras(item(view, "Lamp")) == ["On"], "no guess"
        home.obey = True

        # Without an answer or with an expired sign-in nothing is repeated.
        count = len(home.orders)
        for refusal, said in [(DROP, "may still have gone through"), (1010, "Nothing Sent"), (501, "error 501")]:
            home.refusal = lambda method, _, refusal=refusal: refusal if method == "POST" else None
            before = len(site.of(f"POST {CLOUD}iot-03/devices/lamp/commands"))
            reply = press(port, session, "Turn Off", "Lamp")
            assert failed(reply) and said in notice(reply), notice(reply)
            assert len(site.of(f"POST {CLOUD}iot-03/devices/lamp/commands")) == before + 1
        assert len(home.orders) == count
        home.refusal = None
        assert "Off" in notice(press(port, session, "Turn Off", "Lamp"))

        # A lock asks first.
        assert "lock" in refused(port, session, "Beep Volume: Muted", "Дверь")["message"] and home.orders[-1][0] == "lamp"
        press(port, session, "Beep Volume: Muted", "Дверь")
        assert home.orders[-1] == ("door", "beep_volume", "mute")

        view = press(port, session, "Show Controls", "Strip")
        assert titles(view) == ["Switch 1", "Switch 2"]
        press(port, session, "Turn On", "Switch 2")
        assert home.orders[-1] == ("strip", "switch_2", True)
        press(port, session, "Rename", "Switch 2")
        assert titles(press(port, session, "Save Name", name="Лампа")) == ["Switch 1", "Лампа"]
        back(port, session)
        view = choose(port, session, "offline")
        assert titles(view) == ["Climate"]
        view = press(port, session, "Show Details", "Climate")
        assert facts(view)["Temperature"] == "21.5°C" and facts(view)["Connection"] == "Offline"
        assert LOCAL_KEY not in json.dumps(saved(data, "devices")) and "192.168" not in json.dumps(saved(data, "devices"))


def test_tuya_without_a_plan(data):
    home = Home()
    own = {"preferences": TUYA}
    with drive(data, "tuya-smart", home.site, SECRETS, TRAY) as port:
        home.refusal = 28841105
        session, view = port.open("index", **own)
        assert "Not Authorized" in says(view) and "raw" not in says(view)
        home.refusal = None
        press(port, session, "Refresh")
        # An expired sign-in is renewed for reading.
        used = home.tokens
        home.refusal = lambda method, path: 1010 if home.tokens == used else None
        assert "Lamp" in titles(press(port, session, "Refresh")) and home.tokens == used + 1
        # Later the plan ends: the devices known before are still shown, with the reason.
        home.refusal = 1106
        view = press(port, session, "Refresh")
        assert "Showing Saved Devices" in titles(view) and "Lamp" in titles(view)
        reply = press(port, session, "Turn On", "Lamp")
        assert failed(reply) and "IoT Core" in notice(reply) and not home.orders


def test_tuya_words_and_menu(data):
    home = Home()
    own = {"preferences": TUYA}
    with drive(data, "tuya-smart", home.site, SECRETS, TRAY) as port:
        def tell(query, error=None, **more):
            _, reply = port.open("control-device", arguments={"query": query, **more}, error=error, **own)
            return reply and reply["message"]
        assert tell("turn on lamp") == "Lamp — Switch led: On" and home.orders == [("lamp", "switch_led", True)]
        assert "Off" in tell("strip", action="off", switchName="Switch 1") and home.orders[-1] == ("strip", "switch_1", False)
        for query, error in [("turn on garage", "no device called"), ("turn on strip", "Say which one"), ("turn on climate", "nothing that can be switched")]:
            tell(query, error)
        port.say["response"] = 0
        tell("mute door", "no device called")
        assert len(home.orders) == 2
        port.say["response"] = 1
        port.open("control-device", arguments={"query": "lamp"}, error="Tuya Keys Missing")

        session, _ = port.open("index", **own)
        press(port, session, "Pin Device", "Lamp")
        assert sections(press(port, session, "Pin Device", "Climate"))[0] == "Pinned (2)"
        _, reply = port.open("menubar", **own)
        assert reply["mode"] == "no-view" and trays(port)[-1]["title"] == "1/1"
        assert entries(port)[:4] == ["Switches", "Lamp · On", "Sensors", "Climate · 21.5°C · 40% · Offline"]
        count = len(trays(port))
        click(port, "Lamp · On")
        pump(port, count + 1)
        assert home.orders[-1] == ("lamp", "switch_led", False) and trays(port)[-1]["title"] == "0/1" and len(home.orders) == 3
        click(port, "Open Tuya Smart")
        assert host(port, "host.window.launchCommand")[-1]["commandName"] == "index"
    # After a restart of the app the keys are still there.
    with drive(data, "tuya-smart", home.site, SECRETS, TRAY) as port:
        port.request("background.activate", key="menubar", data={})
        pump(port, 1)
        assert trays(port)[-1]["title"] == "0/1"
        click(port, "Remove This Item")
        assert host(port, "host.tray.remove")


# --- TickTick -----------------------------------------------------------------------------------

TICK, TICK_TOKEN = "api.ticktick.com/open/v1/", "tp_geheim6"
KEY = {"preferences": {"apiToken": TICK_TOKEN}}


def day(ahead):
    return (datetime.now() + timedelta(days=ahead)).strftime("%Y-%m-%d")


def noon(ahead):
    at = (datetime.now().astimezone() + timedelta(days=ahead)).replace(hour=12, minute=0, second=0, microsecond=0)
    return at.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.000+0000")


class Tick:
    """The documented API of TickTick with a small account."""

    def __init__(self):
        self.projects = [{"id": "p1", "name": "Work", "color": "#FF0000", "viewMode": "kanban"}, {"id": "p2", "name": "Home", "groupId": "g1"}, {"id": "p3", "name": "Old", "closed": True}]
        self.tasks = [
            {"id": "a", "projectId": "p1", "title": "Отчёт & co", "content": "line *one*", "priority": 5, "dueDate": noon(0), "tags": ["work"], "status": 0},
            {"id": "b", "projectId": "p1", "title": "Late", "priority": 0, "dueDate": noon(-2), "status": 0},
            {"id": "c", "projectId": "p2", "title": "Plan", "priority": 3, "dueDate": noon(3), "tags": ["home", "work"], "status": 0,
             "items": [{"id": "i1", "title": "One", "status": 0, "sortOrder": 1}, {"id": "i2", "title": "Two", "status": 1, "sortOrder": 2}]},
            {"id": "d", "projectId": "inbox77", "title": "Loose", "status": 0},
            {"id": "e", "projectId": "p1", "title": "Done one", "status": 2},
        ]
        self.comments = [{"id": "k1", "title": "First", "createdTime": noon(-1)}]
        self.habits = {}
        self.archives, self.private, self.special = True, {}, {}
        self.site = Site(self)

    def get(self, key, default):
        method, _, path = key.partition(" ")
        if key in self.special:
            return self.special[key]
        assert path.startswith("api.ticktick.com/"), key
        return lambda call: self.answer(method, path.split("/")[1:], call)

    def task(self, project, key):
        return next((t for t in self.tasks if t["id"] == key and t["projectId"] == project), None)

    def answer(self, method, path, call):
        assert call.headers["authorization"] == f"Bearer {TICK_TOKEN}"
        if path[:2] == ["api", "v2"]:
            assert method == "GET", "changes use the documented addresses only"
            return self.private.get("/".join(path[2:]), (401, {"errorCode": "user_not_sign_on"}))
        assert path[:2] == ["open", "v1"], path
        kind, rest, sent = path[2], path[3:], call.sent
        if kind == "project":
            return self.project(method, rest, sent)
        if kind == "tag":
            return [{"name": "work"}, {"name": "empty"}]
        if kind == "habit":
            if rest == ["checkins"]:
                return [{"habitId": h, "checkins": [{"stamp": s, "value": v} for s, v in marks.items()]} for h, marks in self.habits.items()]
            if rest:
                self.habits.setdefault(rest[0], {})[sent["stamp"]] = sent["value"]
                return {}
            return [{"id": "h1", "name": "Read", "color": "#00FF00", "goal": 3}, {"id": "h2", "name": "Gone", "status": 1}]
        if kind == "focus":
            return {"id": "f1"} if method == "POST" else [{"id": "f0"}, {"id": "f9"}]
        assert kind == "task" and method == "POST", path
        if rest == ["move"]:
            [move] = sent
            self.task(move["fromProjectId"], move["taskId"])["projectId"] = move["toProjectId"]
            return [{"id": move["taskId"]}]
        if rest == ["completed"]:
            assert sent["startDate"] < sent["endDate"]
            return [t for t in self.tasks if t["status"] == 2]
        if rest == ["filter"]:
            return [t for t in self.tasks if t["id"] == "c"]
        if not rest:
            self.tasks.append({"status": 0, **sent, "id": f"new{len(self.tasks)}"})
            return self.tasks[-1]
        task = self.task(sent["projectId"], rest[0])
        if not task or sent["id"] != rest[0]:
            return 404, {}
        task.update(sent)
        return task

    def project(self, method, rest, sent):
        if not rest:
            if method == "GET":
                return self.projects
            self.projects.append({"id": f"p{len(self.projects) + 1}", **sent})
            return self.projects[-1]
        if rest == ["group"]:
            return [{"id": "g1", "name": "Private"}]
        if rest[1:] == ["data"]:
            key = "inbox77" if rest[0] == "inbox" else rest[0]
            return {"tasks": [t for t in self.tasks if t["projectId"] == key and t["status"] == 0]}
        if len(rest) == 1:
            project = next(p for p in self.projects if p["id"] == rest[0])
            if method == "DELETE":
                self.projects.remove(project)
            elif self.archives or "closed" not in sent:
                project.update(sent)
            return 200, ""
        task = self.task(rest[0], rest[2])
        if not task:
            return 404, {}
        if rest[3:] == ["complete"]:
            task["status"] = 2
            return 200, ""
        if rest[3:] == ["comments"]:
            return self.comments
        if rest[3:4] == ["comment"]:
            if method == "DELETE":
                self.comments = [c for c in self.comments if c["id"] != rest[4]]
                return 200, ""
            self.comments.append({"id": f"k{len(self.comments) + 1}", "title": sent["title"]})
            return self.comments[-1]
        if method == "DELETE":
            self.tasks.remove(task)
            return 200, ""
        return task

    def sent(self, path, method="POST"):
        return [call.sent for call in self.site.of(f"{method} {TICK}{path}")]


def test_ticktick_lists(data):
    tick = Tick()
    site = tick.site
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        session, view = port.open("today")
        assert "Token Missing" in says(view) and not site.calls
        press(port, session, "Open Settings")
        site.down = (401, {})
        assert "Not Accepted" in says(port.open("today", **KEY)[1])
        session, view = recover(port, site, "today", **KEY)
        row = item(view, "Отчёт & co")
        assert sections(view) == ["Today · 1 task"] and extras(row)[0] == "High" and extras(row)[2:] == ["#work", "Work"] and row["subtitle"] == "line *one*"
        press(port, session, "Copy Notes", "Отчёт & co")
        assert copied(port) == "line *one*"
        press(port, session, "Open in TickTick", "Отчёт & co")
        assert opened(port)[-1] == "https://ticktick.com/webapp/#p/p1/tasks/a"

        assert titles(port.open("inbox", **KEY)[1]) == ["Loose"]
        assert titles(port.open("overdue", **KEY)[1]) == ["Late"]
        view = port.open("next7days", **KEY)[1]
        assert titles(view) == ["Отчёт & co", "Plan"] and sections(view)[0] == "Today" and "1/2" in extras(item(view, "Plan"))
        view = port.open("eisenhower", **KEY)[1]
        matrix = [(n["props"]["title"], [c["props"]["title"] for c in n["children"]]) for n in nodes(view["root"]) if n["type"] == "List.Section"]
        assert matrix == [("Urgent & Important", ["Отчёт & co"]), ("Not Urgent & Important", ["Plan"]), ("Urgent & Not Important", ["Late"]), ("Not Urgent & Not Important", ["Loose"])]
        assert sections(port.open("tags", **KEY)[1]) == ["#empty · 0", "#home · 1", "#work · 2"]

        # One project fails: its tasks are missing, and the list says so.
        tick.special[f"GET {TICK}project/p2/data"] = (500, "x")
        view = port.open("next7days", **KEY)[1]
        assert titles(view) == ["1 project could not be read", "Отчёт & co"]
        tick.special.clear()

        session, view = port.open("search", **KEY)
        assert "Type a word" in says(view)
        count = len(site.calls)
        assert titles(port.search(session, "ОТЧ")) == ["Отчёт & co"] and titles(port.search(session, "home")) == ["Plan"]
        assert "No Results" in says(port.search(session, "zzz")) and len(site.calls) == count, "typing needs no request"

        session, view = recover(port, site, "completed", **KEY)
        assert titles(view) == ["Done one"]
        view = press(port, session, "Mark as Not Done", "Done one")
        assert "No Completed Tasks" in says(view) and tick.sent("task/e") == [{"status": 0, "id": "e", "projectId": "p1"}]


def test_ticktick_changes(data):
    tick = Tick()
    site = tick.site
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        session, _ = port.open("today", **KEY)
        done = f"POST {TICK}project/p1/task/a/complete"
        tick.special[done] = DROP
        reply = press(port, session, "Complete Task", "Отчёт & co")
        assert failed(reply) and "may still have gone through" in notice(reply) and len(site.of(done)) == 1, "not sent again"
        tick.special.clear()
        reply = press(port, session, "Complete Task", "Отчёт & co")
        assert "Task Completed" in notice(reply) and "All Done" in says(reply) and len(site.of(done)) == 2
        assert titles(press(port, session, "Undo “Отчёт & co”")) == ["Отчёт & co"]

        # A form sends what changed, and moves first.
        view = press(port, session, "Edit Task", "Отчёт & co")
        assert fields(view)["content"]["defaultValue"] == "line *one*" and options(view, "projectId") == {"inbox77": "Inbox", "p1": "Work", "p2": "Home"}
        same = {"title": "Отчёт & co", "content": "line *one*", "projectId": "p1", "priority": "5", "dueDate": day(0), "tags": "work"}
        assert errors(press(port, session, "Save Changes", **{**same, "title": " ", "dueDate": "soon"})) == {"title", "dueDate"}
        assert errors(press(port, session, "Save Changes", **{**same, "dueDate": None})) == {"dueDate"}
        assert "Nothing Changed" in notice(press(port, session, "Save Changes", **same))
        assert len(tick.sent("task/a")) == 1
        press(port, session, "Edit Task", "Отчёт & co")
        reply = press(port, session, "Save Changes", **{**same, "projectId": "p2", "priority": "1", "tags": "work, #new"})
        assert "Task Updated" in notice(reply) and "Home" in extras(item(reply, "Отчёт & co"))
        assert tick.sent("task/move") == [[{"fromProjectId": "p1", "toProjectId": "p2", "taskId": "a"}]]
        assert tick.sent("task/a")[-1] == {"id": "a", "projectId": "p2", "priority": 1, "tags": ["work", "new"]}

        gone = f"DELETE {TICK}project/p2/task/a"
        assert "Отчёт" in refused(port, session, "Delete Task", "Отчёт & co")["message"] and not site.of(gone)
        assert "Task Deleted" in notice(press(port, session, "Delete Task", "Отчёт & co")) and len(site.of(gone)) == 1


def test_ticktick_task_details(data):
    tick = Tick()
    site = tick.site
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        session, _ = port.open("next7days", **KEY)
        view = press(port, session, "View Task Details", "Plan")
        assert titles(view) == ["Plan", "Tags", "One", "Two", "First", "Add Comment from Clipboard", "Inbox", "Work"]
        assert sections(view)[1:3] == ["Checklist · 1/2", "Comments · 1"]
        # The checklist is read again before it is written.
        tick.tasks[2]["items"].append({"id": "i3", "title": "Three", "status": 0})
        view = press(port, session, "Mark Complete", "One")
        assert "Checklist · 2/3" in sections(view)
        assert [(i["id"], i["status"]) for i in tick.sent("task/c")[0]["items"]] == [("i1", 1), ("i2", 1), ("i3", 0)]

        assert failed(press(port, session, "Paste Clipboard as Comment", "Add Comment from Clipboard")) and not tick.sent("project/p2/task/c/comment")
        port.effects["host.clipboard.read"] = " Привет \n"
        tick.special[f"POST {TICK}project/p2/task/c/comment"] = DROP
        assert failed(press(port, session, "Paste Clipboard as Comment", "Add Comment from Clipboard"))
        assert "twice" in refused(port, session, "Paste Clipboard as Comment", "Add Comment from Clipboard")["message"]
        assert len(tick.sent("project/p2/task/c/comment")) == 1
        tick.special.clear()
        view = press(port, session, "Paste Clipboard as Comment", "Add Comment from Clipboard")
        assert "Привет" in titles(view) and tick.sent("project/p2/task/c/comment")[-1] == {"title": "Привет"}
        refused(port, session, "Delete Comment", "First")
        assert len(tick.comments) == 2 and "First" not in titles(press(port, session, "Delete Comment", "First"))

        view = press(port, session, "Move to Work", "Work")
        assert tick.sent("task/move") == [[{"fromProjectId": "p2", "toProjectId": "p1", "taskId": "c"}]] and "Work" in extras(item(view, "Plan"))
        view = press(port, session, "Complete Task", "Plan")
        assert titles(view) == ["Отчёт & co"] and len(site.of(f"POST {TICK}project/p1/task/c/complete")) == 1


def test_ticktick_new_tasks(data):
    tick = Tick()
    site = tick.site
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        session, view = recover(port, site, "quick-add", arguments={"title": "Buy milk"}, **KEY)
        assert fields(view)["title"]["defaultValue"] == "Buy milk" and fields(view)["projectId"]["defaultValue"] == "inbox77"
        given = {"title": "Молоко", "content": "2 l", "projectId": "inbox77", "priority": "3", "dueDate": day(1), "tags": "shop, home"}
        view = press(port, session, "Create Task", **{**given, "title": "", "dueDate": "2026-02-31"})
        assert errors(view) == {"title", "dueDate"} and fields(view)["content"]["defaultValue"] == "2 l"
        tick.special[f"POST {TICK}task"] = DROP
        reply = press(port, session, "Create Task", **given)
        assert failed(reply) and fields(reply)["title"]["defaultValue"] == "Молоко" and len(tick.sent("task")) == 1
        refused(port, session, "Create Task", **given)
        assert len(tick.sent("task")) == 1
        tick.special.clear()
        view = press(port, session, "Create Task", **given)
        body = tick.sent("task")[-1]
        assert "Task Added" in says(view) and body.pop("dueDate").startswith(day(1) + "T00:00:00")
        assert body == {"title": "Молоко", "content": "2 l", "projectId": "inbox77", "priority": 3, "tags": ["shop", "home"], "isAllDay": True}
        press(port, session, "Open in TickTick")
        assert opened(port)[-1].startswith("https://ticktick.com/webapp/#p/inbox77/tasks/new")
        assert fields(press(port, session, "Add Another Task"))["title"]["defaultValue"] == ""


def test_ticktick_projects(data):
    tick = Tick()
    site = tick.site
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        session, view = recover(port, site, "projects", **KEY)
        assert sections(view) == ["Projects", "Private"] and titles(view) == ["Work", "Home"] and extras(item(view, "Work")) == ["2"]
        assert titles(press(port, session, "Open Project", "Work")) == ["Отчёт & co", "Late"]
        press(port, session, "Complete Task", "Late")
        assert extras(item(back(port, session), "Work")) == ["1"], "the list below is up to date"

        session, view = recover(port, site, "manage-projects", **KEY)
        assert item(view, "Work")["subtitle"] == "kanban"
        press(port, session, "Create Project", "Work")
        assert errors(press(port, session, "Create Project", name="", color="red")) == {"name", "color"}
        assert "Garten" in titles(press(port, session, "Create Project", name="Garten", color=""))
        assert tick.sent("project") == [{"name": "Garten", "color": "#4A90E2"}]
        press(port, session, "Rename Project", "Garten")
        assert "Garden" in titles(press(port, session, "Rename Project", name="Garden"))
        refused(port, session, "Archive Project", "Garden")
        tick.archives = False
        reply = press(port, session, "Archive Project", "Garden")
        assert failed(reply) and "still open" in notice(reply), "no success without an effect"
        tick.archives = True
        assert "Garden" not in titles(press(port, session, "Archive Project", "Garden"))
        assert "Home" in refused(port, session, "Delete Project", "Home")["title"] and len(tick.projects) == 4
        assert "Home" not in titles(press(port, session, "Delete Project", "Home")) and len(site.of(f"DELETE {TICK}project/p2")) == 1


def test_ticktick_habits_profile_and_smart_lists(data):
    tick = Tick()
    site = tick.site
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        session, view = recover(port, site, "habits", **KEY)
        assert titles(view) == ["Read"] and extras(item(view, "Read")) == ["○○○○○○○"]
        view = press(port, session, "Check in Today", "Read")
        [check] = tick.sent("habit/h1/checkin")
        assert (check["stamp"], check["value"], check["goal"], check["status"]) == (int(day(0).replace("-", "")), 3, 3, 2)
        assert extras(item(view, "Read")) == ["○○○○○○●", "🔥 1"] and item(view, "Read")["subtitle"] == "Done today"
        assert extras(item(press(port, session, "Uncheck Today", "Read"), "Read")) == ["○○○○○○○"]

        assert "Not Available" in says(port.open("filters", **KEY)[1])
        view = port.open("profile", **KEY)[1]
        assert {"4 active tasks", "2 projects", "2 tags", "No account details"} <= set(titles(view))
        assert len([call for call in site.calls if "/api/v2/" in call.key]) < 8, "a refusal is remembered"

    # An account whose token opens these parts as well.
    tick = Tick()
    tick.private = {
        "batch/check/0": {"inboxId": "inbox77", "syncTaskBean": {"update": tick.tasks}, "projectProfiles": tick.projects, "tags": [{"name": "work"}],
                          "filters": [{"id": "f1", "name": "Важное", "rule": "{\"and\":[]}"}]},
        "user/profile": {"name": "Jane", "email": "jane@example.com", "pro": True}, "statistics/general": {"completedTasks": 1, "score": 1234, "level": 5},
    }
    with drive(data / "more", "ticktick-plus", tick.site, [TICK_TOKEN], TRAY) as port:
        session, view = port.open("filters", **KEY)
        assert titles(view) == ["Важное"]
        assert titles(press(port, session, "Open Smart List", "Важное")) == ["Plan"] and tick.sent("task/filter") == [{"rule": "{\"and\":[]}"}]
        view = port.open("profile", **KEY)[1]
        assert {"Jane", "4 active tasks", "1 smart list", "1 task completed", "Productivity score: 1,234"} <= set(titles(view))


def test_ticktick_timer(data):
    tick = Tick()
    site = tick.site
    store = data / "store" / "pomodoro" / "storage.json"

    def end_now():
        state = json.loads(store.read_text(encoding="utf-8"))
        state["ends"] = int(time.time() * 1000) - 1000
        store.write_text(json.dumps(state), encoding="utf-8")
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        session, view = port.open("pomodoro", **KEY)
        assert titles(view)[0] == "25:00" and "2 sessions in TickTick" in titles(view) and not view.get("refreshMs")
        view = press(port, session, "Start Pomodoro on This Task", "Plan")
        assert item(view, titles(view)[0])["subtitle"] == "🍅 Focus · Plan" and view["refreshMs"] == 1000
        count = len(site.calls)
        view = press(port, session, "Pause", titles(view)[0])
        assert "Paused" in extras(items(view)[0]) and not view["refreshMs"]
        press(port, session, "Resume", titles(view)[0])
        port.refresh(session)
        assert len(site.calls) == count, "the clock needs no request"

        end_now()
        reply = port.refresh(session)
        [focus] = tick.sent("focus")
        assert "Focus Session Done" in notice(reply) and (focus["type"], focus["taskId"], focus["duration"]) == (0, "c", 1500)
        assert "Short Break" in items(reply)[0]["subtitle"] and "Saved in TickTick" in extras(items(reply)[0])
        port.refresh(session)
        assert len(tick.sent("focus")) == 1, "saved once"
        end_now()
        reply = port.refresh(session)
        assert "Break Over" in notice(reply) and titles(reply)[0] == "25:00"

        # TickTick does not answer: say so, and do not send it again.
        press(port, session, "Start Focus Session", "25:00")
        end_now()
        tick.special[f"POST {TICK}focus"] = DROP
        reply = port.refresh(session)
        assert "not saved" in notice(reply) and "Not saved in TickTick" in extras(items(reply)[0]) and len(tick.sent("focus")) == 2
        view = press(port, session, "Skip Phase", titles(reply)[0])
        assert titles(view)[0] == "25:00" and "Session 3" in extras(items(view)[0])
        view = press(port, session, "Reset Timer", "25:00")
        assert "Session 1" in extras(items(view)[0]) and len(tick.sent("focus")) == 2

        # Without a network the timer still works.
        site.down = (503, "x")
        view = press(port, session, "Refresh", "25:00")
        assert "Tasks could not be read" in titles(view) and press(port, session, "Start", "☕ Short Break — 5 min")["refreshMs"] == 1000


def test_ticktick_alerts_and_menu(data):
    tick = Tick()
    site = tick.site
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        port.open("background-check", error="API Token Missing")
        off = {"preferences": {**KEY["preferences"], "enableAlerts": False}}
        assert "turned off" in port.open("background-check", **off)[1]["message"] and not site.calls
        assert port.open("background-check", **KEY)[1]["message"] == "1 overdue task, 1 urgent task"
        only = {"preferences": {**KEY["preferences"], "alertOverdue": False}}
        assert port.open("background-check", **only)[1]["message"] == "1 urgent task"
        # The messages wait for the next window and are shown once.
        said = notice(port.open("inbox", **KEY)[1])
        assert "1 overdue task: Late" in said and "1 urgent task: Отчёт & co" in said
        assert not notice(port.open("inbox", **KEY)[1])

        _, reply = port.open("menu-bar", **KEY)
        assert reply["mode"] == "no-view" and trays(port)[-1]["title"] == "🔴 1 urgent"
        assert entries(port)[0] == "1 high-priority task" and {"Today", "Inbox", "Quick Add", "Pomodoro"} <= set(entries(port))
        click(port, "Quick Add")
        assert host(port, "host.window.launchCommand")[-1]["commandName"] == "quick-add"
        click(port, "Open TickTick Web")
        assert opened(port)[-1] == "https://ticktick.com/webapp"
        count = len(trays(port))
        session, _ = port.open("pomodoro", **KEY)
        press(port, session, "Start Focus Session", "25:00")
        pump(port, count + 1)
        assert trays(port)[-1]["title"].startswith("🍅 ")
    with drive(data, "ticktick-plus", site, [TICK_TOKEN], TRAY) as port:
        port.request("background.activate", key="menu-bar", data={})
        pump(port, 1)
        assert trays(port)[-1]["title"].startswith("🍅 "), "the timer goes on after a restart"

        port.say["response"] = 0
        port.open("logout", **KEY)
        assert len(asked(port)) == 1 and saved(data, "pomodoro") and not host(port, "host.tray.remove")
        port.say["response"] = 1
        _, reply = port.open("logout", **KEY)
        assert "delete the API token" in reply["message"] and host(port, "host.settings.open") and host(port, "host.tray.remove")
        assert saved(data, "pomodoro") == {} and saved(data, "alerts") == {}


if __name__ == "__main__":
    run(globals())
