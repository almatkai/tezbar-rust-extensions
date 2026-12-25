"""Protocol tests for the web-01 lane. Run through tools/remote.py.

Every request goes to a local server and every link, copy, paste and question to this file, so
nothing here can reach an account, a browser or the clipboard.
"""
from contextlib import contextmanager
import json
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "д" * 5000


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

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
    host = {name: True for name in ["host.shell.open", "host.shell.reveal", "host.clipboard.write", "host.clipboard.pasteText",
                                    "host.settings.open", "host.tray.set", "host.tray.remove"]}
    host |= {"host.background.retain": {"retained": True}, "host.background.release": {"retained": False},
             "host.dialog.confirm": lambda _: dict(say)}
    with web(site or Site()) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        replies, inner = [], port.request

        def request(method, **params):
            replies.append(inner(method, **params))
            return replies[-1]
        port.say, port.request = say, request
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


def press(port, session, view, title, at=None, kind="List.Item", **values):
    return port.act(session, action(view, title, at and row(view, at, kind)), **values)


def offered(view, at):
    """The titles of the actions of a row."""
    ids = row(view, at)["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def choose(port, session, view, value):
    """Another choice in the menu beside the search field."""
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    """What the app tells the user besides the view."""
    said = [effect.get("title") or "" for effect in reply.get("effects") or []]
    return " ".join([*said, reply.get("message") or ""]).strip()


def failed(reply):
    assert any(effect.get("style") == "failure" for effect in reply.get("effects") or []), reply.get("effects")
    return notice(reply)


def extras(item):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in item.get("accessories") or []]


def part(view, title=None):
    """The view, or its row called `title`."""
    root = view["root"]
    return next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == title) if title else root


def facts(view, title=None):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(part(view, title)) if n["type"].endswith("Metadata.Label")}


def links(view, title=None):
    return {n["props"]["title"]: n["props"]["target"] for n in nodes(part(view, title)) if n["type"].endswith("Metadata.Link")}


