"""Protocol tests for the games-info lane. Run through tools/verify.py."""
import base64
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
NOW = datetime.now(timezone.utc).replace(microsecond=0)
DESK = {"host.shell.open": True, "host.clipboard.write": True}


def start(slug, data, origin, effects=None):
    return Port(BINS, LANE, slug, data, DESK if effects is None else effects, origin)


def stamp(**ahead):
    return (NOW + timedelta(**ahead)).strftime("%Y-%m-%dT%H:%M:%SZ")


def props(view):
    return view["root"]["props"]


def choose(port, session, view, value):
    """Uses the menu next to the search field."""
    return port.act(session, props(view)["searchBarAccessory"]["props"]["actionId"], value=value)


def chosen(view):
    return props(view)["searchBarAccessory"]["props"]["value"]


def options(view):
    menu = props(view)["searchBarAccessory"]
    return {item["props"]["value"]: item["props"]["title"] for item in menu["children"]}


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notes(row):
    return [entry["text"] for entry in row["accessories"]]


def message(view):
    empty = items(view, "List.EmptyView")
    assert empty, view
    return f"{empty[0]['title']}: {empty[0]['description']}"


def rows(view):
    """Rows as nodes, for their detail panels."""
    return [n for top in view["root"]["children"] for n in ([top] if top["type"] == "List.Item" else top["children"])]


def facts(node):
    """Titles of a metadata panel with their text or tags."""
    out = {}
    for entry in node["metadata"]["children"]:
        tags = [tag["props"]["text"] for tag in entry.get("children") or []]
        if entry["props"].get("title"):
            out[entry["props"]["title"]] = tags or entry["props"].get("text")
    return out


def opened(port):
    return [params["target"] for method, params in port.calls if method == "host.shell.open"]


def copied(port):
    return [json.dumps(params, ensure_ascii=False) for method, params in port.calls if method == "host.clipboard.write"]


def recovers(slug, command, data, good, expected, *, search=None, preferences=None):
    """Every kind of failure is readable, keeps Refresh, and Refresh recovers from it."""
    broken = [(500, "down"), (429, "slow down"), (404, "gone"), (403, "no"), (200, "<html>not data</html>"), (200, {"odd": 1})]
    failing = {"now": broken[0]}
    with web(lambda *call: failing["now"] or good(*call)) as (origin, _):
        with start(slug, data, origin) as port:
            session, view = port.open(command, preferences=preferences)
            if search:
                view = port.search(session, search)
            for answer in broken:
                failing["now"] = answer
                view = port.act(session, action(view, "Refresh"))
                assert "Could not load" in message(view), (answer, view)
            failing["now"] = None
            view = port.act(session, action(view, "Refresh"))
            assert expected in json.dumps(view["root"], ensure_ascii=False), view
    with start(slug, data / "offline", "http://127.0.0.1:9") as port:
        session, view = port.open(command, preferences=preferences)
        if search:
            view = port.search(session, search)
        assert "Could not reach the service" in message(view), view


# ---- steamgriddb ----

KEY = {"apiKey": "secret-key-1"}
PICTURE = b"\x89PNG fake"


def steamgriddb(method, host, path, query, headers, body):
    if host == "cdn2.steamgriddb.com":
        assert "authorization" not in headers, "The key went to another host"
        return 200, PICTURE
    assert host == "www.steamgriddb.com", host
    if headers.get("authorization") != "Bearer secret-key-1":
        return 401, {"success": False, "errors": ["secret-key-1 is wrong"]}
    if path.startswith("/api/v2/search/autocomplete/"):
        term = unquote(path.rsplit("/", 1)[1])
        found = [{"id": 7, "name": f"Игра {term} 🎮", "types": ["steam", "gog"]}, {"name": "no id"}]
        return 200, {"success": True, "data": [] if term == "nothing" else found}
    kind = path.split("/")[3]
    assert path == f"/api/v2/{kind}/game/7", path
    image = {"id": 11, "url": "https://cdn2.steamgriddb.com/grid/abc.png", "thumb": "https://cdn2.steamgriddb.com/thumb/abc.jpg",
             "width": 600, "height": 900, "style": "alternate", "author": {"name": "Ann"}}
    return 200, {"success": True, "data": [] if kind == "icons" else [image]}


def test_steamgriddb_needs_a_key(data):
    with start("steamgriddb", data, "http://127.0.0.1:9", {"host.settings.open": True}) as port:
        session, view = port.open("browse")
        assert "API key needed" in message(view), view
        port.act(session, action(view, "Open Settings"))
        assert port.calls == [("host.settings.open", {"section": "extensions"})], port.calls


