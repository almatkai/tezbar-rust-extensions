"""Protocol tests for the live-status lane. Run through tools/verify.py."""
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import sys
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]


def test_github_status_shows_incidents_and_opens_page(data):
    summary = {
        "status": {"indicator": "minor", "description": "Minor outage"},
        "components": [{"name": "Actions", "status": "partial_outage", "position": 1}],
        "incidents": [{"name": "Slow jobs", "status": "investigating", "created_at": "2026-01-02T03:04:05Z",
                       "incident_updates": [{"body": "Looking into it", "updated_at": "2026-01-02T03:05:05Z"}]}],
        "scheduled_maintenances": [],
    }
    with web(lambda *_: (200, summary)) as (origin, seen):
        with Port(BINS, LANE, "github-status", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("index")
            text = view["root"]["props"]["markdown"]
            assert "Minor outage" in text and "Slow jobs" in text and "Looking into it" in text, text
            port.act(session, action(view, "Open Status Page"))
            assert port.calls == [("host.shell.open", {"target": "https://www.githubstatus.com/"})], port.calls
            port.dispose(session)
        assert seen[0][1:3] == ("www.githubstatus.com", "/api/v2/summary.json"), seen


def test_github_status_recovers_after_failure(data):
    answers = [(503, "down"), (200, "not json"), (200, {"status": {"description": "All good"}})]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "github-status", data, {}, origin) as port:
            session, view = port.open("index")
            assert "Could not load" in view["root"]["props"]["markdown"], view
            view = port.act(session, action(view, "Refresh"))
            assert "Could not load" in view["root"]["props"]["markdown"], view
            view = port.act(session, action(view, "Refresh"))
            assert "All good" in view["root"]["props"]["markdown"], view


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def choose(port, session, view, value):
    """Uses the menu next to the search field."""
    accessory = view["root"]["props"]["searchBarAccessory"]["props"]
    return port.act(session, accessory["actionId"], value=value)


def options(view):
    menu = view["root"]["props"]["searchBarAccessory"]
    return {item["props"]["value"]: item["props"]["title"] for item in menu["children"]}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def notes(props):
    return [entry["text"] for entry in props["accessories"]]


def facts(node):
    """Titles and texts of a metadata panel."""
    return {row["props"]["title"]: row["props"].get("text")
            for row in node["metadata"]["children"] if row["props"].get("title")}


def rows(view):
    """Rows as nodes, for their detail panels."""
    return [n for top in view["root"]["children"] for n in ([top] if top["type"] == "List.Item" else top["children"])]


def message(view):
    empty = items(view, "List.EmptyView")
    assert empty, view
    return f"{empty[0]['title']}: {empty[0]['description']}"


def until(check, seconds=10):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if check():
            return
        time.sleep(0.05)
    raise AssertionError("Nothing happened in time")


NOW = datetime.now(timezone.utc).replace(microsecond=0)


# ---- chess-com ----

CHESS = {
    "play-1-min": (60, 0), "play-1-1": (60, 1), "play-2-1": (120, 1), "play-3-min": (180, 0),
    "play-3-2": (180, 2), "play-5-min": (300, 0), "play-10-min": (600, 0), "play-10-5": (600, 5),
    "play-15-10": (900, 10), "play-20-min": (1200, 0), "play-30-min": (1800, 0), "play-60-min": (3600, 0),
}


def test_chess_com_opens_each_time_control(data):
    with Port(BINS, LANE, "chess-com", data, {"host.shell.open": True}) as port:
        for command, (base, increment) in CHESS.items():
            _, reply = port.open(command)
            assert reply["mode"] == "no-view" and "Chess.com" in json.dumps(reply), reply
            target = ("https://www.chess.com/play/online/new"
                      f"?base={base}&timeIncrement={increment}&action=createLiveChallenge")
            assert port.calls.pop() == ("host.shell.open", {"target": target}), command
        assert not port.calls


def test_chess_com_does_not_claim_success_when_nothing_opened(data):
    with Port(BINS, LANE, "chess-com", data, {"host.shell.open": False}) as port:
        port.open("play-5-min", error="could not open")


# ---- premier-league ----

CLUBS = {"3": "Arsenal", "1": "Man Utd", "8": "Chelsea"}
SEASONS = {"seasons": [
    {"seasonId": str(year), "label": f"{year}/{(year + 1) % 100}",
     "annotations": [{"teamId": "8", "comment": "Two points deducted."}],
     "qualification": [{"label": "Champions League", "positions": ["1", "2"]}], "relegation": ["3"]}
    for year in range(NOW.year + 1, NOW.year - 4, -1)]}


def pl_match(key, hours, period, home=None, away=None, **extra):
    def side(club, goals):
        return {"id": club, "name": CLUBS[club], "shortName": CLUBS[club], **({} if goals is None else {"score": goals})}
    return {"matchId": key, "kickoff": (NOW + timedelta(hours=hours)).strftime("%Y-%m-%d %H:%M:%S"),
            "kickoffTimezone": "GMT", "period": period, "competition": "Premier League", "competitionId": "8",
            "matchWeek": 17, "ground": "Emirates Stadium, London",
            "homeTeam": side("3", home), "awayTeam": side("1", away), **extra}


