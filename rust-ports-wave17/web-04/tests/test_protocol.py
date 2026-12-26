"""Protocol tests for the web-04 lane. Run through tools/verify.py.

Every request goes to a local server with invented data; links, copies, pastes and questions are
answered here. The home folder is temporary, the PATH is empty, and the only program that starts is
the stand-in for the client of Pritunl made here. Nothing can reach an account, a browser, the
clipboard or a VPN.
"""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from email.utils import format_datetime
import io
import json
import os
from pathlib import Path
import re
import sys
from urllib.parse import parse_qsl, unquote
from xml.sax.saxutils import escape
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
LONG = "Ж" * 5000


# --- helpers, for the most part those of news-01 ------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data or text, a finished tuple, or a
    function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = body
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, start):
        """The bodies of the requests that begin with `start`."""
        return [call[2] for call in self.calls if call[0].startswith(start)]

    def asked(self, start):
        return [call[1] for call in self.calls if call[0].startswith(start)]


@contextmanager
def drive(data, slug, site=None, secrets=()):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, a host call or a file of the extension."""
    say, home = {"response": 1}, data / "home"
    home.mkdir(exist_ok=True)
    host = {f"host.{name}": True for name in ("shell.open", "settings.open", "clipboard.write", "clipboard.pasteText", "window.visibility")}
    host["host.dialog.confirm"] = lambda _: dict(say)
    with web(site or Site({})) as (origin, _):
        port = Port(BINS, LANE, slug, data / "store", host)
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"PATH": "", "HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin}
        port.say, port.replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            port.replies.append(reply)
            return reply
        port.request = request
        with port:
            yield port
        shown = json.dumps([port.replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for secret in secrets:
        assert not kept(data, secret), f"{secret} is readable in {kept(data, secret)}"


def kept(data, text):
    """The files of the extension in which `text` can be read."""
    return [file.name for file in (data / "store").rglob("*") if file.is_file() and text.encode() in file.read_bytes()]


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def chosen(view):
    return menu(view)["props"]["value"]


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def goes_on(view):
    return view["root"]["props"]["pagination"]["hasMore"]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def fields(view):
    """The fields of a form by the name the extension gave them."""
    assert view["root"]["type"] == "Form", says(view)
    return {n["props"]["id"].rsplit("~", 1)[0]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")}


def submit(port, session, view, title, changes=None, error=None):
    """Presses a form action as the app does: with the values of all fields."""
    known = fields(view)
    values = {name: props.get("value", props.get("defaultValue")) for name, props in known.items()}
    for name in changes or {}:
        assert name in known, f"No field {name!r} in {list(known)}"
    values.update(changes or {})
    return port.act(session, action(view, title), error=error, **{known[name]["id"]: value for name, value in values.items()})


def turn(port, session, view, field, value):
    """Changes a field that calls back. Such a field keeps its id, also when nothing is drawn anew."""
    return port.request("session.call", sessionId=session, operation="extension:invoke-action", payload={"actionId": fields(view)[field]["actionId"], "formValues": {"value": value}})


def options(view, name):
    ident = fields(view)[name]["id"]
    field = next(n for n in nodes(view["root"]) if n["props"].get("id") == ident)
    return [child["props"]["value"] for child in field["children"]]


def notice(reply):
    """What the app shows for a moment."""
    return " / ".join(": ".join(filter(None, (e.get("title"), e.get("message")))) for e in reply.get("effects") or [])


def row_of(view, row):
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)


def facts(root):
    """The facts of a page, or of the side panel of a row."""
    known = {}
    for n in nodes(root):
        if n["type"].endswith("Metadata.Label"):
            known[n["props"]["title"]] = n["props"]["text"]
        elif n["type"].endswith("Metadata.TagList"):
            known[n["props"]["title"]] = [child["props"]["text"] for child in n["children"]]
        elif n["type"].endswith("Metadata.Link"):
            known[n["props"]["title"]] = n["props"]["target"]
    return known


def beside(view, row):
    return next(n["props"]["markdown"] for n in nodes(row_of(view, row)) if n["type"] == "List.Item.Detail").replace("\\", "")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == "List.Section"}


def notes(view, row):
    return [a.get("text") or a["tag"]["value"] for a in item(view, row)["accessories"]]


def used(port, method):
    return [params for name, params in port.calls if name == "host." + method]


def opened(port):
    return [params["target"] for params in used(port, "shell.open")]


def offers(view, title, row=None):
    ids = item(view, row)["actionIds"] if row else None
    return any(a["title"] == title and (ids is None or a["id"] in ids) for a in view["actions"])


# --- steam-player-counts -----------------------------------------------------------------------

def test_steam(data):
    def answer(query, _sent, _headers):
        counts = {"730": 1234567, "440": 9, "400": 0}
        if query["appid"] == "570":
            return "<html>"
        return {"response": {"player_count": counts[query["appid"]], "result": 1} if query["appid"] in counts else {"result": 42}}
    site = Site({"GET api.steampowered.com/ISteamUserStats/GetNumberOfCurrentPlayers/v1/": answer})
    site.down = (503, "busy")
    with drive(data, "steam-player-counts", site) as port:
        session, view = port.open("steamPlayerCounts")
        assert "Service Trouble" in says(view) and len(site.calls) == 2, "without Steam the other games are not asked for"
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view)[:3] == ["Counter-Strike 2", "Team Fortress 2", "Portal"] and len(titles(view)) == 64
        assert notes(view, "Counter-Strike 2") == ["1,234,567 players"] and notes(view, "Portal") == ["0 players"] and notes(view, "Dota 2") == ["Not available"]
        assert titles(port.search(session, "PORTAL")) == ["Portal", "Portal 2"]
        for strange in ("ёж 🦔", LONG):
            assert "No Games Found" in says(port.search(session, strange))


# --- tennis-standings --------------------------------------------------------------------------

def player(place, name, country, **extra):
    return {"id": place * 10, "ranking": place, "name": name, "country": country, "age": 23, "points": 5000 - place, "careerHigh": 1, "countryRank": 1, "rankingChange": 0, "pointsChange": 0, "currentTournament": None, "next": None, "max": None, **extra}


def test_tennis(data):
    players = [player(1, "Ярослав Ёлкин 🎾", "SRB", pointsChange=-40), player(2, "Björn Ünal", "SWE", rankingChange=3, pointsChange=120, currentTournament="Invented Open", next=5100, max=6000)]
    players += [player(n, f"Player {n}", "SUI" if n % 2 else "XYZ") for n in range(3, 251)]
    key = "GET tennisranks.bieda.it/"
    site = Site({key + "live-ranking/atp": players, key + "live-ranking/wta": [player(1, "Анна", "KAZ")], key + "race/atp": players, key + "race/wta": {"error": "season"}})
    site.down = (500, "down")
    with drive(data, "tennis-standings", site) as port:
        session, view = port.open("atp-live-rankings")
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view)[:2] == ["1. 🇷🇸 Ярослав Ёлкин 🎾", "2. 🇸🇪 Björn Ünal"] and len(titles(view)) == 100 and goes_on(view)
        assert notes(view, "2. 🇸🇪 Björn Ünal") == ["+120", "4998"] and item(view, "2. 🇸🇪 Björn Ünal")["subtitle"] == "+3"
        view = more(port, session)
        assert len(titles(view)) == 200
        view = press(port, session, view, "Show Details", "2. 🇸🇪 Björn Ünal")
        known = facts(row_of(view, "2. 🇸🇪 Björn Ünal"))
        assert known["Björn Ünal"] == "Sweden 🇸🇪" and known["Career high"] == ["1"] and known["Points change from previous release"] == ["+120"] and known["Points after winning the tournament"] == "6000"
        assert facts(row_of(view, "1. 🇷🇸 Ярослав Ёлкин 🎾"))["Current tournament"] == "-"
        view = port.search(session, "bjorn unal")
        assert titles(view) == ["2. 🇸🇪 Björn Ünal"], "names are found without accents"
        view = port.search(session, "")
        assert not offers(view, "Show Player in Ranking")
        assert [o["props"]["title"] for o in menu(view)["children"]] == ["🌍 All countries", "🇷🇸 Serbia", "🇸🇪 Sweden", "🇨🇭 Switzerland", "🏳️ Unknown (XYZ)"]
        view = choose(port, session, view, "SUI")
        view = port.search(session, "player 249")
        assert titles(view) == ["249. 🇨🇭 Player 249"]
        view = press(port, session, view, "Show Player in Ranking", "249. 🇨🇭 Player 249")
        assert chosen(view) == "all" and view["root"]["props"]["searchText"] == "" and titles(view)[-1] == "249. 🇨🇭 Player 249"
        assert "No Players Found" in says(port.search(session, LONG))
        session, view = port.open("atp-race")
        assert notes(view, "1. 🇷🇸 Ярослав Ёлкин 🎾") == ["Q", "-40", "4999"] and "ATP Race Rankings" in sections(view)
        assert notes(view, "9. 🇨🇭 Player 9") == ["4991"]
        _, view = port.open("wta-live-rankings")
        assert sections(view) == {"WTA Live Rankings": ["1. 🇰🇿 Анна"]}
        session, view = port.open("wta-race")
        assert "Unexpected Answer" in says(view)
        site.table[key + "race/wta"] = []
        assert "No Players Found" in says(press(port, session, view, "Refresh"))


# --- surfs-up ----------------------------------------------------------------------------------

RAW = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/"


def surf_page():
    now = datetime.now(timezone.utc)
    lines = ["<html><pre>", "Windguru forecast", "", "ICON 7 km (init: now)", "", "  Date  WSPD  GUST  WDIRN  TMP", " (UTC+0)  knots  knots  dir.  C", ""]
    waves = ["", "GWAM 27 km (init: now)", "", "  Date  HTSGW  PERPW", " (UTC+0)  m  sec", ""]
    for later in range(3):
        day = now + timedelta(days=later)
        lines.append(f" {day:%a} {day.day}. 06h  {10 + later}  20  ESE  4")
        waves.append(f" {day:%a} {day.day}. 06h  2.{later}  15")
    return "\n".join([*lines, *waves, "</pre></html>"])


def test_surf(data):
    spots = [{"id": 31, "location": "Морской Ёж 🌊"}, {"id": 4, "location": "Alpha - Bay"}]
    site = Site({RAW + "surfs-up/src/data/spots.json": spots, RAW + "surfs-up/src/data/spotFlags.ts": 'export const spotFlags = {\n  "Alpha - Bay": "pt",\n};\n',
                 "GET micro.windguru.cz/": lambda *_: surf_page()})
    site.down = (500, "down")
    with drive(data, "surfs-up", site) as port:
        session, view = port.open("index")
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Alpha - Bay", "Морской Ёж 🌊"] and item(view, "Alpha - Bay")["icon"]["source"].endswith("/pt.svg")
        assert not site.asked("GET micro"), "forecasts are only asked for on demand"
        site.down = (500, "down")
        view = press(port, session, view, "Forecast for Today", "Морской Ёж 🌊", error="Service Trouble")
        site.down = None
        view = press(port, session, view, "Forecast for Today", "Морской Ёж 🌊")
        assert "Forecast loaded" in notice(view) and site.asked("GET micro")[-1] == {"s": "31", "m": "all"}
        text = beside(view, "Морской Ёж 🌊")
        assert text.startswith("# Морской Ёж 🌊: Today") and "## 06:00" in text and "10 knots" in text and "2.0 m" in text and "11 knots" not in text
        assert "Choose *Forecast for Today*" in beside(view, "Alpha - Bay") and not offers(view, "Close Forecast", "Alpha - Bay")
        view = press(port, session, view, "Forecast for Tomorrow", "Морской Ёж 🌊")
        assert "11 knots" in beside(view, "Морской Ёж 🌊")
        view = press(port, session, view, "Forecast for After Tomorrow", "Морской Ёж 🌊")
        assert "12 knots" in beside(view, "Морской Ёж 🌊") and "2.2 m" in beside(view, "Морской Ёж 🌊")
        for page in ("<pre>Windguru forecast\n</pre>", "<p>A new design</p>"):
            site.table["GET micro.windguru.cz/"] = page
            view = press(port, session, view, "Forecast for Today", "Морской Ёж 🌊", error="No Forecast")
        view = press(port, session, view, "Close Forecast", "Морской Ёж 🌊")
        assert not view["root"]["props"]["isShowingDetail"]
        press(port, session, view, "Open in Windguru", "Alpha - Bay")
        assert opened(port) == ["https://www.windguru.cz/4"]
        assert titles(port.search(session, "ёж #31")) == ["Морской Ёж 🌊"]
        assert "No Spots Found" in says(port.search(session, LONG))
        site.down = (500, "down")
        assert len(titles(port.open("index")[1])) == 2, "the spots are kept"


# --- balatro-compendium ------------------------------------------------------------------------

PNG = b"\x89PNG\r\n\x1a\n" + bytes(40)


def test_balatro(data):
    def card(name, **extra):
        return {"Name": name, "Appearance": f"{name.lower()}.png", "Effect": f"Does {name} *things* ♦️", "HandType": "Пара 🙂", "Type": "Kind", "Rarity": "Rare", "Cost": "$7",
                "UnlockRequirement": "Win once", "Upgrade": "Bigger", "Downgrade": "Smaller", "Beat": "300", **extra}
    commands = {"jokers": ("jokers", "Unlock Requirement", "Unlock Requirement: Win once"), "tarot": ("tarot", None, ""), "decks": ("decks", "Unlock", "Unlock Requirement: Win once"), "planets": ("planets", None, ""),
                "spectral": ("spectral", None, ""), "voucher": ("vouchers", "Upgrade", "Upgrade: Bigger"), "vouchersplus": ("vouchers", "Downgrade", "Downgrade: Smaller"), "enhancements": ("enhancements", None, ""),
                "seals": ("seals", None, ""), "tags": ("tags", None, ""), "blinds": ("blinds", "How much to beat", "How much to beat: 300"), "boosters": ("boosters", "Cost", "Cost: $7")}
    base, table = RAW + "balatro-compendium/", {}
    for command, (folder, _, _) in commands.items():
        table[f"{base}src/{command}.json"] = [card("Alpha"), card("Beta", Appearance="../beta.png" if command == "seals" else "beta.png")]
        table[f"{base}assets/{folder}/alpha.png"] = table[f"{base}assets/{folder}/beta.png"] = (200, PNG)
    table[f"{base}assets/tags/beta.png"] = "<html>not a picture</html>"
    site = Site(table)
    site.down = (500, "down")
    with drive(data, "balatro-compendium", site) as port:
        session, view = port.open("jokers")
        assert "Service Trouble" in says(view)
        site.down = None
        assert titles(press(port, session, view, "Refresh")) == ["Alpha", "Beta"]
        for command, (_, label, told) in commands.items():
            session, view = port.open(command)
            assert titles(view) == ["Alpha", "Beta"], command
            text = beside(view, "Alpha")
            assert text.startswith("# Alpha\n\n![](data:image/png;base64,iVBORw0KGgo") and "Does Alpha *things* ♦️" in text, command
            if label:
                assert notice(press(port, session, view, label, "Alpha")) == told, command
            assert bool(sections(view)) == (command in ("tags", "seals")), "a missing picture is mentioned"
            assert titles(port.search(session, "bet")) == ["Beta"]
        assert item(port.open("planets")[1], "Alpha")["subtitle"] == "Пара 🙂"
        session, view = port.open("tags")
        assert list(sections(view)) == ["Tags (1 picture could not be loaded)"] and "data:image" not in beside(view, "Beta")
        assert "Nothing Found" in says(port.search(session, "ёж 🦔"))
        session, view = port.open("jokers")
        view = press(port, session, view, "Show Joker", "Beta")
        assert "data:image/png" in says(view) and facts(view["root"]) == {"Rarity": ["Rare"], "Cost": ["$7"]}
        view = press(port, session, view, "Unlock")
        assert notice(view) == "Unlock Requirement: Win once"
        assert titles(back(port, session, view)) == ["Alpha", "Beta"]
    asked = len(site.calls)
    site.down = (500, "down")
    with drive(data, "balatro-compendium", site) as port:
        _, view = port.open("voucher")
        assert titles(view) == ["Alpha", "Beta"] and "data:image/png" in beside(view, "Beta") and len(site.calls) == asked, "kept for use without a network"


# --- namuwiki ----------------------------------------------------------------------------------

def test_namuwiki(data):
    page = "<section><div><h4><a href='/w/%EA%B3%A0%EC%96%91%EC%9D%B4'>고양이</a></h4><div>귀여운 <b>동물</b> 🐈</div></div></section>"
    site = Site({"GET namu.wiki/Search": page})
    with drive(data, "namuwiki", site) as port:
        session, view = port.open("search-documents")
        assert "Search Namuwiki" in says(view) and not site.calls, "nothing is asked for before something is typed"
        view = port.search(session, "고양이 & co")
        assert sections(view) == {"Search Results (1)": ["고양이"]} and item(view, "고양이")["subtitle"] == "귀여운 동물 🐈"
        assert site.calls[-1][1] == {"target": "title_content", "q": "고양이 & co", "namespace": "문서"}
        press(port, session, view, "Open in Browser", "고양이")
        site.down = (403, "<title>Just a moment...</title>")
        count = len(site.calls)
        view = port.search(session, "ёж")
        assert "Blocked by Namuwiki" in says(view) and len(site.calls) == count + 1 and view["root"]["props"]["searchText"] == "ёж", "a block is not asked again"
        press(port, session, view, "Open Namuwiki")
        assert opened(port) == ["https://namu.wiki/w/%EA%B3%A0%EC%96%91%EC%9D%B4", "https://namu.wiki/"]
        site.down = None
        site.table["GET namu.wiki/Search"] = "<p>A new design</p>"
        view = press(port, session, view, "Refresh")
        assert "Unexpected Page" in says(view) and offers(view, "Open in Browser")
        site.table["GET namu.wiki/Search"] = "<section></section>"
        assert "No Documents Found" in says(port.search(session, LONG))


def test_namuwiki_lists(data):
    at = 1_790_000_000
    site = Site({"GET namu.wiki/sidebar.json": [{"document": "엘든 링/등장인물?", "date": at}, {"document": "Ёж 🦔"}, {"document": ""}, 4]})
    site.down = (500, "down")
    with drive(data, "namuwiki", site) as port:
        session, view = port.open("recently-changed-documents")
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["엘든 링/등장인물?", "Ёж 🦔"]
        assert notes(view, "엘든 링/등장인물?") == [datetime.fromtimestamp(at).strftime("%H:%M:%S")] and notes(view, "Ёж 🦔") == ["N/A"]
        press(port, session, view, "Open in Browser", "엘든 링/등장인물?")
        assert unquote(opened(port)[0]) == "https://namu.wiki/w/엘든 링/등장인물?" and "%3F" in opened(port)[0]
        view = port.search(session, "ёж")
        assert titles(view) == ["Ёж 🦔"]
        site.table["GET namu.wiki/sidebar.json"] = {"new": "shape"}
        assert "Unexpected Answer" in says(press(port, session, view, "Refresh"))
        session, view = port.open("trending-searches")
        assert "No Trending Searches" in says(view) and "no longer existed" in says(view) and offers(view, "Open Namuwiki")
        site.table["GET search.namu.wiki/api/ranking"] = ["고양이", "Ёж"]
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["고양이", "Ёж"] and notes(view, "Ёж") == ["2"]


# --- caschys-blog ------------------------------------------------------------------------------

def feed(*articles):
    parts = []
    for number, title, category in articles:
        date = format_datetime(datetime(2026, 3, 5, 12, 0, tzinfo=timezone.utc) - timedelta(minutes=number))
        parts.append(f"<item><title>{escape(title)}</title><link>https://stadt-bremerhaven.de/{number}/</link><guid>g{number}</guid><pubDate>{date}</pubDate><dc:creator>Caschy</dc:creator><category>{escape(category)}</category>"
                     f"<description>Kurz {number}</description><content:encoded><![CDATA[<p>Der <b>ganze</b> Text {number} <a href='/x'>mehr</a></p><script>alert(1)</script>]]></content:encoded></item>")
    return '<?xml version="1.0"?><rss xmlns:content="c" xmlns:dc="d"><channel>' + "".join(parts) + "</channel></rss>"


FEED = "GET stadt-bremerhaven.de/feed/"


def test_caschys_articles(data):
    first = feed((2, "Ёлка & Söhne 🎄", "Hardware"), (1, "Neu", "Mobile & Co"))
    site = Site({FEED: lambda query, *_: first if query["paged"] == "1" else (404, first)})
    site.down = (302, "", {"Location": "https://evil.example/feed/"})
    with drive(data, "caschys-blog", site) as port:
        session, view = port.open("latest-articles")
        assert "Unexpected Address" in says(view) and {call[0] for call in site.calls} == {FEED}
        site.down = None
        site.table[FEED] = (301, "", {"Location": "https://www.stadt-bremerhaven.de/feed/?paged=9"})
        site.table["GET www.stadt-bremerhaven.de/feed/"] = "<html>A new page</html>"
        view = press(port, session, view, "Refresh")
        assert "Unexpected Page" in says(view) and site.calls[-1][0].startswith("GET www."), "the blog may move within its own hosts"
        site.table[FEED] = lambda query, *_: first if query["paged"] == "1" else (404, first)
        view = press(port, session, view, "Refresh")
        assert sections(view) == {"Latest Articles (2 of 2 articles)": ["Neu", "Ёлка & Söhne 🎄"]} and site.calls[-2][1] == {"feed": "rss2", "posts_per_page": "30", "paged": "1"}
        assert notes(view, "Neu") == ["2026-03-05", "Caschy", "Mobile & Co"] and item(view, "Neu")["subtitle"] == "Kurz 1"
        press(port, session, view, "Copy Link", "Neu")
        press(port, session, view, "Open in Browser", "Neu")
        assert used(port, "clipboard.write") == [{"text": "https://stadt-bremerhaven.de/1/"}] and opened(port) == ["https://stadt-bremerhaven.de/1/"]
        view = press(port, session, view, "Show Article", "Ёлка & Söhne 🎄")
        assert "# Ёлка & Söhne 🎄" in says(view) and "**ganze**" in says(view) and "(https://stadt-bremerhaven.de/x)" in says(view) and "alert" not in says(view)
        view = choose(port, session, back(port, session, view), "=Hardware")
        assert sections(view) == {"Latest Articles (1 of 2 articles)": ["Ёлка & Söhne 🎄"]}
        view = choose(port, session, view, "all")
        assert titles(port.search(session, "ёлка")) == ["Ёлка & Söhne 🎄"] and "No matching articles" in says(port.search(session, LONG))
        view, count = port.search(session, ""), len(site.calls)
        assert len(titles(port.open("latest-articles")[1])) == 2 and len(site.calls) == count, "ten minutes long the saved list is used"
        site.down = (500, "down")
        view = press(port, session, view, "Refresh Articles", "Neu", error="Could Not Refresh Articles")
        assert "last saved list" in list(sections(view))[0]
        site.down = None
        first = feed((0, "Noch neuer", "Hardware"))
        view = press(port, session, view, "Refresh Articles", "Neu")
        assert notice(view) == "Articles refreshed: 1 article" and titles(view) == ["Noch neuer"]
        _, view = port.open("latest-articles", preferences={"postsPerPage": "много", "maxPosts": "5"})
        assert site.calls[-2][1]["posts_per_page"] == "30" and titles(view) == ["Noch neuer"]
        port.open("open-website")
        assert opened(port)[-1].rstrip("/") == "https://www.stadt-bremerhaven.de"


def test_caschys_search(data):
    def answer(query, *_):
        page = int(query["paged"])
        return feed(*[(page * 100 + n, f"Fund {page * 100 + n}", "X") for n in range(20 if page == 1 else 3)]) if page < 3 else (404, "")
    site = Site({FEED: answer})
    with drive(data, "caschys-blog", site) as port:
        session, view = port.open("search-blog")
        assert "Search Caschys Blog" in says(view)
        assert "at least two characters" in says(port.search(session, "ё")) and not site.calls
        site.down = (503, "busy")
        view = port.search(session, "ёлка & 🎄")
        assert "Service Trouble" in says(view) and view["root"]["props"]["searchText"] == "ёлка & 🎄"
        site.down = None
        view = press(port, session, view, "Refresh")
        assert len(titles(view)) == 20 and goes_on(view) and site.calls[-1][1] == {"feed": "rss2", "posts_per_page": "20", "paged": "1", "s": "ёлка & 🎄"}
        view = more(port, session)
        assert list(sections(view)) == ["Archive Search (23 articles)"]
        view = more(port, session)
        assert len(titles(view)) == 23 and not goes_on(view)
        site.table[FEED] = feed()
        assert "No matching articles" in says(port.search(session, "nichts"))


def test_caschys_tip(data):
    with drive(data, "caschys-blog") as port:
        session, view = port.open("submit-tip")
        view = submit(port, session, view, "Open Email Draft", {"tipTitle": "Ёж & Co 🦔"}, error="Check the Form")
        assert fields(view)["tipTitle"]["defaultValue"] == "Ёж & Co 🦔" and fields(view)["tipContent"]["error"] and fields(view)["consent"]["error"]
        view = submit(port, session, view, "Open Email Draft", {"tipContent": LONG, "consent": True}, error="Check the Form")
        assert "too long" in fields(view)["tipContent"]["error"] and not opened(port)
        view = submit(port, session, view, "Open Email Draft", {"tipContent": "Zwei\nZeilen?&bcc=x"})
        assert "Email draft opened" in notice(view) and fields(view)["tipTitle"]["defaultValue"] == ""
        target, query = opened(port)[0].split("?", 1)
        assert target == "mailto:tipp@stadt-bremerhaven.de" and dict(parse_qsl(query)) == {
            "subject": "Tip for Caschys Blog: Ёж & Co 🦔", "body": "Title: Ёж & Co 🦔\n\nDescription: Zwei\nZeilen?&bcc=x\n\nSubmitted by: Anonymous"}
        press(port, session, view, "Open Privacy Policy")
        assert opened(port)[1] == "https://stadt-bremerhaven.de/datenschutzerklaerung/"


# --- ccfddl ------------------------------------------------------------------------------------

def test_ccfddl(data):
    listing, files = "GET data.jsdelivr.com/v1/package/gh/ccfddl/ccf-deadlines@main/flat", "GET cdn.jsdelivr.net/gh/ccfddl/ccf-deadlines@main"
    names = ["/conference/AI/ezh.yml", "/conference/DB/data.yml", "/conference/SE/soft.yml"]
    ezh = """- title: EZH
  description: Конференция ежей 🦔
  sub: AI
  rank:
    ccf: A
    core: A*
    thcpl: A
  confs:
    - year: 2026
      link: https://old.example/
      timeline:
        - deadline: '2025-08-01 23:59:59'
      date: May 2026
      place: Old Town
    - year: 2027
      link: https://ezh.example/2027
      timeline:
        - deadline: '2026-08-01 23:59:59'
      timezone: UTC-12
      date: May 1-3, 2027
      place: Алматы, Kazakhstan