def test_steamgriddb_finds_and_downloads_artwork(data):
    folder = data / "pictures"
    folder.mkdir()
    effects = dict(DESK, **{"host.shell.reveal": True})
    preferences = dict(KEY, downloadPath=str(folder))
    with web(steamgriddb) as (origin, seen):
        with start("steamgriddb", data, origin, effects) as port:
            session, view = port.open("browse", preferences=preferences)
            assert "Type the name" in message(view)
            assert "No games found" in message(port.search(session, "nothing"))
            view = port.search(session, "half life/2")
            assert titles(view) == ["Игра half life/2 🎮"] and notes(items(view)[0]) == ["steam", "gog"], view
            grid = port.act(session, action(view, "View Grids"))
            cell = items(grid, "Grid.Item")[0]
            assert (cell["title"], cell["subtitle"], cell["content"]) == ("Ann", "600x900", "https://cdn2.steamgriddb.com/thumb/abc.jpg")
            grid = choose(port, session, grid, "icons")
            assert "icons" in message(grid)
            grid = choose(port, session, grid, "heroes")
            assert chosen(grid) == "heroes" and seen[-1][2] == "/api/v2/heroes/game/7", seen[-1]
            for name in ["steamgriddb-abc.png", "steamgriddb-abc-1.png"]:
                reply = port.act(session, action(grid, "Download Image"))
                assert reply["effects"][0]["title"] == f"Downloaded: {name}", reply
                assert (folder / name).read_bytes() == PICTURE
            assert port.calls[-1] == ("host.shell.reveal", {"path": str(folder / "steamgriddb-abc-1.png")}), port.calls
            view = port.act(session, action(grid, "View Image"))
            assert view["root"]["type"] == "Detail" and facts(view["root"])["Author"] == "Ann", view
            port.act(session, action(view, "Copy URL to Clipboard"))
            assert "https://cdn2.steamgriddb.com/grid/abc.png" in copied(port)[0]
            port.act(session, action(view, "Open in Browser"))
            assert opened(port) == ["https://www.steamgriddb.com/hero/11"], port.calls
            assert back(port, session, view)["root"]["type"] == "Grid"


def test_steamgriddb_respects_the_folder_settings(data):
    with web(steamgriddb) as (origin, _):
        with start("steamgriddb", data, origin) as port:
            missing = dict(KEY, downloadPath=str(data / "missing"), showInFinderAfterDownload=False)
            session, _ = port.open("browse", preferences=missing)
            grid = port.act(session, action(port.search(session, "portal"), "View Grids"))
            port.act(session, action(grid, "Download Image"), error="download folder does not exist")
            session, _ = port.open("browse", preferences=dict(missing, downloadPath=str(data)))
            grid = port.act(session, action(port.search(session, "portal"), "View Grids"))
            port.act(session, action(grid, "Download Image"))
            assert (data / "steamgriddb-abc.png").exists() and not port.calls, port.calls


def test_steamgriddb_hides_a_wrong_key(data):
    with web(steamgriddb) as (origin, _):
        with start("steamgriddb", data, origin) as port:
            session, _ = port.open("browse", preferences={"apiKey": "wrong-key-9"})
            view = port.search(session, "portal")
            assert "credentials" in message(view) and action(view, "Open Settings"), view
            assert "wrong-key-9" not in json.dumps(view) and "secret-key-1" not in json.dumps(view)


def test_steamgriddb_recovers(data):
    recovers("steamgriddb", "browse", data, steamgriddb, "Игра", search="portal", preferences=KEY)


# ---- protondb ----

def protondb(method, host, path, query, headers, body):
    if host == "store.steampowered.com":
        assert path == "/api/storesearch/", path
        if parse_qs(query)["term"] == ["nothing"]:
            return 200, {"total": 0, "items": []}
        return 200, {"total": 4, "items": [
            {"type": "app", "name": "Portal 2", "id": 620}, {"type": "app", "name": "New <Game>", "id": 5},
            {"type": "app", "name": "Broken", "id": 6}, {"type": "bundle", "name": "Bundle", "id": 9}]}
    assert host == "www.protondb.com", host
    if path.endswith("/620.json"):
        return 200, {"bestReportedTier": "native", "confidence": "strong", "score": 0.89, "tier": "platinum",
                     "total": 1357, "trendingTier": "gold"}
    return (404, "<html></html>") if path.endswith("/5.json") else (500, "down")


def test_protondb_shows_ratings(data):
    with web(protondb) as (origin, _):
        with start("protondb", data, origin) as port:
            session, view = port.open("browse")
            assert "Start browsing" in message(view)
            assert "No games found" in message(port.search(session, "nothing"))
            view = port.search(session, "портал & co")
            assert titles(view) == ["Portal 2", "New <Game>", "Broken"], view
            shown = [notes(row) for row in items(view)]
            assert shown == [["Gold", "0.89", "1,357 reports"], ["No reports"], ["Rating not available"]], shown
            port.act(session, action(view, "Open on ProtonDB", items(view)[0]))
            port.act(session, action(view, "Open on Steam", items(view)[0]))
            assert opened(port) == ["https://www.protondb.com/app/620", "https://store.steampowered.com/app/620"]
            view = port.act(session, action(view, "Toggle Detail"))
            assert props(view)["isShowingDetail"] is True
            panel = facts(rows(view)[0]["children"][0])
            assert (panel["Tier"], panel["Best Reported Tier"], panel["Total Reports"]) == (["Platinum"], ["Native"], ["1,357"]), panel
            assert props(port.act(session, action(view, "Toggle Detail")))["isShowingDetail"] is False


def test_protondb_recovers(data):
    def good(*call):
        return protondb(*call)

    failing = {"now": (500, "down")}
    with web(lambda *call: failing["now"] or good(*call)) as (origin, _):
        with start("protondb", data, origin) as port:
            session, _ = port.open("browse")
            view = port.search(session, "portal")
            for answer in [(429, ""), (200, "nonsense"), (404, "")]:
                failing["now"] = answer
                view = port.act(session, action(view, "Refresh"))
                assert "Could not load" in message(view), view
            failing["now"] = None
            assert "Portal 2" in titles(port.act(session, action(view, "Refresh")))


# ---- board-game-geek ----

TOKEN = {"apiToken": "bgg-token-1"}


