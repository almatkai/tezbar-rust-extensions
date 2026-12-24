"""Protocol tests for the sport-games lane. Run through tools/verify.py."""
from base64 import b64encode
from datetime import date, datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import parse_qs, quote
import json
import os
import sys
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
OPEN = {"host.shell.open": True}
COPY = {"host.clipboard.write": True}
SETTINGS = {"host.settings.open": True}


# Helpers

def header(headers, name):
    return next((value for key, value in headers.items() if key.lower() == name.lower()), "")


def words(view):
    """Everything a view shows, as one text."""
    return json.dumps(view["root"], ensure_ascii=False)


def row(view, part):
    for props in items(view):
        if part in props["title"]:
            return props
    raise AssertionError(f"No row with {part!r} in {titles(view)}")


def notes(item):
    return [accessory["text"] for accessory in item["accessories"]]


def markdown(view):
    assert view["root"]["type"] == "Detail", view["root"]["type"]
    return view["root"]["props"]["markdown"]


def facts(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("Metadata.Label")}


def sections(view):
    return [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]


def empty(view):
    found = [n["props"] for n in nodes(view["root"]) if n["type"] == "List.EmptyView"]
    assert len(found) == 1, words(view)[:500]
    return found[0]["title"] + " | " + found[0]["description"]


def go(port, session, view, title, item=None, **values):
    return port.act(session, action(view, title, item), **values)


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def primary(view, item):
    return next(a["title"] for a in view["actions"] if a["id"] == item["actionIds"][0])


def page(script, data):
    return f'<html><script id="{script}" type="application/json">{json.dumps(data)}</script></html>'


def stamp(moment):
    return moment.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def noon(days=0):
    return datetime.combine(date.today() + timedelta(days=days), datetime.min.time()).replace(hour=12).astimezone()


class Switch:
    """Routes that fail with `status` until it is None."""

    def __init__(self, routes, status=None):
        self.routes, self.status = routes, status

    def __call__(self, *call):
        if self.status:
            return self.status, "broken"
        return self.routes(*call)


def fails_and_recovers(data, slug, command, routes, check, *, statuses=(500, 429, 404, 200), **options):
    """Each failure gives a readable screen, and Refresh brings the real one."""
    switch = Switch(routes)
    with web(switch) as (origin, _):
        for status in statuses:
            # A new process each time: a success is kept for a minute.
            with Port(BINS, LANE, slug, data / str(status), origin=origin) as port:
                switch.status = status
                session, view = port.open(command, **options)
                said = empty(view)
                assert "Could not load" in said and "panicked" not in said, said
                view = go(port, session, view, "Refresh")
                assert "Could not load" in empty(view)
                switch.status = None
                check(go(port, session, view, "Refresh"))

# Fotcast

def fm_game(number, home, away, start, league=None, **status):
    raw = {"id": number, "home": {"id": home[0], "name": home[1]}, "away": {"id": away[0], "name": away[1]},
           "status": {"utcTime": stamp(start), "started": False, "finished": False, "cancelled": False, **status}}
    if league:
        raw["tournament"] = {"leagueId": league[0], "name": league[1]}
    return raw


ARSENAL, CHELSEA, KAIRAT = (9825, "Arsenal"), (8455, "Chelsea"), (555, "Кайрат ⚽")


class FotMob:
    def __init__(self):
        now = datetime.now().astimezone()
        self.broken, self.score = set(), [1, 0]
        self.premier = [
            fm_game(1, ARSENAL, CHELSEA, noon(), started=True, finished=True, scoreStr="3 - 1", reason={"long": "Full-Time"}),
            fm_game(2, CHELSEA, ARSENAL, noon(1)),
        ]
        self.live = fm_game(3, KAIRAT, ARSENAL, now - timedelta(minutes=30), started=True, scoreStr="1 - 0",
                            liveTime={"short": "31"}, league=(9, "Kazakhstan Cup"))

    def __call__(self, method, host, path, query, headers, body):
        if host == "apigw.fotmob.com":
            term = parse_qs(query)["term"][0]
            hit = [{"options": [{"text": "Кайрат ⚽|555", "payload": {"id": "555", "leagueName": "Premier Liga"}}]}]
            return 200, {"teamSuggest": hit if term in "кайрат" else [], "leagueSuggest": []}
        assert host == "www.fotmob.com" and method == "GET", (host, path)
        kind, number = path.strip("/").split("/")[:2]
        if number in self.broken:
            return 500, ""
        if kind == "leagues":
            games = self.premier if number == "47" else []
            name = {"47": "Premier League", "42": "Champions League"}.get(number, f"League {number}")
            props = {"details": {"name": name}, "fixtures": {"allMatches": games}}
        elif kind == "teams":
            team = {"details": {"name": "Кайрат ⚽"}, "fixtures": {"allFixtures": {"fixtures": [self.live]}}}
            props = {"fallback": {f"team-{number}": team}}
        else:
            live = number == "3"
            game = self.live if live else self.premier[0]
            score = self.score if live else [3, 1]
            props = {
                "general": {"matchId": number, "leagueId": 47, "leagueName": "Premier League", "leagueRoundName": "17"},
                "header": {"teams": [{**game["home"], "score": score[0]}, {**game["away"], "score": score[1]}], "status": game["status"]},
                "content": {
                    "matchFacts": {
                        "infoBox": {"Stadium": {"name": "Emirates", "city": "London"}, "Attendance": 60000},
                        "events": {"events": [{"type": "Goal", "timeStr": 12, "isHome": True, "nameStr": "S_aka", "newScore": [1, 0]}]}},
                    "lineup": {"homeTeam": {"formation": "4-3-3", "starters": [{"name": "Raya", "shirtNumber": "1"}]}},
                    "stats": {"Periods": {"All": {"stats": [{"key": "top_stats", "stats": [{"title": "Corners", "stats": [5, 2]}]}]}}}},
            }
        return 200, page("__NEXT_DATA__", {"props": {"pageProps": props}})


def test_fotcast_matches_and_one_match(data):
    with web(FotMob()) as (origin, _), Port(BINS, LANE, "fotcast", data, OPEN, origin=origin) as port:
        session, view = port.open("matches")
        assert view["title"] == "Matches: Today" and sections(view) == ["Premier League"], words(view)[:500]
        assert titles(view) == ["Arsenal 3–1 Chelsea"]
        game = row(view, "Arsenal")
        assert notes(game) == ["Full time", "12:00"] and primary(view, game) == "Show Match"
        assert port.refresh(session)["mode"] == "unchanged", "nothing is live"
        go(port, session, view, "Open Match in FotMob", game)
        go(port, session, view, "Open Premier League in FotMob", game)
        assert [c[1]["target"] for c in port.calls] == ["https://www.fotmob.com/match/1", "https://www.fotmob.com/leagues/47"]

        detail = go(port, session, view, "Show Match", game)
        text = markdown(detail)
        assert "# Arsenal 3–1 Chelsea" in text and "**12'** ⚽ S\\_aka, Arsenal (1–0)" in text, text
        assert "Corners: 5 – 2" in text and "- 1 Raya" in text, text
        assert facts(detail)["Stadium"] == "Emirates, London" and facts(detail)["Round"] == "Round 17"

        view = back(port, session, detail)
        view = go(port, session, view, "Next Day")
        assert view["title"] == "Matches: Tomorrow" and titles(view) == ["Chelsea – Arsenal"]
        view = go(port, session, view, "Go to Today")
        form = go(port, session, view, "Choose Date")
        port.act(session, action(form, "Show Matches"), date="soon", error="Enter a date")
        view = go(port, session, form, "Show Matches", date=str(date.today() + timedelta(days=1)))
        assert titles(view) == ["Chelsea – Arsenal"]
        view = choose(port, session, view, "42")
        assert "no matches on this day" in empty(view)
        assert port.open("matches")[1]["root"]["props"]["searchBarAccessory"]["props"]["value"] == "42", "the league is remembered"