"""
    site = Site({listing: {"files": [{"name": name} for name in [*names, "/README.md", "/conference/types.yml"]]}, files + names[0]: ezh, files + names[1]: "- title: DATA\n  description: Data\n  sub: DB\n", files + names[2]: "- ["})
    site.down = (503, "busy")
    with drive(data, "ccfddl", site) as port:
        session, view = port.open("search")
        assert "Service Trouble" in says(view)
        site.down = None
        whole = site.table.pop(files + names[1])
        view = press(port, session, view, "Refresh")
        assert "No Conferences" in says(view) and "2 of the 3 files" in says(view)
        site.table[files + names[1]] = whole
        view = press(port, session, view, "Refresh")
        assert sections(view) == {"Conferences (1 file could not be loaded)": ["DATA", "EZH"]}
        known = facts(row_of(view, "EZH"))
        assert (known["CCF Rank"], known["Next Conference"], known["Next Deadline"], known["Timezone"]) == ("A", "2027", "2026-08-01 23:59:59", "UTC-12")
        assert "| Location | Алматы, Kazakhstan |" in beside(view, "EZH") and "| Deadline | Not announced |" in beside(view, "DATA")
        assert notes(view, "EZH") == ["CCF: A", "Алматы, Kazakhstan"] and notes(view, "DATA") == ["CCF: N/A", "Location unknown"] and not offers(view, "Open Conference Website", "DATA")
        press(port, session, view, "Open Conference Website", "EZH")
        press(port, session, view, "Copy Conference Info", "EZH")
        assert opened(port) == ["https://ezh.example/2027"] and used(port, "clipboard.write") == [{"text": "EZH: Конференция ежей 🦔"}]
        view = press(port, session, view, "Toggle Detail View", "EZH")
        assert not view["root"]["props"]["isShowingDetail"]
        assert titles(port.search(session, "ежей ai")) == ["EZH"] and "No Conferences Found" in says(port.search(session, LONG))
        view, count = port.search(session, ""), len(site.calls)
        assert len(titles(port.open("search")[1])) == 2 and len(site.calls) == count, "a day long the saved list is used"
        site.table[files + names[2]] = "- title: SOFT\n  sub: SE\n"
        view = press(port, session, view, "Refresh Data", "EZH")
        assert notice(view) == "Data refreshed: 3 conferences" and list(sections(view)) == ["Conferences"]
        site.down = (500, "down")
        view = press(port, session, view, "Refresh Data", "EZH", error="Service Trouble")
        assert len(titles(view)) == 3
    old = [file for file in (data / "store").rglob("*") if file.is_file() and b'"rows"' in file.read_bytes()]
    assert old
    for file in old:
        file.write_text(re.sub(r'"at":\s*\d+', '"at":100000', file.read_text(encoding="utf-8")), encoding="utf-8")
    with drive(data, "ccfddl", site) as port:
        _, view = port.open("search")
        assert len(titles(view)) == 3 and "Could not be refreshed, saved on 1970" in list(sections(view))[0]


# --- literal -----------------------------------------------------------------------------------

READER = {"email": "reader@example.com", "password": "l1teral-pass"}
GRAPH = "POST literal.club/graphql/"


class Literal(Site):
    """The service: one sign-in at a time, and books that can change their status."""

    def __init__(self):
        super().__init__({GRAPH: self.answer})
        self.signed, self.token, self.trouble, self.reviews = 0, None, None, []
        self.books = [self.state("1", "IS_READING", "Старая книга"), self.state("2", "FINISHED", "Done *Book*"), self.state("3", "IS_READING", "Новая книга 📚")]

    @staticmethod
    def state(number, status, title):
        book = {"id": f"b{number}", "slug": f"book-{number}", "title": title, "subtitle": "Подзаголовок", "description": "One\nTwo <b>x</b>", "isbn10": "", "isbn13": f"978{number}", "language": "ru", "pageCount": 120,
                "publishedDate": "2003-07-13T00:00:00.000Z", "publisher": "Invented", "cover": "https://assets.example/c.jpg", "authors": [{"id": "a1", "name": "Анна Автор"}]}
        return {"id": number, "status": status, "bookId": book["id"], "book": book}

    def answer(self, _query, sent, headers):
        query, given = sent["query"], sent["variables"]
        if "mutation login" in query:
            assert "authorization" not in headers
            if given != READER:
                return {"errors": [{"message": f"Wrong password {given['password']}"}], "data": None}
            self.signed += 1
            self.token = f"l1t-token-{self.signed}"
            return {"data": {"login": {"token": self.token}}}
        if headers.get("authorization") != f"Bearer {self.token}":
            return {"errors": [{"message": "Unauthenticated", "extensions": {"code": "UNAUTHENTICATED"}}], "data": None}
        if "mutation" in query and self.trouble:
            return self.trouble
        if "updateReadingState" in query:
            next(one for one in self.books if one["bookId"] == given["bookId"])["status"] = given["readingStatus"]
            return {"data": {"updateReadingState": {"id": "1"}}}
        if "createReview" in query:
            self.reviews.append(given)
            return {"data": {"createReview": {"id": "r"}}}
        if "GetBookByIsbn" in query:
            found = next(one["book"] for one in self.books if one["book"]["isbn13"] == given["isbn13"])
            return {"data": {"book": {**found, "id": "another-edition", "publisher": "Fresh Publisher"}}}
        return {"data": {"myReadingStates": self.books}}

    def changes(self, name):
        return [call for call in self.sent(GRAPH) if call and f"mutation {name}" in call["query"]]


LITERAL_SECRETS = ["l1teral-pass", "l1t-token", "wr0ng-pass"]


def test_literal_books(data):
    site = Literal()
    with drive(data, "literal", site, LITERAL_SECRETS) as port:
        _, view = port.open("literal", preferences={"email": "", "password": ""})
        assert "Sign-In Needed" in says(view) and offers(view, "Open Settings") and not site.calls
        _, view = port.open("literal", preferences={**READER, "password": "wr0ng-pass"})
        assert "Could Not Sign In" in says(view) and "•••" in says(view)
        site.down = (502, "down")
        session, view = port.open("literal", preferences=READER)
        assert "Could Not Sign In" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Новая книга 📚", "Старая книга"] and item(view, "Старая книга")["subtitle"] == "Анна Автор" and chosen(view) == "IS_READING"
        view = choose(port, session, view, "FINISHED")
        assert titles(view) == ["Done *Book*"]
        count = site.signed
        _, view = port.open("literal", preferences=READER)
        assert chosen(view) == "FINISHED" and site.signed == count, "the menu and the sign-in are kept"
        site.token = "l1t-token-ended"
        session, view = port.open("literal", preferences=READER)
        assert titles(view) == ["Done *Book*"] and site.signed == count + 1, "an ended sign-in is replaced"
        view = choose(port, session, view, "IS_READING")
        assert titles(port.search(session, "новая автор")) == ["Новая книга 📚"] and "No Books" in says(port.search(session, LONG))
        view = port.search(session, "")
        view = press(port, session, view, "Show Details", "Новая книга 📚")
        known = facts(view["root"])
        assert known["Publisher"] == "Fresh Publisher" and known["Page Count"] == "120 pages" and known["Edition Release Date"] == "13/7/2003" and known["Author"] == "https://literal.club/author/a1"
        assert "## Новая книга 📚" in says(view) and "One  \nTwo <b>x</b>" in says(view)
        press(port, session, view, "Open in Browser")
        assert opened(port) == ["https://literal.club/book/book-3"]
        view = press(port, session, view, "Set Status: Finished")
        assert notice(view) == "Successfully updated: Новая книга 📚" and site.changes("updateReadingState")[-1]["variables"] == {"bookId": "b3", "readingStatus": "FINISHED"}
        view = back(port, session, view)
        assert titles(view) == ["Старая книга"], "the list below is loaded again"


def test_literal_changes(data):
    site = Literal()
    with drive(data, "literal", site, LITERAL_SECRETS) as port:
        session, view = port.open("literal", preferences=READER)
        site.trouble = (500, "down")
        view = press(port, session, view, "Set Status: Finished", "Старая книга", error="No Confirmation")
        assert len(site.changes("updateReadingState")) == 1, "a change is sent once"
        site.trouble = {"errors": [{"message": "Book is locked"}]}
        view = press(port, session, view, "Set Status: Reading", "Старая книга", error="Literal Refused This")
        site.trouble, site.token = None, "l1t-token-ended"
        view = press(port, session, view, "Set Status: Finished", "Старая книга", error="Not Sent")
        view = press(port, session, view, "Set Status: Finished", "Старая книга")
        assert "Successfully updated" in notice(view) and titles(view) == ["Новая книга 📚"] and site.signed == 2
        view = press(port, session, view, "Create Review", "Новая книга 📚")
        assert options(view, "rating") == ["1", "2", "3", "4", "5"]
        port.say["response"] = 0
        view = submit(port, session, view, "Submit Review", {"text": "Очень хорошо 👍", "rating": "5", "spoiler": True})
        assert not site.reviews and fields(view)["text"]["defaultValue"] == "Очень хорошо 👍", "no is no"
        assert "Новая книга 📚" in used(port, "dialog.confirm")[-1]["message"]
        port.say["response"], site.trouble = 1, (503, "busy")
        view = submit(port, session, view, "Submit Review", error="No Confirmation")
        assert len(site.changes("createReview")) == 1 and fields(view)["rating"]["defaultValue"] == "5"
        site.trouble = None
        view = submit(port, session, view, "Submit Review")
        assert site.reviews == [{"bookId": "b3", "text": "Очень хорошо 👍", "spoiler": True, "rating": 5, "tags": []}] and "Review sent" in notice(view) and view["root"]["type"] == "List"
        port.say["response"] = 0
        view = press(port, session, view, "Logout", "Новая книга 📚")
        assert view["root"]["type"] == "List" and list((data / "store").rglob("*.protected"))
        port.say["response"] = 1
        view = press(port, session, view, "Logout", "Новая книга 📚")
        assert "Logged Out" in says(view) and not list((data / "store").rglob("*.protected"))
        view = press(port, session, view, "Sign In Again")
        assert titles(view) == ["Новая книга 📚"] and site.signed == 3


# --- personio ----------------------------------------------------------------------------------

COMPANY = {"clientId": "papi-1", "clientSecret": "pers-5ecret", "timezone": "Europe/Berlin", "employeeNumber": "7"}
PERSONIO = "api.personio.de/v1/"
PERSONIO_SECRETS = ["pers-5ecret", "pers-token"]


class Personio(Site):
    def __init__(self):
        self.signed, self.token = 0, None
        people = [{"type": "Employee", "attributes": {"id": {"label": "ID", "value": n}, "preferred_name": {"label": "Name", "value": name}}} for n, name in ((7, "Анна Ёжикова 🦔"), (12, "Bob"))]
        super().__init__({f"POST {PERSONIO}auth": self.sign_in, f"GET {PERSONIO}company/employees": self.guarded({"success": True, "data": people}),
                          f"GET {PERSONIO}company/employees/7": self.guarded({"success": True, "data": people[0]})})

    def sign_in(self, _query, sent, _headers):
        if sent != {"client_id": "papi-1", "client_secret": "pers-5ecret"}:
            return 403, {"success": False, "error": {"code": 0, "message": f"Wrong credentials {sent['client_secret']}"}}
        self.signed += 1
        self.token = f"pers-token-{self.signed}"
        return {"success": True, "data": {"token": self.token}}

    def guarded(self, answer):
        def check(query, sent, headers):
            if headers.get("authorization") != f"Bearer {self.token}":
                return 401, {"success": False, "error": {"message": "token ended"}}
            return answer(query, sent, headers) if callable(answer) else answer
        return check


def test_personio_people(data):
    site = Personio()
    with drive(data, "personio", site, PERSONIO_SECRETS) as port:
        _, view = port.open("findEmployeeNumberCommand", preferences={**COMPANY, "clientSecret": ""})
        assert "Client ID and Secret Needed" in says(view) and not site.calls
        _, view = port.open("findEmployeeNumberCommand", preferences={**COMPANY, "clientId": "other"})
        assert "Check Your Credentials" in says(view) and "•••" in says(view) and offers(view, "Open Settings")
        site.down = (500, "down")
        session, view = port.open("findEmployeeNumberCommand", preferences=COMPANY)
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert sections(view) == {"Employees": ["Анна Ёжикова 🦔", "Bob"]}
        press(port, session, view, "Copy Employee Number", "Анна Ёжикова 🦔")
        press(port, session, view, "Paste Employee Number", "Bob")
        assert used(port, "clipboard.write") == [{"text": "7"}] and used(port, "clipboard.pasteText") == [{"text": "12"}]
        assert titles(port.search(session, "ёжикова")) == ["Анна Ёжикова 🦔"] and "No Employees Found" in says(port.search(session, LONG))
        assert site.signed == 1
        site.token = "pers-token-ended"
        assert len(titles(press(port, session, port.search(session, ""), "Refresh"))) == 2 and site.signed == 2, "an ended sign-in is replaced"
    assert not kept(data, "Анна"), "nothing about colleagues is written to a file"


def test_personio_attendances(data):
    site, year = Personio(), datetime.now().year

    def row(number, day, start, end, **extra):
        return {"id": number, "type": "AttendancePeriod", "attributes": {"employee": 7, "date": day, "start_time": start, "end_time": end, "break": 30, "comment": "", "updated_at": "x", "status": "confirmed", "is_holiday": False, "is_on_time_off": False, **extra}}

    def answer(query, _sent, _headers):
        rows = [row(1, f"{year}-02-03", "08:00", "10:25"), row(2, f"{year}-02-04", "09:00", "10:00", comment="Ёж 🦔", is_holiday=True), row(3, f"{year}-02-04", "11:00", None)]
        return {"success": True, "metadata": {"total_elements": 3, "total_pages": 1}, "data": rows if query["start_date"] == f"{year}-02-01" else []}
    site.table[f"GET {PERSONIO}company/attendances"] = site.guarded(answer)
    with drive(data, "personio", site, PERSONIO_SECRETS) as port:
        for bad in ("", "seven", "-1"):
            _, view = port.open("attendancesCommand", preferences={**COMPANY, "employeeNumber": bad})
            assert "Employee Number Needed" in says(view), bad
        session, view = port.open("attendancesCommand", preferences=COMPANY)
        assert chosen(view) == str(datetime.now().month)
        view = choose(port, session, view, "2")
        asked = site.calls[-1][1]
        assert asked["employees[]"] == "7" and asked["includePending"] == "true" and asked["start_date"] == f"{year}-02-01" and asked["end_date"] in (f"{year}-02-28", f"{year}-02-29")
        assert sections(view) == {f"February {year}": [f"{year}-02-04", f"{year}-02-04", f"{year}-02-03"]}
        known = facts(row_of(view, f"{year}-02-03"))
        assert known["Duration"] == "2 hours and 25 minutes" and known["Break"] == "30 minutes" and known["Attendance Status"] == ["Work"] and known["Comment"] == "-"
        assert known["Total Hours in February"] == "3 hours and 25 minutes" and known["Total Attendances in February"] == "2"
        view = port.search(session, "09:00")
        known = facts(row_of(view, f"{year}-02-04"))
        assert len(titles(view)) == 1 and known["Attendance Status"] == ["Holiday"] and known["Comment"] == "Ёж 🦔"
        site.table[f"GET {PERSONIO}company/attendances"] = {"success": False, "error": {"message": "No permission"}}
        assert "Personio Refused This No permission" in says(press(port, session, view, "Refresh Data"))


def test_personio_time(data):
    site, post = Personio(), f"POST {PERSONIO}company/attendances"
    site.table[post] = site.guarded(lambda *_: (500, "down"))
    times = {"startDate": "2026-07-01T06:30:00Z", "endDate": "2026-07-01T15:00:00Z", "breakTime": "45"}
    with drive(data, "personio", site, PERSONIO_SECRETS) as port:
        session, view = port.open("trackTimeCommand", preferences=COMPANY)
        assert any("Hi Анна Ёжикова 🦔" in n["props"].get("text", "") for n in nodes(view["root"]))
        turn(port, session, view, "startDate", "2026-07-01T06:30:00Z")
        turn(port, session, view, "breakTime", "15")
        session, view = port.open("trackTimeCommand", preferences=COMPANY)
        assert fields(view)["startDate"]["defaultValue"] == "2026-07-01T06:30:00Z" and fields(view)["breakTime"]["defaultValue"] == "15", "start and break are kept for the day"
        view = submit(port, session, view, "Submit Time", {"breakTime": "ten"}, error="Check the Form")
        assert fields(view)["endDate"]["error"] and fields(view)["breakTime"]["error"] and not used(port, "dialog.confirm")
        port.say["response"] = 0
        view = submit(port, session, view, "Submit Time", times, error="Submit was cancelled")
        assert "from 08:30 to 17:00 with a break of 45 minutes" in used(port, "dialog.confirm")[0]["message"] and not site.sent(post)
        port.say["response"] = 1
        view = submit(port, session, view, "Submit Time", error="No Confirmation")
        assert len(site.sent(post)) == 1, "a time is sent once"
        site.table[post] = site.guarded({"success": False, "error": {"message": "Overlaps", "error_data": {"start": ["08:30 is taken"]}}})
        view = submit(port, session, view, "Submit Time", error="Personio Refused This Time")
        site.table[post] = site.guarded({"success": True, "data": {"id": [1]}})
        site.token = "pers-token-ended"
        view = submit(port, session, view, "Submit Time", error="Not Sent")
        view = submit(port, session, view, "Submit Time")
        assert "Time Tracked 🎉: 2026-07-01, 08:30 to 17:00" in notice(view)
        assert site.sent(post)[-1] == {"attendances": [{"employee": 7, "date": "2026-07-01", "start_time": "08:30", "end_time": "17:00", "break": 45}]}
        press(port, session, view, "Change Employee Number")
        assert used(port, "settings.open")
        session, view = port.open("addPastTimesCommand", preferences={**COMPANY, "timezone": ""})
        assert fields(view)["breakTime"]["defaultValue"] == "0"
        local = [datetime(2026, 3, 5, hour).astimezone(timezone.utc) for hour in (12, 13)]
        submit(port, session, view, "Submit Time", {"startDate": "2026-03-05 12:00", "endDate": "2026-03-05 13:00"})
        sent = site.sent(post)[-1]["attendances"][0]
        assert [sent["date"], sent["start_time"], sent["end_time"], sent["break"]] == [f"{local[0]:%Y-%m-%d}", f"{local[0]:%H:%M}", f"{local[1]:%H:%M}", 0], "a time without a zone is the time of this computer"


# --- solidtime ---------------------------------------------------------------------------------

SOLID = {"url": "https://time.example.com/", "apiKey": "solid-5ecret"}
API = "time.example.com/api/v1/"


class Solid(Site):
    def __init__(self):
        now = datetime.now(timezone.utc)
        stamp = [f"{now - timedelta(days=days, hours=1):%Y-%m-%dT%H:%M:%SZ}" for days in range(4)]
        end = [f"{now - timedelta(days=days):%Y-%m-%dT%H:%M:%SZ}" for days in range(4)]
        self.entries = [{"id": "t2", "start": stamp[3], "end": end[3], "duration": 3600, "description": "Alt", "project_id": None, "billable": False, "tags": []},
                        {"id": "t1", "start": stamp[2], "end": end[2], "duration": 3725, "description": "Ёжик 🦔", "project_id": "p1", "task_id": None, "billable": True, "tags": ["g"]},
                        {"id": "t0", "start": stamp[0], "end": None, "duration": None, "description": None, "project_id": "p2", "billable": False, "tags": []}]
        self.projects = [{"id": "p1", "name": "Проект", "color": "#ef5350", "client_id": "c1", "is_billable": True, "billable_rate": 123456, "is_archived": False, "is_public": False, "estimated_time": 7200, "spent_time": 3725},
                         {"id": "p2", "name": "Archive", "color": "red", "client_id": None, "is_billable": False, "billable_rate": None, "is_archived": True, "is_public": True, "estimated_time": None, "spent_time": 0}]
        self.clients = [{"id": "c1", "name": "Клиент 🙂", "is_archived": False, "created_at": "2026-03-05T12:00:00Z", "updated_at": None}]
        members = [{"id": "m1", "organization": {"id": "o1", "name": "Моя фирма", "currency": "EUR"}}, {"id": "m2", "organization": {"id": "o2", "name": "Other", "currency": "USD"}}]

        def projects(query, *_):
            page = int(query.get("page", 1))
            return {"data": self.projects[page - 1:page], "meta": {"last_page": len(self.projects)}}
        super().__init__({f"GET {API}users/me/memberships": {"data": members}, f"GET {API}organizations/o1/time-entries": lambda *_: {"data": self.entries}, f"GET {API}organizations/o1/projects": projects,
                          f"GET {API}organizations/o1/clients": lambda *_: {"data": self.clients}, f"GET {API}organizations/o2/time-entries": {"data": []}, f"GET {API}organizations/o2/projects": {"data": []}})

    def __call__(self, method, host, path, query, headers, body):
        assert headers.get("Authorization", headers.get("authorization")) == "Bearer solid-5ecret"
        return super().__call__(method, host, path, query, headers, body)


def test_solidtime_entries(data):
    site = Solid()
    site.down = (302, "", {"Location": "https://evil.example/steal"})
    with drive(data, "solidtime", site, ["solid-5ecret"]) as port:
        for bad in ({"apiKey": ""}, {"url": "https://time.example.com@evil.example/"}, {"apiKey": "ключ"}):
            _, view = port.open("manage-time", preferences={**SOLID, **bad})
            assert offers(view, "Open Settings") and not site.calls, bad
        session, view = port.open("manage-time", preferences=SOLID)
        assert "The Address Has Moved" in says(view) and {call[0] for call in site.calls} == {f"GET {API}users/me/memberships"}, "the key stays on its server"
        site.down = (401, {"message": "Bad key solid-5ecret"})
        view = press(port, session, view, "Refresh")
        assert "Not Accepted" in says(view) and "•••" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["－", "Ёжик 🦔", "Alt"] and list(sections(view))[0] == "Active"
        assert site.asked(f"GET {API}organizations/o1/time-entries")[-1] == {"member_id": "m1"}
        assert notes(view, "Ёжик 🦔")[:2] == ["Проект", "Billable"] and notes(view, "Ёжик 🦔")[-1] == "1h 2m 5s" and notes(view, "－")[0] == "Archive"
        assert titles(port.search(session, "проект")) == ["Ёжик 🦔"] and "No Time Entries Found" in says(port.search(session, LONG))
        view = port.search(session, "")
        put, post, delete = f"PUT {API}organizations/o1/time-entries/t0", f"POST {API}organizations/o1/time-entries", f"DELETE {API}organizations/o1/time-entries/t2"
        site.table[put] = (500, "down")
        view = press(port, session, view, "Stop", "－", error="No Confirmation")
        assert len(site.sent(put)) == 1 and not used(port, "window.visibility")
        site.table[put] = {"data": {}}
        view = press(port, session, view, "Stop", "－")
        assert re.fullmatch(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", site.sent(put)[-1]["end"]) and notice(view) == "Stopped time entry" and used(port, "window.visibility") == [{"visible": False}]
        site.table[post] = (201, {"data": {}})
        view = press(port, session, view, "Start", "Ёжик 🦔")
        body = site.sent(post)[-1]
        assert body.pop("start") and body == {"member_id": "m1", "billable": True, "project_id": "p1", "task_id": None, "description": "Ёжик 🦔", "tags": ["g"]}
        port.say["response"] = 0
        view = press(port, session, view, "Delete Time Entry", "Alt")
        assert not site.sent(delete) and '"Alt"' in used(port, "dialog.confirm")[-1]["message"]
        port.say["response"], site.table[delete] = 1, (204, "")
        view = press(port, session, view, "Delete Time Entry", "Alt")
        assert len(site.sent(delete)) == 1 and notice(view) == 'Deleted time entry "Alt"'
        site.table[f"GET {API}organizations/o1/projects"] = (403, {"message": "no"})
        view = press(port, session, view, "Refresh", "Alt")
        assert list(sections(view))[0] == "Active (the names of the projects could not be loaded)"
        view = choose(port, session, view, "m2")
        assert "No Time Entries Found" in says(view)
        assert chosen(port.open("manage-time", preferences=SOLID)[1]) == "m2", "the organization is remembered"


def test_solidtime_new_entry(data):
    site, post = Solid(), f"POST {API}organizations/o1/time-entries"
    with drive(data, "solidtime", site, ["solid-5ecret"]) as port:
        session, view = port.open("manage-time", preferences={**SOLID, "onTimeEntryAction": "stay"})
        view = press(port, session, view, "New Time Entry", "Alt")
        assert options(view, "project_id") == ["", "p1", "p2"]
        site.table[post] = (422, {"message": "Not with solid-5ecret"})
        view = submit(port, session, view, "Submit", {"description": "Новая 🙂", "project_id": "p1", "billable": True}, error="Request Refused")
        assert fields(view)["description"]["defaultValue"] == "Новая 🙂"
        site.table[post] = (201, {"data": {}})
        view = submit(port, session, view, "Submit")
        body = site.sent(post)[-1]
        assert body.pop("start") and body == {"member_id": "m1", "billable": True, "description": "Новая 🙂", "project_id": "p1"}
        assert notice(view) == "Created time entry" and view["root"]["type"] == "List" and not used(port, "window.visibility"), "the window stays when the settings say so"


def test_solidtime_projects(data):
    site, base = Solid(), f"{API}organizations/o1/projects"
    with drive(data, "solidtime", site, ["solid-5ecret"]) as port:
        session, view = port.open("manage-projects", preferences=SOLID)
        assert titles(view) == ["Проект", "Archive"], "both pages, and the archived one at the end"
        assert notes(view, "Проект") == ["Клиент 🙂", "1h 2m 5s", "€1,234.56/h", "Active"] and notes(view, "Archive") == ["Archived"]
        view = press(port, session, view, "Show Details", "Проект")
        known = facts(row_of(view, "Проект"))
        assert known["Billing Rate"] == "€1,234.56" and known["Estimated Time"] == "2h" and known["Color"] == "#ef5350"
        view = press(port, session, view, "Hide Details", "Проект")
        view = press(port, session, view, "Edit Project", "Проект")
        assert fields(view)["billable"]["defaultValue"] == "custom" and fields(view)["billable_rate"]["defaultValue"] == "123456" and options(view, "client_id") == ["", "c1"]
        view = turn(port, session, view, "billable", "yes")
        assert "billable_rate" not in fields(view)
        view = turn(port, session, view, "billable", "custom")
        view = submit(port, session, view, "Submit", {"billable_rate": "12.50"}, error="Check the Form")
        assert fields(view)["billable_rate"]["error"]
        site.table[f"PUT {base}/p1"] = {"data": {}}
        view = submit(port, session, view, "Submit", {"name": "Новый проект", "billable_rate": "4500", "client_id": ""})
        assert notice(view) == 'Updated project "Новый проект"' and site.sent(f"PUT {base}/p1") == [
            {"name": "Новый проект", "color": "#ef5350", "is_billable": True, "billable_rate": 4500, "client_id": None, "estimated_time": 7200, "is_archived": False, "is_public": False}]
        view = press(port, session, view, "Archive", "Проект")
        assert notice(view) == 'Archived project "Проект"' and site.sent(f"PUT {base}/p1")[-1]["is_archived"] is True and site.sent(f"PUT {base}/p1")[-1]["billable_rate"] == 123456
        site.table[f"PUT {base}/p2"] = {"data": {}}
        view = press(port, session, view, "Unarchive", "Archive")
        assert site.sent(f"PUT {base}/p2")[-1]["is_archived"] is False
        site.table[f"POST {API}organizations/o1/time-entries"] = (201, {"data": {}})
        view = press(port, session, view, "Start Timer", "Проект")
        body = site.sent(f"POST {API}organizations/o1/time-entries")[-1]
        assert body.pop("start") and body == {"member_id": "m1", "project_id": "p1", "billable": True}
        view = press(port, session, view, "New Project", "Проект")
        site.table[f"POST {base}"] = (500, "down")
        view = submit(port, session, view, "Submit", {"name": "Ещё 🙂", "color": "#66bb6a"}, error="No Confirmation")
        assert len(site.sent(f"POST {base}")) == 1 and fields(view)["name"]["defaultValue"] == "Ещё 🙂"
        view = back(port, session, view)
        site.table[f"DELETE {base}/p2"] = (204, "")
        view = press(port, session, view, "Delete Project", "Archive")
        assert len(site.sent(f"DELETE {base}/p2")) == 1 and '"Archive"' in used(port, "dialog.confirm")[-1]["message"]
        site.projects = []
        assert "Create your first project now!" in says(press(port, session, view, "Refresh", "Проект"))


def test_solidtime_clients(data):
    site, base = Solid(), f"{API}organizations/o1/clients"
    site.down = (503, "busy")
    with drive(data, "solidtime", site, ["solid-5ecret"]) as port:
        session, view = port.open("manage-clients", preferences=SOLID)
        assert "Service Trouble" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Клиент 🙂"]
        view = press(port, session, view, "Show Details", "Клиент 🙂")
        assert "2026" in facts(row_of(view, "Клиент 🙂"))["Created"] and "Updated" not in facts(row_of(view, "Клиент 🙂"))
        site.table[f"PUT {base}/c1"] = {"data": {}}
        view = press(port, session, view, "Archive", "Клиент 🙂")
        assert site.sent(f"PUT {base}/c1") == [{"name": "Клиент 🙂", "is_archived": True}]
        view = submit(port, session, press(port, session, view, "Edit Client", "Клиент 🙂"), "Submit", {"name": "Ёж"})
        assert site.sent(f"PUT {base}/c1")[-1] == {"name": "Ёж", "is_archived": False}
        view = press(port, session, view, "New Client", "Клиент 🙂")
        view = submit(port, session, view, "Submit", {"name": "  "}, error="Check the Form")
        site.table[f"POST {base}"] = (201, {"data": {}})
        view = submit(port, session, view, "Submit", {"name": "Новый"})
        assert site.sent(f"POST {base}") == [{"name": "Новый"}] and notice(view) == 'Created client "Новый"'
        site.table[f"DELETE {base}/c1"] = (409, {"message": "The client still has projects"})
        view = press(port, session, view, "Delete Client", "Клиент 🙂", error="Request Refused")
        site.table[f"DELETE {base}/c1"] = (204, "")
        press(port, session, view, "Delete Client", "Клиент 🙂")
        assert len(site.sent(f"DELETE {base}/c1")) == 2


# --- pritunl -----------------------------------------------------------------------------------

def vpn(folder, mode="pin"):
    """A stand-in for the client of Pritunl, with a state and a log. Returns the application."""
    app = folder / ("Pritunl" if WINDOWS else "Pritunl.app")
    home = app if WINDOWS else app / "Contents/Resources"
    home.mkdir(parents=True, exist_ok=True)
    code = f"""import json, os, sys