def board_game_geek(method, host, path, query, headers, body):
    assert host == "boardgamegeek.com", host
    if headers.get("authorization") != "Bearer bgg-token-1":
        return 401, "Unauthorized. bgg-token"
    asked = parse_qs(query)
    if path == "/xmlapi2/search":
        found = "" if asked["query"] == ["nothing"] else "".join(
            f'<item type="boardgame" id="{n}"><name type="primary" value="Catan &amp; {n}"/><yearpublished value="1995"/></item>'
            for n in range(1, 24))
        return 200, f'<?xml version="1.0"?><items total="1">{found}</items>'
    assert path == "/xmlapi2/thing", path
    ids = asked["id"][0].split(",")
    assert len(ids) <= 20, ids
    return 200, '<?xml version="1.0"?><items>' + "".join(
        f'<item type="boardgame" id="{n}"><thumbnail>https://cf.geekdo-images.com/{n}.jpg</thumbnail>'
        f'<name type="primary" value="Catan"/><description>Trade *wood* {n}&amp;#10;&amp;#10;Торговля</description>'
        '<minplayers value="3"/><maxplayers value="4"/><playingtime value="120"/></item>' for n in ids) + "</items>"


def test_board_game_geek_needs_a_token(data):
    effects = dict(DESK, **{"host.settings.open": True})
    with start("board-game-geek", data, "http://127.0.0.1:9", effects) as port:
        session, _ = port.open("index")
        view = port.search(session, "ticket to ride")
        assert "Access token needed" in message(view), view
        port.act(session, action(view, "Open Settings"))
        port.act(session, action(view, "Register an Application"))
        port.act(session, action(view, "Search on the Website"))
        assert opened(port) == ["https://boardgamegeek.com/applications",
                                "https://boardgamegeek.com/geeksearch.php?action=search&objecttype=boardgame&q=ticket+to+ride"]


def test_board_game_geek_describes_games(data):
    with web(board_game_geek) as (origin, _):
        with start("board-game-geek", data, origin) as port:
            session, view = port.open("index", preferences=TOKEN)
            assert "Type the name" in message(view)
            assert "No games found" in message(port.search(session, "nothing"))
            view = port.search(session, "catan")
            assert len(items(view)) == 23 and titles(view)[0] == "Catan & 1", titles(view)
            detail = rows(view)[0]["children"][0]
            text = detail["props"]["markdown"]
            assert "https://cf.geekdo-images.com/1.jpg" in text and "Trade \\*wood\\* 1\n\nТорговля" in text, text
            assert facts(detail)["Players"] == "3 - 4" and facts(detail)["Average Playtime"] == "120 minutes"
            last = items(view)[-1]
            port.act(session, action(view, "Open in Browser", last))
            port.act(session, action(view, "Copy URL to Clipboard", last))
            assert opened(port) == ["https://boardgamegeek.com/boardgame/23"]
            assert "https://boardgamegeek.com/boardgame/23" in copied(port)[0]
            view = port.act(session, action(view, "Show Details", last))
            assert "wood" in props(view)["markdown"] and "bgg-token-1" not in json.dumps(view), view
            assert len(items(back(port, session, view))) == 23
            session, _ = port.open("index", preferences={"apiToken": "wrong"})
            view = port.search(session, "another game")
            assert "did not accept the access token" in message(view), view


def test_board_game_geek_recovers(data):
    recovers("board-game-geek", "index", data, board_game_geek, "Catan", search="catan", preferences=TOKEN)


# ---- yu-gi-oh-card-lookup ----

def yugioh(method, host, path, query, headers, body):
    assert (host, path) == ("db.ygoprodeck.com", "/api/v7/cardinfo.php"), (host, path)
    asked = {key: value[0] for key, value in parse_qs(query).items()}
    if asked.get("fname") == "zzzz":
        return 400, {"error": "No card matching your query was found in the database."}
    card = {"id": 1, "name": "Dark Magician Girl", "typeline": ["Spellcaster", "Effect"], "type": "Effect Monster",
            "frameType": "effect", "desc": "Gains *300* ATK.", "atk": 2000, "def": 1700, "level": 6, "attribute": "DARK",
            "ygoprodeck_url": "https://ygoprodeck.com/card/1", "card_prices": [{"tcgplayer_price": "0.44", "ebay_price": "0.00"}]}
    if "id" in asked:
        return 200, {"data": [card]}
    total = 5 if asked.get("type") == "Spell Card" else 120
    count = min(total, int(asked["num"]))
    return 200, {"data": [dict(card, id=n + 1, name=f"Card {n}") for n in range(count)], "meta": {"total_rows": total}}


def test_yugioh_finds_filters_and_shows_cards(data):
    with web(yugioh) as (origin, seen):
        with start("yu-gi-oh-card-lookup", data, origin) as port:
            session, view = port.open("search-card")
            assert "at least four letters" in message(view)
            assert "at least four letters" in message(port.search(session, "дра")) and not seen
            assert "No cards found" in message(port.search(session, "zzzz"))
            view = port.search(session, "dark")
            assert len(items(view)) == 50 and props(view)["pagination"]["hasMore"] is True, len(items(view))
            assert notes(items(view)[0]) == ["Effect Monster"]
            view = more(port, session)
            assert len(items(view)) == 100, len(items(view))
            detail = port.act(session, action(view, "Show Card Details"))
            text = props(detail)["markdown"]
            assert "Gains \\*300\\* ATK" in text and "$0.44" in text and "eBay" not in text, text
            shown = facts(detail["root"])
            assert (shown["Attack"], shown["Defense"], shown["Level"], shown["Card Type"]) == ("2000", "1700", "6", ["Effect Monster"]), shown
            port.act(session, action(detail, "View in YGOPRODeck"))
            assert opened(port) == ["https://ygoprodeck.com/card/1"]
            view = choose(port, session, back(port, session, detail), "Spell Card")
            assert len(items(view)) == 5 and props(view)["pagination"]["hasMore"] is False, view
            _, view = port.open("search-card")
            assert chosen(view) == "Spell Card", "The filter was not remembered"