def test_fotcast_favorites_and_live_score(data):
    site = FotMob()
    with web(site) as (origin, _), Port(BINS, LANE, "fotcast", data, OPEN, origin=origin) as port:
        session, view = port.open("favorites")
        assert "No favorites yet" in empty(view)
        assert "Nothing found" in empty(port.search(session, "zzz 🙂"))
        view = port.search(session, "кайрат")
        team = row(view, "Кайрат ⚽")
        assert primary(view, team) == "Favorite Кайрат ⚽" and team["subtitle"] == "Premier Liga"
        view = go(port, session, view, "Favorite Кайрат ⚽", team)
        assert view["effects"][0]["title"] == "Кайрат ⚽ is now a favorite" and notes(row(view, "Кайрат")) == ["★"]
        assert titles(port.search(session, "")) == ["Кайрат ⚽"]

        day, view = port.open("matches")
        assert sections(view)[0] == "★ Your Teams" and notes(row(view, "Кайрат"))[0] == "Live 31'"
        assert port.refresh(day)["mode"] == "view", "a live match is updated"
        detail = go(port, day, view, "Show Match", row(view, "Кайрат"))
        assert "# Кайрат ⚽ 1–0 Arsenal" in markdown(detail)
        site.score = [2, 0]
        assert "# Кайрат ⚽ 2–0 Arsenal" in markdown(port.refresh(day))
        site.broken = {"3"}
        assert port.refresh(day)["mode"] == "unchanged", "a failed update keeps the screen"

        view = port.search(session, "")
        go(port, session, view, "Unfavorite Кайрат ⚽")
        assert "No favorites yet" in empty(port.open("favorites")[1])


def test_fotcast_failures(data):
    site = FotMob()
    fails_and_recovers(data, "fotcast", "matches", site, lambda view: row(view, "Arsenal"))
    site.broken = {"42"}
    with web(site) as (origin, _), Port(BINS, LANE, "fotcast", data / "part", origin=origin) as port:
        _, view = port.open("matches")
        assert titles(view) == ["Arsenal 3–1 Chelsea", "1 calendar could not be loaded"]


# LaLiga

SEASON = date.today().year - (date.today().month < 7)
SEASON_NAME = f"{SEASON}-{(SEASON + 1) % 100:02}"


def ll_team(slug, name, number=1):
    return {"id": number, "slug": slug, "nickname": name, "name": name + " CF", "shortname": name[:3].upper(),
            "shield": {"url": "https://assets.example/s.png"}, "venue": {"name": "Стадион"}}


BARCA, MADRID = ll_team("fc-barcelona", "Barça", 1), ll_team("real-madrid", "Real Madrid", 2)


def ll_game(slug, home, away, start, status, score=(None, None), cup=("laliga-easports", "LALIGA EA SPORTS"), week="Matchday 17"):
    return {"slug": slug, "date": stamp(start), "time": stamp(start), "status": status, "home_score": score[0], "away_score": score[1],
            "home_team": home, "away_team": away, "venue": {"name": "Camp Nou"}, "gameweek": {"name": week},
            "competition": {"slug": cup[0], "name": cup[1]}}


UCL = ("champions-league", "Champions League")
LL_PAST = ll_game("ucl-1", MADRID, BARCA, noon(-7), "FullTime", (2, 1), UCL)
LL_NEXT = ll_game("liga-9", BARCA, MADRID, noon(7), "PreMatch")


def laliga(method, host, path, query, headers, body):
    if host == "apim.laliga.com":
        if header(headers, "Ocp-Apim-Subscription-Key") != "good-key":
            return 401, {"message": "invalid subscription key"}
        if path.endswith("/matches"):
            assert "week=6" in query, query
            other = ll_game("ucl-2", ll_team("arsenal", "Arsenal"), ll_team("psg", "PSG"), noon(1), "PreMatch", cup=UCL)
            return 200, {"matches": [LL_PAST, other]}
        if path.endswith("/squad-manager"):
            person = {"name": "Pedri", "slug": "pedri", "country": {"id": "ES"}}
            return 200, {"squads": [{"person": person, "shirt_number": 8, "position": {"id": 3, "name": "Midfielder"}}]}
        assert path.endswith("laliga-santander-2020/standing"), path
        return 200, {"standings": [{"position": 1, "points": 86, "team": ll_team("atletico", "Atlético")}]}
    assert host == "www.laliga.com" and path.startswith("/en-GB/"), (host, path)
    path = path.removeprefix("/en-GB/")
    if path.endswith("/standing"):
        table = [{"position": 1, "previous_position": 2, "points": 40, "played": 16, "won": 13, "drawn": 1, "lost": 2,
                  "goals_for": 45, "goals_against": 12, "team": BARCA},
                 {"position": 2, "previous_position": 1, "points": 38, "played": 16, "team": MADRID}]
        props = {"standings": table if path.startswith("laliga-easports") else []}
    elif path.startswith("laliga-easports/results"):
        week = int(path.rsplit("-", 1)[1]) if "gameweek" in path else 17
        game = ll_game(f"liga-{week}", BARCA, MADRID, noon(), "FullTime", (1, 1))
        props = {"matches": [game], "gameweek": {"week": week}, "gameweekList": [{"week": n, "date": stamp(noon())} for n in (16, 17, 18)]}
    elif path.endswith("/clubs"):
        props = {"teams": [BARCA, MADRID]}
    elif path.endswith("/results"):
        props = {"matches": [LL_PAST]}
    elif path.endswith("/next-matches"):
        props = {"matches": [LL_NEXT]}
    elif path.startswith("clubs/"):
        props = {"club": {**BARCA, "web": "https://www.fcbarcelona.com", "twitter": "@FCBarcelona", "foundation": "1899-11-29T00:00:00Z"},
                 "faqsData": {"position": 1, "player_scorer": "Lewandowski", "player_goals": 12}}
    elif path.startswith("match/"):
        lineup = {"starts": [{"shirt_number": 8, "person": {"name": "Pedri"}}], "subs": [{"shirt_number": 9, "person": {"name": "Ferran"}}]}
        event = {"clock": 44, "match_event_kind": {"collection": "goal", "name": "Goal"},
                 "lineup": {"team": {"id": 1}, "person": {"nickname": "Pedri"}}}
        props = {"match": ll_game(path.removeprefix("match/"), BARCA, MADRID, noon(), "FullTime", (1, 1)), "events": [event],
                 "data": {"lineups": {"home": lineup, "away": lineup}, "stats": {"home": {"won_corners": 5}, "away": {}},
                          "comments": [{"time": 44, "content": "¡Gol! [Pedri]"}]}}
    elif path.startswith("player/"):
        props = {"player": {"name": "Pedri", "height": 174, "squads": [{"position": {"name": "Midfielder"}, "team": BARCA}]}}
    else:
        assert path.startswith("other-competitions/"), path
        weeks = [{"week": n, "name": f"Matchday {n}"} for n in range(1, 9)]
        props = {"subscription": {"slug": "champions-league-2026", "teams": [BARCA, MADRID] if "champions" in path else [],
                                  "rounds": [{"gameweeks": weeks}], "current_gameweek": {"week": 6}}}
    return 200, page("__NEXT_DATA__", {"props": {"pageProps": props}})