def pl_routes(live):
    soon = pl_match("11", 5, "PreMatch")
    past = [pl_match("20", -30, "FullTime", 3, 2, resultType="NormalResult", attendance=60259),
            pl_match("21", -60, "FullTime", 1, 1, resultType="PenaltyShootout", homePenaltyScore=4, awayPenaltyScore=3)]

    def standing(club, place, points):
        return {"team": {"id": club, "name": CLUBS[club], "shortName": CLUBS[club]},
                "overall": {"position": place, "startingPosition": 2, "played": 16, "won": 10, "drawn": 3, "lost": 3,
                            "goalsFor": 30, "goalsAgainst": 12, "points": points}, "home": {"played": 0}, "away": {}}

    def routes(method, host, path, query, headers, body):
        assert method == "GET" and headers["user-agent" if "user-agent" in headers else "User-Agent"].startswith("Tezbar")
        if host == "resources.premierleague.com":
            return 200, SEASONS
        if path.endswith("/v2/matches"):
            if "kickoff%3E" in query:
                return 200, {"data": [pl_match("10", -1, **live), soon, pl_match("12", 30, "Postponed"),
                                      pl_match("20", -3, "FullTime", 3, 2)], "pagination": {"_next": None}}
            if "_next=" in query:
                return 200, {"data": [pl_match("22", -900, "FullTime", 0, 0)], "pagination": {"_next": None}}
            return 200, {"data": past, "pagination": {"_next": "abc=="}}
        if path.endswith("/matches/10"):
            return 200, pl_match("10", -1, **live)
        if path.endswith("/matches/20"):
            return 200, past[0]
        if path.endswith("/events"):
            return 200, {"homeTeam": {
                "goals": [{"goalType": "Penalty", "period": "FirstHalf", "time": "49", "playerId": "7"}],
                "cards": [{"type": "Red", "period": "SecondHalf", "time": "60", "playerId": "7"}]}, "awayTeam": {}}
        if path.endswith("/lineups"):
            player = {"id": "7", "firstName": "Bukayo", "lastName": "Saka", "shirtNum": "7", "isCaptain": True, "position": "Forward"}
            return 200, {"home_team": {"players": [player], "managers": [],
                                       "formation": {"formation": "4-3-3", "lineup": [["7"]], "subs": []}}, "away_team": {}}
        if path.endswith("/officials"):
            return 200, {"matchOfficials": [{"type": "Referee", "official": {"name": "Jarred Gillett"}}]}
        if path.endswith("/commentary"):
            return 200, {"pagination": {}, "data": [
                {"comment": "Match ends *now*", "time": "90'", "type": "end 14", "timestamp": "2026-01-01 10:00:00"},
                {"comment": "Goal!", "time": "49'", "type": "goal", "timestamp": "2026-01-01 09:00:00"}]}
        if path.startswith("/content/"):
            return 200, {"content": [{"body": "<script>x()</script><p>Arsenal <b>won</b> &amp; rest.</p>",
                                      "metadata": {"homeTeamMatchReportURL": "https://www.arsenal.com/r",
                                                   "homeTeamMatchReportLinkText": "Arsenal report"}}]}
        if path.endswith("/standings"):
            return 200, {"live": False, "tables": [{"entries": [standing("3", 1, 37), standing("1", 2, 33), standing("8", 3, 30)]}]}
        if path.endswith("/teamform"):
            return 200, [{"id": "3", "form": [past[0]], "next": soon}]
        if path.endswith("/teams"):
            return 200, {"data": [{"id": key, "name": name, "shortName": name,
                                   "stadium": {"name": "Home of " + name, "city": "London", "capacity": 60704}}
                                  for key, name in CLUBS.items()]}
        if "/metadata/" in path:
            return 200, {"metadata": {"club_established": "1886", "club_website": "https://www.arsenal.com/",
                                      "club_x_handle": "arsenal?utm=1"}}
        if path.endswith("/squad"):
            return 200, {"players": [{"id": "7", "name": {"display": "Bukayo Saka"}, "position": "Forward",
                                      "shirtNum": 7, "country": {"country": "England"}}]}
        if path.endswith("/awards"):
            saka = {"id": "7", "name": {"display": "Bukayo Saka"}, "currentTeam": {"name": "Arsenal"}}
            return 200, {"player_awards": [{**saka, "type": "POTM", "date": "2025-8"}, {**saka, "type": "GB", "date": "2026-5"}],
                         "manager_awards": [{"id": "9", "type": "MOTM", "date": "2025-8", "currentTeam": {"name": "Arsenal"},
                                             "name": {"first": "Mikel", "last": "Arteta"}}]}
        if "/playerinfo/" in path:
            return 200, {"name": {"display": "Bukayo Saka"}, "position": "Forward", "height": 178,
                         "currentTeam": {"id": "3", "name": "Arsenal"}, "dates": {"birth": "2001-09-05"}}
        if path.endswith("/stats"):
            return 200, {"stats": {"goals": 3.0, "expectedGoals": 3.6179, "successfulDribbles": 3.0, "unsuccessfulDribbles": 1.0}}
        if path.startswith("/search/"):
            if "terms=Nobody" in query:
                return 200, {"hits": []}
            other = {"knownName": "Bukayo Saka", "teamName": "Arsenal", "position": "Forward"}
            return 200, {"hits": [{"data": {"objectSid": "7", "title": "x", "otherFields": other}}]}
        raise AssertionError(path)
    return routes