def test_yugioh_recovers(data):
    recovers("yu-gi-oh-card-lookup", "search-card", data, yugioh, "Card 0", search="dark")


# ---- modrinth ----

def modrinth(method, host, path, query, headers, body):
    assert host == "api.modrinth.com", host
    asked = {key: value[0] for key, value in parse_qs(query).items()}
    if path == "/v2/search":
        assert json.loads(asked["facets"])[0][0].startswith("project_type:"), asked
        if asked.get("query") == "nothing":
            return 200, {"hits": [], "total_hits": 0}
        hit = {"project_id": "AAN", "author": "jelly", "description": "Fast *rendering*", "versions": ["1.9", "1.21.11", "26.4-rc-1"],
               "categories": ["fabric", "optimization"], "downloads": 1234567, "date_modified": stamp(days=-15),
               "icon_url": "https://cdn.modrinth.com/i.webp"}
        hits = [dict(hit, slug=f"mod-{n}", title=f"Мод {n}") for n in range(int(asked["limit"]))]
        return 200, {"hits": hits, "total_hits": 500}
    if path == "/v2/project/mod-0":
        return 200, {"title": "Мод 0", "body": "<center><b>Hello</b></center>\n\n[link](https://x.example)", "client_side": "required",
                     "server_side": "unsupported", "game_versions": ["1.20", "1.20.1", "1.21.4"], "loaders": ["fabric", "neoforge"],
                     "downloads": 1000, "followers": 5, "issues_url": "https://github.com/x/issues", "source_url": None}
    version = {"id": "V1", "name": "0.9 Fabric", "version_number": "0.9+fabric", "version_type": "beta", "loaders": ["fabric"],
               "game_versions": ["26.4"], "downloads": 42, "date_published": stamp(hours=-5),
               "files": [{"url": "https://cdn.modrinth.com/a.jar", "primary": True}]}
    if path == "/v2/project/mod-0/version":
        return 200, [version, dict(version, id="V2", name="0.9 NeoForge", loaders=["neoforge"], version_type="release")]
    assert path == "/v2/version/V1", path
    return 200, dict(version, changelog="- fixed _things_")


def test_modrinth_searches_and_sorts(data):
    with web(modrinth) as (origin, seen):
        with start("modrinth", data, origin) as port:
            session, view = port.open("search")
            assert len(items(view)) == 50 and chosen(view) == "mod" and "Data Packs" in options(view).values()
            row = rows(view)[0]
            assert (row["props"]["title"], row["props"]["subtitle"], row["props"]["icon"]) == ("Мод 0", "1.21.11", "https://cdn.modrinth.com/i.webp")
            panel = facts(row["children"][0])
            assert (panel["Author"], panel["Downloads"], panel["Last Updated"], panel["Platforms"]) == (
                "jelly", "1,234,567", "2 weeks ago", ["Fabric"]), panel
            view = more(port, session)
            assert len(items(view)) == 100
            view = port.act(session, action(view, "Sort by Most Downloaded"))
            assert "index=downloads" in seen[-1][3] and view["root"]["children"][0]["props"]["title"] == "Most Downloaded"
            view = choose(port, session, view, "shader")
            assert "project_type%3Ashader" in seen[-1][3], seen[-1]
            port.act(session, action(view, "Open in Browser"))
            assert opened(port) == ["https://modrinth.com/shader/mod-0"]
            assert "Nothing found" in message(port.search(session, "nothing"))
            _, view = port.open("search")
            assert chosen(view) == "shader", "The project type was not remembered"


def test_modrinth_shows_details_and_versions(data):
    with web(modrinth) as (origin, _):
        with start("modrinth", data, origin) as port:
            session, view = port.open("search")
            view = port.search(session, "мод")
            detail = port.act(session, action(view, "View Details"))
            assert "**Hello**" in props(detail)["markdown"] and "[link](https://x.example)" in props(detail)["markdown"]
            shown = facts(detail["root"])
            assert shown["Compatible Versions"] == ["1.21.4", "1.20-1.20.1"], shown
            assert (shown["Platforms"], shown["Supported Environments"]) == (["Fabric", "NeoForge"], ["Client (required)"]), shown
            port.act(session, action(detail, "Report Issues"))
            view = port.act(session, action(detail, "View All Versions"))
            assert titles(view) == ["0.9 Fabric", "0.9 NeoForge"] and notes(items(view)[0]) == ["Beta"], view
            assert items(view)[0]["subtitle"] == "Released 5 hours ago", view
            assert options(view) == {"all-loaders": "Show All", "fabric": "Fabric", "neoforge": "NeoForge"}
            assert titles(port.search(session, "мод neoforge")) == ["0.9 NeoForge"]
            view = port.search(session, "")
            view = choose(port, session, view, "fabric")
            assert titles(view) == ["0.9 Fabric"]
            port.act(session, action(view, "Download File"))
            assert opened(port) == ["https://github.com/x/issues", "https://cdn.modrinth.com/a.jar"]
            view = port.act(session, action(view, "View Details"))
            assert "- fixed _things_" in props(view)["markdown"] and facts(view["root"])["Release Channel"] == "Beta"
            port.act(session, action(view, "Copy URL to Clipboard"))
            assert "https://modrinth.com/mod/mod-0/version/V1" in copied(port)[0]
            view = back(port, session, back(port, session, back(port, session, view)))
            assert len(items(view)) == 50, view