def test_laliga_table_club_and_squad(data):
    with web(laliga) as (origin, _), Port(BINS, LANE, "laliga", data, {**OPEN, **SETTINGS}, origin=origin) as port:
        session, view = port.open("standing", preferences={"club": "fc-barcelona"})
        assert titles(view) == ["1. Barça ★", "2. Real Madrid"], titles(view)
        first = row(view, "Barça")
        assert notes(first) == ["▲ 1", "16 played", "45:12 (+33)", "40 pts"] and primary(view, first) == "Show Club"
        club = go(port, session, view, "Show Club", first)
        assert "- Top scorer: Lewandowski, 12 goals" in markdown(club) and facts(club)["Founded"] == "29 Nov 1899"
        go(port, session, club, "Open Club Website")
        assert port.calls[0][1]["target"].rstrip("/") == "https://www.fcbarcelona.com"

        matches = go(port, session, club, "Show Matches")
        assert sections(matches) == ["Upcoming", "Results"] and titles(matches) == ["Barça – Real Madrid", "Real Madrid 2–1 Barça"]
        club = back(port, session, matches)
        squad = go(port, session, club, "Show Squad")
        assert "needs a working LaLiga API key" in words(squad) and "Pedri" in titles(squad) and "Ferran" in titles(squad)
        go(port, session, squad, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"

        view = go(port, session, back(port, session, back(port, session, squad)), "Choose Season")
        old = go(port, session, view, "Show Season", row(view, "2020/21"))
        assert "2020-21" in old["title"] and "need a working LaLiga API key" in empty(old)
        assert row(go(port, session, old, "Show Current Season"), "Barça")


def test_laliga_with_a_working_key(data):
    key = {"apikey": "good-key"}
    with web(laliga) as (origin, _), Port(BINS, LANE, "laliga", data, origin=origin) as port:
        session, view = port.open("standing", preferences=key)
        seasons = go(port, session, view, "Choose Season")
        old = go(port, session, seasons, "Show Season", row(seasons, "2020/21"))
        assert titles(old) == ["1. Atlético"], titles(old)
        session, view = port.open("club", preferences=key)
        squad = go(port, session, view, "Show Squad", row(view, "Barça"))
        assert sections(squad) == ["Midfielder"] and notes(row(squad, "Pedri")) == ["8"]
        assert facts(go(port, session, squad, "Show Player"))["Height"] == "174 cm"
        _, view = port.open("other", preferences=key)
        assert view["title"] == "Champions League, Matchday 6" and "Arsenal – PSG" in titles(view), titles(view)
        assert "good-key" not in words(view)


def test_laliga_results_and_one_match(data):
    with web(laliga) as (origin, _), Port(BINS, LANE, "laliga", data, OPEN, origin=origin) as port:
        session, view = port.open("result")
        assert view["title"] == f"LALIGA EA SPORTS {SEASON_NAME}, Matchday 17"
        game = row(view, "Barça 1–1 Real Madrid")
        assert primary(view, game) == "Show Match" and game["subtitle"] == "Camp Nou"
        assert "Matchday 16" in go(port, session, view, "Previous Matchday")["title"]
        weeks = go(port, session, go(port, session, view, "Next Matchday"), "Choose Matchday")
        view = go(port, session, weeks, "Show Matchday", row(weeks, "Matchday 17"))
        detail = go(port, session, view, "Show Match", row(view, "Barça"))
        text = markdown(detail)
        assert "**44'** ⚽ Pedri, Barça" in text and "- Corners: 5 – 0" in text and "- 8 Pedri" in text, text
        go(port, session, detail, "Open on LaLiga")
        assert port.calls[-1][1]["target"] == "https://www.laliga.com/en-GB/match/liga-17"
        assert "**44'** ¡Gol\\! \\[Pedri\\]" in markdown(go(port, session, detail, "Show Commentary"))


def test_laliga_cups_and_clubs(data):
    with web(laliga) as (origin, _), Port(BINS, LANE, "laliga", data, origin=origin) as port:
        session, view = port.open("other")
        assert titles(view) == ["Real Madrid 2–1 Barça", "Only matches of Barça, Real Madrid"], titles(view)
        assert "No matches to show" in empty(choose(port, session, view, "europa-league"))
        session, view = port.open("club", preferences={"club": "real-madrid"})
        assert sections(view) == ["Your Club", "LALIGA EA SPORTS"] and titles(view) == ["Real Madrid", "Barça"]
        assert primary(view, row(view, "Barça")) == "Show Club"


def test_laliga_failures(data):
    fails_and_recovers(data, "laliga", "standing", laliga, lambda view: row(view, "Barça"))


# Bundesliga

FCB = {"id": "DFL-CLU-00000G", "dflDatalibraryClubId": "DFL-CLU-00000G", "nameShort": "Bayern", "nameFull": "FC Bayern München",
       "logoUrl": "https://img.example/b.svg"}
KOE = {"id": "DFL-CLU-000008", "dflDatalibraryClubId": "DFL-CLU-000008", "nameShort": "Köln", "nameFull": "1. FC Köln"}


def bl_game(day, status, score, minute=90):
    side = lambda goals: {"live": goals, "fulltime": goals}  # noqa: E731
    return {"matchday": day, "matchStatus": status, "minuteOfPlay": {"minute": minute, "injuryTime": 0}, "plannedKickOff": stamp(noon()),
            "teams": {"home": FCB, "away": KOE}, "score": {"home": side(score[0]), "away": side(score[1])}, "slugs": {"slugLong": "fcb-koe"},
            "dflDatalibraryCompetitionId": "C1", "dflDatalibrarySeasonId": "S1", "dflDatalibraryMatchdayId": f"D{day}",
            "dflDatalibraryMatchId": "M1", "stadiumName": "Allianz Arena"}


class Bundesliga:
    status, score = "SECOND_HALF", [1, 0]

    def __call__(self, method, host, path, query, headers, body):
        if host == "wapp.bapi.bundesliga.com":
            if path == "/config/configNode.json":
                return 200, {"bundesliga": {"season": {"dflDatalibrarySeasonId": "S1"}}}
            if header(headers, "x-api-key") != "60ETUJ4j5YagIHdu-PROD":
                return 403, {"message": "Forbidden"}
            if path.startswith("/broadcasts/"):
                return 200, {"broadcasts": [{"dflDatalibraryMatchId": "M1", "broadcasterName": "Sky"}]}
            if path == "/club":
                team = lambda raw, slug: {  # noqa: E731
                    "id": raw["id"], "name": {"full": raw["nameFull"], "slugifiedFull": slug}, "threeLetterCode": raw["nameShort"][:3],
                    "stadium": {"name": "Arena", "capacity": 75000}, "founded": 1900, "contact": {"homepage": "www.club.example", "phone": "__phone__"}}
                return 200, {"bundesliga": [team(FCB, "fc-bayern-muenchen"), team(KOE, "1-fc-koeln")], "2bundesliga": []}
            if path.startswith("/person/personsbyclub/"):
                kane = {"id": "P1", "name": {"full": "Harry Kane", "slugifiedFull": "harry-kane"}, "shirtNumber": 9}
                return 200, {"players": {"ATTACK": [kane]}, "roles": {}}
            assert path == "/person/personbyslug/harry-kane", path
            return 200, {"names": {"full": "Harry Edward Kane", "alias": "Harry Kane"}, "position": "ATTACK", "birth": {"date": "1993-07-28"}}
        if host == "webview.bundesliga.com":
            goal = {"entryType": "goal", "side": "home", "order": 2, "playtime": {"minute": 60},
                    "detail": {"scorer": {"name": "Kane"}, "score": {"home": 1, "away": 0}}}
            return 200, page("ng-state", {"x/matchdays/1": {**bl_game(15, self.status, self.score, 67), "liveBlogEntries": {"a": goal}}})
        assert host == "www.bundesliga.com", host
        if path.endswith("/table"):
            entry = {"rank": 1, "points": 39, "wins": 12, "draws": 3, "gamesPlayed": 15, "goalsScored": 55, "goalsAgainst": 11,
                     "goalDifference": 44, "tendency": "UP", "club": FCB, "qualification": "cl"}
            return 200, page("ng-state", {"k/liveTable": {"entries": [entry], "matchday": {"name": "15"},
                                                          "qualifications": [{"id": "cl", "title": "Champions League"}]}})
        day = int(path.rsplit("/", 1)[1]) if path[-1].isdigit() else 15
        return 200, page("ng-state", {"k/matchesmatchday": [bl_game(day, self.status, self.score, 67)]})


def test_bundesliga_table_club_and_player(data):
    with web(Bundesliga()) as (origin, _), Port(BINS, LANE, "bundesliga", data, OPEN, origin=origin) as port:
        session, view = port.open("table", preferences={"club": FCB["id"]})
        first = row(view, "Bayern")
        assert first["title"] == "1. FC Bayern München ★" and "Matchday 15" in view["title"]
        assert notes(first) == ["▲", "Champions League", "15 played", "55:11 (+44)", "39 pts"], notes(first)
        go(port, session, view, "Open Table in Browser")
        assert port.calls[-1][1]["target"] == "https://www.bundesliga.com/en/bundesliga/table"
        club = go(port, session, view, "Show Club", first)
        assert facts(club)["Capacity"] == "75000" and "Phone" not in facts(club)
        squad = go(port, session, club, "Show Squad")
        assert sections(squad) == ["Forwards"] and titles(squad) == ["Harry Kane"]
        player = go(port, session, squad, "Show Player")
        assert facts(player)["Position"] == "Forward" and facts(player)["Born"] == "28 Jul 1993"

        session, view = port.open("club")
        assert titles(view) == ["FC Bayern München", "1. FC Köln"]
        assert "no clubs right now" in empty(choose(port, session, view, "2bundesliga"))


def test_bundesliga_live_matches(data):
    site = Bundesliga()
    with web(site) as (origin, _), Port(BINS, LANE, "bundesliga", data, OPEN, origin=origin) as port:
        session, view = port.open("result")
        game = row(view, "Bayern 1–0 Köln")
        assert notes(game)[:2] == ["Sky", "Live 67'"] and primary(view, game) == "Show Match"
        site.score = [2, 0]
        view = port.refresh(session)
        assert titles(view) == ["Bayern 2–0 Köln"]
        detail = go(port, session, view, "Show Match")
        assert "# Bayern 2–0 Köln" in markdown(detail) and "**60'** ⚽ Kane, Bayern" in markdown(detail)
        view = back(port, session, detail)
        site.status = "FINAL_WHISTLE"
        view = go(port, session, view, "Next Matchday")
        assert view["title"].endswith("Matchday 16") and port.refresh(session)["mode"] == "unchanged"
        days = go(port, session, view, "Choose Matchday")
        assert len(items(days)) == 34
        assert go(port, session, days, "Show Matchday", row(days, "Matchday 3"))["title"].endswith("Matchday 3")


def test_bundesliga_failures(data):
    fails_and_recovers(data, "bundesliga", "table", Bundesliga(), lambda view: row(view, "Bayern"))
    with web(Bundesliga()) as (origin, _), Port(BINS, LANE, "bundesliga", data / "key", SETTINGS, origin=origin) as port:
        session, view = port.open("club", preferences={"apikey": "secret-wrong"})
        assert "API key not accepted" in empty(view) and "secret-wrong" not in words(view)
        go(port, session, view, "Open Settings")
        assert port.calls == [("host.settings.open", {"section": "extensions"})]


# Hevy

def hevy(method, host, path, query, headers, body):
    assert host == "api.hevyapp.com" and method == "GET", host
    if header(headers, "Api-Key") != "hevy-secret":
        return 401, {"error": "nope"}
    kind, number = path.rsplit("/", 1)[1], int(parse_qs(query)["page"][0])
    entry = {"id": f"{kind}-{number}", "title": f"День ног {number} 🦵", "start_time": "2026-12-20T10:00:00Z", "end_time": "2026-12-20T11:05:00Z",
             "updated_at": "2026-12-20T11:05:00Z",
             "exercises": [{"title": "Squat", "sets": [{"type": "normal", "weight_kg": 100, "reps": 8}]}]}
    return 200, {"page": number, "page_count": 2, kind: [entry]}


def test_hevy_workouts_and_routines(data):
    key = {"apiKey": "hevy-secret"}
    with web(hevy) as (origin, seen), Port(BINS, LANE, "hevy", data, COPY, origin=origin) as port:
        session, view = port.open("search-workouts", preferences=key)
        first = row(view, "День ног 1")
        assert {"1 exercise", "1 set", "800 kg", "1 h 5 min"} <= set(notes(first)), notes(first)
        assert primary(view, first) == "Show Workout" and view["root"]["props"]["pagination"]["hasMore"]
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view) == ["День ног 1 🦵", "День ног 2 🦵"] and not view["root"]["props"]["pagination"]["hasMore"]
        go(port, session, view, "Copy as Markdown", row(view, "День ног 2"))
        assert "Squat" in port.calls[0][1]["text"] and "100 kg" in port.calls[0][1]["text"]
        detail = go(port, session, view, "Show Workout", row(view, "День ног 2"))
        assert detail["title"] == "День ног 2 🦵" and facts(detail)["Volume"] == "800 kg"
        _, view = port.open("search-routines", preferences=key)
        assert primary(view, row(view, "День ног 1")) == "Show Routine"
        assert "hevy-secret" not in words(view) and all("hevy-secret" not in call[3] for call in seen)


