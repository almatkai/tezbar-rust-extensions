"""Protocol tests for the other-03 lane. Run through tools/verify.py.

Every request goes to a local server, every file is in a temporary folder, and every link, copy,
paste and question goes to this file. Nothing here can reach an account, a lamp or the clipboard.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, FakeTools, Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]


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
        self.calls.append((key, query, json.loads(body) if body else None, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(*self.calls[-1][1:])
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


def lost(*_):
    """An answer that never arrives: the server closes the connection."""
    raise ConnectionError


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.clipboard.pasteText": True,
            "host.navigation.popToRoot": True, "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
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


ROWS = ("List.Item", "Grid.Item")


def rows(view):
    """The titles of all rows or tiles."""
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] in ROWS]


def item(view, title):
    found = [n["props"] for n in nodes(view["root"]) if n["type"] in ROWS and n["props"]["title"] == title]
    assert found, f"No row {title!r} in {rows(view)}"
    return found[0]


def press(port, session, view, title, row=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def offers(view, row):
    """The titles of the actions of a row."""
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in item(view, row)["actionIds"]]


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(view, row):
    return [extra["text"] for extra in item(view, row).get("accessories") or []]


def within(view, row):
    root = view["root"]
    return next(n for n in nodes(root) if n["type"] in ROWS and n["props"]["title"] == row) if row else root


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(within(view, row)) if n["type"].endswith("Metadata.Label")}


def panel(view, row):
    """The text beside the list row called `row`."""
    return next(n["props"]["markdown"] for n in nodes(within(view, row)) if n["type"] == "List.Item.Detail").replace("\\", "")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, f"{root['type']}.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def params_of(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for params in params_of(port, "host.shell.open")]


def copied(port):
    return params_of(port, "host.clipboard.write")[-1]["text"]


def menu(view):
    return next(n["props"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown")


def choose(port, session, view, value):
    """Uses the menu beside the search field."""
    known = [n["props"]["value"] for n in nodes(view["root"]) if n["type"] == "List.Dropdown.Item"]
    assert value in known, (value, known)
    return port.act(session, menu(view)["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def has_more(view):
    return view["root"]["props"]["pagination"]["hasMore"]


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "cannot read"), ((429, {}, {"Retry-After": "60"}), "limits how often")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not rows(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


# --- MLB Scores -------------------------------------------------------------------------------

MLB = "GET statsapi.mlb.com/api"


def mlb_feed(number, code, state, away=1, home=3):
    team = lambda name, short: {"id": number, "name": name, "abbreviation": short}  # noqa: E731
    return {
        "copyright": "Copyright MLB Advanced Media", "gamePk": number,
        "gameData": {"datetime": {"dateTime": "2026-09-10T16:15:00Z"}, "status": {"abstractGameCode": code, "detailedState": state},
                     "teams": {"away": team("Rays", f"TB{number}"), "home": team("Braves 🪓", "ATL")}},
        "liveData": {
            "linescore": {"inningState": "Top", "currentInningOrdinal": "3rd", "innings": [{"away": {"runs": away}, "home": {"runs": home}}],
                          "teams": {"away": {"runs": away}, "home": {"runs": home}}, "offense": {"first": {"id": 9}}},
            "plays": {"currentPlay": {"result": {"description": "Anna Example walks."}, "count": {"outs": 1, "balls": 2, "strikes": 2},
                                      "matchup": {"pitcher": {"fullName": "Pat Pitcher"}, "batter": {"fullName": "Bo Batter"}, "pitchHand": {"code": "R"}, "batSide": {"code": "L"}}}},
            "boxscore": {"teams": {"away": {"players": {"ID1": {"person": {"fullName": "Bo Batter"}, "position": {"abbreviation": "C"}, "stats": {"batting": {"atBats": 4, "hits": 2}}}}}}},
        },
    }


def mlb_site():
    return Site({
        f"{MLB}/v1/schedule": {"dates": [{"games": [{"gamePk": n} for n in (1, 2, 3, 4)]}]},
        f"{MLB}/v1.1/game/1/feed/live": mlb_feed(1, "F", "Final"),
        f"{MLB}/v1.1/game/2/feed/live": mlb_feed(2, "L", "In Progress"),
        f"{MLB}/v1.1/game/3/feed/live": mlb_feed(3, "P", "Scheduled"),
        "POST yvo49oxzy7-dsn.algolia.net/1/indexes/*/queries": {"results": [{"hits": [
            {"playerId": 5, "title": "Anna Example", "url": "https://www.mlb.com/player/5", "position": "P", "lastUpdatedDate": 1700000000000,
             "highlight": [{"contentText": "<b>One</b>...Два"}]}]}]},
        f"{MLB}/v1/people/5": {"people": [{
            "id": 5, "fullName": "Anna Example", "primaryNumber": "7", "birthDate": "1994-07-05", "birthCity": "Алматы", "birthCountry": "Kazakhstan",
            "primaryPosition": {"abbreviation": "P", "name": "Pitcher"}, "active": True, "weight": 200,
            "stats": [{"type": {"displayName": "yearByYear"}, "group": {"displayName": "pitching"}, "splits": [
                {"season": year, "team": {"name": "Rays", "abbreviation": "TB"}, "stat": {"gamesPlayed": 10, "wins": 3, "losses": 1, "era": "2.50", "inningsPitched": "50.0", "strikeOuts": 60}}
                for year in ("2023", "2024")]},
                {"type": {"displayName": "availableStats"}, "splits": []}]}]},
        f"{MLB}/v1/standings": {"records": [
            {"league": {"id": 103}, "division": {"id": 1}, "teamRecords": [{"team": {"id": 11, "name": "Chicago White Sox"}, "divisionRank": "1", "wins": 90, "losses": 60, "winningPercentage": ".600", "divisionGamesBack": "-"}]},
            {"league": {"id": 104}, "division": {"id": 2}, "teamRecords": [{"team": {"id": 12, "name": "Atlanta"}, "divisionRank": "1", "wins": 80, "losses": 70, "winningPercentage": ".533", "divisionGamesBack": "2.0"}]}]},
        f"{MLB}/v1/divisions": {"divisions": [{"id": 1, "nameShort": "AL Central"}, {"id": 2, "nameShort": "NL East"}]},
        f"{MLB}/v1/teams": {"teams": [{"id": 11, "clubName": "White Sox"}]},
    })


def test_mlb_scores(data):
    site = mlb_site()
    with drive(data, "mlb-scores", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert rows(view) == ["TB2 @ ATL", "TB3 @ ATL", "TB1 @ ATL", "This game could not be loaded"], rows(view)
        assert item(view, "TB2 @ ATL")["subtitle"] == "1-3, In Progress" and extras(view, "TB2 @ ATL") == ["Anna Example walks.", "▲ 3rd"]
        assert item(view, "TB3 @ ATL")["subtitle"].endswith(", Scheduled") and extras(view, "TB1 @ ATL") == []
        press(port, session, view, "Open in MLB", "TB1 @ ATL")
        assert opened(port) == ["https://www.mlb.com/gameday/1"]
        page = press(port, session, view, "Show Game", "TB2 @ ATL")
        for part in ["Rays (1) @ Braves 🪓 (3)", "(RHP) Pat Pitcher vs Bo Batter (L)", "Latest: Anna Example walks.".replace("Latest:", "**Latest:**"), "◆ 1st · ◇ 2nd", "| Bo Batter (C) | 2/4 |", "Copyright MLB"]:
            assert part in says(page), (part, says(page))
        assert facts(page)["Game Details"] == "Top 3rd. 1 Out. 2 Balls, 2 Strikes."
        view = back(port, session, page)
        finished = says(press(port, session, view, "Show Game", "TB1 @ ATL"))
        assert "Braves 🪓 (3)* 🏆" in finished and "Box" not in finished
        site.table[f"{MLB}/v1/schedule"] = {"dates": []}
        assert "No Games Today" in says(port.open("index")[1])


def test_mlb_live_refresh(data):
    site = mlb_site()
    with drive(data, "mlb-scores", site) as port:
        session, view = port.open("index")
        asked = len(site.calls)
        assert not port.refresh(session).get("root") and len(site.calls) == asked, "asked again at once"
        site.table[f"{MLB}/v1.1/game/2/feed/live"] = mlb_feed(2, "L", "In Progress", away=5)
        time.sleep(14.2)
        site.down = (503, "")
        # The old scores stay on screen without a complaint, and the next tick tries again.
        failed = port.refresh(session)
        assert not failed.get("root") and not notice(failed) and len(site.calls) > asked
        site.down = None
        assert item(port.refresh(session), "TB2 @ ATL")["subtitle"] == "5-3, In Progress"


def test_mlb_players(data):
    site = mlb_site()
    with drive(data, "mlb-scores", site) as port:
        session, view = port.open("searchPlayers")
        assert "at least two letters" in says(view) and "two letters" in says(port.search(session, "A")) and not site.calls
        site.down = (503, "")
        view = port.search(session, "Anna & co")
        assert "HTTP 503" in says(view) and view["root"]["props"]["__hasServerSearch"] is True
        site.down = None
        view = press(port, session, view, "Refresh")
        assert "query=Anna%20%26%20co&" in site.calls[-1][2]["requests"][0]["params"]
        assert rows(view) == ["Anna Example"] and "/people/5/headshot" in item(view, "Anna Example")["icon"]
        press(port, session, view, "Copy Player ID", "Anna Example")
        assert copied(port) == "5"
        page = press(port, session, view, "View Player Details", "Anna Example")
        assert rows(page) == ["Overview", "Highlights", "2024", "2023"], rows(page)
        assert facts(page, "Overview")["Birth Date"].startswith("July 5, 1994") and facts(page, "Overview")["Weight"] == "200 lbs"
        assert "**One**" in panel(page, "Highlights") and "- Два" in panel(page, "Highlights")
        assert extras(page, "2024") == ["3-1", "2.50 ERA", "50.0 IP"] and facts(page, "2024")["Strikeouts"] == "60"
        press(port, session, page, "Copy Season Stats", "2024")
        assert copied(port) == "Anna Example 2024 Pitching Stats: 10 G, 3-1, 2.50 ERA, 50.0 IP, 60 K"
        assert rows(back(port, session, page)) == ["Anna Example"]
        site.table["POST yvo49oxzy7-dsn.algolia.net/1/indexes/*/queries"] = {"results": [{"hits": []}]}
        assert "No Players Found" in says(port.search(session, "zzz"))


def test_mlb_standings(data):
    site = mlb_site()
    with drive(data, "mlb-scores", site) as port:
        session, view = fails_then_recovers(port, site, "standings")
        assert titles(view, "List.Section") == ["AL Central", "NL East"]
        assert extras(view, "Atlanta") == ["W 80", "L 70", ".533", "2.0 GB"] and extras(view, "Chicago White Sox")[-1] == "–"
        press(port, session, view, "Open Team on MLB", "Chicago White Sox")
        press(port, session, view, "Open Team on MLB", "Atlanta")
        assert opened(port) == ["https://www.mlb.com/whitesox", "https://www.mlb.com/team/12"]
        # The league typed into the launcher wins over the one in the settings.
        assert titles(port.open("standings", arguments={"firstLeague": "NL"})[1], "List.Section") == ["NL East", "AL Central"]
        assert titles(port.open("standings", preferences={"firstLeague": "NL"})[1], "List.Section") == ["NL East", "AL Central"]
        view = port.open("standings", preferences={"firstLeague": "NL"}, arguments={"firstLeague": "AL"})[1]
        assert titles(view, "List.Section") == ["AL Central", "NL East"]


# --- Mood -------------------------------------------------------------------------------------

def record(port, **values):
    session, view = port.open("record-mood")
    return session, view, press(port, session, view, "Record Mood", **values)


def test_mood_diary(data):
    old = (datetime.now() - timedelta(days=40)).strftime("%Y-%m-%d %H:%M")
    with drive(data, "mood") as port:
        assert "No Mood Entries Yet" in says(port.open("search-moods")[1])
        session, view, reply = record(port, mood="happy", tags=["work"], notes="Привет *мир* 🎉", date=old)
        assert "Mood recorded: 😄 Happy" in json.dumps(reply, ensure_ascii=False) and len(params_of(port, "host.navigation.popToRoot")) == 1
        # The next form starts with the last mood, and a wrong date saves nothing.
        session, view, reply = record(port, mood="sad", tags=[], notes="", date="tomorrow")
        assert fields(view)["mood"]["defaultValue"] == "happy" and "Unknown Date" in notice(reply)
        press(port, session, reply, "Record Mood", mood="sad", tags=[], notes="", date="")
        session, view = port.open("search-moods")
        assert rows(view) == ["Sad", "Happy"] and item(view, "Happy")["subtitle"] == "work"
        view = press(port, session, view, "Show Details", "Happy")
        assert "Привет *мир* 🎉" in panel(view, "Happy") and "No notes" in panel(view, "Sad")
        assert rows(port.search(session, "МИР")) == ["Happy"]
        assert "No Matching Moods" in says(port.search(session, "zzz"))
        view = port.search(session, "")
        port.say["response"] = 0
        press(port, session, view, "Delete Entry", "Sad")
        assert rows(port.open("search-moods")[1]) == ["Sad", "Happy"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete Entry", "Sad")
        assert rows(view) == ["Happy"] and "deleted" in notice(view) and len(params_of(port, "host.dialog.confirm")) == 2
        assert rows(port.open("search-moods")[1]) == ["Happy"]


def test_mood_charts(data):
    old = (datetime.now() - timedelta(days=40)).strftime("%Y-%m-%d %H:%M")
    with drive(data, "mood") as port:
        assert "No mood entries" in panel(port.open("view-charts")[1], "Trend")
        record(port, mood="happy", tags=[], notes="", date=old)
        record(port, mood="sad", tags=[], notes="", date="")
        session, view = port.open("view-charts")
        assert menu(view)["value"] == "last-month"
        assert "| 😔 Sad | 1 |" in panel(view, "Distribution") and "Happy" not in panel(view, "Distribution")
        view = choose(port, session, view, "all-time")
        assert menu(view)["value"] == "all-time" and "| 😄 Happy | 1 |" in panel(view, "Distribution")
        svg = base64.b64decode(panel(view, "Trend").split("base64,")[1].split(")")[0]).decode()
        assert svg.count("<circle") == 2


def test_mood_damaged_diary(data):
    file = data / "mood" / "storage.json"
    file.parent.mkdir(parents=True)
    file.write_text('{"entries": "gone"}', encoding="utf-8")
    with drive(data, "mood") as port:
        for command in ["record-mood", "search-moods", "view-charts"]:
            assert "Diary Not Readable" in says(port.open(command)[1])
    assert file.read_text(encoding="utf-8") == '{"entries": "gone"}'


# --- Homepage ---------------------------------------------------------------------------------

def test_homepage(data):
    site = Site({
        "GET home.example.com/api/services": [
            {"name": "Медиа 🎬", "services": [{"name": "Player", "href": "http://192.168.1.5:8096/", "description": "Films", "icon": "jellyfin.png"}],
             "groups": [{"name": "Inner", "services": [{"name": "Deep", "href": "javascript:alert(1)", "icon": "mdi-home"}]}]}],
        "GET home.example.com/api/bookmarks": [{"name": "Dev", "bookmarks": [{"name": "Forge", "abbr": "FG", "href": "https://forge.example.org/x?token=1"}, {"name": "Nas", "href": "http://nas.lan/"}]}],
    })
    settings = {"homepageUrl": "https://home.example.com/"}
    with drive(data, "homepage", site) as port:
        session, view = fails_then_recovers(port, site, "services", preferences=settings)
        assert rows(view) == ["Player", "Deep"] and titles(view, "List.Section") == ["Медиа 🎬", "Медиа 🎬 › Inner"]
        assert item(view, "Player")["icon"].endswith("/dashboard-icons/png/jellyfin.png")
        press(port, session, view, "Open Player", "Player")
        press(port, session, view, "Open Homepage", "Deep")
        assert opened(port) == ["http://192.168.1.5:8096/", "https://home.example.com/"]
        session, view = fails_then_recovers(port, site, "bookmarks", preferences=settings)
        assert extras(view, "Forge") == ["FG"] and item(view, "Forge")["icon"].endswith("domain=forge.example.org")
        # The name of a machine at home is not sent to an icon service.
        assert "nas" not in json.dumps(item(view, "Nas")["icon"])
        press(port, session, view, "Open Forge", "Forge")
        assert opened(port)[-1] == "https://forge.example.org/x?token=1"
        site.table["GET home.example.com/api/services"] = (400, "Host validation failed for: home.example.com")
        assert "HOMEPAGE_ALLOWED_HOSTS" in says(port.open("services", preferences=settings)[1])
        site.table["GET home.example.com/api/services"] = []
        assert "No Services" in says(port.open("services", preferences=settings)[1])
        for address, words in [("", "Address Missing"), ("home", "Address Not Usable")]:
            session, view = port.open("services", preferences={"homepageUrl": address})
            assert words in says(view)
            press(port, session, view, "Open Settings")
        assert len(params_of(port, "host.settings.open")) == 2


# --- Drug Search ------------------------------------------------------------------------------

def drug(number, brand="PLAIN"):
    return {"application_number": f"NDA{number:06}", "sponsor_name": "SPONSOR",
            "products": [{"brand_name": f"{brand} {number}", "dosage_form": "TABLET", "route": "ORAL", "marketing_status": "Discontinued",
                          "active_ingredients": [{"name": "SUBSTANCE", "strength": "5MG **Federal Register note**"}]}]}


def drug_site():
    everything = [drug(n) for n in range(30)]

    def answer(query, *_):
        search, skip = query.get("search", ""), int(query.get("skip", 0))
        if "nothing" in search:
            return 404, {"error": {"code": "NOT_FOUND", "message": "No matches found!"}}
        if search.startswith("application_number:"):
            return {"meta": {"disclaimer": "Do not rely on openFDA to make decisions regarding medical care.", "last_updated": "2026-12-20"}, "results": [drug(7)]}
        return {"meta": {"results": {"total": len(everything)}}, "results": everything[skip:skip + 25]}
    return Site({"GET api.fda.gov/drug/drugsfda.json": answer})


def test_drug_search(data):
    site = drug_site()
    with drive(data, "drug-search", site) as port:
        session, view = fails_then_recovers(port, site, "search-drugs")
        assert len(rows(view)) == 25 and has_more(view)
        assert extras(view, "PLAIN 7") == ["TABLET", "ORAL", "NDA000007"]
        site.down = (503, "")
        view = more(port, session)
        assert "HTTP 503" in notice(view) and len(rows(view)) == 25 and has_more(view)
        site.down = None
        view = more(port, session)
        assert len(rows(view)) == 30 and not has_more(view)
        view = port.search(session, 'as" OR x:"pirin')
        assert 'openfda.generic_name:"as\\" OR x:\\"pirin"' in site.calls[-1][1]["search"]
        press(port, session, view, "Copy Application Number", "PLAIN 7")
        assert copied(port) == "NDA000007"
        press(port, session, view, "View on FDA API", "PLAIN 7")
        assert opened(port) == ["https://api.fda.gov/drug/drugsfda.json?search=application_number:%22NDA000007%22"]
        page = press(port, session, view, "View Details", "PLAIN 7")
        for part in ["# PLAIN 7", "**Marketing Status:** Discontinued", "SUBSTANCE - 5MG **Federal Register note**", "**Generic Name:** N/A",
                     "Please refer to official FDA documentation for medical decisions.", "Do not rely on openFDA to make decisions", "2026-12-20"]:
            assert part in says(page), (part, says(page))
        back(port, session, page)
        view = port.search(session, "nothing")
        assert "No Results" in says(view) and "wait" not in says(view)


# --- SmartThings ------------------------------------------------------------------------------

THINGS = "api.smartthings.com/v1"
TOKEN = "st-token-0123456789"


def things_site():
    state = {"mode": "m1"}

    def device(key, label, category, room="r1"):
        return {"deviceId": key, "label": label, "name": f"{label} name", "roomId": room, "deviceTypeName": "Zigbee", "components": [{"id": "main", "categories": [{"name": category}]}]}

    def devices(query, *_):
        if query.get("page") == "1":
            return {"items": [device("d2", "Plug", "SmartPlug")], "_links": {"next": {"href": "https://evil.example/v1/devices"}}}
        return {"items": [device("d1", "Лампа 💡", "Light"), device("d3", "Dark Lamp", "Light", "r9")], "_links": {"next": {"href": f"https://{THINGS}/devices?page=1"}}}

    def set_mode(_, body, __):
        state["mode"] = body["modeId"]
        return {"id": state["mode"]}
    status = {"components": {"main": {"switch": {"switch": {"value": "on", "timestamp": "2026-12-24T10:00:00Z"}}, "switchLevel": {"level": {"value": 40}}}}}
    return Site({
        f"GET {THINGS}/locations/loc-1/rooms": {"items": [{"roomId": "r1", "name": "Кухня"}, {"roomId": "r2", "name": "Attic"}]},
        f"GET {THINGS}/devices": devices,
        f"GET {THINGS}/devices/d1/status": status,
        f"POST {THINGS}/devices/d1/commands": {"results": [{"id": "c", "status": "ACCEPTED"}]},
        f"GET {THINGS}/locations/loc-1/modes": {"items": [{"id": "m1", "name": "Home"}, {"id": "m2", "label": "Away"}]},
        f"GET {THINGS}/locations/loc-1/modes/current": lambda *_: {"id": state["mode"]},
        f"PUT {THINGS}/locations/loc-1/modes/current": set_mode,
        f"GET {THINGS}/scenes": {"items": [{"sceneId": "s1", "sceneName": "Movie Night 🎬", "lastExecutedDate": 1700000000000}]},
        f"POST {THINGS}/scenes/s1/execute": {"status": "success"},
    })


HOME = {"apiToken": TOKEN, "locationId": "loc-1"}


def test_things_lights(data):
    site = things_site()
    commands = lambda: [call for call in site.calls if not call[0].startswith("GET")]  # noqa: E731
    with drive(data, "smartthings-connector", site, [TOKEN]) as port:
        session, view = fails_then_recovers(port, site, "show-lights", preferences=HOME)
        assert rows(view) == ["Лампа 💡", "Dark Lamp"] and all(call[3]["authorization"] == f"Bearer {TOKEN}" for call in site.calls)
        assert not site.sent("evil.example"), "the token followed a link to another host"
        assert item(view, "Лампа 💡")["subtitle"] == "Кухня" and extras(view, "Лампа 💡") == ["on"] and facts(view, "Лампа 💡")["Light Level"] == "40%"
        # Nobody knows whether this one is on, so there is nothing to toggle.
        assert extras(view, "Dark Lamp") == ["unknown"] and "Toggle Light" not in offers(view, "Dark Lamp")
        assert not commands()
        view = press(port, session, view, "Toggle Light", "Лампа 💡")
        assert extras(view, "Лампа 💡") == ["off"] and "Switched off" in notice(view)
        assert [call[2] for call in commands()] == [{"commands": [{"component": "main", "capability": "switch", "command": "off"}]}]
        for count, (answer, words) in enumerate([({"results": [{"status": "FAILED"}]}, "Did Not Switch"), ((500, {}), "HTTP 500"), (lost, "No Answer from SmartThings")], 2):
            site.table[f"POST {THINGS}/devices/d1/commands"] = answer
            view = press(port, session, view, "Toggle Light", "Лампа 💡")
            assert words in notice(view) and extras(view, "Лампа 💡") == ["off"] and len(commands()) == count, (words, notice(view), len(commands()))
        press(port, session, view, "Copy Device Info", "Лампа 💡")
        assert json.loads(copied(port))["deviceId"] == "d1"
        assert rows(port.search(session, "кухня")) == ["Лампа 💡"]


def test_things_modes_and_scenes(data):
    site = things_site()
    with drive(data, "smartthings-connector", site, [TOKEN]) as port:
        session, view = fails_then_recovers(port, site, "show-location-mode", preferences=HOME)
        assert extras(view, "Home") == ["Current"] and offers(view, "Home") == ["Refresh"]
        view = press(port, session, view, "Switch Location Mode", "Away")
        assert extras(view, "Away") == ["Current"] and "mode changed" in notice(view)
        assert [call[2] for call in site.sent("PUT")] == [{"modeId": "m2"}]
        site.table[f"PUT {THINGS}/locations/loc-1/modes/current"] = (403, {})
        view = press(port, session, view, "Switch Location Mode", "Home")
        assert "No Access" in notice(view) and extras(view, "Away") == ["Current"] and len(site.sent("PUT")) == 2

        session, view = fails_then_recovers(port, site, "show-scenes", preferences=HOME)
        assert "Last executed: Nov 1" in extras(view, "Movie Night 🎬")[0] and site.sent("GET api.smartthings.com/v1/scenes")[-1][1] == {"locationId": "loc-1"}
        assert not site.sent("POST")
        assert "Scene executed: Movie Night 🎬" in notice(press(port, session, view, "Execute Scene", "Movie Night 🎬"))
        assert len(site.sent("POST")) == 1


def test_things_rooms_and_devices(data):
    site = things_site()
    with drive(data, "smartthings-connector", site, [TOKEN]) as port:
        session, view = fails_then_recovers(port, site, "show-rooms", preferences=HOME)
        assert extras(view, "Кухня") == ["2 Devices"] and "- Plug" in panel(view, "Кухня") and "No devices found" in panel(view, "Attic")
        session, view = fails_then_recovers(port, site, "show-all-devices", preferences=HOME)
        assert titles(view, "Grid.Section") == ["Light", "SmartPlug"] and rows(view) == ["Лампа 💡", "Dark Lamp", "Plug"]
        page = press(port, session, view, "Show Details", "Plug")
        assert facts(page) == {"Type": "Zigbee", "Name": "Plug name"}
        assert len(rows(back(port, session, page))) == 3 and rows(port.search(session, "plug")) == ["Plug"]
        assert not [call for call in site.calls if not call[0].startswith("GET")]


def test_things_settings(data):
    site = things_site()
    with drive(data, "smartthings-connector", site, [TOKEN]) as port:
        session, view = port.open("show-lights", preferences={"apiToken": "", "locationId": "loc-1"})
        assert "API Token Missing" in says(view) and "24 hours" in says(view) and not site.calls
        press(port, session, view, "Create a Token")
        press(port, session, view, "Open Settings")
        assert opened(port) == ["https://account.smartthings.com/tokens"] and params_of(port, "host.settings.open")
        assert "Location ID Missing" in says(port.open("show-scenes", preferences={"apiToken": TOKEN})[1])
        site.down = (401, {})
        assert "API Token Not Accepted" in says(port.open("show-lights", preferences=HOME)[1])


# --- RescueTime -------------------------------------------------------------------------------

RESCUE = "www.rescuetime.com/anapi"
KEY = "rt-key-0123456789"
WRONG_KEY = (400, {"error": "# key not found", "messages": "key not found"})


def rescue_site():
    day = {"productivity_pulse": 71, "total_duration_formatted": "6h 5m", "all_productive_percentage": 60.5, "all_productive_duration_formatted": "3h 40m",
           "news_percentage": 12.0, "news_duration_formatted": "44m"}
    return Site({
        f"GET {RESCUE}/daily_summary_feed": [day],
        f"GET {RESCUE}/focustime_started_feed": [{"id": 1, "duration": 30, "duration_unit": "minutes", "created_at": "2026-12-24T10:00:00.000-06:00"}],
        f"GET {RESCUE}/alerts_feed": [{"id": 1, "alert_id": 77, "description": "Более 2 часов 🎉", "created_at": "2026-12-24T23:30:00.000-06:00"}],
        f"GET {RESCUE}/highlights_feed": [{"id": 1, "description": "Shipped it", "created_at": "2026-12-24T10:00:00.000-06:00"}],
        f"POST {RESCUE}/start_focustime": {}, f"POST {RESCUE}/end_focustime": {}, f"POST {RESCUE}/highlights_post": {}, f"POST {RESCUE}/offline_time_post": {},
    })


def test_rescuetime_focus(data):
    site, key = rescue_site(), {"APIkey": KEY}
    with drive(data, "rescuetime-focus-session-trigger", site, [KEY]) as port:
        reply = port.open("startFocusTime", preferences=key)[1]
        assert reply["mode"] == "no-view" and "25 minutes" in json.dumps(reply)
        port.open("startFocusTime", preferences={**key, "defaultFocusDuration": "50"})
        port.open("startFocusTime", preferences={**key, "defaultFocusDuration": "-1"})
        port.open("endFocusTime", preferences=key)
        assert [(call[0].split("/")[-1], call[1].get("duration")) for call in site.calls] == [("start_focustime", "25"), ("start_focustime", "50"), ("start_focustime", "-1"), ("end_focustime", None)]
        for value in ["soon", "0", "25.5", "99999"]:
            port.open("startFocusTime", preferences={**key, "defaultFocusDuration": value}, error="Duration Not Usable")
        port.open("startFocusTime", error="API Key Missing")
        assert len(site.calls) == 4
        for answer, words in [(WRONG_KEY, "API Key Not Accepted"), ((403, {}), "paid RescueTime plan"), ((500, {}), "HTTP 500"), (lost, "No Answer from RescueTime")]:
            before = len(site.calls)
            site.table[f"POST {RESCUE}/start_focustime"] = answer
            port.open("startFocusTime", preferences=key, error=words)
            assert len(site.calls) == before + 1, "a focus session was asked for twice"
        site.table[f"POST {RESCUE}/start_focustime"] = {}
        port.open("startFocusTime", preferences=key)


def test_rescuetime_feeds(data):
    site, key = rescue_site(), {"APIkey": KEY}
    with drive(data, "rescuetime-focus-session-trigger", site, [KEY]) as port:
        session, view = fails_then_recovers(port, site, "rescueTimeToday", preferences=key)
        assert site.calls[-1][1] == {"key": KEY, "date": datetime.now().strftime("%Y-%m-%d")}
        assert "Pulse: 71" in says(view) and "■■■■■■■□□□ 60.5%" in says(view) and says(view).index("📰 News") < says(view).index("⚙️ Utilities")
        press(port, session, view, "Copy Daily Breakdown")
        assert "| 📰 News | 44m | ■■□□□□□□□□ 12.0% |" in copied(port)
        press(port, session, view, "Open RescueTime Dashboard")

        session, view = fails_then_recovers(port, site, "focusTimeFeed", preferences=key)
        assert "Dec 24, 2026" in rows(view)[0] or "Dec 25, 2026" in rows(view)[0]
        assert extras(view, rows(view)[0]) == ["30 minutes"]
        press(port, session, view, "FocusTime Settings", rows(view)[0])

        session, view = fails_then_recovers(port, site, "alertsFeed", preferences=key)
        press(port, session, view, "Open Alert/Goal in RescueTime", "Более 2 часов 🎉")

        session, view = fails_then_recovers(port, site, "dailyHighlights", preferences=key)
        press(port, session, view, "Open Highlight in RescueTime", "Shipped it")
        assert opened(port) == [f"https://www.rescuetime.com/{path}" for path in (
            "dashboard", "settings/focustime", "browse/goals/77/by/hour/for/the/day/of/2026-12-24", "browse/highlights/for/the/day/of/2026-12-24")]

        for path in ("daily_summary_feed", "highlights_feed"):
            site.table[f"GET {RESCUE}/{path}"] = []
        assert "No Summary Yet" in says(port.open("rescueTimeToday", preferences=key)[1])
        assert "No Highlights Recorded" in says(port.open("dailyHighlights", preferences=key)[1])
        site.down = WRONG_KEY
        session, view = port.open("alertsFeed", preferences=key)
        assert "API Key Not Accepted" in says(view)
        press(port, session, view, "Open Settings")


def test_rescuetime_forms(data):
    site, key = rescue_site(), {"APIkey": KEY}
    with drive(data, "rescuetime-focus-session-trigger", site, [KEY]) as port:
        assert "API Key Missing" in says(port.open("logDailyHighlight")[1])
        session, view = port.open("logDailyHighlight", preferences=key)
        good = {"description-1": "Готово 🎉", "source": "Work", "highlight_date": "2026-12-24"}
        for values, words in [({**good, "description-1": " "}, "must not be empty"), ({**good, "description-1": "x" * 255}, "shorter than 255"), ({**good, "highlight_date": "soon"}, "Unknown Date")]:
            view = press(port, session, view, "Submit Highlight", **values)
            assert words in notice(view), notice(view)
        assert not site.calls
        site.down = (500, {})
        view = press(port, session, view, "Submit Highlight", **good)
        # After a failure the field keeps its name, and with it what was typed.
        assert "HTTP 500" in notice(view) and "description-1" in fields(view) and len(site.calls) == 1
        site.down = None
        view = press(port, session, view, "Submit Highlight", **good)
        assert "submitted" in notice(view) and "description-2" in fields(view) and len(site.calls) == 2
        assert site.calls[-1][2] == {"key": KEY, "description": "Готово 🎉", "source": "Work", "highlight_date": "2026-12-24"}

        session, view = port.open("logOfflineTime", preferences={**key, "defaultOfflineDuration": "45"})
        assert fields(view)["duration"]["defaultValue"] == "45"
        values = {"activity_name-1": "Поездка", "activity_details-1": "", "duration": "45", "start_date": "2026-12-24 18:30"}
        view = press(port, session, view, "Submit Offline Time", **{**values, "duration": "long"})
        assert "Duration Not Usable" in notice(view) and len(site.calls) == 2
        view = press(port, session, view, "Submit Offline Time", **values)
        assert site.calls[-1][2] == {"key": KEY, "activity_name": "Поездка", "activity_details": "", "duration": 45, "start_time": "2026-12-24 18:30:00"}
        assert "submitted" in notice(view) and len(site.calls) == 3


# --- LEGO Bricks ------------------------------------------------------------------------------

BRICKS = "GET rebrickable.com/api/v3/lego"
BRICK_KEY = "rb-key-0123456789"


def brick_site():
    def sets(query, *_):
        page = int(query["page"])
        name = f"{query.get('ordering', 'set')} {query['search']}".strip()
        return {"next": "https://rebrickable.com/x" if page < 2 else None, "results": [
            {"set_num": f"{page}-1", "name": f"{name} {page}", "year": 2026, "num_parts": 43, "set_img_url": "https://cdn.rebrickable.com/a.jpg", "set_url": f"https://rebrickable.com/sets/{page}-1/"}]}
    return Site({
        f"{BRICKS}/colors/": {"next": None, "results": [{"id": 1, "name": "Blue", "rgb": "0055BF"}, {"id": 2, "name": "Красный", "rgb": "C91A09"}]},
        f"{BRICKS}/minifigs/": {"next": None, "results": [{"set_num": "fig-1", "name": "Pilot", "num_parts": 4, "set_img_url": None, "set_url": "https://rebrickable.com/minifigs/fig-1/"}]},
        f"{BRICKS}/parts/": {"next": None, "results": [{"part_num": "3001", "name": "Brick 2 x 4", "part_img_url": "https://cdn.rebrickable.com/p.jpg", "part_url": "https://rebrickable.com/parts/3001/"}]},
        f"{BRICKS}/sets/": sets,
    })


def test_lego_grids(data):
    site, key = brick_site(), {"apiKey": BRICK_KEY}
    with drive(data, "lego-bricks", site, [BRICK_KEY]) as port:
        session, view = fails_then_recovers(port, site, "colors", preferences=key)
        assert rows(view) == ["Blue", "Красный"] and item(view, "Blue")["content"] == {"color": "#0055BF"}
        assert site.calls[-1][3]["authorization"] == f"key {BRICK_KEY}"
        press(port, session, view, "Copy Color", "Blue")
        assert copied(port) == "0055BF" and rows(port.search(session, "КРАС")) == ["Красный"]
        session, view = fails_then_recovers(port, site, "minifigs", preferences=key)
        assert item(view, "Pilot")["content"].endswith("nil_mf.jpg") and item(view, "Pilot")["subtitle"] == "4 parts"
        session, view = fails_then_recovers(port, site, "parts", preferences=key)
        press(port, session, view, "Open in Browser", "Brick 2 x 4")
        assert opened(port) == ["https://rebrickable.com/parts/3001/"]


def test_lego_sets(data):
    site, key = brick_site(), {"apiKey": BRICK_KEY}
    with drive(data, "lego-bricks", site, [BRICK_KEY]) as port:
        session, view = fails_then_recovers(port, site, "sets", preferences=key)
        assert rows(view) == ["set 1"] and has_more(view)
        view = more(port, session)
        assert rows(view) == ["set 1", "set 2"] and not has_more(view) and facts(view, "set 2")["Num. of parts"] == "43"
        view = port.search(session, "замок & co")
        assert rows(view) == ["set замок & co 1"]
        press(port, session, view, "View on Rebrickable", "set замок & co 1")
        assert opened(port) == ["https://rebrickable.com/sets/1-1/"]
        session, view = fails_then_recovers(port, site, "latest-sets", preferences=key)
        assert rows(view) == ["-year 1"] and extras(view, "-year 1") == ["2026"]
        session, view = port.open("sets")
        assert "API Key Missing" in says(view)
        press(port, session, view, "Open Settings")
        press(port, session, view, "Open Rebrickable API Page")
        site.down = (401, {"detail": "Invalid key"})
        assert "API Key Not Accepted" in says(port.open("sets", preferences=key)[1])


# --- News -------------------------------------------------------------------------------------

def feed(*stories):
    entries = "".join(f"<item><title><![CDATA[{title}]]></title><link>{link}</link><guid>{link}</guid><dc:creator>A. Writer</dc:creator>"
                      f"<pubDate>Thu, 24 Dec 2026 12:00:00 GMT</pubDate></item>" for title, link in stories)
    return 200, f'<?xml version="1.0"?><rss version="2.0"><channel><title>News</title>{entries}</channel></rss>'


def test_espn(data):
    site = Site({"GET www.espn.com/espn/rss/news": feed(("Финал 🎉", "https://www.espn.com/a"), ("Bad", "javascript:alert(1)")),
                 "GET www.espn.com/espn/rss/nba/news": feed(("Tip-off", "https://www.espn.com/b"))})
    with drive(data, "espn", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert rows(view) == ["Финал 🎉", "Bad"] and offers(view, "Bad") == ["Refresh"] and item(view, "Финал 🎉")["subtitle"] == "A. Writer"
        assert "Dec 24" in extras(view, "Финал 🎉")[0] or "Dec 25" in extras(view, "Финал 🎉")[0]
        press(port, session, view, "Open in Browser", "Финал 🎉")
        press(port, session, view, "Copy Link", "Финал 🎉")
        assert opened(port) == ["https://www.espn.com/a"] and copied(port) == "https://www.espn.com/a"
        assert rows(choose(port, session, view, "nba/news")) == ["Tip-off"]
        # The choice is remembered. A feed that fails leaves the menu, so another can be chosen.
        assert rows(port.open("index")[1]) == ["Tip-off"]
        session, view = port.open("index")
        view = choose(port, session, view, "golf/news")
        assert "HTTP 404" in says(view) and rows(choose(port, session, view, "news")) == ["Финал 🎉", "Bad"]


def test_macstories(data):
    site = Site({"GET www.macstories.net/feed/json": {"items": [
        {"url": "https://www.macstories.net/1", "title": "Обзор &amp; 🎉", "authors": [{"name": "A. Writer", "avatar": "https://www.macstories.net/a.png"}], "date_published": "2026-12-24T12:00:00Z", "content_html": "<p>x</p>"},
        {"url": "file:///etc/passwd", "title": "Bad"}]}})
    with drive(data, "macstories", site) as port:
        session, view = fails_then_recovers(port, site, "browse-articles")
        assert rows(view) == ["Обзор & 🎉"] and item(view, "Обзор & 🎉")["subtitle"] == "A. Writer"
        press(port, session, view, "Open in Browser", "Обзор & 🎉")
        assert opened(port) == ["https://www.macstories.net/1"]
        site.table["GET www.macstories.net/feed/json"] = {"items": []}
        assert "No Articles" in says(press(port, session, view, "Refresh", "Обзор & 🎉"))


def test_ars_technica(data):
    site = Site({"GET feeds.arstechnica.com/arstechnica/index": feed(("Космос & наука 🚀", "https://arstechnica.com/1"))})
    with drive(data, "ars-technica", site) as port:
        session, view = fails_then_recovers(port, site, "index")
        assert rows(view) == ["Космос & наука 🚀"]
        press(port, session, view, "Open in Browser", rows(view)[0])
        press(port, session, view, "Copy Link", rows(view)[0])
        assert opened(port) == ["https://arstechnica.com/1"] and copied(port) == "https://arstechnica.com/1"
        site.table["GET feeds.arstechnica.com/arstechnica/index"] = feed()
        assert "No Stories" in says(press(port, session, view, "Refresh", rows(view)[0]))


# --- theSVG -----------------------------------------------------------------------------------

def drawing(name):
    return f'<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" fill="currentColor"><title>{name}</title><path stroke-width="2" d="M0 0"/></svg>'


def svg_site():
    def icon(slug, title, categories, *variants, **extra):
        return {"slug": slug, "title": title, "aliases": [], "categories": categories, "hex": "ff0000", "license": "MIT", "url": "https://acme.example/",
                "variants": {name: f"/icons/{slug}/{name}.svg" for name in variants}, **extra}

    def glyph(slug, title, tags, group):
        return {"slug": slug, "title": title, "category": "Alerts", "tags": tags, "set": group}
    icons = [icon("acme", "Acme", ["Software", "AI"], "default", "mono", aliases=["Acme Inc"]), icon("acme-cloud", "Acme Cloud", ["Cloud"], "default"),
             icon("flag-fr", "France", ["Flags"], "default", "square", aliases=["fr", "🇫🇷"]), icon("flag-gb-eng", "England", ["Flags"], "default")]
    table = {
        "/api/icons-full.json": icons, "/api/categories.json": {"categories": [{"name": "Software", "count": 1}, {"name": "Cloud", "count": 1}]},
        "/api/ui-icons.json": {"looks": ["outline", "solid"], "icons": [glyph("bell", "Bell", ["ring"], "launch"), glyph("alarm", "Alarm", ["ring"], "more")]},
        **{path: (200, drawing(f"{i['slug']} {name}")) for i in icons for name, path in i["variants"].items()},
        **{f"/ui/{slug}/{look}.svg": (200, drawing(f"{slug} {look}")) for slug in ("bell", "alarm") for look in ("outline", "solid")},
    }
    return Site({f"GET thesvg.org{path}": answer for path, answer in table.items()})


def test_thesvg_brands(data):
    site = svg_site()
    with drive(data, "thesvg", site) as port:
        session, view = fails_then_recovers(port, site, "search-icons")
        assert rows(view) == ["Acme", "Acme Cloud"] and extras(view, "Acme") == ["2 variants"], "flags have their own command"
        assert offers(view, "Acme")[:2] == ["Copy SVG", "Show Details"]
        site.table["GET thesvg.org/icons/acme/default.svg"], kept = (200, "<html>"), site.table["GET thesvg.org/icons/acme/default.svg"]
        failed = press(port, session, view, "Copy SVG", "Acme")
        assert "SVG Not Available" in notice(failed) and not params_of(port, "host.clipboard.write")
        site.table["GET thesvg.org/icons/acme/default.svg"] = kept
        view = press(port, session, failed, "Copy SVG", "Acme")
        assert copied(port) == drawing("acme default") and "Copied Acme SVG" in notice(view)
        page = press(port, session, view, "Show Details", "Acme")
        assert "## Variants (2)" in says(page) and "<title>acme default</title>" in says(page) and facts(page)["License"] == "MIT"
        press(port, session, page, "Copy Hex Color")
        assert copied(port) == "#ff0000"
        page = press(port, session, page, "Copy mono SVG")
        assert copied(port) == drawing("acme mono")
        page = press(port, session, page, "Copy as JSX Component")
        assert "export function AcmeIcon(props)" in copied(port) and 'strokeWidth="2"' in copied(port)
        press(port, session, page, "Open Brand Website")
        assert opened(port) == ["https://acme.example/"]
        view = back(port, session, page)
        view = choose(port, session, view, "Cloud")
        assert rows(view) == ["Acme Cloud"]
        view = choose(port, session, view, "all")
        assert rows(port.search(session, "acme inc")) == ["Acme"]
        view = port.search(session, "zzz")
        assert "No Icons Found" in says(view)
        view = press(port, session, port.search(session, ""), "Toggle Layout", "Acme")
        # The layout is remembered until the setting changes.
        assert view["root"]["type"] == "Grid" and port.open("search-icons")[1]["root"]["type"] == "Grid"
        assert offers(port.open("search-icons", preferences={"primaryAction": "showDetails"})[1], "Acme")[0] == "Show Details"


def test_thesvg_flags_and_saving(data):
    site, folders = svg_site(), {name: data / name for name in ("downloads", "desktop", "chosen")}
    env = {"TEZBAR_PORT_DOWNLOADS": str(folders["downloads"]), "TEZBAR_PORT_DESKTOP": str(folders["desktop"])}
    with drive(data / "own", "thesvg", site, env=env) as port:
        session, view = fails_then_recovers(port, site, "search-flags")
        assert rows(view) == ["France", "England"]
        assert rows(port.search(session, "🇫🇷")) == ["France"]
        view = port.search(session, "")
        press(port, session, view, "Copy Code GB-ENG", "England")
        assert copied(port) == "GB-ENG" and "Copy Flag Emoji 🇫🇷" in offers(view, "France")
        view = choose(port, session, view, "square")
        assert rows(view) == ["France"] and menu(port.open("search-flags")[1])["value"] == "square"
        for title, folder in [("Downloads", "downloads"), ("Downloads", "downloads"), ("Desktop", "desktop"), ("Chosen Folder", "downloads")]:
            view = press(port, session, view, f"Save SVG to {title}", "France")
            assert "Saved flag-fr-square" in notice(view) and str(folders[folder]) in notice(view)
        assert sorted(f.name for f in folders["downloads"].iterdir()) == ["flag-fr-square (2).svg", "flag-fr-square (3).svg", "flag-fr-square.svg"]
        assert (folders["desktop"] / "flag-fr-square.svg").read_text(encoding="utf-8") == drawing("flag-fr square")
        press(port, session, view, "Paste SVG into Frontmost App", "France")
        assert params_of(port, "host.clipboard.pasteText") == [{"text": drawing("flag-fr square")}]
        page = press(port, session, view, "Show Details", "France")
        assert facts(page)["Code"] == "FR" and facts(page)["About"] == "Flag of France, in 2 shapes."
        assert page["title"] == "France (square)"
        page = press(port, session, page, "Next Look")
        assert page["title"] == "France (default)" and "/flag-fr/default.svg" in says(page)
        session, view = port.open("search-flags", preferences={"saveFolder": str(folders["chosen"])})
        press(port, session, view, "Save SVG to Chosen Folder", "France")
        assert (folders["chosen"] / "flag-fr-square.svg").is_file()


def test_thesvg_ui_icons(data):
    site = svg_site()
    with drive(data, "thesvg", site) as port:
        session, view = fails_then_recovers(port, site, "search-ui-icons")
        assert rows(view) == ["Bell"] and titles(view, "Grid.Section") == ["Essentials"]
        light = item(view, "Bell")["content"]["source"]["light"]
        assert b'fill="#1a1a1a"><title>bell outline' in base64.b64decode(light.split(",")[1])
        view = choose(port, session, view, "solid")
        press(port, session, view, "Copy as CSS Background", "Bell")
        assert copied(port).startswith('background-image: url("data:image/svg+xml,%3Csvg') and "solid" in copied(port)
        view = port.search(session, "ring")
        assert rows(view) == ["Alarm", "Bell"]
        page = press(port, session, view, "Show Details", "Bell")
        assert page["title"] == "Bell (solid)" and "data:image/svg+xml;base64," in says(page) and facts(page)["Category"] == "Alerts"
        gallery = press(port, session, page, "Compare All Looks")
        assert rows(gallery) == ["outline", "solid"]
        gallery = press(port, session, gallery, "Copy SVG", "outline")
        assert copied(port) == drawing("bell outline")
        page = back(port, session, gallery)
        assert rows(press(port, session, page, "Browse Similar Icons")) == ["Alarm"]
        assert menu(port.open("search-ui-icons")[1])["value"] == "solid"


def test_thesvg_quick_copy(data):
    site = svg_site()
    with drive(data, "thesvg", site) as port:
        site.down = (503, "")
        port.open("copy-icon", arguments={"query": "acme"}, error="HTTP 503")
        site.down = None
        reply = port.open("copy-icon", arguments={"query": " ACME inc "})[1]
        assert copied(port) == drawing("acme default") and "Copied Acme SVG" in json.dumps(reply)
        port.open("copy-icon", arguments={"query": "acme"}, preferences={"defaultVariant": "mono"})
        assert copied(port) == drawing("acme mono")
        # A brand without that variant gives its usual one.
        port.open("copy-icon", arguments={"query": "cloud"}, preferences={"defaultVariant": "mono"})
        assert copied(port) == drawing("acme-cloud default")
        for query, words in [("нет такого", "No icon found"), (" ", "Type the name")]:
            port.open("copy-icon", arguments={"query": query}, error=words)
        assert len(params_of(port, "host.clipboard.write")) == 3


# --- React DevTools ---------------------------------------------------------------------------

def install_devtools(folder):
    """What `npm install -g react-devtools` leaves behind, without any real program."""
    modules = folder / "node_modules"
    program = "Electron.app/Contents/MacOS/Electron" if MAC else "electron.exe"
    files = {"react-devtools/package.json": '{"name": "react-devtools"}', "react-devtools/app.js": "", "electron/path.txt": program, f"electron/dist/{program}": ""}
    for name, text in files.items():
        (modules / name).parent.mkdir(parents=True, exist_ok=True)
        (modules / name).write_text(text, encoding="utf-8")
    return (modules / "react-devtools/app.js").resolve(), (modules / "electron/dist" / program).resolve()


@windows_only
def test_react_devtools(data):
    folder = data / "npm 📦"
    folder.mkdir()
    # The place of the system programs stays, or Windows could not start the extension itself.
    env = {"PATH": os.pathsep.join([str(folder), os.path.join(os.environ["SystemRoot"], "System32")])}
    with drive(data / "own", "react-devtools", effects={"host.shell.openWithApp": True}, env=env) as port:
        port.open("react-devtools", error="npm install -g react-devtools")
        assert not port.calls
        script, program = install_devtools(folder)
        reply = port.open("react-devtools")[1]
        assert reply["mode"] == "no-view" and params_of(port, "host.shell.openWithApp") == [{"path": str(script), "appPath": str(program)}]
    with drive(data / "own", "react-devtools", effects={"host.shell.openWithApp": False}, env=env) as port:
        port.open("react-devtools", error="could not start React DevTools")


@mac_only
def test_react_devtools_on_a_mac(data):
    folder = data / "npm 📦"
    folder.mkdir()
    tools = FakeTools(data, open="")
    with drive(data / "own", "react-devtools", env={**tools.env, "PATH": str(folder)}) as port:
        port.open("react-devtools", error="npm install -g react-devtools")
        assert not tools.calls()
        script, program = install_devtools(folder)
        assert port.open("react-devtools")[1]["mode"] == "no-view"
        assert tools.calls() == [["open", "-n", "-a", str(program.parents[2]), "--args", str(script)]]
        tools.put("open", "sys.exit(1)")
        port.open("react-devtools", error="could not start React DevTools")


if __name__ == "__main__":
    run(globals())