def test_modrinth_recovers(data):
    failing = {"now": (500, "down")}
    with web(lambda *call: failing["now"] or modrinth(*call)) as (origin, _):
        with start("modrinth", data, origin) as port:
            session, view = port.open("search")
            for answer in [(500, ""), (429, ""), (404, ""), (200, "nonsense")]:
                failing["now"] = answer
                view = port.act(session, action(view, "Refresh"))
                assert "Could not load" in message(view), view
            failing["now"] = None
            assert len(items(port.act(session, action(view, "Refresh")))) == 50


# ---- lol-esports ----

def lol(method, host, path, query, headers, body):
    assert host == "esports-api.lolesports.com" and headers.get("x-api-key"), (host, headers)
    asked = {key: value[0] for key, value in parse_qs(query).items()}
    name = path.rsplit("/", 1)[1]
    if name == "getLeagues":
        return 200, {"data": {"leagues": [{"id": "98767991302996019", "name": "LEC"}, {"id": "2", "name": "LCK"}, {"id": "3", "name": "Empty"}]}}
    empty = asked.get("leagueId") == "3"
    if name == "getSchedule":
        def event(number, state, when, wins):
            teams = [{"name": team, "code": team[:2], "result": {"outcome": outcome, "gameWins": won}}
                     for team, outcome, won in zip(["G2 Esports", "Команда"], wins and ["win", "loss"] or [None, None], wins or [0, 0])]
            return {"type": "match", "state": state, "startTime": when, "blockName": "Week 1",
                    "match": {"id": str(number), "teams": teams, "strategy": {"type": "bestOf", "count": 5}}}
        events = [event(1, "completed", stamp(days=-9), [3, 1]), event(2, "completed", stamp(days=-5), [3, 2]),
                  event(3, "unstarted", stamp(days=4), None), {"type": "show", "startTime": stamp()}]
        return 200, {"data": {"schedule": {"events": [] if empty else events}}}
    if name == "getTournamentsForLeague":
        def day(shift):
            return (NOW + timedelta(days=shift)).strftime("%Y-%m-%d")
        found = [{"id": "50", "startDate": day(-200), "endDate": day(-100)}, {"id": "51", "startDate": day(-20), "endDate": day(20)}]
        return 200, {"data": {"leagues": [{"tournaments": [] if empty else found}]}}
    assert name == "getStandingsV3" and asked["tournamentId"] == "51", (name, asked)
    team = {"id": "1", "name": "G2 Esports", "code": "G2", "image": "http://static.lolesports.com/g2.png", "record": {"wins": 8, "losses": 1}}
    ranks = [{"ordinal": 1, "teams": [team]}, {"ordinal": 2, "teams": [dict(team, name="Fnatic", record=None)]}]
    return 200, {"data": {"standings": [{"stages": [{"name": "Groups", "sections": [{"name": "Group A", "rankings": ranks}]}]}]}}


def test_lol_schedule_and_calendar(data):
    with web(lol) as (origin, _):
        with start("lol-esports", data, origin) as port:
            session, view = port.open("show-schedule")
            found = items(view)
            assert [row["id"] for row in found] == ["3", "2", "1"], found
            assert [row["subtitle"] for row in found] == ["G2 Esports - Команда", "G2 Esports 3 - 2 Команда", "G2 Esports 3 - 1 Команда"]
            assert notes(found[0]) == ["Week 1", "BO5"] and notes(found[1])[0] == "Finished", found
            reply = port.act(session, action(view, "Add to Calendar", found[0]))
            assert "calendar" in reply["effects"][0]["title"], reply
            text = Path(opened(port)[0]).read_bytes().decode("utf-8")
            begin, end = (NOW + timedelta(days=4, hours=n) for n in (0, 3))
            assert f"DTSTART:{begin:%Y%m%dT%H%M%SZ}\r\n" in text and f"DTEND:{end:%Y%m%dT%H%M%SZ}\r\n" in text, text
            assert "SUMMARY:G2 Esports vs Команда\r\n" in text, text
            assert options(view)["2"] == "LCK"
            view = choose(port, session, view, "3")
            assert "no matches" in message(view) and chosen(view) == "3", view
            _, view = port.open("show-standings")
            assert chosen(view) == "3" and "No standings" in message(view), "The league was not remembered"


def test_lol_calendar_failure_is_told(data):
    with web(lol) as (origin, _):
        with start("lol-esports", data, origin, {"host.shell.open": False}) as port:
            session, view = port.open("show-schedule")
            port.act(session, action(view, "Add to Calendar"), error="No calendar app")


def test_lol_standings(data):
    with web(lol) as (origin, _):
        with start("lol-esports", data, origin) as port:
            session, view = port.open("show-standings")
            assert [(row["title"], row["subtitle"], notes(row)) for row in items(view)] == [
                ("1", "G2 Esports", ["8W - 1L"]), ("2", "Fnatic", [])], view
            assert items(view)[0]["icon"] == "https://static.lolesports.com/g2.png"
            assert view["root"]["children"][0]["props"]["title"] == "Groups, Group A"
            port.act(session, action(view, "Copy Team Name"))
            assert "G2 Esports" in copied(port)[0]


def test_lol_recovers(data):
    recovers("lol-esports", "show-schedule", data, lol, "G2 Esports")
    recovers("lol-esports", "show-standings", data / "second", lol, "Fnatic")


# ---- esports-pass ----