def tags(view, title=None):
    return {n["props"]["title"]: [c["props"]["text"] for c in n["children"]] for n in nodes(part(view, title)) if n["type"].endswith("Metadata.TagList")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def told(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params.get("target") or params["url"] for params in told(port, "host.shell.open")]


def copied(port):
    return told(port, "host.clipboard.write")[-1]["text"]


def pasted(port):
    return told(port, "host.clipboard.pasteText")[-1]["text"]


def fails_then_recovers(port, site, command, type_text=None, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
            view = port.search(session, type_text) if type_text else view
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
        assert not type_text or view["root"]["props"]["searchText"] == type_text, "the search field stays"
    site.down = None
    return session, press(port, session, view, "Refresh")


def wait(port, session, done):
    """Asks for the screen again until background work has finished."""
    until = time.time() + 25
    while time.time() < until:
        view = port.refresh(session)
        if view.get("root") and done(view):
            return view
        time.sleep(0.1)
    raise AssertionError(f"Still waiting: {json.dumps(view, ensure_ascii=False)[:800]}")


# --- small commands ---------------------------------------------------------------------------

def test_roll_d20(data):
    with drive(data, "roll-d20") as port:
        seen = {int(re.search(r"(\d+)$", notice(port.open("index")[1]))[1]) for _ in range(60)}
        assert seen <= set(range(1, 21)) and len(seen) > 8, seen


def test_cuid_generator(data):
    with drive(data, "cuid-generator") as port:
        ids = []
        for _ in range(3):
            _, reply = port.open("generate")
            ids.append(copied(port))
            assert ids[-1] in notice(reply)
        assert all(re.fullmatch(r"c[0-9a-z]{24}", one) for one in ids) and len(set(ids)) == 3, ids
        assert len(told(port, "host.clipboard.write")) == 3


def test_masked_link_generator(data):
    with drive(data, "masked-link-generator") as port:
        port.open("index", arguments={"name": "Привет 🎉", "url": "https://пример.example/a?b=(1)"})
        assert copied(port) == "[Привет 🎉](<https://пример.example/a?b=(1)>)"
        for bad in ["", "no address", "https://", LONG]:
            port.open("index", arguments={"name": "x", "url": bad}, error="Invalid URL")
        assert len(port.calls) == 1


def test_random_us_phone_number(data):
    with drive(data, "random-us-phone-number") as port:
        _, reply = port.open("index")
        assert re.fullmatch(r"[2-9]\d\d[2-9]\d{6}", copied(port)) and copied(port) in notice(reply)
        port.open("index", preferences={"includeAreaCode": True, "defaultAction": "paste"})
        assert re.fullmatch(r"\+1[2-9]\d\d[2-9]\d{6}", pasted(port))
        assert len(port.calls) == 2


def test_random_color(data):
    with drive(data, "random-color") as port:
        _, reply = port.open("random-color")
        assert re.fullmatch(r"#[0-9a-f]{6}", copied(port)) and copied(port) in notice(reply)
        port.open("random-color", preferences={"primaryAction": "paste"})
        assert re.fullmatch(r"#[0-9a-f]{6}", pasted(port)) and len(port.calls) == 2

        session, view = port.open("select-color")
        colors = titles(view, "Grid.Item")
        assert len(colors) == 10 and items(view, "Grid.Item")[0]["content"] == {"color": colors[0]}
        press(port, session, view, "Copy to Clipboard", colors[3], "Grid.Item")
        press(port, session, view, "Paste to Current App", colors[4], "Grid.Item")
        assert (copied(port), pasted(port)) == (colors[3], colors[4])
        view = press(port, session, view, "New Colors")
        assert titles(view, "Grid.Item") != colors
        view = choose(port, session, view, "saturated")
        assert "coming soon" in notice(view)
        _, view = port.open("select-color")
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "saturated", "the choice is remembered"


def test_random_text_picker(data):
    with drive(data, "random-text-picker") as port:
        session, view = port.open("index")
        assert "Empty" in says(view)

        def add(text):
            view = port.search(session, text)
            return press(port, session, view, "Add Item to List")
        assert not titles(add("   "))
        for text in ["b", "Анна", "🎉", "a", "b"]:
            view = add(text)
            assert view["root"]["props"]["searchText"] == "" and text in notice(view)
        assert titles(view) == ["b", "Анна", "🎉", "a", "b"]
        view = press(port, session, view, "Sort Alphabetically")
        assert titles(view) == ["a", "b", "b", "Анна", "🎉"]
        view = press(port, session, view, "Shuffle")
        assert sorted(titles(view)) == sorted(["a", "b", "b", "Анна", "🎉"])
        view = press(port, session, view, "Delete Item", "b")
        assert "b" not in titles(view) and len(titles(view)) == 3

        port.say["response"] = 0
        view = press(port, session, view, "Randomize!")
        winner = re.fullmatch("The winner is: (.+)!", told(port, "host.dialog.confirm")[-1]["title"])[1]
        assert winner in titles(view) and len(titles(view)) == 3 and winner in notice(view)
        port.say["response"] = 1
        view = press(port, session, view, "Randomize!")
        winner = re.fullmatch("The winner is: (.+)!", told(port, "host.dialog.confirm")[-1]["title"])[1]
        assert winner not in titles(view) and len(titles(view)) == 2

        port.say["response"] = 0
        press(port, session, view, "Delete All Items")
        port.say["response"] = 1
        view = press(port, session, view, "Delete All Items")
        assert "Empty" in says(view)
        assert len(titles(add(LONG))[0]) > 100


# --- ray-clicker ------------------------------------------------------------------------------

def saved_game(data, **parts):
    file = data / "ray-clicker-state" / "storage.json"
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(json.dumps({"lastUpdate": int(time.time() * 1000), **parts}), encoding="utf-8")
    return file


def points(view):
    return next(i["title"] for i in items(view) if i["id"] == "click")


def test_ray_clicker_play(data):
    with drive(data, "ray-clicker") as port:
        session, view = port.open("index")
        assert points(view) == "0 points" and "Home Row Novice (Lv. 0)" in titles(view)
        view = press(port, session, view, "Buy Home Row Novice")
        assert "Not enough points" in failed(view)
        for _ in range(9):
            view = press(port, session, view, "Click to Earn")
        assert points(view) == "9 points" and "+1.0 points" in notice(view)
        view = press(port, session, view, "Click to Earn")
        assert points(view) == "11 points" and "Combo x2" in notice(view), "the tenth quick click counts twice"
        view = press(port, session, view, "Buy Home Row Novice")
        assert points(view) == "1 points" and "Home Row Novice (Lv. 1)" in titles(view)
        view = press(port, session, view, "Show Idle Upgrades")
        assert "Basic Script (Lv. 0)" in titles(view)
        view = choose(port, session, view, "efficiency")
        assert "Lucky Commands (Lv. 0)" in titles(view)
        view = press(port, session, view, "Prestige Now")
        assert "Not enough to prestige" in failed(view) and not told(port, "host.dialog.confirm")
        port.dispose(session)
    with drive(data, "ray-clicker") as port:
        session, view = port.open("index")
        assert points(view) == "1 points" and "Home Row Novice (Lv. 1)" in titles(view), "the game is kept"


def test_ray_clicker_income_and_time_away(data):
    hour = 3_600_000
    saved_game(data, lastUpdate=int(time.time() * 1000) - 13 * hour, upgrades={"cronJobArmy": 2}, idleRate=30.0)
    with drive(data, "ray-clicker") as port:
        session, view = port.open("index")
        # 13 hours at 30 per second, of which half counts.
        assert points(view) == "702.0K points" and "AFK IRL" in notice(view)
        time.sleep(1.2)
        view = port.refresh(session)
        assert view["mode"] == "view" and "30/sec" in row(view, "Idle Income")["subtitle"]
        view = press(port, session, view, "Show Stats")
        assert "AFK IRL" in titles(view) and row(view, "Points Per Second")["subtitle"] == "30"
        view = press(port, session, view, "Show Why Unlocked", "AFK IRL")
        assert "12 hours" in notice(view)
        assert points(back(port, session, view)).endswith("K points")


def test_ray_clicker_prestige(data):
    prestige = {"level": 4, "totalEarned": 8_000_000, "prestigePoints": 10, "lifetimeEarned": 9e6, "upgrades": {}}
    saved_game(data, currency=12_345.0, upgrades={"homeRowNovice": 10}, milestoneBonuses={"homeRowNovice": 2}, prestige=prestige)
    with drive(data, "ray-clicker") as port:
        session, view = port.open("index")
        view = press(port, session, view, "Prestige Upgrades")
        assert row(view, "Estimated PP if Prestiged Now")["subtitle"] == "4 PP"
        assert "Unlocks at Prestige 5" in extras(row(view, "Bulk Buyer Pro"))
        port.say["response"] = 0
        view = press(port, session, view, "Prestige Now")
        assert "Prestige Level: 4" in titles(view)
        port.say["response"] = 1
        view = press(port, session, view, "Prestige Now")
        assert "Prestige Level: 5" in titles(view) and row(view, "Prestige Level: 5")["subtitle"] == "Prestige Points: 14"
        view = press(port, session, view, "Purchase Upgrade", "Bulk Buyer Pro")
        assert row(view, "Prestige Level: 5")["subtitle"] == "Prestige Points: 4"
        view = choose(port, session, view, "efficiency")
        assert "Frugal Shopper" in titles(view) and "Bulk Buyer Pro" not in titles(view)
        view = back(port, session, view)
        assert points(view) == "0 points" and "Buy Max" in offered(view, "Home Row Novice (Lv. 0)")

        port.say["response"] = 0
        view = press(port, session, view, "Reset Game")
        assert "Buy Max" in offered(view, "Home Row Novice (Lv. 0)")
        port.say["response"] = 1
        view = press(port, session, view, "Reset Game")
        assert "Buy Max" not in offered(view, "Home Row Novice (Lv. 0)")
        assert "off" in notice(press(port, session, view, "Toggle Lucky Toasts"))


def test_ray_clicker_leaves_a_damaged_game_alone(data):
    file = saved_game(data, upgrades="Ж")
    before = file.read_bytes()
    with drive(data, "ray-clicker") as port:
        session, view = port.open("index")
        assert "Cannot Be Read" in says(view)
        port.refresh(session)
        port.dispose(session)
        assert file.read_bytes() == before
        saved_game(data, currency=5.0)
        session, view = port.open("index")
        assert points(view) == "5 points"


# --- no-as-a-service --------------------------------------------------------------------------

def test_no_as_a_service(data):
    reasons = iter(["Нет 🎉, *never*", "Second", "Third"])
    site = Site({"GET naas.isalman.dev/no": lambda *_: {"reason": next(reasons)}})
    with drive(data, "no-as-a-service", site) as port:
        site.down = (503, "<h1>")
        session, view = port.open("random-no")
        assert "Could not fetch" in says(view) and "HTTP 503" in says(view)
        for down, words in [((200, "x"), "not valid JSON"), ((200, {}), "without a reason")]:
            site.down = down
            view = press(port, session, view, "Get Another No")
            assert words in says(view)
        site.down = None
        view = press(port, session, view, "Get Another No")
        assert "Нет 🎉, *never*" in says(view)
        press(port, session, view, "Copy Reason")
        press(port, session, view, "Paste Reason")
        assert copied(port) == pasted(port) == "Нет 🎉, *never*"
        site.down = (429, {}, {"Retry-After": "60"})
        view = press(port, session, view, "Get Another No")
        assert "limits" in failed(view) and "Нет" in says(view), "the reason stays"
        site.down = None
        assert "Second" in says(press(port, session, view, "Get Another No"))


# --- plausible-analytics ----------------------------------------------------------------------

PLAUSIBLE_KEY = "plausible-secret-key"


def plausible(query, _, headers):
    if headers.get("authorization") != f"Bearer {PLAUSIBLE_KEY}" or query["site_id"] not in ("a.example", "пример.рф"):
        return 401, {"error": "Invalid API key or site ID"}
    numbers = {"visitors": 1234, "pageviews": 5678, "bounce_rate": 41, "visit_duration": 95, "visits": None}
    return {"results": {name: {"value": numbers[name]} for name in query["metrics"].split(",")}}


def test_plausible_analytics(data):
    site = Site({"GET plausible.io/api/v1/stats/aggregate": plausible, "GET stats.example/api/v1/stats/aggregate": plausible})
    with drive(data, "plausible-analytics", site, [PLAUSIBLE_KEY]) as port:
        session, view = port.open("index")
        assert "API Key Needed" in says(view)
        press(port, session, view, "Open Settings")
        assert told(port, "host.settings.open")

        key = {"apiKey": PLAUSIBLE_KEY}
        session, view = port.open("index", preferences=key)
        assert titles(view) == ["Add Website from Plausible"]
        view = press(port, session, view, "Add Website")
        for bad, words in [("", "required"), ("a b", "Only letters"), ("other.example", "does not know"), (LONG, "Only letters")]:
            view = press(port, session, view, "Add Website", domain=bad)
            assert words in failed(view) and words in fields(view)["domain"]["error"] and fields(view)["domain"]["defaultValue"] == bad
        view = press(port, session, view, "Add Website", domain=" a.example ")
        assert "added" in notice(view) and titles(view)[0] == "a.example"
        assert facts(view, "a.example") == {"Unique visitors": "1,234", "Pageviews": "5,678", "Bounce rate": "41%", "Visit duration": "95s", "Visits/Sessions": "No data"}
        view = press(port, session, view, "Add Website")
        view = press(port, session, view, "Add Website", domain="пример.рф")
        press(port, session, view, "Show in Plausible", "пример.рф")
        assert unquote(opened(port)[-1]) == "https://plausible.io/пример.рф"

        site.down = (503, "<h1>")
        view = press(port, session, view, "Refresh")
        assert "HTTP 503" in json.dumps(view) and "<h1>" not in json.dumps(view) and len(titles(view)) == 3
        site.down = None
        view = press(port, session, view, "Refresh")
        assert facts(view, "a.example")["Pageviews"] == "5,678"
        view = press(port, session, view, "Remove a.example")
        assert titles(view)[:-1] == ["пример.рф"]
        port.open("index", preferences={**key, "hostedDomain": "https://stats.example/"})
        assert site.sent("stats.example")
        _, view = port.open("index", preferences={**key, "hostedDomain": "nonsense"})
        assert "Address Not Valid" in says(view)


# --- quip -------------------------------------------------------------------------------------

QUIP_TOKEN = "quip-secret-token"
PNG = bytes([0x89]) + b"PNG picture"


def guarded(answer):
    def check(query, body, headers):
        if headers.get("authorization") != f"Bearer {QUIP_TOKEN}":
            return 401, {"error": "bad"}
        return answer(query) if callable(answer) else answer
    return check


def test_quip(data):
    thread = {"thread": {"id": "Doc1", "title": "План 🎉", "link": "https://quip.com/Doc1", "updated_usec": (time.time() - 7200) * 1e6}}
    html = "<h1>План</h1><p>Hello <b>world</b></p><img src='/blob/Doc1/pic'><img src='/blob/Doc1/gone'><script>bad()</script>"
    site = Site({"GET platform.quip.com/1/threads/search": guarded(lambda query: [thread, {"thread": None}] if query["query"] == "план" else []),
                 "GET platform.quip.com/2/threads/Doc1/html": guarded({"html": html}),
                 "GET platform.quip.com/1/blob/Doc1/pic": guarded((200, PNG))})
    with drive(data, "quip", site, [QUIP_TOKEN]) as port:
        _, view = port.open("search")
        assert "Token Needed" in says(view)
        key = {"personalAccessToken": QUIP_TOKEN}
        session, view = port.open("search", preferences=key)
        assert "Search Quip" in says(view) and not site.calls
        port.dispose(session)
        session, view = fails_then_recovers(port, site, "search", "план", preferences=key)
        assert titles(view) == ["План 🎉"] and extras(row(view, "План 🎉")) == ["2 hours ago"]
        assert site.calls[-1][1] == {"query": "план", "only_match_titles": "true"}
        press(port, session, view, "Open in Browser", "План 🎉")
        press(port, session, view, "Copy Link to Clipboard", "План 🎉")
        assert opened(port)[-1] == copied(port) == "https://quip.com/Doc1"
        view = press(port, session, view, "Preview Document", "План 🎉")
        assert "План" in says(view) and "**world**" in says(view) and "bad()" not in says(view)
        assert "data:image/png;base64," in says(view) and "gone" not in says(view)
        view = back(port, session, view)
        assert "No Documents Found" in says(port.search(session, LONG))
        site.down = (401, {"error": QUIP_TOKEN})
        view = port.search(session, "x")
        assert "Not Signed In" in says(view)
        press(port, session, view, "Open Settings")
        site.down = None
        port.search(session, "план")
        port.dispose(session)
        _, view = port.open("search", preferences={**key, "onlyMatchTitles": False})
        assert titles(view) == ["План 🎉"], "the last results are shown at first"


# --- web3-profile -----------------------------------------------------------------------------

VITALIK = "d8da6bf26964af9d7eed9e03e53415d37aa96045"


def word(number):
    return number.to_bytes(32, "big")


def packed(raw):
    """Bytes as the only value a contract returns."""
    return word(32) + word(len(raw)) + raw + bytes(-len(raw) % 32)


class Chain:
    """An Ethereum server that knows one name."""

    texts = {"description": "Привет 🎉", "url": "vitalik.example", "com.twitter": "@Vitalik", "com.github": "https://github.com/vbuterin/", "keywords": "eth, math",
             "avatar": "ipfs://QmPicture"}

    def __init__(self):
        self.down = False

    def __call__(self, _query, sent, _headers):
        if self.down:
            return 503, "<h1>down</h1>"
        if sent["method"] == "eth_getBalance":
            return {"result": hex(1_500_000_000_000_000_000)}
        raw = bytes.fromhex(sent["params"][0]["data"][2:])
        args = raw[4:]

        def part(slot):
            at = int.from_bytes(args[slot * 32:slot * 32 + 32], "big")
            return args[at + 32:at + 32 + int.from_bytes(args[at:at + 32], "big")]
        name, asked = part(0), part(1)
        if not name.startswith(b"\x07vitalik\x03eth"):
            return {"error": {"code": 3, "message": "reverted", "data": "0x77209fe8" + word(0).hex()}}
        kind, rest = asked[:4].hex(), asked[4:]
        if kind == "59d1d43c":
            size = int.from_bytes(rest[64:96], "big")
            answer = packed(self.texts.get(rest[96:96 + size].decode(), "").encode())
        elif kind == "3b3b57de":
            answer = bytes(12) + bytes.fromhex(VITALIK)
        else:
            answer = packed(bytes.fromhex(VITALIK) if int.from_bytes(rest[32:64], "big") > 2**31 else b"")
        return {"result": "0x" + (word(64) + word(0) + word(len(answer)) + answer).hex()}


def test_web3_profile(data):
    def index(_query, sent, _headers):
        names = {"vitalik": ["vitalikbuterin.eth", "vitalik.eth"], "привет": ["привет-мир.eth"]}.get(sent["variables"]["name"], [])
        unowned = [{"name": "vitalik-gone.eth", "owner": {"id": "0x" + "0" * 40}}]
        return {"data": {"domains": [{"name": name, "owner": {"id": "0x1"}} for name in names] + unowned}}
    chain = Chain()
    site = Site({"POST api.thegraph.com/subgraphs/name/ensdomains/ens": index, "POST ethereum-rpc.publicnode.com/": chain})
    with drive(data, "web3-profile", site) as port:
        session, view = port.open("search-web3-profile")
        assert "Search for ENS name" in says(view)
        assert "at least 3" in says(port.search(session, "vi")) and not site.calls
        port.dispose(session)
        session, view = fails_then_recovers(port, site, "search-web3-profile", "Vitalik")
        assert titles(view) == ["vitalik.eth", "vitalikbuterin.eth"]
        assert titles(port.search(session, "привет")) == ["привет-мир.eth"]
        assert "No results" in says(port.search(session, "🎉🎉🎉")) and "No results" in says(port.search(session, LONG[:400]))
        view = port.search(session, "vitalik")

        chain.down = True
        view = press(port, session, view, "Show Profile", "vitalik.eth")
        assert "HTTP 503" in says(view)
        chain.down = False
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["ENS Profile", "Wallet"]
        assert facts(view, "ENS Profile")["Description"] == "Привет 🎉" and tags(view, "ENS Profile")["Keywords"] == ["eth", "math"]
        assert links(view, "ENS Profile") == {"URL": "https://vitalik.example/", "GitHub": "https://github.com/vbuterin", "Twitter": "https://twitter.com/Vitalik"}
        assert "https://ipfs.io/ipfs/QmPicture" in json.dumps(view)
        wallet = facts(view, "Wallet")
        checksum = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"
        assert wallet["Ethereum"] == wallet["Base"] == checksum and "Bitcoin" not in wallet and wallet["Ethereum Balance"] == "1.50 ETH"
        press(port, session, view, "Copy Address")
        press(port, session, view, "Open on Etherscan")
        assert copied(port) == checksum and opened(port)[-1] == f"https://etherscan.io/address/{checksum}"
        assert titles(back(port, session, view)) == ["vitalik.eth", "vitalikbuterin.eth"]


# --- leetcode ---------------------------------------------------------------------------------

def problem(number, title, difficulty="Easy", paid=False, **parts):
    slug = title.lower().replace(" ", "-")
    stats = json.dumps({"totalAccepted": "1M", "totalSubmission": "2M", "acRate": "50.0%"})
    return {"questionFrontendId": str(number), "title": title, "titleSlug": slug, "difficulty": difficulty, "isPaidOnly": paid, "stats": stats, **parts}


TWO_SUM = problem(1, "Two Sum", likes=12345, dislikes=6, content="<p>Find <code>x</code>, n &lt; 10<sup>4</sup></p>", topicTags=[{"name": "Array"}],
                  codeSnippets=[{"lang": "C++", "langSlug": "cpp", "code": "class Solution {};"}, {"lang": "Rust", "langSlug": "rust", "code": "impl Solution {}"}])
HARD = problem(4, "Hard One", "Hard", content="<p>Сложно</p>", topicTags=[], codeSnippets=[])
PAID = problem(9, "Paid One", "Medium", True, content=None, topicTags=[], codeSnippets=None)


class LeetCode:
    """The GraphQL service with a few problems and one user."""

    def __init__(self):
        self.solved, self.asked, self.total = [], [], 45

    def __call__(self, _query, sent, headers):
        query, given = sent["query"], sent["variables"]
        assert headers["referer"] == "https://leetcode.com/"
        self.asked.append((query, given))
        if "problemsetPanelQuestionList" in query:
            found = [{"questionFrontendId": "1", "title": "Two Sum", "titleSlug": "two-sum", "difficulty": "EASY", "paidOnly": False, "acRate": 0.5678}]
            return {"data": {"list": {"questions": found if given["searchKeyword"] == "two" else [], "hasMore": False}}}
        if "list: questionList" in query:
            filters = given["filters"]
            if filters.get("premiumOnly"):
                return {"data": {"list": {"total": 1, "data": [PAID]}}}
            known = [HARD, PAID] if filters.get("difficulty") == "HARD" else [] if "tags" in filters else [
                TWO_SUM, HARD, PAID] + [problem(100 + n, f"Problem {n}") for n in range(self.total - 3)]
            page = known[given["skip"]:given["skip"] + given["limit"]]
            return {"data": {"list": {"total": len(known), "data": page}}}
        if "matchedUser" in query:
            if given["username"] != "анна":
                return {"errors": [{"message": "That user does not exist."}], "data": {"matchedUser": None}}
            solved = [{"difficulty": d, "count": n, "submissions": n * 2} for d, n in [("All", 1500), ("Easy", 1000), ("Medium", 400), ("Hard", 100)]]
            user = {"username": "анна", "githubUrl": "https://github.com/anna", "twitterUrl": None, "linkedinUrl": None, "badges": [{"displayName": "Knight"}],
                    "profile": {"realName": "Анна 🎉", "userAvatar": "https://assets.leetcode.com/a.png", "aboutMe": "", "countryName": "Kazakhstan", "company": None,
                                "school": "KBTU", "ranking": 12345, "reputation": 7},
                    "submitStats": {"acSubmissionNum": solved, "totalSubmissionNum": [{"difficulty": "All", "count": 1600, "submissions": 6000}]},
                    "userCalendar": {"streak": 12, "totalActiveDays": 80}}
            recent = [{"id": "5", "title": "Two Sum", "titleSlug": "two-sum", "timestamp": "1700000000"}]
            return {"data": {"matchedUser": user, "userContestRanking": None, "recentAcSubmissionList": recent}}
        if "q0:" in query:
            return {"data": {"q0": {"difficulty": "Easy"}}}
        if "daily:" in query:
            return {"data": {"daily": {"date": "2026-01-02", "problem": TWO_SUM}, "recentAcSubmissionList": self.solved}}
        return {"data": {"problem": {"two-sum": TWO_SUM, "hard-one": HARD, "paid-one": PAID}.get(given["titleSlug"])}}


RATINGS = "Rating\tID\tTitle\tTitle ZH\tTitle Slug\tContest Slug\tProblem Index\n1520.4\t1\tTwo Sum\tx\ttwo-sum\tweekly-1\tQ1\n"


def leetcode_site():
    service = LeetCode()
    return service, Site({"POST leetcode.com/graphql": service, "GET raw.githubusercontent.com/zerotrac/leetcode_problem_rating/main/ratings.txt": lambda *_: (200, RATINGS)})


def test_leetcode_daily_challenge(data):
    _, site = leetcode_site()
    with drive(data, "leetcode", site) as port:
        session, view = fails_then_recovers(port, site, "daily-challenge", preferences={"defaultLanguage": "rust"})
        text = says(view)
        for words in ["1. Two Sum", "2026-01-02", "12,345", "**📈 Rating**: 1520", "10^4", "**Accepted** 1M"]:
            assert words in text, (words, text)
        assert "Array" not in text, "topics can give the solution away"
        press(port, session, view, "Open in Browser")
        assert opened(port)[-1] == "https://leetcode.com/problems/two-sum/"
        press(port, session, view, "Copy Code Template: ⭐ Rust")
        assert copied(port) == "impl Solution {}"
        _, view = port.open("daily-challenge", preferences={"showTopicTags": True, "showProblemStats": False, "showProblemRatings": False})
        assert "Array" in says(view) and "Likes" not in says(view) and "Rating" not in says(view)


def test_leetcode_problem_search(data):
    service, site = leetcode_site()
    with drive(data, "leetcode", site) as port:
        session, view = fails_then_recovers(port, site, "problem-search", "two")
        assert titles(view) == ["1. Two Sum"] and row(view, "1. Two Sum")["subtitle"] == "56.8%"
        assert extras(row(view, "1. Two Sum")) == ["1520", "Easy"]
        view = port.search(session, "")
        assert len(titles(view)) == 30 and view["root"]["props"]["pagination"]["hasMore"]
        assert "🔒" in extras(row(view, "9. Paid One")) and "Unrated" in extras(row(view, "4. Hard One"))
        view = more(port, session)
        assert len(titles(view)) == 45 and not view["root"]["props"]["pagination"]["hasMore"]
        view = choose(port, session, view, "database")
        assert service.asked[-1][1]["categorySlug"] == "database"
        view = press(port, session, view, "Preview Problem", "9. Paid One")
        assert "Premium" in says(view) and "Copy Problem to Clipboard" not in [a["title"] for a in view["actions"]]
        view = back(port, session, view)
        assert len(titles(view)) == 30
        assert "No Results" in says(port.search(session, "нет 🎉")) and "No Results" in says(port.search(session, LONG))
        _, view = port.open("problem-search")
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "database", "the category is remembered"


def test_leetcode_random_problem(data):
    service, site = leetcode_site()
    with drive(data, "leetcode", site) as port:
        session, view = port.open("random-problem")
        chosen = {"difficulty": "HARD", "categorySlug": "algorithms", "tags": [], "excludePremium": True}
        site.down = (503, "x")
        view = press(port, session, view, "Pick Random Problem", **chosen)
        assert "HTTP 503" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        for _ in range(4):
            assert "4. Hard One" in says(view) and "Сложно" in says(view), "the premium problem is never picked"
            view = press(port, session, view, "Pick Another")
        assert service.asked[-1][1] == {"titleSlug": "hard-one"} and tags(view)["Difficulty"] == ["Hard"]
        assert facts(view) == {"Acceptance": "50.0%", "Premium": "No"}
        view = press(port, session, view, "Preview Full Problem")
        assert "4. Hard One" in says(view)
        view = back(port, session, back(port, session, view))
        assert fields(view)["difficulty"]["defaultValue"] == "HARD"
        view = press(port, session, view, "Pick Random Problem", **{**chosen, "difficulty": "", "tags": ["Two Pointers"]})
        assert "No Matches" in says(view)
        filters = [given["filters"] for query, given in service.asked if "list: questionList" in query]
        assert {"tags": ["two-pointers"]} in filters
        _, view = port.open("random-problem")
        assert fields(view)["tags"]["defaultValue"] == ["Two Pointers"], "the filters are remembered"


def test_leetcode_user_profile(data):
    _, site = leetcode_site()
    with drive(data, "leetcode", site) as port:
        _, view = port.open("user-profile")
        assert "No Username" in says(view)
        _, view = port.open("user-profile", arguments={"username": "nobody"})
        assert "User Not Found" in says(view)
        session, view = fails_then_recovers(port, site, "user-profile", arguments={"username": " @анна "}, preferences={"username": "other"})
        assert "Анна 🎉" in says(view) and "| 1,000 | 400 | 100 | 1,500 |" in says(view) and "50.0%" in says(view)
        about = facts(view)
        assert (about["Global Ranking"], about["Contest Rating"], about["Current Streak"], about["School"]) == ("#12,345", "No contests", "12 days", "KBTU")
        assert links(view) == {"GitHub": "https://github.com/anna"} and tags(view) == {"Badges": ["Knight"]}
        view = press(port, session, view, "View Recent Submissions")
        assert extras(row(view, "Two Sum"))[:2] == ["1520", "Easy"]
        view = press(port, session, view, "Preview Problem", "Two Sum")
        assert "1. Two Sum" in says(view)


def trays(port):
    return told(port, "host.tray.set")


def click(port, title):
    menu = trays(port)[-1]
    entry = next(i for i in menu["items"] if i["title"] == title)
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def test_leetcode_menu_bar(data):
    service, site = leetcode_site()
    with drive(data, "leetcode", site) as port:
        _, reply = port.open("potd-menu-bar")
        assert "LeetCode Daily Challenge" in notice(reply) and re.fullmatch(r"(\d+h )?\d+m", trays(port)[-1]["title"])
        assert "Set your username to track status" in [i["title"] for i in trays(port)[-1]["items"]]
        port.open("potd-menu-bar", preferences={"username": "анна"})
        shown = [i["title"] for i in trays(port)[-1]["items"]]
        assert "1. Two Sum · Easy" in shown and "Not solved yet" in shown
        click(port, "1. Two Sum · Easy")
        assert opened(port)[-1] == "https://leetcode.com/problems/two-sum/"
        service.solved = [{"titleSlug": "two-sum", "timestamp": str(int(time.time()))}]
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "✓"
        site.down = (503, "<h1>")
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "⚠" and "HTTP 503" in trays(port)[-1]["tooltip"]
    site.down = None
    with drive(data, "leetcode", site) as port:
        port.request("background.activate", key="daily-challenge", data={})
        while not trays(port):
            port._serve(port._frame(20))
        assert trays(port)[-1]["title"] == "✓", "the username is kept"
        click(port, "Remove This Item")
        assert told(port, "host.background.release") == [{"key": "daily-challenge"}] and told(port, "host.tray.remove")


# --- at-profile -------------------------------------------------------------------------------

SHERLOCK = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/at-profile/src/catalog/sherlock.json"


def listed(name, address, grade="works", check=None, **parts):
    slug = re.sub("[^a-z0-9]+", "-", name.lower())
    return {"id": f"catalog-{slug}", "name": name, "urlTemplate": address, "homepage": "https://" + address.split("/")[2], "knownUsername": "blue", "nsfw": False,
            "check": check or {"signals": ["status"]}, "reliability": grade, **parts}


CATALOG = {"probedAt": "2026-01-02", "sites": [
    listed("GitHub", "https://github.com/{profile}", usernamePattern="^[a-zA-Z0-9-]{1,39}$"),
    listed("DEV Community", "https://dev.to/{profile}"),
    listed("GitLab", "https://gitlab.com/{profile}", check={"signals": ["message"], "probeUrl": "https://gitlab.com/api/v4/users?username={profile}", "notFoundBody": "[]"}),
    listed("Medium", "https://medium.com/@{profile}"),
    listed("Forum", "https://forum.example/u/{profile}"),
    listed("Adult", "https://adult.example/{profile}", nsfw=True),
    listed("Liar", "https://liar.example/{profile}", "unreliable"),
]}


def social(*names):
    """Sites on which `names` have a profile, and nobody else."""
    def pages(host, path):
        return {f"{method} {host}{path.format(name)}": (200, "" if method == "HEAD" else "ok") for method in ("HEAD", "GET") for name in names}
    table = {SHERLOCK: lambda *_: CATALOG, "GET gitlab.com/api/v4/users": lambda query, *_: [{"id": 1}] if query["username"] in names else [],
             "HEAD medium.com/@anna": lambda *_: (403, ""), "HEAD medium.com/@bob": lambda *_: (403, "")}
    for host, path in [("github.com", "/{}"), ("dev.to", "/{}"), ("www.raycast.com", "/{}"), ("forum.example", "/u/{}"), ("adult.example", "/{}")]:
        table |= pages(host, path)
    return Site(table)


def groups(view):
    return {n["props"]["title"].split(" ·")[0]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == "List.Section"}


def finished(view):
    return "Cancel Search" not in [a["title"] for a in view["actions"]]


def test_at_profile_quick_open(data):
    with drive(data, "at-profile", social()) as port:
        for profile, app, url in [("@anna", "threads", "https://www.threads.net/@anna"), ("anna", "bluesky", "https://bsky.app/profile/anna.bsky.social"),
                                  ("жук 🎉", "x", "https://x.com/%D0%B6%D1%83%D0%BA%20%F0%9F%8E%89")]:
            _, reply = port.open("quick-open", arguments={"profile": profile, "app": app})
            assert opened(port)[-1] == url and notice(reply).startswith("Opened @")
        port.open("quick-open", arguments={"profile": " @ ", "app": "x"}, error="Enter a profile")
        port.open("quick-open", arguments={"profile": "a", "app": "gone"}, error="does not exist")
        assert len(opened(port)) == 3
        _, view = port.open("history")
        assert titles(view) == ["@жук 🎉", "@anna.bsky.social", "@anna"]


def test_at_profile_open_form(data):
    with drive(data, "at-profile", social()) as port:
        session, view = port.open("open-profile")
        assert fields(view)["app"]["defaultValue"] == "bluesky" and "recentProfile" not in fields(view)
        view = press(port, session, view, "Open Profile", profile="", app="github")
        assert "Enter a profile" in failed(view) and not opened(port)
        view = press(port, session, view, "Open Profile", profile="anna", app="github")
        assert opened(port) == ["https://github.com/anna"] and "Opened @anna on GitHub" in notice(view)
        view = port.act(session, fields(view)["recentProfile"]["actionId"], value="anna")
        assert fields(view)["profile"]["value"] == "anna"
        view = port.act(session, fields(view)["recentProfile"]["actionId"], value="anna")
        assert fields(view)["profile"]["value"] == "@anna", "a second choice of the same name also fills the field"
        view = press(port, session, view, "Open Profile", profile="a", app="facebook")
        assert "does not look like a Facebook username" in notice(view) and opened(port)[-1] == "https://www.facebook.com/a"
        _, view = port.open("open-profile")
        assert (fields(view)["profile"]["defaultValue"], fields(view)["app"]["defaultValue"]) == ("a", "facebook"), "the last choice is remembered"


def test_at_profile_find(data):
    site = social("anna")
    with drive(data, "at-profile", site) as port:
        session, view = port.open("find-profile")
        assert "Find a Profile" in says(view) and not site.calls
        port.dispose(session)
        session, view = fails_then_recovers(port, site, "find-profile", arguments={"profile": "@anna"})
        view = wait(port, session, finished)
        shown = groups(view)
        assert set(shown["Found"]) == {"Raycast", "GitHub", "DEV Community", "GitLab"}, shown
        assert shown["Could Not Check"] == ["Medium"] and "X" in shown["Not Checked"] and "Bluesky" in shown["Not Found"]
        assert set(shown["Username Not Allowed"]) == {"Facebook", "Signal"}, "too short, and without digits"
        assert titles(view)[0] == "Found @anna on 4 sites" and "1 could not be checked" in items(view)[0]["subtitle"]
        view = press(port, session, view, "Open @anna on DEV Community")
        assert opened(port)[-1] == "https://dev.to/anna"
        press(port, session, view, "Copy Profile URL", "GitLab")
        assert copied(port) == "https://gitlab.com/anna"
        view = press(port, session, view, "Add to My Apps", "DEV Community")
        assert "Added DEV Community" in notice(view) and "✓ My Apps" in extras(row(view, "DEV Community"))

        view = port.search(session, "git")
        assert groups(view)["Found"] == ["GitHub", "GitLab"] and "Find @git" in titles(view)
        view = port.search(session, "bob")
        view = press(port, session, view, "Search Everywhere for @bob")
        view = wait(port, session, finished)
        shown = groups(view)
        assert "Found" not in shown and "Forum" in shown["Not Found"] and "@bob was not found" in titles(view)
        assert "Adult" not in titles(view) and "Liar" not in titles(view)
        assert not site.sent("adult.example") and not site.sent("liar.example")
        port.dispose(session)

        _, view = port.open("find-profile")
        assert "@bob was not found" in titles(view), "the last search is shown again"
        asked = len(site.calls)
        session, view = port.open("history")
        assert {(i["title"], i["subtitle"]) for i in items(view)} == {("@anna", "DEV Community"), ("@anna", "Find Profile"), ("@bob", "Find Profile")}
        looked = next(i for i in items(view) if (i["title"], i["subtitle"]) == ("@anna", "Find Profile"))
        view = port.act(session, action(view, "Show Findings for @anna", looked))
        assert "Found @anna on 4 sites" in titles(view) and len(site.calls) == asked, "kept findings need no request"
        view = press(port, session, view, "Clear Search", "Found @anna on 4 sites")
        assert "Find a Profile" in says(view)


def test_at_profile_find_can_be_canceled(data):
    site = social("anna")

    def slow(*_):
        time.sleep(3)
        return 200, ""
    site.table["HEAD dev.to/anna"] = slow
    with drive(data, "at-profile", site) as port:
        session, view = port.open("find-profile", arguments={"profile": "anna"}, preferences={"includeNsfw": True})
        assert titles(view)[0] == "Looking for @anna…"
        press(port, session, view, "Cancel Search")
        view = wait(port, session, finished)
        assert titles(view)[0] == "Search canceled" and "DEV Community" not in titles(view)


def test_at_profile_history(data):
    with drive(data, "at-profile", social()) as port:
        for profile, app in [("Анна", "x"), ("bob", "github"), ("bob", "x"), ("@BOB", "x")]:
            port.open("quick-open", arguments={"profile": profile, "app": app})
        session, view = port.open("history")
        assert [(i["title"], i["subtitle"]) for i in items(view)] == [("@BOB", "X"), ("@bob", "GitHub"), ("@Анна", "X")]
        assert extras(row(view, "@BOB")) == ["2×", "just now"]
        view = press(port, session, view, "Add to Favorites", "@bob")
        view = choose(port, session, view, "__starred__")
        assert titles(view) == ["@bob"] and "⭐" in extras(row(view, "@bob"))
        view = choose(port, session, view, "x")
        assert titles(view) == ["@BOB", "@Анна"]
        _, other = port.open("history")
        assert titles(other) == ["@BOB", "@Анна"], "the filter is remembered"
        view = press(port, session, view, "Clear App Filter")
        assert titles(port.search(session, "анн")) == ["@Анна"]
        view = port.search(session, LONG)
        assert "No History Found" in says(view)
        view = press(port, session, view, "Clear Search")
        view = press(port, session, view, "Copy Profile URL", "@bob")
        assert copied(port) == "https://github.com/bob"

        view = port.search(session, "")
        view = press(port, session, view, "Edit @bob", "@bob")
        assert "Enter a profile" in failed(press(port, session, view, "Update Profile", profile=" @ "))
        view = port.search(session, "")  # A form does not search.
        assert view["mode"] == "unchanged"


def test_at_profile_history_edits(data):
    with drive(data, "at-profile", social()) as port:
        for profile in ["bob", "rob"]:
            port.open("quick-open", arguments={"profile": profile, "app": "github"})
        session, view = port.open("history")
        view = press(port, session, view, "Edit @bob", "@bob")
        view = press(port, session, view, "Update Profile", profile="rob")
        assert titles(view) == ["@rob"] and extras(row(view, "@rob"))[0] == "2×", "equal entries become one"
        view = press(port, session, view, "Add to Favorites")
        port.say["response"] = 0
        press(port, session, view, "Delete History Item")
        port.say["response"] = 1
        view = press(port, session, view, "Clear Favorites")
        assert "⭐" not in extras(row(view, "@rob"))
        view = press(port, session, view, "Open @rob on…")
        assert fields(view)["profile"]["defaultValue"] == "rob"
        view = back(port, session, view)
        view = press(port, session, view, "Delete History Item")
        assert "No History Found" in says(view)


def test_at_profile_manage_apps(data):
    site = social()
    site.table["GET social.example/api/v1/instance"] = {"uri": "social.example"}
    with drive(data, "at-profile", site) as port:
        session, view = port.open("manage-apps")
        assert len(groups(view)["Default Apps"]) == 12 and groups(view)["Custom Apps"] == ["No Custom Apps"]
        view = press(port, session, view, "Hide", "Facebook")
        assert "hidden" in notice(view) and "Hidden" in extras(row(view, "Facebook"))
        assert "Delete" not in offered(view, "Facebook")
        view = press(port, session, view, "Add Custom App")
        for name, url, field in [("", "https://a.example/{profile}", "name"), ("A", "https://a.example", "url"), ("A", "http://www.x.com/{profile}/", "url")]:
            view = press(port, session, view, "Add App", name=name, url=url, platform="none", handleDomain="", nsfw=False)
            assert failed(view) and fields(view)[field]["error"] and fields(view)["url"]["defaultValue"] == url
        view = press(port, session, view, "Add App", name="Моя 🎉", url="https://social.example/@{profile}", platform="detect", handleDomain="", nsfw=True)
        assert "App added: Моя 🎉 · Mastodon" in notice(view) and groups(view)["Custom Apps"] == ["Моя 🎉"]
        assert "NSFW" in extras(row(view, "Моя 🎉"))
        view = press(port, session, view, "Edit", "Моя 🎉")
        assert fields(view)["platform"]["defaultValue"] == "mastodon"
        view = press(port, session, view, "Update App", name="Renamed", url="https://social.example/@{profile}", platform="mastodon", handleDomain="", nsfw=False)
        port.open("quick-open", arguments={"profile": "anna", "app": "social-example"})
        assert opened(port)[-1] == "https://social.example/@anna"
        view = press(port, session, view, "Open Profile on Renamed…")
        assert fields(view)["app"]["defaultValue"] == "social-example"
        choices = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "Form.Dropdown.Item"]
        assert "facebook" not in choices and "x" in choices
        view = back(port, session, view)
        port.say["response"] = 0
        press(port, session, view, "Delete", "Renamed")
        port.say["response"] = 1
        view = press(port, session, view, "Delete", "Renamed")
        assert groups(view)["Custom Apps"] == ["No Custom Apps"]


def test_at_profile_catalog(data):
    site = social("blue")
    with drive(data, "at-profile", site) as port:
        session, view = port.open("manage-apps")
        site.down = (503, "x")
        view = press(port, session, view, "Import from Catalog…")
        assert "HTTP 503" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Blacksky", "DEV Community", "Forum", "GitHub", "GitLab", "Liar", "Medium"]
        assert "Open Only" in extras(row(view, "Liar")) and "✓ My Apps" in extras(row(view, "GitHub"))
        assert titles(port.search(session, "forum")) == ["Forum"] and "No Sites Found" in says(port.search(session, "жж🎉"))
        view = port.search(session, "")
        view = press(port, session, view, "Add to My Apps", "Forum")
        view = choose(port, session, view, "added")
        assert titles(view) == ["Forum", "GitHub"]
        view = choose(port, session, view, "unreliable")
        assert titles(view) == ["Liar"]
        view = choose(port, session, view, "__all__")

        entry = {"errorType": "status_code", "username_claimed": "blue"}
        site.table["GET api.github.com/repos/sherlock-project/sherlock/commits/HEAD"] = {"sha": "abc123"}
        view = press(port, session, view, "Update Catalog", "Liar")
        view = wait(port, session, lambda view: "Update" in titles(view))
        assert "not updated" in row(view, "Update")["subtitle"] and "Liar" in titles(view)
        site.table["GET raw.githubusercontent.com/sherlock-project/sherlock/abc123/sherlock_project/resources/data.json"] = {
            "$schema": "x", "DEV Community": {**entry, "url": "https://dev.to/{}", "urlMain": "https://dev.to"},
            "Новый Site": {**entry, "url": "https://forum.example/u/{}", "urlMain": "https://forum.example"},
            "Broken": {**entry, "url": "https://broken.example/{}", "urlMain": "https://broken.example"}}
        view = press(port, session, view, "Update Catalog", "Liar")
        view = wait(port, session, lambda view: "3 sites" in (row(view, "Update")["subtitle"] if "Update" in titles(view) else ""))
        assert "Catalog updated: 3 sites, 2 searchable" in row(view, "Update")["subtitle"]
        assert {"Blacksky", "DEV Community", "Новый Site", "Broken"} == set(titles(view)) - {"Update"}
        assert "Open Only" in extras(row(view, "Broken"))
        assert "Forum" in titles(back(port, session, view)), "an added app outlives its catalog entry"


def test_at_profile_export_and_import(data):
    home = data / "дом"
    home.mkdir()
    env = {"TEZBAR_PORT_FIXTURE_HOME": str(home)}
    with drive(data / "one", "at-profile", social(), env=env) as port:
        port.open("quick-open", arguments={"profile": "12345", "app": "github"})
        session, view = port.open("manage-apps")
        view = press(port, session, view, "Hide", "X")
        view = press(port, session, view, "Add Custom App")
        view = press(port, session, view, "Add App", name="Моя", url="https://a.example/{profile}", platform="none", handleDomain="", nsfw=False)
        _, reply = port.open("export-apps")
        assert "exported to ~" in notice(reply), notice(reply)
        view = press(port, session, view, "Export Apps")
        assert "Apps Exported" in says(view)
        press(port, session, view, "Copy Path")
        press(port, session, view, "Show in Folder")
        files = sorted((home / "Downloads").iterdir())
        assert len(files) == 2 and copied(port) == told(port, "host.shell.reveal")[-1]["path"] and Path(copied(port)) in files
    with drive(data / "two", "at-profile", social(), env=env) as port:
        session, view = port.open("import-apps")
        other = home / "other.txt"
        other.write_text("x", encoding="utf-8")
        for chosen, words in [([], "Choose a file"), ([str(other)], "Choose a .yaml")]:
            view = press(port, session, view, "Import", file=chosen)
            assert words in failed(view) and words in fields(view)["file"]["error"]
        odd = home / "odd.yaml"
        odd.write_text("a: 1", encoding="utf-8")
        assert "not an export" in failed(press(port, session, view, "Import", file=[str(odd)]))
        session, view = port.open("import-apps")
        view = press(port, session, view, "Import", file=[str(files[0])])
        assert "1 app added" in notice(view) and "1 profile added to History" in notice(view)
        _, view = port.open("manage-apps")
        assert groups(view)["Custom Apps"] == ["Моя"] and "Hidden" in extras(row(view, "X"))
        _, view = port.open("history")
        assert titles(view) == ["@12345"]


if __name__ == "__main__":
    run(globals())