here, args, typed = {str(folder)!r}, sys.argv[1:], []
with open(os.path.join(here, "mode"), encoding="utf-8") as file:
    mode = file.read()
on = os.path.join(here, "on")
def ask(question):
    if os.name != "nt":
        import termios
        state = termios.tcgetattr(0)
        state[3] &= ~termios.ECHO
        termios.tcsetattr(0, termios.TCSANOW, state)
    sys.stdout.write(question)
    sys.stdout.flush()
    typed.append(sys.stdin.readline().rstrip("\\r\\n"))
    print(flush=True)
    return typed[-1]
def act():
    if args == ["list", "-j"]:
        if mode == "broken":
            sys.exit("Error: the service is not running")
        status = "Active for 3 mins" if os.path.exists(on) else "Disconnected"
        print(json.dumps([dict(id="ezh1", name="Работа 🦔", status=status), dict(id="ezh2", name="Other", status="Disconnected")]))
    elif args == ["stop", "ezh1"]:
        os.remove(on)
    elif args[:2] == ["start", "ezh1"]:
        if args[2:] == ["-r"]:
            if mode == "old":
                sys.exit("Error: unknown shorthand flag: 'r' in -r")
            if mode == "name":
                ask("Username: ")
            pin = ask("Pin: ")
            if mode == "code":
                ask("One-Time Code: ")
            if pin != "p1n-4711":
                sys.exit("Error: wrong pin " + pin)
        open(on, "w").close()
    else:
        sys.exit("Error: strange arguments")