def esports(method, host, path, query, headers, body):
    assert host == "lobby.maisesports.com.br", host
    game = parse_qs(query).get("videogame", [""])[0]
    base = {"league": {"name": "PGL", "image_url": "https://assets.maisesports.com.br/l.png"}, "videoGame": {"name": "Counter-Strike", "slug": "cs-go"}}
    if game == "valorant":
        return 200, []
    if path == "/featured/series":
        return 200, [dict(base, slug="pgl-2026", full_name="Major 2026")]
    match = dict(base, serie={"full_name": "Major 2026"}, teamA={"name": "NAVI", "acronym": "NAVI"}, teamB=None, teamAscore=2, teamBscore=1)
    if path == "/featured/results":
        return 200, [dict(match, slug="old", scheduled_at=stamp(days=-6)), dict(match, slug="new", scheduled_at=stamp(days=-3))]
    assert path == "/featured/matches", path
    return 200, [dict(match, slug="later", scheduled_at=stamp(days=5), status="not_started"),
                 dict(match, slug="live", scheduled_at=stamp(), status="running")]


def test_esports_pass_matches(data):
    with web(esports) as (origin, _):
        with start("esports-pass", data, origin) as port:
            session, view = port.open("matches")
            assert [row["id"] for row in items(view)] == ["live", "later"], view
            live = items(view)[0]
            assert (live["title"], live["subtitle"], notes(live)) == ("Live now", "NAVI vs TBD", ["PGL Major 2026"]), live
            assert view["root"]["children"][0]["props"]["title"] == "Today"
            port.act(session, action(view, "Open in Browser", live))
            assert opened(port) == ["https://esportspass.co/matches/live"]
            view = choose(port, session, view, "valorant")
            assert "No matches are announced" in message(view)
            _, view = port.open("matches")
            assert chosen(view) == "valorant", "The game was not remembered"


def test_esports_pass_results_and_tournaments(data):
    with web(esports) as (origin, _):
        with start("esports-pass", data, origin) as port:
            _, view = port.open("results")
            assert [(row["id"], row["title"], row["subtitle"]) for row in items(view)] == [
                ("new", "NAVI vs TBD", "(2-1)"), ("old", "NAVI vs TBD", "(2-1)")], view
            session, view = port.open("tournaments")
            assert titles(view) == ["PGL Major 2026"] and notes(items(view)[0]) == ["Counter-Strike"], view
            port.act(session, action(view, "Open in Browser"))
            assert opened(port) == ["https://esportspass.co/leagues/pgl-2026"]


def test_esports_pass_recovers(data):
    recovers("esports-pass", "matches", data, esports, "NAVI")
    with web(lambda *_: (200, {"error": "maintenance"})) as (origin, _):
        with start("esports-pass", data, origin) as port:
            assert "maintenance" in message(port.open("results")[1])


# ---- ligue-1 ----

def ligue(method, host, path, query, headers, body):
    assert host == "ma-api.ligue1.fr", host

    def club(number, name):
        logo = {size: f"https://logos.example/{number}-{size}.png" for size in ("small", "medium")}
        return {"name": name, "shortName": name, "trigram": name[:3].upper(), "assets": {"logo": logo}}
    if path.startswith("/championship-standings/"):
        def team(number, name, rank, before):
            return {"clubId": f"l1_championship_club_2026_{number}", "clubIdentity": club(number, name), "rank": rank, "gameWeekStartingRank": before,
                    "points": 40 - rank, "played": 14, "wins": 11, "draws": 2, "losses": 1, "forGoals": 31, "againstGoals": 12,
                    "goalsDifference": 19, "seasonResults": [{"resultLetter": "w"}, {"resultLetter": "l"}]}
        if path.split("/")[2] == "4":
            return 200, {"standings": {}}
        return 200, {"standings": {"10": team(6, "RC Lens", 10, 10), "2": team(13, "Paris", 2, 3), "1": team(1, "Marseille", 1, 1)}}
    if path.startswith("/championship-calendar/"):
        return 200, {"nearestGameWeeks": {"currentGameWeek": {"gameWeekNumber": 34 if path.split("/")[2] == "4" else 15}}}
    week = int(path.rsplit("/", 1)[1])

    def match(number, period, days, **extra):
        return dict({"matchId": f"l1_match_{week}_{number}", "date": stamp(days=days), "period": period, "isLive": False,
                     "home": {"score": 2, "clubIdentity": club(6, "RC Lens")}, "away": {"score": 0, "clubIdentity": club(13, "Paris")}}, **extra)
    found = [match(n, "fullTime", -4) for n in range(7)]
    return 200, {"matches": found + [match(8, "preMatch", 3, dateTimeUnknown=True), match(7, "secondHalf", 0, isLive=True, matchTime="60'")]}


def test_ligue_1_table(data):
    with web(ligue) as (origin, seen):
        with start("ligue-1", data, origin) as port:
            session, view = port.open("table", preferences={"club": "13"})
            assert titles(view) == ["1. Marseille", "2. Paris", "10. RC Lens"], titles(view)
            assert notes(items(view)[1]) == ["★", "↑", "38 pts"] and notes(items(view)[0]) == ["39 pts"], items(view)
            panel = facts(rows(view)[1]["children"][0])
            assert (panel["Won"], panel["Goal Difference"], panel["Form"]) == ("11", "19", ["W", "L"]), panel
            assert "2023_1" in options(view) and options(view)["2023_4"] == "Ligue 2 2023/2024", options(view)
            view = choose(port, session, view, "2023_4")
            assert seen[-1][2:4] == ("/championship-standings/4/general", "season=2023"), seen[-1]
            assert "no table" in message(view) and chosen(view) == "2023_4"