def test_premier_league_table(data):
    with web(pl_routes({"period": "FirstHalf"})) as (origin, seen):
        with Port(BINS, LANE, "premier-league", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("table", preferences={"club": "1"})
            assert titles(view) == ["1. Arsenal", "2. Man Utd", "3. Chelsea"] and view["refreshMs"] is None, view
            assert notes(items(view)[0]) == ["↑1", "37 pts"] and "★" in notes(items(view)[1]), items(view)
            first = facts(rows(view)[0]["children"][0])
            assert first["Place leads to"] == "Champions League", first
            assert first["Next match"].startswith("Man Utd (home)"), first
            last = facts(rows(view)[2]["children"][0])
            assert last["Place leads to"] == "Relegation" and last["Note"].startswith("Two points"), last
            view = port.act(session, action(view, "Show Club", items(view)[0]))
            assert "Arsenal 3–2 Man Utd" in view["root"]["props"]["markdown"], view
            assert facts(view["root"])["Capacity"] == "60 704", view
            port.act(session, action(view, "Open X"))
            assert port.calls.pop() == ("host.shell.open", {"target": "https://x.com/arsenal"})
            view = port.act(session, action(view, "Show Squad"))
            assert titles(view, "List.Section") == ["Forwards"] and titles(view) == ["Bukayo Saka"], view
            view = back(port, session, back(port, session, view))
            assert titles(view)[0] == "1. Arsenal"
            older = sorted(options(view))[0]
            view = choose(port, session, view, older)
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == older
            assert f"/seasons/{older}/standings" in seen[-1][2], seen[-1]


def test_premier_league_fixtures_follow_a_live_match(data):
    live = {"period": "FirstHalf", "home": 1, "away": 0, "clock": "23"}
    with web(pl_routes(live)) as (origin, seen):
        with Port(BINS, LANE, "premier-league", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("fixture")
            # The finished match in the same answer belongs to the results.
            assert titles(view) == ["Arsenal 1–0 Man Utd", "Arsenal – Man Utd", "Arsenal – Man Utd"], titles(view)
            assert titles(view, "List.Section")[0] == "Live" and view["refreshMs"] == 60_000, view
            assert "First half 23'" in notes(items(view)[0]) and "Postponed" in notes(items(view)[2]), items(view)
            clock = (NOW + timedelta(hours=5)).astimezone().strftime("%H:%M")
            assert clock in notes(items(view)[1]), (clock, items(view)[1])
            live.update(period="HalfTime", away=2)
            view = port.refresh(session)
            assert titles(view)[0] == "Arsenal 1–2 Man Utd" and "Half-time" in notes(items(view)[0]), view
            view = port.act(session, action(view, "Show Match", items(view)[0]))
            assert view["refreshMs"] == 30_000 and "Half\\-time" in view["root"]["props"]["markdown"], view
            live.update(period="FullTime", resultType="AfterExtraTime")
            view = port.refresh(session)
            assert view["refreshMs"] is None and facts(view["root"])["Status"] == "After extra time", view
            count = len(seen)
            port.refresh(session)
            assert len(seen) == count, "Polled a finished match"


def test_premier_league_results_and_match_pages(data):
    with web(pl_routes({"period": "PreMatch"})) as (origin, seen):
        with Port(BINS, LANE, "premier-league", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("match")
            assert titles(view) == ["Arsenal 3–2 Man Utd", "Arsenal 1–1 (4–3 pens) Man Utd"], view
            assert view["refreshMs"] is None and "After penalties" in notes(items(view)[1]), view
            assert view["root"]["props"]["pagination"]["hasMore"] is True
            view = more(port, session)
            assert len(titles(view)) == 3 and view["root"]["props"]["pagination"]["hasMore"] is False, view
            assert "_next=abc%3D%3D" in seen[-1][3], seen[-1]
            view = port.act(session, action(view, "Show Match", items(view)[0]))
            text = view["root"]["props"]["markdown"]
            assert "**45+4'** Goal for Arsenal: Bukayo Saka (penalty)" in text and "Red card" in text, text
            assert facts(view["root"])["Referee"] == "Jarred Gillett", view
            page = port.act(session, action(view, "Line-ups"))
            assert titles(page) == ["Bukayo Saka"] and notes(items(page)[0]) == ["Captain", "7"], page
            view = back(port, session, page)
            page = port.act(session, action(view, "Commentary"))
            assert titles(page) == ["Match ends *now*", "Goal!"], page
            assert page["root"]["props"]["filtering"] is False, page
            view = back(port, session, page)
            page = port.act(session, action(view, "Match Report"))
            assert "Arsenal won \\& rest\\." in page["root"]["props"]["markdown"] and "x()" not in str(page["root"]), page
            port.act(session, action(page, "Open Arsenal report"))
            assert port.calls.pop() == ("host.shell.open", {"target": "https://www.arsenal.com/r"})
            view = back(port, session, back(port, session, page))
            view = choose(port, session, view, "1")
            assert "competition=1" in seen[-1][3], seen[-1]
            # The other menu: by club, with the favourite preselected.
            _, view = port.open("match", preferences={"filter": "club", "club": "3"})
            assert options(view)[""] == "All Clubs", view
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "3", view
            assert any("team=3" in call[3] for call in seen), seen


def test_premier_league_clubs_players_and_awards(data):
    with web(pl_routes({"period": "PreMatch"})) as (origin, seen):
        with Port(BINS, LANE, "premier-league", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("club")
            assert titles(view, "Grid.Item") == ["Arsenal", "Chelsea", "Man Utd"], view
            port.act(session, action(view, "Open on premierleague.com", items(view, "Grid.Item")[2]))
            assert port.calls.pop()[1]["target"] == "https://www.premierleague.com/en/clubs/1/Man-Utd/overview"

            session, view = port.open("player")
            assert "three letters" in message(view), view
            assert "three letters" in message(port.search(session, "Sa"))
            view = port.search(session, "Сака 🙂 & " + "x" * 5000)
            assert titles(view) == ["Bukayo Saka"] and len(seen[-1][3]) < 1500, seen[-1]
            assert "No Premier League player matches" in message(port.search(session, "Nobody"))
            view = port.search(session, "Saka")
            view = port.act(session, action(view, "Show Player", items(view)[0]))
            text = view["root"]["props"]["markdown"]
            assert "Expected goals: **3.62**" in text and "Dribbles completed: **3 of 4 (75%)**" in text, text
            assert facts(view["root"])["Height"] == "178 cm", view
            view = port.act(session, action(view, "Show Previous Season"))
            assert "Show Next Season" in [a["title"] for a in view["actions"]], view["actions"]

            session, view = port.open("award")
            assert titles(view, "List.Section") == ["Season awards", "August 2025"], view
            assert [i["subtitle"] for i in items(view)] == ["Golden Boot", "Player of the Month", "Manager of the Month"]
            manager = items(view)[2]
            assert manager["title"] == "Mikel Arteta" and len(manager["actionIds"]) == 2, manager


def test_premier_league_recovers_after_failure(data):
    good = pl_routes({"period": "SecondHalf", "home": 0, "away": 0, "clock": "70"})
    broken = [(503, "down"), (429, "slow"), (403, "no"), (200, "not json"), (200, {"moved": True})]
    with web(lambda *call: broken[0] if broken else good(*call)) as (origin, _):
        with Port(BINS, LANE, "premier-league", data, {}, origin) as port:
            session, view = port.open("fixture")
            for expected in ["HTTP 503", "rate limiting", "refused the request", "invalid JSON", "feed has changed"]:
                assert expected in message(view), (expected, message(view))
                broken.pop(0)
                view = port.act(session, action(view, "Refresh"))
            assert titles(view)[0] == "Arsenal 0–0 Man Utd", view
            # A failed automatic refresh keeps the scores on screen and says so once.
            broken.append((500, "down"))
            reply = port.refresh(session)
            assert reply["mode"] == "no-view" and reply["effects"][0]["title"].startswith("Scores are not updating: "), reply
            assert not port.refresh(session).get("effects")
            broken.clear()
            assert port.refresh(session)["mode"] == "view"
        for command in ["table", "match", "club", "award"]:
            # Loaded seasons are remembered, so each command gets a process of its own.
            with Port(BINS, LANE, "premier-league", data / command, {}, origin) as port:
                broken.append((404, "gone"))
                session, view = port.open(command)
                assert "Could not load" in message(view), (command, view)
                broken.clear()
                view = port.act(session, action(view, "Refresh"))
                assert not items(view, "List.EmptyView"), (command, view)


# ---- fotmob ----

def fm_page(props):
    text = json.dumps({"props": {"pageProps": props}})
    return 200, f'<html><script id="__NEXT_DATA__" type="application/json">{text}</script></html>'


def fm_game(key, hours, home, away, h=0, a=0, **status):
    return {"id": key, "home": {"id": 9825, "name": home, "score": h}, "away": {"id": 1, "name": away, "score": a},
            "opponent": {"id": 1}, "tournament": {"name": "Premier League"},
            "status": {"utcTime": (NOW + timedelta(hours=hours)).strftime("%Y-%m-%dT%H:%M:%S.000Z"),
                       "started": False, "finished": False, "cancelled": False, **status}}


def fm_routes(live):
    def now():
        return fm_game(500, -1, "Arsenal", "Chelsea", **live)

    def option(text, **payload):
        return {"options": [{"text": text, "payload": payload}]}

    table = {"leagueName": "Premier League", "ongoing": [], "legend": [{"title": "Champions League", "indices": [0]}],
             "table": {"all": [{"id": 9825 + i, "name": f"Team {i}", "idx": i + 1, "played": 16, "wins": 11, "draws": 4,
                                "losses": 1, "scoresStr": "28-14", "goalConDiff": 14, "pts": 37 - i} for i in range(8)]}}

    def routes(method, host, path, query, headers, body):
        assert method == "GET"
        assert not path.startswith("/api/"), "FotMob does not allow apps to use this address"
        if host == "apigw.fotmob.com":
            if "term=Nobody" in query:
                return 200, {}
            return 200, {
                "teamSuggest": [option("Arsenal|9825", id="9825", leagueName="Premier League", leagueId=47)],
                "squadMemberSuggest": [option("Bukayo Saka|961995", id="961995", teamName="Arsenal", isCoach=False)],
                "leagueSuggest": [option("Premier League|47", id="47", ccode="ENG")],
                "matchSuggest": [option("x", id="500", homeName="Arsenal", awayName="Chelsea", leagueName="Premier League",
                                        matchDate=(NOW + timedelta(hours=9)).strftime("%Y-%m-%dT%H:%M:%SZ"))]}
        kind, key = path.strip("/").split("/")[:2]
        if kind == "teams":
            games = [fm_game(1, -72, "Arsenal", "Everton", 2, 1, started=True, finished=True, reason={"long": "Full-Time"}),
                     now(), fm_game(2, 30, "Arsenal", "Hull"),
                     fm_game(3, 60, "Leeds", "Arsenal", cancelled=True, reason={"long": "Postponed"})]
            return fm_page({"fallback": {f"team-{key}": {
                "details": {"name": "Arsenal" if key == "9825" else "Team " + key, "country": "ENG",
                            "primaryLeagueId": 47, "primaryLeagueName": "Premier League"},
                "overview": {"lastMatch": games[0], "nextMatch": games[1], "teamForm": [{"resultString": "W"}],
                             "table": [{"data": table}],
                             "venue": {"widget": {"name": "Emirates Stadium", "city": "London"}, "statPairs": [["Capacity", 60704]]},
                             "topPlayers": {"byGoals": {"players": [{"name": "Kai Havertz", "value": 6}]}}},
                "fixtures": {"allFixtures": {"fixtures": games}},
                "squad": {"squad": [{"title": "coach", "members": [{"id": 1, "name": "Mikel Arteta"}]},
                                    {"title": "attackers", "members": [{"id": 961995, "name": "Bukayo Saka", "shirtNumber": 7,
                                                                         "age": 25, "cname": "England", "injury": {"id": 1}}]}]},
                "transfers": {"data": {"Players in": [{"name": "Igor Tyjon", "playerId": 5, "fromClub": "Blackburn", "toClub": "Arsenal", "fee": {"value": 60000000},
                                                       "transferDate": "2026-09-03T10:49:14Z", "onLoan": True}]}}}}})
        if kind == "leagues":
            return fm_page({"details": {"name": "Premier League", "country": "ENG"}, "table": [{"data": table}]})
        if kind == "players":
            return fm_page({"data": {
                "name": "Bukayo Saka", "primaryTeam": {"teamId": 9825, "teamName": "Arsenal"},
                "injuryInformation": {"name": "Muscle injury"},
                "playerInformation": [{"title": "Shirt", "value": {"fallback": 7}},
                                      {"title": "Contract end", "value": {"fallback": {"utcTime": "2030-06-30T00:00:00.000Z"}}}],
                "recentMatches": [{"opponentTeamName": "Bayern", "isHomeTeam": False, "homeScore": 1, "awayScore": 2, "goals": 1,
                                   "assists": 2, "ratingProps": {"rating": "8.1"}, "matchDate": {"utcTime": "2026-10-21T19:00:00.000Z"}}]}})
        if kind == "match":
            game = now()
            return fm_page({
                "general": {"matchId": key, "leagueId": 47, "leagueName": "Premier League", "leagueRoundName": "16"},
                "header": {"teams": [game["home"], game["away"]], "status": game["status"]},
                "content": {
                    "matchFacts": {"infoBox": {"Referee": {"text": "Jarred Gillett"}, "Attendance": 60259},
                                   "events": {"events": [{"type": "Goal", "timeStr": "45 + 4", "isHome": True,
                                                          "nameStr": "Kai *Havertz*", "newScore": [1, 0]}, {"type": "Comment"}]}},
                    "stats": {"Periods": {"All": {"stats": [{"title": "Top stats", "stats": [
                        {"title": "Shots", "stats": [12, 7]}, {"title": "Heading", "stats": [None, None]}]}]}}}}})
        raise AssertionError(path)
    return routes


def test_fotmob_favorites_from_search_to_matches_and_tables(data):
    live = {"h": 1, "started": True, "liveTime": {"short": "67\u200e\u2019\u200e"}}
    with web(fm_routes(live)) as (origin, seen):
        with Port(BINS, LANE, "fotmob", data, {"host.shell.open": True}, origin) as port:
            for command, text in [("favorite", "No favorites yet"), ("favorite-upcoming-matches", "No favorite teams yet"),
                                  ("favorite-league-tables", "No favorite leagues yet")]:
                _, view = port.open(command)
                assert text in message(view), view
            assert not seen, "Nothing to load without favourites"

            session, view = port.open("favorite")
            view = port.search(session, "arsenal")
            assert titles(view) == ["Arsenal", "Bukayo Saka", "Premier League"], view
            for index in range(3):
                view = port.act(session, action(view, "Add to Favorites", items(view)[index]))
                assert view["effects"][0]["title"].endswith("is now a favorite"), view["effects"]
            assert all("★" in notes(item) for item in items(view)), items(view)
            view = port.search(session, "")
            assert titles(view, "List.Section") == ["Favorite Teams", "Favorite Players", "Favorite Leagues"], view

            session, view = port.open("favorite-upcoming-matches")
            assert titles(view) == ["Arsenal 1–0 Chelsea", "Arsenal – Hull", "Leeds – Arsenal"], view
            assert "Live 67'" in notes(items(view)[0]) and "Postponed" in notes(items(view)[2]), view
            assert view["refreshMs"] == 60_000, view
            live.update(finished=True, reason={"long": "Full-Time"})
            view = port.refresh(session)
            assert titles(view) == ["Arsenal – Hull", "Leeds – Arsenal"] and view["refreshMs"] is None, view

            session, view = port.open("favorite-league-tables")
            assert titles(view) == [f"{i + 1}. Team {i}" for i in range(5)], view
            view = port.act(session, action(view, "Show Full Table"))
            assert len(titles(view)) == 8 and "Champions League" in notes(items(view)[0]), view
            view = port.act(session, action(view, "Remove from Favorites"))
            assert view["effects"][0]["title"].endswith("no longer a favorite"), view

        with Port(BINS, LANE, "fotmob", data, {}, origin) as port:
            _, view = port.open("favorite")
            assert titles(view) == ["Arsenal", "Bukayo Saka"], view


def test_fotmob_pages_by_id(data):
    live = {"h": 1, "started": True, "liveTime": {"short": "HT"}}
    with web(fm_routes(live)) as (origin, seen):
        with Port(BINS, LANE, "fotmob", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("team", arguments={"teamId": " 9825 "})
            assert "Playing now" in view["root"]["props"]["markdown"] and view["refreshMs"] == 60_000, view
            shown = facts(view["root"])
            assert shown["Coach"] == "Mikel Arteta" and shown["Capacity"] == "60704", shown
            assert shown["Position"].startswith("1. in"), shown
            page = port.act(session, action(view, "Show Fixtures and Results"))
            assert titles(page, "List.Section") == ["Live", "Upcoming", "Results"], page
            view = back(port, session, page)
            page = port.act(session, action(view, "Show Squad"))
            assert titles(page, "List.Section") == ["Coach", "Attackers"] and "Injured" in notes(items(page)[1]), page
            view = back(port, session, page)
            page = port.act(session, action(view, "Show Transfers"))
            assert items(page)[0]["subtitle"] == "Blackburn → Arsenal" and notes(items(page)[0])[:2] == ["Loan", "€60M"], page

            session, view = port.open("player", arguments={"playerId": "961995"})
            text = view["root"]["props"]["markdown"]
            assert "Muscle injury" in text and "2–1, 1 goal, 2 assists, rating 8\\.1" in text, text
            assert facts(view["root"])["Contract end"] == "30 Jun 2030", view

            session, view = port.open("league-table", arguments={"leagueId": "47"})
            assert titles(view)[0] == "1. Team 0" and items(view)[0]["subtitle"] == "11 won, 4 drawn, 1 lost", view

            session, view = port.open("match-detail", arguments={"matchId": "500"})
            text = view["root"]["props"]["markdown"]
            assert "**45+4'** ⚽ Kai \\*Havertz\\*, Arsenal (1–0)" in text, text
            assert "Shots: 12 – 7" in text and "Heading" not in text, text
            assert view["refreshMs"] == 30_000 and facts(view["root"])["Status"] == "Half-time", view
            live.update(finished=True, reason={"long": "After extra time"})
            view = port.refresh(session)
            assert view["refreshMs"] is None and facts(view["root"])["Status"] == "After extra time", view
            port.act(session, action(view, "Open on FotMob"))
            assert port.calls.pop() == ("host.shell.open", {"target": "https://www.fotmob.com/match/500"})

            count = len(seen)
            for command, key in [("team", "teamId"), ("player", "playerId"), ("league-table", "leagueId"), ("match-detail", "matchId")]:
                for bad in ["", "../x", "Арсенал", "9" * 500]:
                    _, view = port.open(command, arguments={key: bad})
                    assert "not an ID" in message(view), view
            assert len(seen) == count


def test_fotmob_match_day_explains_and_searches(data):
    with web(fm_routes({})) as (origin, seen):
        with Port(BINS, LANE, "fotmob", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("matchday")
            assert "does not let apps load its daily match calendar" in message(view) and not seen, view
            port.act(session, action(view, "Open Today's Matches on FotMob"))
            assert port.calls.pop()[1]["target"].rstrip("/") == "https://www.fotmob.com"
            view = port.search(session, "arsenal")
            assert titles(view) == ["Arsenal – Chelsea"], view
            assert "No matches" in message(port.search(session, "Nobody"))

            for command, expected, title in [("search-players", "Bukayo Saka", "Show Player"), ("search-teams", "Arsenal", "Show Team")]:
                session, view = port.open(command)
                assert "Type a name" in message(view), view
                view = port.search(session, "Арсенал 🙂 & " + "x" * 4000)
                assert titles(view) == [expected] and len(seen[-1][3]) < 1500, view
                assert "Nothing found" in message(port.search(session, "Nobody"))
                view = port.search(session, "a")
                view = port.act(session, action(view, title))
                assert view["root"]["type"] == "Detail", view


def test_fotmob_recovers_after_failure(data):
    good = fm_routes({})
    broken = [(500, "down"), (403, {"code": "TURNSTILE_SILENT"}), (200, "<html>new design</html>"), fm_page({}), (404, "gone")]
    with web(lambda *call: broken[0] if broken else good(*call)) as (origin, _):
        with Port(BINS, LANE, "fotmob", data, {}, origin) as port:
            session, view = port.open("team", arguments={"teamId": "9825"})
            for expected in ["HTTP 500", "refused the request", "page has changed", "nothing under this ID", "could not find"]:
                assert expected in message(view), (expected, message(view))
                broken.pop(0)
                view = port.act(session, action(view, "Refresh"))
            assert view["root"]["type"] == "Detail", view
            session, view = port.open("search-teams")
            broken.append((429, "slow"))
            view = port.search(session, "chelsea")
            assert "rate limiting" in message(view), view
            broken.clear()
            assert titles(port.act(session, action(view, "Refresh"))) == ["Arsenal"]


def test_fotmob_one_broken_favourite_leaves_the_others(data):
    good = fm_routes({})
    (data / "favorites").mkdir(parents=True)
    saved = {"favoriteTeams": [{"id": "9825", "name": "Arsenal"}, {"id": "77", "name": "Кайрат ⚽"}]}
    (data / "favorites/storage.json").write_text(json.dumps(saved), encoding="utf-8")
    with web(lambda *call: (500, "down") if "/teams/77" in call[2] else good(*call)) as (origin, _):
        with Port(BINS, LANE, "fotmob", data, {}, origin) as port:
            _, view = port.open("favorite-upcoming-matches")
            assert titles(view, "List.Section") == ["Arsenal", "Кайрат ⚽"], view
            assert titles(view)[-1] == "Could not load" and "HTTP 500" in items(view)[-1]["subtitle"], view


# ---- world-cup ----

def wc_game(key, hours, status, home=None, away=None, **extra):
    def side(code, name):
        return {"IdTeam": code, "IdCountry": code, "Abbreviation": code, "TeamName": [{"Description": name}]}
    return {"IdCompetition": "17", "IdSeason": "285023", "IdStage": "289292", "IdMatch": key, "MatchStatus": status,
            "Date": (NOW + timedelta(hours=hours)).strftime("%Y-%m-%dT%H:%M:%SZ"), "MatchTime": "67'", "ResultType": 1,
            "HomeTeamScore": home, "AwayTeamScore": away, "Home": side("ESP", "Spain"), "Away": side("ARG", "Argentina"),
            "StageName": [{"Description": "Final"}], "GroupName": [],
            "Stadium": {"Name": [{"Description": "Big Stadium"}], "CityName": [{"Description": "New Jersey"}]}, **extra}


def wc_live(**change):
    return {"minute": "67'", "period": 5, "status": 3, "home": 1, "away": 0, **change}


def wc_routes(games, live):
    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "api.fifa.com"), (method, host)
        if path == "/api/v3/calendar/matches":
            return 200, {"Results": games}
        player = {"IdPlayer": "7", "PlayerName": [{"Description": "Lamine YAMAL"}]}
        goals = [{"IdPlayer": "7", "Minute": f"{i + 1}'"} for i in range(live["home"])]
        return 200, {"MatchTime": live["minute"], "Period": live["period"], "MatchStatus": live["status"],
                     "ResultType": live.get("result", 0),
                     "HomeTeam": {"Score": live["home"], "Players": [player], "Goals": goals},
                     "AwayTeam": {"Score": live["away"], "Players": [], "Goals": []}}
    return routes


BACKGROUND = {
    "host.background.retain": lambda params: {"retained": True, "key": params["key"]},
    "host.background.release": lambda params: {"retained": False, "key": params["key"]},
}


def pump(port):
    """The harness serves host calls only during a request, so this lets the loop reach it."""
    port.request("background.event", resourceId="other", actionId="none")


def test_world_cup_matches_and_match_page(data):
    games = [wc_game("1", -50, 0, 1, 1, ResultType=2, HomeTeamPenaltyScore=4, AwayTeamPenaltyScore=3),
             wc_game("2", -1, 3, 0, 0), wc_game("3", 30, 7),
             wc_game("4", 50, 1, Home=None, Away=None, PlaceHolderA="W101", PlaceHolderB="2B")]
    live = wc_live()
    effects = {"host.shell.open": True, "host.clipboard.write": True}
    with web(wc_routes(games, live)) as (origin, seen):
        with Port(BINS, LANE, "world-cup", data, effects, origin) as port:
            session, view = port.open("index")
            assert titles(view) == ["Spain 1–1 (4–3 pens) Argentina", "Spain 1–0 Argentina", "Spain – Argentina",
                                    "Winner of match 101 – 2B"], titles(view)
            assert "After penalties" in notes(items(view)[0]) and "🔴 67'" in notes(items(view)[1]), items(view)
            assert "Postponed" in notes(items(view)[2]) and view["refreshMs"] == 60_000, view
            assert (NOW + timedelta(hours=50)).astimezone().strftime("%H:%M") in notes(items(view)[3]), items(view)
            view = port.act(session, action(view, "Show Details"))
            assert view["root"]["props"]["isShowingDetail"] is True, view
            assert facts(rows(view)[0]["children"][0])["City"] == "New Jersey", view
            view = choose(port, session, view, "prev")
            assert titles(view) == ["Spain 1–1 (4–3 pens) Argentina"], view
            view = choose(port, session, view, "next")
            assert len(titles(view)) == 3
            view = port.act(session, action(view, "Show Match", items(view)[0]))
            assert "**1'** Lamine YAMAL" in view["root"]["props"]["markdown"] and view["refreshMs"] == 30_000, view
            port.act(session, action(view, "Open on fifa.com"))
            target = "https://www.fifa.com/fifaplus/en/match-centre/match/17/285023/289292/2"
            assert port.calls.pop() == ("host.shell.open", {"target": target})
            port.act(session, action(view, "Copy Score"))
            assert "Spain 1–0 Argentina, 67'" in str(port.calls.pop())
            live.update(status=0, period=10, result=3)
            view = port.refresh(session)
            assert view["refreshMs"] is None and facts(view["root"])["Status"] == "After extra time", view
        with Port(BINS, LANE, "world-cup", data, effects, origin) as port:
            _, view = port.open("index")
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "next", "The menu is remembered"


def test_world_cup_menu_updates_and_is_removed(data):
    games, live, trays = [wc_game("2", -1, 3, 0, 0), wc_game("3", 24 * 20, 1)], wc_live(), []
    effects = {**BACKGROUND, "host.tray.set": lambda params: trays.append(params) or True, "host.tray.remove": True,
               "host.shell.open": True, "host.settings.open": True}
    with web(wc_routes(games, live)) as (origin, seen):
        with Port(BINS, LANE, "world-cup", data, effects, origin) as port:
            _, reply = port.open("menubar", preferences={"daysToShow": "1"})
            assert reply["mode"] == "no-view", reply
            menu = trays[-1]
            assert menu["title"] == "Spain 1–0 Argentina, 67'" == menu["tooltip"], menu
            shown = {item["id"]: item for item in menu["items"]}
            assert len(shown) == len(menu["items"]), menu
            assert "match-2" in shown and "match-3" not in shown and shown["alerts"]["checked"] is False, menu
            assert shown["all"]["commandName"] == "index"
            lease = next(params for name, params in port.calls if name == "host.background.retain")
            assert lease == {"key": "menubar", "durable": True, "data": {"daysToShow": "1"}}, lease
            live.update(home=2, minute="80'")
            until(lambda: pump(port) or trays[-1]["title"] == "Spain 2–0 Argentina, 80'")

            def event(name):
                before = len(port.calls)
                port.request("background.event", resourceId="menubar", actionId=name)
                return [call for call in port.calls[before:] if call[0] != "host.tray.set"]

            assert event("match-2")[0][1]["target"].endswith("/289292/2")
            assert event("scoreboard") == [("host.shell.open", {"target": "https://www.espn.com/soccer/scoreboard"})]
            assert event("settings") == [("host.settings.open", {"section": "extensions"})]
            assert event("alerts")[-1][1]["key"] == "goals"
            assert event("alerts")[-1] == ("host.background.release", {"key": "goals"})
            assert [call[0] for call in event("remove")] == ["host.background.release", "host.tray.remove"], port.calls
            time.sleep(0.5)
            count = len(seen)
            time.sleep(1)
            assert len(seen) == count, "Still loading after the menu was removed"
        # Tezbar restarts and hands the lease back while there is no network.
        with Port(BINS, LANE, "world-cup", data, effects, "http://127.0.0.1:9") as port:
            port.request("background.activate", key="menubar", data=lease["data"])
            assert trays[-1]["items"][0]["title"].startswith("Scores may be old"), trays[-1]


def test_world_cup_menu_needs_its_lease(data):
    effects = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": False}}
    with web(wc_routes([wc_game("3", 24, 1)], wc_live())) as (origin, _):
        with Port(BINS, LANE, "world-cup", data, effects, origin) as port:
            port.open("menubar", error="could not keep the scores running")
            assert port.calls[-1][0] == "host.tray.remove", port.calls


def test_world_cup_score_announces_goals_until_the_end(data):
    games, live, alerts = [wc_game("2", -1, 3, 0, 0)], wc_live(), []
    effects = {**BACKGROUND, "host.notifications.show": lambda params: alerts.append(params) or True,
               "host.notifications.remove": True}
    with web(wc_routes(games, live)) as (origin, seen):
        with Port(BINS, LANE, "world-cup", data, effects, origin) as port:
            _, reply = port.open("score-subtitle", preferences={"country": "ARG"})
            assert "Spain 1–0 Argentina, 67'. Goal alerts are on." in json.dumps(reply, ensure_ascii=False), reply
            assert not alerts, "The goal from before is not news"
            live.update(home=2, minute="80'")
            until(lambda: pump(port) or alerts)
            assert alerts == [{"id": "goal-2-2-0", "title": "⚽😭 Spain scored",
                               "body": "Spain 2–0 Argentina. Lamine YAMAL 2'"}], alerts
            # The final whistle ends the alerts and the requests.
            games[0].update(MatchStatus=0, HomeTeamScore=2, AwayTeamScore=0)
            until(lambda: pump(port) or ("host.background.release", {"key": "goals"}) in port.calls)
            until(lambda: pump(port) or ("host.notifications.remove", {"id": "goal-2-2-0"}) in port.calls)
            count = len(seen)
            time.sleep(0.8)
            pump(port)
            assert len(seen) == count and len(alerts) == 1, "Still loading after the last match"
            port.calls.clear()
            _, reply = port.open("score-subtitle")
            assert "The World Cup is over. Final: Spain 2–0 Argentina" in json.dumps(reply, ensure_ascii=False), reply
            assert not port.calls, "No lease when there is nothing to watch"


def test_world_cup_alerts_can_be_switched_off(data):
    games = [wc_game("3", 24, 1)]
    with web(wc_routes(games, wc_live())) as (origin, _):
        with Port(BINS, LANE, "world-cup", data, dict(BACKGROUND), origin) as port:
            session, view = port.open("index")
            view = port.act(session, action(view, "Turn On Goal Alerts"))
            assert view["effects"][0]["title"] == "Goal alerts are on", view
            assert port.calls[-1][0] == "host.background.retain", port.calls
            view = port.act(session, action(view, "Turn Off Goal Alerts"))
            assert view["effects"][0]["title"] == "Goal alerts are off", view
            assert port.calls[-1][0] == "host.background.release", port.calls
            port.calls.clear()
            _, reply = port.open("score-subtitle")
            assert "Next: Spain – Argentina" in json.dumps(reply, ensure_ascii=False) and not port.calls, reply


def test_world_cup_recovers_after_failure(data):
    good = wc_routes([wc_game("1", -50, 0, 1, 0)], wc_live())
    broken = [(503, "down"), (200, "not json"), (200, {}), (403, "no")]
    with web(lambda *call: broken[0] if broken else good(*call)) as (origin, _):
        with Port(BINS, LANE, "world-cup", data, {}, origin) as port:
            port.open("score-subtitle", error="HTTP 503")
            port.open("menubar", error="HTTP 503")
            session, view = port.open("index")
            for expected in ["HTTP 503", "invalid JSON", "schedule has changed", "refused the request"]:
                assert expected in message(view), (expected, message(view))
                broken.pop(0)
                view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Spain 1–0 Argentina"], view


if __name__ == "__main__":
    run(globals())