try:
    act()
finally:
    with open(os.path.join(here, "log"), "a", encoding="utf-8") as file:
        file.write(json.dumps([args, typed]) + "\\n")
"""
    (folder / "mode").write_text(mode, encoding="utf-8")
    if WINDOWS:
        from pip._vendor import distlib
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as bundle:
            bundle.writestr("__main__.py", code)
        stub = Path(distlib.__file__).with_name("t64.exe").read_bytes()
        (home / "pritunl-client.exe").write_bytes(stub + f'#!"{sys.executable}"\r\n'.encode() + archive.getvalue())
    else:
        (home / "pritunl-client").write_text(f"#!{sys.executable} -IB\n{code}", encoding="utf-8")
        (home / "pritunl-client").chmod(0o755)
    return app


def test_pritunl(data):
    folder = data / "Программы"
    app = vpn(folder)
    log = lambda: [json.loads(line) for line in (folder / "log").read_text(encoding="utf-8").splitlines()]
    setup = {"connectionId": " ezh1 ", "connectionPin": "p1n-4711", "pritunlApp": {"name": "Pritunl", "bundleId": "x", "path": str(app)}}
    with drive(data, "pritunl", secrets=["p1n-4711", "wr0ng-pin"]) as port:
        for bad, error in (({"connectionId": ""}, "Enter the ID"), ({"connectionId": "--help"}, "Enter the ID"), ({"connectionId": "ежи 🦔"}, "Enter the ID"), ({"connectionPin": "a\nb"}, "cannot be typed"),
                           ({"pritunlApp": str(data / "nowhere")}, "was not found"), ({"pritunlApp": None}, "was not found")):
            port.open("index", preferences={**setup, **bad}, error=error)
        assert not (folder / "log").exists()
        (folder / "mode").write_text("broken")
        port.open("index", preferences=setup, error="the service is not running")
        (folder / "mode").write_text("pin")
        _, reply = port.open("index", preferences=setup)
        assert "Pritunl is connecting" in json.dumps(reply) and (folder / "on").exists()
        assert log()[-2:] == [[["list", "-j"], []], [["start", "ezh1", "-r"], ["p1n-4711"]]], "the PIN is typed and never an argument"
        _, reply = port.open("index", preferences={**setup, "pritunlApp": str(app)})
        assert "Pritunl is disconnecting" in json.dumps(reply) and not (folder / "on").exists() and log()[-1] == [["stop", "ezh1"], []]
        port.open("index", preferences={**setup, "connectionPin": "wr0ng-pin"}, error="wrong pin •••")
        port.open("index", preferences={**setup, "connectionId": "ezh"}, error="ezh1 (Работа 🦔)")
        (folder / "mode").write_text("old")
        port.open("index", preferences=setup, error="Update Pritunl")
        (folder / "mode").write_text("code")
        port.open("index", preferences=setup, error="one-time code")
        assert not (folder / "on").exists()
        (folder / "mode").write_text("name")
        port.open("index", preferences=setup)
        assert log()[-1] == [["start", "ezh1", "-r"], ["", "p1n-4711"]]
        port.open("index", preferences=setup)
        port.open("index", preferences={**setup, "connectionPin": ""})
        assert log()[-1] == [["start", "ezh1"], []] and (folder / "on").exists()


if __name__ == "__main__":
    run(globals())