def test_ligue_1_matches(data):
    with web(ligue) as (origin, seen):
        with start("ligue-1", data, origin) as port:
            session, view = port.open("result")
            found = items(view)
            assert len(found) == 9 and "Game Week 15" in view["title"], view
            assert found[0]["subtitle"] == "RC Lens 2 - 0 Paris" and notes(found[0]) == ["Finished"]
            assert notes(found[7]) == ["Live 60'"], found[7]
            assert (found[8]["title"], found[8]["subtitle"]) == ("TBC", "RC Lens - Paris"), found[8]
            port.act(session, action(view, "Open in Browser", found[0]))
            assert opened(port) == ["https://ligue1.com/match-sheet/l1_match_15_0"], port.calls
            view = port.act(session, action(view, "Game Week 16"))
            assert seen[-1][2].endswith("/championship/1/game-week/16"), seen[-1]
            view = choose(port, session, view, chosen(view).replace("_1", "_4"))
            assert seen[-1][2].endswith("/championship/4/game-week/34"), "The other league did not start at its own week"
            names = [entry["title"] for entry in view["actions"]]
            assert "Game Week 33" in names and "Game Week 35" not in names, names


def test_ligue_1_clubs(data):
    with web(ligue) as (origin, _):
        with start("ligue-1", data, origin) as port:
            session, view = port.open("club")
            cells = items(view, "Grid.Item")
            assert [cell["title"] for cell in cells] == ["Marseille", "Paris", "RC Lens"], cells
            assert cells[1]["content"] == "https://logos.example/13-medium.png"
            port.act(session, action(view, "Copy Club Name", cells[1]))
            assert "Paris" in copied(port)[0]


def test_ligue_1_recovers(data):
    for command, expected in [("table", "Marseille"), ("club", "Marseille")]:
        recovers("ligue-1", command, data / command, ligue, expected)
    failing = {"now": False}
    with web(lambda *call: (503, "down") if failing["now"] else ligue(*call)) as (origin, _):
        with start("ligue-1", data, origin) as port:
            session, view = port.open("result")
            failing["now"] = True
            view = port.act(session, action(view, "Game Week 14"))
            assert "Could not load" in message(view) and options(view), view
            failing["now"] = False
            assert "Game Week 15" in port.act(session, action(view, "Current Game Week"))["title"]


# ---- anilist-airing-schedule ----

def anilist(method, host, path, query, headers, body):
    assert (method, host) == ("POST", "graphql.anilist.co"), (method, host)
    asked = json.loads(body)["variables"]
    anime = {"id": 21, "status": "RELEASING", "title": {"english": None, "romaji": "Ван Пис"}, "siteUrl": "https://anilist.co/anime/21",
             "coverImage": {"large": "https://s4.anilist.co/21.jpg"}}
    if "id" in asked:
        assert asked["id"] == 21, asked
        return 200, {"data": {"Media": dict(
            anime, description="Pirates<br><br><i>and</i> [more]", nextAiringEpisode={"episode": 1181, "airingAt": int((NOW + timedelta(days=3)).timestamp())},
            externalLinks=[{"type": "STREAMING", "site": "Hulu", "url": "http://www.hulu.com/one-piece"},
                           {"type": "SOCIAL", "site": "X", "url": "https://x.com/a"}])}}
    if asked.get("search") == "nothing":
        return 200, {"data": {"Page": {"media": []}}}
    return 200, {"data": {"Page": {"media": [anime, dict(anime, id=22, status="NOT_YET_RELEASED", title={"english": asked.get("search", "Later")})]}}}


def test_anilist_shows_schedule_and_streams(data):
    with web(anilist) as (origin, _):
        with start("anilist-airing-schedule", data, origin) as port:
            session, view = port.open("index")
            cells = items(view, "Grid.Item")
            assert [(c["title"], c["subtitle"]) for c in cells] == [("Ван Пис", "Currently airing"), ("Later", "Not yet airing")], cells
            assert "No anime found" in message(port.search(session, "nothing"))
            view = port.search(session, "\"quoted\" 🎌")
            assert items(view, "Grid.Item")[1]["title"] == "\"quoted\" 🎌", view
            view = port.act(session, action(view, "More Info"))
            text = props(view)["markdown"]
            assert "*and* \\[more\\]" in text and "https://s4.anilist.co/21.jpg" in text, text
            shown = facts(view["root"])
            assert shown["Status"] == ["Currently airing"] and shown["Next Episode"].startswith("Episode 1181, "), shown
            names = [entry["title"] for entry in view["actions"]]
            assert names[0] == "Watch on Hulu" and "Watch on X" not in names, names
            port.act(session, action(view, "Watch on Hulu"))
            assert opened(port) == ["http://www.hulu.com/one-piece"]
            assert len(items(back(port, session, view), "Grid.Item")) == 2


def test_anilist_recovers(data):
    recovers("anilist-airing-schedule", "index", data, anilist, "Ван Пис")
    with web(lambda *_: (200, {"data": None, "errors": [{"message": "Busy"}]})) as (origin, _):
        with start("anilist-airing-schedule", data, origin) as port:
            assert "AniList: Busy" in message(port.open("index")[1])


# ---- laby-net ----

NOTCH = "069a79f4-44e9-4726-a5be-fca90e38aaf5"