def test_hevy_key_and_failures(data):
    with Port(BINS, LANE, "hevy", data / "none", SETTINGS) as port:
        session, view = port.open("search-workouts")
        assert "Hevy API key needed" in empty(view)
        go(port, session, view, "Open Settings")
    switch = Switch(hevy, 500)
    with web(switch) as (origin, _), Port(BINS, LANE, "hevy", data / "bad", origin=origin) as port:
        key = {"apiKey": "hevy-secret"}
        for status in (500, 429, 200):
            switch.status = status
            assert "Could not load Hevy" in empty(port.open("search-workouts", preferences=key)[1])
        switch.status = None
        session, view = port.open("search-workouts", preferences=key)
        assert row(view, "День ног 1")
        view = port.open("search-workouts", preferences={"apiKey": "wrong-secret"})[1]
        assert "did not accept" in empty(view) and "wrong-secret" not in words(view)


# FitDesk

def until(port, session, wanted, seconds=10):
    """Refreshes like the app does until the view says `wanted`."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        view = port.refresh(session)
        if view["mode"] == "view" and wanted in markdown(view):
            return view
        time.sleep(0.05)
    raise AssertionError(f"{wanted!r} never came")


def test_fitdesk_workout_and_history(data):
    with Port(BINS, LANE, "fitdesk", data, {"host.dialog.confirm": {"response": 0}}) as port:
        session, view = port.open("start-workout")
        assert view["root"]["type"] == "Detail" and view["actions"][0]["title"] == "Start"
        assert port.refresh(session)["mode"] == "unchanged", "nothing moves before the start"
        name = markdown(view).splitlines()[0]
        assert markdown(go(port, session, view, "Choose Another Exercise")).splitlines()[0] != name

        session, view = port.open("browse-exercises")
        assert len(items(view)) == 24 and sections(view) == ["Upper Body", "Core", "Lower Body", "Cardio", "Full Body"]
        view = choose(port, session, view, "core")
        assert sections(view) == ["Core"]
        view = go(port, session, view, "Start Exercise", row(view, "Mountain Climbers"))
        view = go(port, session, view, "Start")
        assert "Get ready" in markdown(view)
        until(port, session, "s left")
        done = until(port, session, "Finished: 30 seconds")
        assert port.refresh(session)["mode"] == "unchanged"
        summary = go(port, session, done, "End Session")
        assert "You did 1 exercise." in markdown(summary)

        session, view = port.open("browse-exercises")
        view = go(port, session, view, "Start Exercise", row(view, "Squats"))
        view = go(port, session, go(port, session, view, "Start"), "Start Now")
        assert "Do 20 reps" in markdown(view)
        finished = action(view, "Done")
        assert "Finished: 20 reps" in markdown(port.act(session, finished))
        port.act(session, finished)

        session, view = port.open("view-statistics")
        assert notes(row(view, "In Total")) == ["2 exercises"] and notes(row(view, "Days in a Row")) == ["1 day"], words(view)
        assert notes(row(view, "Repetitions")) == ["20 reps"] and notes(row(view, "Timed Exercises")) == ["0 min 30 s"]
        assert [item["title"] for item in items(view)][-2:] == ["Squats", "Mountain Climbers"]
        assert go(port, session, view, "Clear History")["mode"] == "unchanged"
        port.effects["host.dialog.confirm"] = {"response": 1}
        assert "No exercise finished yet" in empty(go(port, session, view, "Clear History"))
        assert [call[0] for call in port.calls] == ["host.dialog.confirm"] * 2


TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.notifications.show": True,
        "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
        "host.background.release": lambda p: {"retained": False, "key": p["key"]}}


def wait_for(port, session, method, seconds=10):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        port.refresh(session)
        found = [call for call in port.calls if call[0] == method]
        if found:
            return found[0][1]
        time.sleep(0.05)
    raise AssertionError(f"{method} was never called")


def test_fitdesk_reminder(data):
    with Port(BINS, LANE, "fitdesk", data, dict(TRAY)) as port:
        _, reply = port.open("exercise-reminder", preferences={"reminderInterval": "30"})
        assert reply["mode"] == "no-view" and "exercise reminder is in the" in reply["message"], reply
        tray = port.calls[0]
        assert tray[0] == "host.tray.set" and tray[1]["tooltip"].startswith("FitDesk: Next break in "), tray
        assert [i.get("commandName") for i in tray[1]["items"] if "commandName" in i] == ["start-workout", "view-statistics"]
        lease = next(call for call in port.calls if call[0] == "host.background.retain")[1]
        assert lease == {"key": "exercise-reminder", "durable": True, "data": {"minutes": 30}}
        # The command has ended by now; the reminder must go on without it.
        session, _ = port.open("view-statistics")
        note = wait_for(port, session, "host.notifications.show")
        assert note["title"] == "Exercise break", note

        port.request("background.event", resourceId="exercise-reminder", actionId="toggle")
        shown = [call[1] for call in port.calls if call[0] == "host.tray.set"][-1]
        assert shown["tooltip"] == "FitDesk: Reminders are off", shown
        port.calls.clear()
        time.sleep(0.6)
        port.refresh(session)
        assert port.calls == [], "nothing comes while reminders are off"
        port.request("background.event", resourceId="exercise-reminder", actionId="remove")
        assert [call[0] for call in port.calls] == ["host.background.release", "host.tray.remove"]
    with Port(BINS, LANE, "fitdesk", data, dict(TRAY)) as port:
        port.request("background.activate", key="other", data={}, error="Unknown background key")
        port.request("background.activate", key="exercise-reminder", data={"minutes": 60})
        assert port.calls[0][1]["tooltip"] == "FitDesk: Reminders are off", "the choice outlives a restart"
    refusing = {**TRAY, "host.background.retain": {"retained": False}}
    with Port(BINS, LANE, "fitdesk", data, refusing) as port:
        port.open("exercise-reminder", error="could not keep the reminder running")
        assert port.calls[-1][0] == "host.tray.remove"


# Yazio

ACCOUNT = {"username": "someone@example.com", "password": "pass-word-1"}


class Yazio:
    def __init__(self):
        self.tokens, self.logged, self.expired = 0, [], False

    def __call__(self, method, host, path, query, headers, body):
        assert host == "yzapi.yazio.com" and path.startswith("/v15/"), (host, path)
        path = path.removeprefix("/v15")
        if path == "/oauth/token":
            sent = json.loads(body)
            if (sent["username"], sent["password"]) != tuple(ACCOUNT.values()):
                return 400, {"error": "invalid_grant"}
            self.tokens += 1
            return 200, {"token_type": "bearer", "access_token": f"token-{self.tokens}", "expires_in": 3600}
        if self.expired or not header(headers, "Authorization").startswith("Bearer token-"):
            self.expired = False
            return 401, {}
        if method == "POST":
            self.logged.append(json.loads(body))
            return 204, ""
        if path == "/user/widgets/daily-summary":
            meal = {"nutrients": {"energy.energy": 500, "nutrient.protein": 30, "nutrient.carb": 60, "nutrient.fat": 10}}
            return 200, {"activity_energy": 150, "steps": 4000, "goals": {"energy.energy": 2000}, "meals": {"breakfast": meal, "lunch": meal}}
        if path == "/user/goals/unmodified":
            return 200, {"nutrient.protein": 100, "nutrient.carb": 200, "nutrient.fat": 50}
        if path == "/user/consumed-items":
            return 200, {"products": [{"id": "e1", "product_id": "p1", "daytime": "lunch", "amount": 200}, {"id": "e2", "product_id": "gone", "daytime": "lunch", "amount": 50}],
                         "recipe_portions": [{"id": "r1", "name": "Borscht", "daytime": "dinner", "portion_count": 2}], "simple_products": []}
        if path == "/products/search":
            return 200, [{"name": "Гречка", "product_id": "p1", "producer": "Farm", "amount": 100, "base_unit": "g",
                          "nutrients": {"energy.energy": 3.43}, "is_verified": True}] if "гречка" in parse_qs(query)["query"][0] else []
        if path == "/products/p1":
            return 200, {"name": "Гречка", "producer": "Farm", "base_unit": "g", "nutrients": {"energy.energy": 3.43}}
        return 404, {}


def test_yazio_day(data):
    site = Yazio()
    with web(site) as (origin, _), Port(BINS, LANE, "yazio-tracker", data, origin=origin) as port:
        session, view = port.open("view-daily-goals", preferences=ACCOUNT)
        assert titles(view)[:4] == ["1000 kcal left", "Eaten", "Goal", "Burned by activity"], titles(view)
        assert notes(row(view, "Protein"))[1] == "60 g of 118 g" and notes(row(view, "Dinner")) == ["0 kcal"]
        site.expired = True
        assert row(go(port, session, view, "Refresh"), "Eaten"), "an old token is replaced"
        assert site.tokens == 2

        session, view = port.open("view-daily-foods", preferences=ACCOUNT)
        lunch = row(view, "Lunch")
        assert notes(lunch) == ["686 kcal", "2 entries"], notes(lunch)
        meal = go(port, session, view, "Show Meal", lunch)
        assert titles(meal) == ["Гречка", "Unknown food"] and notes(row(meal, "Гречка")) == ["200 g", "686 kcal"]
        everything = words(view) + words(meal)
        assert "pass-word-1" not in everything and "token-" not in everything


def test_yazio_logs_once(data):
    site = Yazio()
    with web(site) as (origin, _), Port(BINS, LANE, "yazio-tracker", data, {"host.dialog.confirm": {"response": 0}}, origin=origin) as port:
        session, view = port.open("log-food", preferences=ACCOUNT)
        assert "Type the name of a food" in empty(view)
        assert "no food with this name" in empty(port.search(session, "🙂"))
        view = port.search(session, "гречка")
        assert notes(row(view, "Гречка")) == ["✓ checked", "343 kcal", "100 g"]
        form = go(port, session, view, "Log This Food")
        wrong = go(port, session, form, "Log Food", amount="много", daytime="lunch")
        assert "Enter a number of grams" in words(wrong) and port.calls == []
        kept = go(port, session, wrong, "Log Food", amount="82,5", daytime="lunch")
        assert '"value": "82,5"' in words(kept) and site.logged == [], "nothing is sent without a yes"
        port.effects["host.dialog.confirm"] = {"response": 1}
        done = go(port, session, kept, "Log Food", amount="82,5", daytime="lunch")
        assert done["effects"][0]["title"] == "Logged Гречка" and titles(done) == ["Гречка"]
        assert len(site.logged) == 1
        entry = site.logged[0]["products"][0]
        assert (entry["product_id"], entry["amount"], entry["daytime"], entry["date"]) == ("p1", 82.5, "lunch", str(date.today())) and len(entry["id"]) == 36


def test_yazio_accounts_and_failures(data):
    switch = Switch(Yazio())
    with web(switch) as (origin, _), Port(BINS, LANE, "yazio-tracker", data, SETTINGS, origin=origin) as port:
        assert "Yazio account needed" in empty(port.open("view-daily-goals")[1])
        assert "No made-up data" in empty(port.open("view-daily-goals", preferences={**ACCOUNT, "useMockData": True})[1])
        session, view = port.open("view-daily-goals", preferences={**ACCOUNT, "password": "wrong-word"})
        assert "did not accept" in empty(view) and "wrong-word" not in words(view)
        go(port, session, view, "Open Settings")
        for status in (500, 429, 404, 200):
            switch.status = status
            session, view = port.open("view-daily-foods", preferences=ACCOUNT)
            assert "Could not load Yazio" in empty(view)
            switch.status = None
            assert row(go(port, session, view, "Refresh"), "Lunch")


# Eurovision

def esc_contest(year):
    contest = {"year": year, "arena": "Arena", "city": "Malmö", "country": "SE", "intendedCountry": None, "slogan": "United *",
               "logoUrl": "http://img.example/logo.png", "presenters": ["Å"], "broadcasters": ["SVT"],
               "contestants": [{"id": 0, "country": "SE", "artist": "Loreen", "song": "Tattoo"}, {"id": 1, "country": "FI", "artist": "Käärijä", "song": "Cha"},
                               {"id": 2, "country": "YU", "artist": "Riva", "song": "Rock"}], "rounds": []}
    if year == 2020:
        return contest
    winner = 0 if year != 2024 else 1
    both = [{"name": "total", "points": 583, "votes": {"FI": 12, "WLD": 7}}, {"name": "jury", "points": 340, "votes": {"FI": 12}},
            {"name": "public", "points": 243, "votes": {"EE": 10, "WLD": 7}}]
    contest["rounds"] = [
        {"name": "semifinal1", "date": f"{year}-05-09", "performances": [
            {"contestantId": 0, "running": 2, "place": 1, "scores": []}, {"contestantId": 2, "running": 1, "place": 11, "scores": []}]},
        {"name": "final", "date": f"{year}-05-13", "performances": [
            {"contestantId": 1, "running": 1, "place": 2 - winner, "scores": [{"name": "total", "points": 526, "votes": {"SE": 12}}]},
            {"contestantId": 0, "running": 9, "place": 1 + winner, "scores": both}]},
    ]
    return contest


class Eurovision:
    years = list(range(2010, 2026))

    def __init__(self):
        self.broken = set()

    def __call__(self, method, host, path, query, headers, body):
        assert host == "eurovisionapi.runasp.net" and path.startswith("/api/senior/contests/"), (host, path)
        parts = path.removeprefix("/api/senior/contests/").split("/")
        if parts == ["years"]:
            return 200, self.years
        if int(parts[0]) in self.broken:
            return 500, ""
        if len(parts) == 1:
            return 200, esc_contest(int(parts[0]))
        return 200, {"id": 0, "videoUrls": ["https://www.youtube-nocookie.com/embed/BE2Fj0W4jP4"], "writers": ["A", "B"], "bpm": 150,
                     "composers": None, "lyrics": [{"type": 1, "content": "wrong"}, {"type": 0, "languages": ["english"], "content": "Line *one*\nLine two"}]}


def complete(port, session, view, seconds=15):
    """Refreshes while contests are loading in the background."""
    end = time.monotonic() + seconds
    while any(item["id"] == "progress" and item["title"].startswith("Loading") for item in items(view)):
        assert time.monotonic() < end, titles(view)
        time.sleep(0.05)
        reply = port.refresh(session)
        view = reply if reply["mode"] == "view" else view
    return view


def test_eurovision_contests(data):
    with web(Eurovision()) as (origin, seen), Port(BINS, LANE, "eurovision-song-contest", data, OPEN, origin=origin) as port:
        session, view = port.open("explore-contests")
        assert "2025" in titles(view), "the years are there at once"
        view = complete(port, session, view)
        assert titles(view) == [str(year) for year in range(2025, 2009, -1)], titles(view)
        assert notes(row(view, "2023")) == ["🏆 🇸🇪 Sweden"] and notes(row(view, "2020")) == ["Cancelled"]
        asked = len(seen)
        session, view = port.open("explore-contests")
        assert complete(port, session, view) and len(seen) == asked, "contests are kept"
        detail = go(port, session, view, "Show Contest", row(view, "2023"))
        assert "*United \\**" in markdown(detail) and "![Logo](https://img.example/logo.png)" in markdown(detail)
        assert facts(detail)["Final"] == "13 May 2023" and facts(detail)["Host"] == "Malmö, 🇸🇪 Sweden"
        go(port, session, detail, "Open in Wikipedia")
        assert port.calls[-1][1]["target"] == "https://en.wikipedia.org/wiki/Eurovision_Song_Contest_2023"

        results = go(port, session, detail, "Show Results")
        assert titles(results) == ["🇸🇪 Sweden", "🇫🇮 Finland"] and notes(row(results, "Sweden")) == ["583 points", "🏆 1st"]
        votes = go(port, session, results, "Show Votes", row(results, "Sweden"))
        assert sections(votes) == ["Final", "Jury by Country", "Public by Country"] and "🌍 Rest of the World" in titles(votes)
        results = choose(port, session, back(port, session, votes), "semifinal1")
        assert notes(row(results, "Sweden")) == ["✓ In the final", "🏆 1st"] and notes(row(results, "Yugoslavia")) == ["11th"]


def test_eurovision_entries(data):
    with web(Eurovision()) as (origin, _), Port(BINS, LANE, "eurovision-song-contest", data, {**OPEN, **COPY}, origin=origin) as port:
        session, view = port.open("explore-entries")
        assert view["title"] == "Entries of 2025" and titles(view) == ["🇫🇮 Finland", "🇸🇪 Sweden", "Yugoslavia"]
        view = choose(port, session, view, "2023")
        entry = go(port, session, view, "Show Entry", row(view, "Sweden"))
        text = markdown(entry)
        assert "- Final: 🏆 1st, 583 points, sung as number 9" in text and "Line \\*one\\*  \nLine two" in text and "wrong" not in text, text
        assert facts(entry)["Writers"] == "A, B" and "Composers" not in facts(entry)
        go(port, session, entry, "Watch Video")
        go(port, session, entry, "Copy Artist and Song")
        assert port.calls == [("host.shell.open", {"target": "https://www.youtube.com/watch?v=BE2Fj0W4jP4"}),
                              ("host.clipboard.write", {"text": "Loreen - Tattoo"})], port.calls
        assert "Jury by Country" in sections(go(port, session, entry, "Show Votes of the Final"))


def test_eurovision_wins_and_countries(data):
    with web(Eurovision()) as (origin, _), Port(BINS, LANE, "eurovision-song-contest", data, origin=origin) as port:
        session, view = port.open("wins-leaderboard")
        view = complete(port, session, view)
        assert titles(view) == ["🇸🇪 Sweden", "🇫🇮 Finland"] and notes(row(view, "Sweden")) == ["14 wins"], titles(view)
        winners = go(port, session, view, "Show Winners", row(view, "Finland"))
        assert titles(winners) == ["2024"] and primary(winners, row(winners, "2024")) == "Show Entry"
        by_year = choose(port, session, back(port, session, winners), "year")
        assert titles(by_year)[:2] == ["2025: 🇸🇪 Sweden", "2024: 🇫🇮 Finland"]

        session, view = port.open("explore-countries")
        view = complete(port, session, view)
        sweden = row(view, "Sweden")
        assert sweden["subtitle"] == "2010 to 2025" and notes(sweden) == ["🏆 14", "16 entries"], sweden
        entries = go(port, session, view, "Show Entries", row(view, "Yugoslavia"))
        assert len(items(entries)) == 16 and "Not in the final" in notes(row(entries, "2023"))


def test_eurovision_failures(data):
    site = Eurovision()
    fails_and_recovers(data, "eurovision-song-contest", "explore-entries", site, lambda view: row(view, "Sweden"))
    site.broken = {2015}
    with web(site) as (origin, _), Port(BINS, LANE, "eurovision-song-contest", data / "part", origin=origin) as port:
        session, view = port.open("wins-leaderboard")
        view = complete(port, session, view)
        assert titles(view)[0] == "1 contest could not be loaded" and notes(row(view, "Sweden")) == ["13 wins"], titles(view)
        site.broken = set()
        view = complete(port, session, go(port, session, view, "Refresh"))
        end = time.monotonic() + 10
        while titles(view)[0] != "🇸🇪 Sweden" or notes(row(view, "Sweden")) != ["14 wins"]:
            assert time.monotonic() < end, titles(view)
            time.sleep(0.05)
            reply = port.refresh(session)
            view = reply if reply["mode"] == "view" else view


# FreeToGame

GAMES = [
    {"id": 1, "title": "Warframe 🚀", "genre": "Shooter", "platform": "PC (Windows)", "publisher": "DE", "release_date": "2013-03-25",
     "short_description": "Space [ninjas]", "game_url": "https://www.freetogame.com/open/1", "freetogame_profile_url": "https://www.freetogame.com/1"},
    {"id": 2, "title": "Архив", "genre": "Card", "platform": "Web Browser", "release_date": "2024-01-01", "game_url": "javascript:x"},
]


def freetogame(method, host, path, query, headers, body):
    assert host == "www.freetogame.com" and path in ("/api/games", "/api/filter"), path
    if path == "/api/filter":
        return 200, GAMES[1:] if "tag=card&" in query else {"status": 0, "status_message": "No game found"}
    return 200, GAMES[:1] if "platform=pc" in query else GAMES


def test_freetogame_search_and_filters(data):
    with web(freetogame) as (origin, _), Port(BINS, LANE, "freetogame", data, {**OPEN, **COPY}, origin=origin) as port:
        session, view = port.open("search-games")
        assert titles(view) == ["Warframe 🚀", "Архив"] and primary(view, row(view, "Warframe")) == "Open Game"
        go(port, session, view, "Open Game", row(view, "Warframe"))
        go(port, session, view, "Copy Name", row(view, "Архив"))
        assert port.calls == [("host.shell.open", {"target": "https://www.freetogame.com/open/1"}), ("host.clipboard.write", {"text": "Архив"})]
        assert primary(view, row(view, "Архив")) == "Copy Name", "a link that is not a web page is not offered"
        assert titles(port.search(session, "АРХ")) == ["Архив"]
        view = port.search(session, "")
        assert titles(go(port, session, view, "Sort by Release Date"))[0] == "Архив"
        session, view = port.open("search-games")
        view = go(port, session, view, "Show Details")
        assert "Space \\[ninjas\\]" in words(view).replace("\\\\", "\\")
        assert titles(choose(port, session, view, "pc")) == ["Warframe 🚀"]

        session, view = port.open("search-games")
        tags = go(port, session, view, "Choose Categories")
        tags = go(port, session, tags, "Add Category", row(tags, "Card"))
        assert notes(row(tags, "Card")) == ["✓ Selected"]
        view = go(port, session, tags, "Show Games")
        assert view["title"] == "Free Games: Card" and titles(view) == ["Архив"]
        tags = go(port, session, view, "Choose Categories")
        view = go(port, session, go(port, session, tags, "Add Category", row(tags, "Zombie")), "Show Games")
        assert "No game fits" in empty(view)


def test_freetogame_failures(data):
    fails_and_recovers(data, "freetogame", "search-games", freetogame, lambda view: row(view, "Архив"))


# GeForce NOW and Playnite run on Windows only.

def geforce_folders(data, signed_in=True, installed=True):
    env = {"LOCALAPPDATA": str(data / "local"), "APPDATA": str(data / "roaming"), "PROGRAMDATA": str(data / "program")}
    storage = data / "local" / "NVIDIA Corporation" / "GeForceNOW"
    storage.mkdir(parents=True)
    if signed_in:
        tokens = quote(json.dumps({"idToken": "id-secret", "accessToken": "a", "clientToken": "c"}))
        (storage / "sharedstorage.json").write_text(json.dumps({
            "starfleetSession": {"data": b64encode(tokens.encode()).decode()}, "gfnTelemetry": {"deviceId": "d" * 64}}), encoding="utf-8")
    if installed:
        program = data / "local" / "NVIDIA Corporation" / "GeforceNowInstallerFiles" / "GeforceNOW" / "CEF"
        program.mkdir(parents=True)
        (program / "GeForceNOWStreamer.exe").write_bytes(b"")
    games = data / "roaming" / "Microsoft" / "Windows" / "Start Menu" / "Programs" / "NVIDIA Corporation" / "Games"
    return env, games


def geforce(method, host, path, query, headers, body):
    assert host == "games.geforce.com" and path == "/graphql" and header(headers, "Authorization") == "GFNJWT id-secret", (host, path)
    sent = parse_qs(query)
    cursor = json.loads(sent["variables"][0])["cursor"]
    assert sent["huId"] == ["d" * 32]
    first = [{"id": str(n), "title": f"Game {n:03}", "variants": [{"id": str(1000 + n), "sortName": f"game_{n}"}]} for n in range(100)]
    batch = first if not cursor else [{"id": "7001", "title": "Ведьмак® 3: Hunt & Co", "variants": [{"id": "77", "sortName": "wild\" hunt"}]}]
    return 200, {"data": {"apps": {"items": batch, "pageInfo": {"endCursor": "next", "hasNextPage": not cursor}}}}


def test_geforce_now_library_and_launch(data):
    if not WINDOWS:
        return
    env, games = geforce_folders(data)
    games.mkdir(parents=True)
    known = games / "Game 005 on GeForce NOW.lnk"
    known.write_bytes(b"")
    with web(geforce) as (origin, seen), Port(BINS, LANE, "geforce-now", data / "store", OPEN, origin=origin, env=env) as port:
        session, view = port.open("launch-game")
        assert len(items(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"] and len(seen) == 2
        assert "id-secret" not in words(view)
        view = port.search(session, "game 005")
        assert titles(view) == ["Game 005"] and primary(view, row(view, "Game 005")) == "Launch Game"
        assert go(port, session, view, "Launch Game")["effects"][0]["title"] == "Starting Game 005"
        assert port.calls == [("host.shell.open", {"target": str(known)})] and len(seen) == 2
        # Without a shortcut the port makes one, with the real Windows component and inside the test folder.
        view = port.search(session, "ведьмак")
        go(port, session, view, "Launch Game")
        made = games / "Ведьмак 3 Hunt & Co on GeForce NOW.lnk"
        assert port.calls[-1][1]["target"] == str(made) and made.is_file()
        inside = made.read_bytes().decode("utf-16-le", "ignore") + made.read_bytes()[1:].decode("utf-16-le", "ignore")
        assert "cmsId=77&launchSource=External&shortName=wild%22+hunt&parentGameId=7001" in inside, inside[:600]
        assert "No game has this name" in empty(port.search(session, "zzz"))


def test_geforce_now_without_a_library(data):
    if not WINDOWS:
        return
    env, _ = geforce_folders(data / "a", signed_in=False, installed=False)
    with Port(BINS, LANE, "geforce-now", data / "s1", env=env) as port:
        assert "GeForce NOW was not found" in empty(port.open("launch-game")[1])
    env, games = geforce_folders(data / "b", signed_in=False)
    games.mkdir(parents=True)
    with Port(BINS, LANE, "geforce-now", data / "s2", env=env) as port:
        session, view = port.open("launch-game")
        assert "You are not signed in" in empty(view)
        (games / "Tetris on GeForce NOW.url").write_text("", encoding="utf-8")
        assert titles(go(port, session, view, "Refresh")) == ["Only shortcuts are shown", "Tetris"]
    env, _ = geforce_folders(data / "c")
    switch = Switch(geforce, 500)
    with web(switch) as (origin, _), Port(BINS, LANE, "geforce-now", data / "s3", origin=origin, env=env) as port:
        for status, wanted in ((500, "having problems"), (401, "session has ended"), (200, "invalid JSON")):
            switch.status = status
            session, view = port.open("launch-game")
            assert wanted in empty(view), empty(view)
        switch.status = None
        assert len(items(go(port, session, view, "Refresh"))) == 100


GAME = "0b1c2d3e-0000-4000-8000-00000000000{}"


def test_playnite_library(data):
    if not WINDOWS:
        return
    env = {"APPDATA": str(data / "roaming")}
    home = data / "roaming" / "Playnite"
    effects = {**OPEN, **SETTINGS}
    with Port(BINS, LANE, "playnite-launcher", data / "store", effects, env=env) as port:
        session, view = port.open("play-game")
        assert "Playnite was not found" in empty(view)
        go(port, session, view, "Get Playnite")
        go(port, session, view, "Open Settings")
        assert [c[0] for c in port.calls] == ["host.shell.open", "host.settings.open"]
        home.mkdir(parents=True)
        view = go(port, session, view, "Refresh")
        assert "plugin is missing" in empty(view) and view["actions"][0]["title"] == "Get the Plugin"

        library = home / "ExtensionsData" / "FlowLauncherExporter" / "library.json"
        library.parent.mkdir(parents=True)
        library.write_text("{", encoding="utf-8")
        assert "damaged" in empty(go(port, session, view, "Refresh"))
        install = data / "Игры"
        install.mkdir()
        icon = home / "library" / "files" / "a"
        icon.mkdir(parents=True)
        (icon / "1.png").write_bytes(b"\x89PNG\r\n")
        library.write_text(json.dumps([
            {"Id": GAME.format(1), "Name": "Portal", "IsInstalled": True, "Playtime": 7200, "Source": {"Name": "Steam"}, "InstallDirectory": str(install), "Icon": "a\\1.png"},
            {"Id": GAME.format(2), "Name": "Тетрис", "IsInstalled": False, "Playtime": 0},
            {"Id": GAME.format(3), "Name": "Secret", "IsInstalled": True, "Hidden": True},
        ]), encoding="utf-8-sig")
        port.calls.clear()
        session, view = port.open("play-game")
        assert titles(view) == ["Portal"], titles(view)
        portal = row(view, "Portal")
        assert notes(portal) == ["2 h", "Installed"] and portal["icon"].startswith("data:image/png;base64,") and portal["subtitle"] == "Steam"
        assert primary(view, portal) == "Launch Game"
        for title in ("Launch Game", "View in Playnite", "Open Install Folder"):
            go(port, session, view, title, portal)
        assert [c[1]["target"] for c in port.calls] == [
            f"playnite://playnite/start/{GAME.format(1)}", f"playnite://playnite/showgame/{GAME.format(1)}", str(install)]
        install.rmdir()
        port.act(session, action(view, "Open Install Folder", portal), error="does not exist any more")
        view = choose(port, session, view, "all")
        assert titles(view) == ["Portal", "Тетрис"] and primary(view, row(view, "Тетрис")) == "View in Playnite"
        assert "No game fits" in empty(port.search(session, "zzz"))
        view = port.open("play-game", preferences={"includeHidden": True, "defaultFilter": "installed"})[1]
        assert titles(view) == ["Portal", "Secret"]
        view = port.open("play-game", preferences={"customPlaynitePath": str(data / "none")})[1]
        assert "Playnite was not found" in empty(view)


if __name__ == "__main__":
    run(globals())