def laby(method, host, path, query, headers, body):
    if host == "laby.net":
        if path == f"/api/v3/user/{NOTCH}/profile":
            return 200, {"uuid": NOTCH, "name": "Notch", "name_history": [{"name": "Old_One", "changed_at": None}, {"name": "Notch", "changed_at": "2015", "accurate": False}],
                         "textures": {"SKIN": [{"image_hash": "abc"}], "CAPE": None}}
        if path == f"/api/v3/user/{NOTCH}/views":
            return 200, {"views": 12345}
        if path == f"/api/v3/user/{NOTCH}/badges":
            return 200, [{"name": "Winner", "uuid": "x"}]
        if path == f"/api/v3/user/{NOTCH}/socials":
            return 200, [{"service": "x", "service_name": "Twitter", "name": "@notch", "url": "https://x.com/notch"}]
        if path.startswith("/api/v3/search/names/"):
            name = unquote(path.rsplit("/", 1)[1])
            return 200, {"results": [] if name == "nobody" else [{"uuid": NOTCH, "name": "Notch"}, {"uuid": "../bad", "name": "Bad"}]}
        assert path in ("/api/v3/search/textures/skin", "/api/v3/search/textures/cape"), path
        asked = {key: value[0] for key, value in parse_qs(query).items()}
        assert asked["order"] == "most_used", asked
        found = [{"image_hash": "abc", "use_count": 5754650, "top_tags": ["Steve", "Default"]}, {"image_hash": "def", "use_count": 1, "name": asked.get("input", "Migrator")}]
        return 200, {"results": [] if asked.get("input") == "nothing" else found}
    raise AssertionError(host)


def mojang(method, host, path, query, headers, body):
    """laby.net asks for a browser check, as it did when this was written."""
    if host == "laby.net":
        return 428, {"error": "Challenge token required", "detail": "edge"}
    if host == "api.mojang.com":
        return (200, {"id": NOTCH.replace("-", ""), "name": "Notch"}) if path.lower().endswith("/notch") else (404, {"errorMessage": "none"})
    assert (host, path) == ("sessionserver.mojang.com", "/session/minecraft/profile/" + NOTCH.replace("-", "")), (host, path)
    skin = json.dumps({"textures": {"SKIN": {"url": "http://textures.minecraft.net/texture/feed"}}}).encode()
    return 200, {"id": NOTCH.replace("-", ""), "name": "Notch", "properties": [{"name": "textures", "value": base64.b64encode(skin).decode()}]}


def test_laby_profiles_and_history(data):
    with web(laby) as (origin, _):
        with start("laby-net", data, origin) as port:
            session, view = port.open("profile-search")
            assert "Players you open appear here" in message(view)
            assert "3 to 21" in message(port.search(session, "ab"))
            assert "No player found" in message(port.search(session, "nobody"))
            view = port.search(session, "notch")
            assert titles(view) == ["Notch"] and items(view)[0]["subtitle"] == NOTCH, view
            view = port.act(session, action(view, "Show Profile"))
            text = props(view)["markdown"]
            assert "- Notch, around 2015\n- Old\\_One, first known name" in text and "render/skin/abc.png" in text, text
            shown = facts(view["root"])
            assert (shown["Views"], shown["Badges"], shown["Twitter"]) == ("12,345", ["Winner"], "@notch"), shown
            port.act(session, action(view, "Open in Browser"))
            port.act(session, action(view, "Copy UUID"))
            assert opened(port) == [f"https://laby.net/@{NOTCH}"] and NOTCH in copied(port)[0]
            session, view = port.open("profile-search")
            assert titles(view) == ["Notch"] and view["root"]["children"][0]["props"]["title"] == "Latest Searches", view
            view = port.act(session, action(view, "Remove from Search History"))
            assert "Players you open appear here" in message(view), view


def test_laby_falls_back_to_mojang(data):
    with web(mojang) as (origin, _):
        with start("laby-net", data, origin) as port:
            session, _ = port.open("profile-search")
            assert "Mojang knows no player" in message(port.search(session, "nobody"))
            assert "Mojang knows no player" in message(port.search(session, "игрок"))
            view = port.search(session, "notch")
            assert titles(view) == ["Notch"] and view["root"]["children"][0]["props"]["title"] == "Exact match from Mojang", view
            view = port.act(session, action(view, "Show Profile"))
            text = props(view)["markdown"]
            assert "only shows name history" in text and "https://textures.minecraft.net/texture/feed" in text, text


def test_laby_skins_and_capes(data):
    with web(laby) as (origin, seen):
        with start("laby-net", data, origin) as port:
            session, view = port.open("skin-search")
            cells = items(view, "Grid.Item")
            assert [(c["title"], c["subtitle"]) for c in cells] == [("Steve, Default", "5,754,650 users"), ("Migrator", "1 user")], cells
            assert "/api/v3/render/skin/abc.png" in cells[0]["content"]
            port.act(session, action(view, "Open in Browser", cells[0]))
            assert "Nothing found" in message(port.search(session, "nothing"))
            session, _ = port.open("cape-search")
            view = port.search(session, "плащ")
            assert seen[-1][2].endswith("/cape") and items(view, "Grid.Item")[1]["title"] == "плащ", view
            port.act(session, action(view, "Open in Browser"))
            assert opened(port) == ["https://laby.net/skin/abc", "https://laby.net/cape/abc"]


def test_laby_recovers(data):
    failing = {"now": (500, "down")}
    with web(lambda *call: failing["now"] or laby(*call)) as (origin, _):
        with start("laby-net", data, origin) as port:
            for command, search in [("profile-search", "notch"), ("skin-search", "x"), ("cape-search", "x")]:
                failing["now"] = (500, "down")
                session, _ = port.open(command)
                view = port.search(session, search)
                for answer in [(429, ""), (200, "nonsense"), (403, "")]:
                    failing["now"] = answer
                    view = port.act(session, action(view, "Refresh"))
                    assert "Could not load" in message(view), view
                failing["now"] = None
                view = port.act(session, action(view, "Refresh"))
                assert items(view) or items(view, "Grid.Item"), view


if __name__ == "__main__":
    run(globals())
