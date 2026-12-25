"""Protocol tests for the fun-01 lane. Run through tools/remote.py.

Every request goes to a local server, browsers are fake and live in a temporary home folder, and
clipboard, paste, dialogs and the web browser are synthetic.
"""
import base64
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, FakeTools, Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
NOWHERE = "http://127.0.0.1:9"
DESK = {"host.shell.open": True, "host.clipboard.write": True, "host.clipboard.pasteText": True,
        "host.settings.open": True, "host.shell.reveal": True}


# --- helpers ---

def start(slug, data, origin=None, env=None, **effects):
    """An extension with a synthetic desktop. `effects` are extra host calls, with _ for the dot."""
    extra = {"host." + name.replace("_", "."): value for name, value in effects.items()}
    return Port(BINS, LANE, slug, data, {**DESK, **extra}, origin, env)


def props(view):
    return view["root"]["props"]


def shown(view):
    return json.dumps(view["root"], ensure_ascii=False)


def row(view, title):
    found = [item for item in items(view) if item["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, on=None, /, **values):
    """Presses an action of `view`, which has to be the last one drawn: every drawing has new ids."""
    return port.act(session, action(view, title, on and row(view, on)), **values)


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def choose(port, session, view, value):
    return port.act(session, props(view)["searchBarAccessory"]["props"]["actionId"], value=value)


def offers(view, title=None):
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in (row(view, title)["actionIds"] if title else names)]


def message(view):
    empty = items(view, "List.EmptyView")
    assert empty, view
    return f"{empty[0]['title']}: {empty[0]['description']}"


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and "id" in n["props"]}


def facts(view, title=None):
    """Titles of a metadata panel with their text, tags or address; of one row if `title` is given."""
    root = view["root"]
    if title:
        root = next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == title)
    out = {}
    for node in nodes(root):
        if ".Metadata." in node["type"] and node["props"].get("title"):
            tags = [tag["props"]["text"] for tag in node.get("children") or []]
            out[node["props"]["title"]] = tags or node["props"].get("target") or node["props"]["text"]
    return out


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def sent(port, method):
    return [params for name, params in port.calls if name == "host." + method]


def opened(port):
    return [params["target"] for params in sent(port, "shell.open")]


def copied(port):
    return json.dumps(sent(port, "clipboard.write")[-1], ensure_ascii=False)


def everything_on_disk(folder):
    return b"".join(path.read_bytes() for path in Path(folder).rglob("*") if path.is_file())


BROKEN = [(500, "down"), (429, "slow down"), (404, "gone"), (403, "no"), (200, "<html>not data</html>"), (200, {"odd": 1})]


def recovers(slug, command, data, good, expected, *, preferences=None):
    """Every kind of failure is readable and keeps Refresh, and Refresh recovers from it."""
    failing = {"now": BROKEN[0]}
    with web(lambda *call: failing["now"] or good(*call)) as (origin, _), start(slug, data, origin) as port:
        session, view = port.open(command, preferences=preferences)
        for answer in BROKEN:
            failing["now"] = answer
            view = press(port, session, view, "Refresh")
            assert "Could not load" in message(view) and "<html>" not in message(view), (answer, view)
        failing["now"] = None
        view = press(port, session, view, "Refresh")
        assert expected in shown(view), view
    with start(slug, data / "offline", NOWHERE) as port:
        session, view = port.open(command, preferences=preferences)
        assert "Could not reach the service" in message(view), view


# --- games ---

def ids(view):
    return [a["id"] for a in view["actions"]]


def text(view):
    return props(view)["markdown"]


def panel(view, title):
    """The text next to a row."""
    found = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"].startswith(title))
    return found["children"][0]["props"]["markdown"]


def fills(markdown):
    """The colours of all rectangles in the pictures of a text. The app has no fonts for pictures."""
    drawn = "".join(base64.b64decode(code).decode() for code in re.findall(r"data:image/svg\+xml;base64,([^)]+)\)", markdown))
    assert drawn and "<text" not in drawn, markdown
    return re.findall(r'<rect [^>]*fill="(#\w+)"', drawn)


def until(port, session, view, done, press=None, seconds=60):
    """Fetches pictures as the app does until `done` accepts one, and presses a key before each."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        time.sleep(0.05)
        if press in ids(view):
            view = port.act(session, press)
        drawn = port.refresh(session)
        view = drawn if drawn["mode"] == "view" else view
        if done(text(view)):
            return view
    raise AssertionError(f"This did not come: {text(view)}")


def pauses(port, session, view, page, resume):
    """A paused game shows its page and stands still."""
    before = text(view)
    view = port.act(session, "pause")
    assert page in text(view) and offers(view)[0] == resume, view
    time.sleep(0.6)
    assert port.refresh(session)["mode"] == "unchanged", "A paused game moved"
    view = port.act(session, "start")
    assert offers(view)[0] == "Pause", view
    # The game moves, and the extension asks the app to fetch the picture.
    return until(port, session, view, lambda now: now != before and port.events)


def tetris(data):
    with start("raycast-arcade", data) as port:
        session, view = port.open("tetris")
        assert view["title"] == "Tetris" and "POINTS: 000000" in text(view) and "LVL:    1" in text(view)
        assert offers(view) == ["Pause", "Move Piece Left", "Move Piece Right", "Move Piece Down", "Rotate Piece", "Drop Piece"]
        view = pauses(port, session, view, "Game Paused", "Unpause")
        before = text(view)
        assert text(port.act(session, "left")) != before
        view = until(port, session, view, lambda now: "GAME" in now, "drop")
        assert "PRESS ENTER" in text(view) and offers(view) == ["Restart"]
        # A key that was pressed just before the end does nothing any more.
        assert text(port.act(session, "drop")) == text(view)
        view = port.act(session, "restart")
        assert "██" in text(view) and "TIME:   00:00" in text(view) and offers(view)[0] == "Pause"
        port.dispose(session)


def dino(data):
    with start("raycast-arcade", data) as port:
        session, view = port.open("dino")
        assert view["title"] == "Chrome Dino" and offers(view) == ["Jump"]
        ground = [line for line in text(view).splitlines() if "____" in line]
        view = port.act(session, "jump")
        view = until(port, session, view, lambda now: [line for line in now.splitlines() if "____" in line] != ground)
        view = until(port, session, view, lambda now: "G A M E  O V E R" in now)
        score = int(re.search(r"SCORE: (\d+)", text(view))[1])
        assert score > 20 and offers(view) == ["Restart"], view
        assert port.refresh(session)["mode"] == "unchanged"
        view = port.act(session, "restart")
        assert "SCORE: 0" in text(view) and offers(view) == ["Jump"]
        until(port, session, view, lambda now: "SCORE: 2" in now)


def arcade_snake(data):
    with start("raycast-arcade", data) as port:
        session, view = port.open("snake")
        assert "PRESS ENTER TO PLAY." in text(view) and offers(view) == ["Play"]
        assert port.refresh(session)["mode"] == "unchanged"
        view = port.act(session, "start")
        assert "░░▒▒░░" in text(view) and "SCORE: 000000" in text(view)
        assert offers(view) == ["Pause", *["Up", "Down", "Left", "Right"] * 2]
        view = pauses(port, session, view, "Game Paused", "Unpause")
        port.act(session, "left-letter")
        view = until(port, session, view, lambda now: "GAME OVER!" in now, "down-letter")
        assert offers(view) == ["Replay"]
        assert "SCORE: 000000" in text(port.act(session, "restart"))


def wide_snake(data):
    with start("snake", data) as port:
        session, view = port.open("snake")
        assert view["title"] == "Snake" and text(view).startswith("Foods: 0, Speed: 1\n")
        assert offers(view)[:3] == ["Pause", "Restart Game", "Copy Score to Clipboard"] and len(offers(view)) == 11
        view = pauses(port, session, view, "Foods: ", "Continue")
        view = until(port, session, view, lambda now: "Game Over" in now, "up")
        assert offers(view) == ["Restart Game", "Copy Score to Clipboard"]
        foods = re.search(r"Foods: (\d+)", text(view))[1]
        port.act(session, "copy")
        assert sent(port, "clipboard.write")[-1]["text"] == foods
        assert text(port.act(session, "restart")).startswith("Foods: 0, Speed: 1\n")


def test_real_time_games_run_pause_end_and_restart(data):
    with ThreadPoolExecutor(4) as pool:
        for done in [pool.submit(play, data / play.__name__) for play in (tetris, dino, arcade_snake, wide_snake)]:
            done.result()


def test_arcade_lists_and_starts_its_games(data):
    with start("raycast-arcade", data, window_launchCommand=True) as port:
        session, view = port.open("search")
        assert titles(view) == ["Tetris", "Wordle", "Chrome Dino", "2048", "Snake"]
        found = facts(view, "2048")
        assert found["Highlights"] == ["SVG", "Color", "Classic"] and found["Wikipedia"] == "https://en.wikipedia.org/wiki/2048_(video_game)", found
        press(port, session, view, "Play 2048")
        assert sent(port, "window.launchCommand")[0]["commandName"] == "game2048"
        shipped = {c["name"]: c["title"] for c in port.manifest["commands"]}
        assert [shipped[n] for n in ("tetris", "wordle", "dino", "game2048", "snake")] == titles(view)


TILES = {"#CCC1B4": 0, "#EEE4DA": 2, "#EEDEC9": 4, "#F2B178": 8, "#EC8E53": 16, "#F47D60": 32, "#F65E3B": 64, "#EDCF72": 128, "#F2D04B": 256}


def numbers(view):
    """The sixteen numbers of a 2048 board, read from the colours of its picture."""
    board, *tiles = fills(text(view))
    assert board == "#BCAC9F" and len(tiles) == 16
    return [TILES[tile] for tile in tiles]


def test_2048_merges_keeps_its_board_and_asks_before_a_restart(data):
    saved = data / "2048" / "storage.json"
    saved.parent.mkdir()
    saved.write_text(json.dumps({"board": [[2, 2, 2, 2], [4, 0, 0, 0], [0] * 4, [0] * 4]}))
    say = {"response": 0}
    with start("raycast-arcade", data, dialog_confirm=lambda _: dict(say)) as port:
        session, view = port.open("game2048")
        assert numbers(view) == [2, 2, 2, 2, 4] + [0] * 11
        assert offers(view) == ["Restart", *["Shift Left", "Shift Right", "Shift Up", "Shift Down"] * 2]
        view = port.act(session, "left")
        after = numbers(view)
        new = sum(after) - 12
        assert after[0] == after[1] == 4 and after[4] == 4 and new in (2, 4) and sorted(after)[:12] == [0] * 12, after
        view = port.act(session, "up-letter")
        assert numbers(view)[0] == 8, numbers(view)
        kept = numbers(view)
        assert port.act(session, "restart")["mode"] == "unchanged" and len(sent(port, "dialog.confirm")) == 1
        assert numbers(port.act(session, "no such key")) == kept
    with start("raycast-arcade", data, dialog_confirm=lambda _: {"response": 1}) as port:
        session, view = port.open("game2048")
        assert numbers(view) == kept
        fresh = numbers(port.act(session, "restart"))
        assert sorted(fresh)[:15] == [0] * 15 and max(fresh) in (2, 4)


def test_2048_ends_and_starts_again(data):
    saved = data / "2048" / "storage.json"
    saved.parent.mkdir()
    saved.write_text(json.dumps({"board": [[2, 4, 2, 4], [4, 2, 4, 2], [2, 4, 2, 4], [4, 2, 4, 2]]}))
    with start("raycast-arcade", data) as port:
        session, view = port.open("game2048")
        assert notice(view) == "Game Over" and offers(view) == ["Replay"]
        view = port.act(session, "replay")
        assert sorted(numbers(view))[:15] == [0] * 15 and offers(view)[0] == "Restart"
    saved.write_text('{"board": [[3, "Ж"]]}')
    with start("raycast-arcade", data) as port:
        assert sum(numbers(port.open("game2048")[1])) in (2, 4)


def word_service(method, host, path, query, headers, body):
    if host == "www.nytimes.com" and path == f"/svc/wordle/v2/{datetime.now(timezone.utc):%Y-%m-%d}.json":
        return 200, {"id": 1, "solution": "crane", "print_date": "x", "days_since_launch": 1234, "editor": "Ann"}
    if host == "raw.githubusercontent.com" and path.startswith("/raycast/extensions/"):
        words = {"all.js": ["abbbb"] * 500 + ["slate", "level", "hello"], "allowed.js": ["level"] * 500}[path.rsplit("/", 1)[1]]
        return 200, "export default [\n" + "".join(f'  "{word}",\n' for word in words) + "];\n"
    return 404, {}


GRAY, YELLOW, GREEN = "#787C7E", "#CAB458", "#6BAA64"


def test_wordle_daily_word(data):
    with web(word_service) as (origin, seen), start("raycast-arcade", data, origin) as port:
        session, view = port.open("wordle")
        assert titles(view) == ["Daily Wordle", "Wordle Unlimited", "Wordle Statistics"] and "crane" not in shown(view).lower()
        assert len(seen) == 3 and set(fills(panel(view, "Daily"))) == {"#D4D6DA"}
        assert "Finish a Daily game" in panel(view, "Wordle Statistics")
        for typed, expected in [("sla", "Too short."), ("zzzzz", '"zzzzz" is not a valid word.'), ("жуки🎉", "is not a valid word."), ("slates", '"slates" is not')]:
            view = press(port, session, port.search(session, typed), "Submit Guess", "Daily Wordle")
            assert expected in notice(view), (typed, view)
        view = press(port, session, port.search(session, "SLATE"), "Submit Guess", "Daily Wordle")
        assert fills(panel(view, "Daily"))[:6] == [GRAY, GRAY, GREEN, GRAY, GREEN, "#D4D6DA"] and not notice(view)
        # The old word is still in the search field and must not be sent twice.
        assert "Too short." in notice(press(port, session, view, "Submit Guess", "Daily Wordle"))
        # The word of the day counts even if the list does not know it.
        view = press(port, session, port.search(session, "SLATEcrane"), "Submit Guess", "Daily Wordle")
        assert notice(view) == "Magnificent" and titles(view)[0].startswith("Daily Wordle (Next in ")
        assert offers(view, titles(view)[0]) == ["Share"] and "| 1 | 1 | 0 | 100 % |" in panel(view, "Wordle Statistics")
        press(port, session, view, "Share", titles(view)[0])
        assert sent(port, "clipboard.write")[-1]["text"] == "Wordle 1234 2/6\n\n⬜⬜🟩⬜🟩\n🟩🟩🟩🟩🟩"
    with web(word_service) as (origin, seen), start("raycast-arcade", data, origin) as port:
        session, view = port.open("wordle")
        assert "Daily Word Completed!" in notice(view) and len(seen) == 1, "The word lists were loaded again"
        assert fills(panel(view, "Daily"))[5:10] == [GREEN] * 5


def test_wordle_unlimited(data):
    with web(word_service) as (origin, _), start("raycast-arcade", data, origin) as port:
        session, view = port.open("wordle")
        field = "hello"
        view = press(port, session, port.search(session, field), "Submit Guess", "Wordle Unlimited")
        assert fills(panel(view, "Wordle Unlimited"))[:5] == [GRAY, GREEN, YELLOW, YELLOW, GRAY]
        assert set(fills(panel(view, "Daily"))) == {"#D4D6DA"}
        view = press(port, session, view, "Give Up", "Wordle Unlimited")
        assert notice(view) == 'The word was "LEVEL"' and set(fills(panel(view, "Wordle Unlimited"))) == {"#D4D6DA"}
        for _ in range(6):
            field += "slate"
            view = press(port, session, port.search(session, field), "Submit Guess", "Wordle Unlimited")
        assert notice(view) == 'The word was "LEVEL"' and offers(view, "Wordle Unlimited") == ["Replay", "Share"]
        assert "| 2 | 0 | 2 | 0 % |" in panel(view, "Wordle Statistics")
        press(port, session, view, "Share", "Wordle Unlimited")
        assert sent(port, "clipboard.write")[-1]["text"].startswith("Wordle Unlimited X/6\n\n⬜🟨⬜⬜🟨\n")
        view = press(port, session, view, "Replay", "Wordle Unlimited")
        assert not notice(view) and offers(view, "Wordle Unlimited") == ["Submit Guess", "Give Up"]
        port.search(session, "")
        view = press(port, session, port.search(session, "hello"), "Submit Guess", "Wordle Unlimited")
    with web(word_service) as (origin, _), start("raycast-arcade", data, origin) as port:
        session, view = port.open("wordle")
        assert fills(panel(view, "Wordle Unlimited"))[1] == GREEN, "The round was not kept"
        view = press(port, session, port.search(session, "level"), "Submit Guess", "Wordle Unlimited")
        assert notice(view) == "Magnificent" and "| 3 | 1 | 2 | 33 % |" in panel(view, "Wordle Statistics")


def test_wordle_failures_recover(data):
    recovers("raycast-arcade", "wordle", data, word_service, "Daily Wordle")


# --- nba-game-viewer ---

NOW = datetime.now(timezone.utc)
STAMP = "%Y-%m-%dT%H:%MZ"


def game(number, when, state="pre", done=False, **more):
    def side(where, team, name, score):
        return {"homeAway": where, "id": team, "score": score, "team": {"displayName": name, "abbreviation": name[:3].upper(), "logo": "https://e.example/l.png"},
                "linescores": [{"value": 30.0}, {"value": 20.0}, {"value": 25.0}, {"value": 27.0}] if state != "pre" else [],
                "records": [{"name": "overall", "summary": "15-15"}, {"name": "Home", "summary": "7-7"}]}
    return {"id": str(number), "name": f"Ravens{number} at Hawks", "shortName": "RAV @ HAW", "date": when.strftime(STAMP),
            "links": [{"href": f"https://www.espn.com/nba/game/_/gameId/{number}"}],
            "competitions": [{"status": {"period": 4 if state != "pre" else 0, "type": {"state": state, "completed": done, "description": "Final" if done else "Scheduled"}},
                              "competitors": [side("home", "2", "Hawks", "102"), side("away", "1", "Ravens", "99")],
                              "venue": {"fullName": "Арена 🏀", "address": {"city": "Town"}},
                              "tickets": [{"summary": "From $9", "links": [{"href": "https://tickets.example/x"}]}], **more}]}


def play(number, period, text, team="1"):
    return {"id": str(number), "text": text, "type": {"text": "Jump Shot"}, "period": {"number": period, "displayValue": f"{period}. Quarter"},
            "clock": {"displayValue": "10:54"}, "awayScore": 2, "homeScore": 4, "team": {"id": team}}


def espn(method, host, path, query, headers, body):
    query, league = parse_qs(query), "wnba" if "/wnba/" in path else "nba"
    if host == "cdn.espn.com" and path == f"/core/{league}/schedule":
        assert query["dates"] == [NOW.strftime("%Y%m%d")] and query["xhr"] == ["1"], query
        days = {"20260101": {}} if league == "wnba" else {
            "a": {"games": [game(1, NOW + timedelta(hours=1))]}, "b": {"games": [game(2, NOW + timedelta(days=1)), {"name": "no id"}, 7]}, "c": {"calendar": []}}
        return 200, {"content": {"schedule": days}}
    if path == f"/apis/site/v2/sports/basketball/{league}/scoreboard":
        day = query["dates"][0]
        if day == (NOW - timedelta(days=2)).strftime("%Y%m%d"):
            return 503, "down"
        if day == NOW.strftime("%Y%m%d"):
            return 200, {"events": [game(5, NOW, "in"), game(4, NOW - timedelta(days=1), "post", True)]}
        return 200, {"events": [game(4, NOW - timedelta(days=1), "post", True)] if day == (NOW - timedelta(days=1)).strftime("%Y%m%d") else []}
    if host == "cdn.espn.com" and path == "/core/nba/playbyplay":
        assert query["gameId"] == ["4"], query
        teams = [{"homeAway": "home", "id": "2", "team": {"abbreviation": "HAW", "logos": [{"href": "https://e.example/h.png"}]}},
                 {"homeAway": "away", "id": "1", "team": {"abbreviation": "RAV", "logos": [{"href": "https://e.example/r.png"}]}}]
        many = [play(100 + n, 2, f"Second {n}") for n in range(150)]
        return 200, {"gamepackageJSON": {"header": {"competitions": [{"competitors": teams, "status": {"type": {"state": "post", "completed": True}}}]},
                                         "plays": [play(1, 1, "Анна scores 🎉"), {"odd": 1}, 5, *many]}}
    if path == f"/apis/v2/sports/basketball/{league}/standings":
        def team(number, seed, wins):
            return {"team": {"id": str(number), "displayName": f"Team {number} {league}", "logos": [{"href": "https://e.example/t.png"}], "links": [{"href": "https://www.espn.com/t"}]},
                    "stats": [{"name": "playoffSeed", "value": seed}, {"name": "wins", "value": wins}, {"name": "losses", "value": 5}, {"name": "streak", "displayValue": "W3"}]}
        return 200, {"children": [{"name": "Eastern Conference", "standings": {"entries": [team(1, 2, 9), team(2, 1, 10), team("../x", 3, 1)]}},
                                  {"name": "Western Conference", "standings": {"entries": [team(3, 1, 20)]}}]}
    if path == "/apis/site/v2/sports/basketball/nba/teams/2":
        return 200, {"team": {"athletes": [
            {"fullName": "Ян Ли", "position": {"displayName": "Guard"}, "age": 28, "displayHeight": "6' 5\"", "headshot": "https://e.example/p.png",
             "birthPlace": {"city": "Toronto", "country": "Canada"}, "links": [{"href": "https://www.espn.com/p"}]},
            {"displayName": "Bo", "injuries": [{"status": "Out", "details": {"type": "Knee"}}], "contract": {"salary": 1234567}}, {"odd": 1}]}}
    if path == f"/apis/site/v2/sports/basketball/{league}/news":
        return 200, {"articles": [{"headline": f"Big {league} *news*", "description": "Кто победил", "published": "2026-12-25T01:15:00Z", "byline": "Ann",
                                   "images": [{"url": "https://e.example/n.png"}], "links": {"web": {"href": "https://www.espn.com/story"}}}, {"description": "no title"}]}
    return 404, {}


def test_nba_schedule_leagues_and_details(data):
    with web(espn) as (origin, _), start("nba-game-viewer", data, origin) as port:
        session, view = port.open("upcoming-games")
        assert titles(view) == ["Ravens1 at Hawks", "Ravens2 at Hawks"], titles(view)
        assert "View Game Details" not in offers(view)
        press(port, session, view, "View Game on ESPN", "Ravens2 at Hawks")
        assert opened(port) == ["https://www.espn.com/nba/game/_/gameId/2"]
        assert titles(port.search(session, "ravens2 hawks")) == ["Ravens2 at Hawks"]
        assert "matches the search" in message(port.search(session, "жираф 🦒"))
        view = press(port, session, port.search(session, ""), "Show Details")
        found = facts(view, "RAV @ HAW")
        assert found["Venue"] == "Арена 🏀" and found["Tickets"] == "https://tickets.example/x" and found["Record"] == ["overall 15-15", "home 7-7"], found
        view = choose(port, session, view, "wnba")
        assert "no games" in message(view) and view["title"] == "WNBA Schedule"
        assert view["title"] == port.open("upcoming-games", preferences={"useLastValue": True})[1]["title"]
        assert port.open("upcoming-games")[1]["title"] == "NBA Schedule"


def test_nba_scores_days_and_plays(data):
    with web(espn) as (origin, seen), start("nba-game-viewer", data, origin) as port:
        session, view = port.open("scores", preferences={"numDaysScores": "3", "showDetails": True})
        assert len(seen) == 4 and "No scores for" in notice(view) and "503" in notice(view), view
        assert len(items(view)) == 2 and "| RAV | 30 | 20 | 25 | 27 | 99 |" in shown(view), view
        view = press(port, session, view, "Hide Details")
        assert titles(view) == ["Ravens5 at Hawks", "Ravens4 at Hawks"]
        assert row(view, "Ravens5 at Hawks")["accessories"][0]["text"] == "Q4: RAV 99 - 102 HAW"
        view = press(port, session, view, "View Game Details", "Ravens4 at Hawks")
        assert len(items(view)) == 100 and props(view)["pagination"]["hasMore"] and titles(view)[0] == "Анна scores 🎉"
        assert row(view, "Анна scores 🎉")["accessories"][1]["text"] == "RAV 2 - 4 HAW" and row(view, "Анна scores 🎉")["icon"] == "https://e.example/r.png"
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view)) == 152 and not props(view)["pagination"]["hasMore"]
        assert titles(choose(port, session, view, "1")) == ["Анна scores 🎉"]
        view = back(port, session, port.search(session, "анна"))
        assert len(items(view)) == 2
        assert len(titles(port.open("scores", preferences={"numDaysScores": "много"})[1])) == 2


def test_nba_standings_and_roster(data):
    with web(espn) as (origin, _), start("nba-game-viewer", data, origin) as port:
        session, view = port.open("standings")
        assert titles(view) == ["Team 2 nba", "Team 1 nba"], titles(view)
        assert [a.get("text") for a in row(view, "Team 2 nba")["accessories"]] == ["W: 10", "L: 5", "W3", None]
        view = press(port, session, view, "View Roster", "Team 2 nba")
        assert titles(view) == ["Ян Ли", "Bo"] and not row(view, "Ян Ли")["accessories"]
        assert row(view, "Bo")["accessories"][0]["tooltip"] == "Out: Knee"
        view = press(port, session, view, "Show Player Info")
        assert facts(view, "Ян Ли")["Birth Place"] == "Toronto, Canada" and facts(view, "Bo")["Salary"] == "$1,234,567"
        view = choose(port, session, back(port, session, view), "nba_league")
        assert titles(view) == ["Team 3 nba", "Team 2 nba", "Team 1 nba"]
        assert "Team 3 wnba" in titles(port.open("standings", preferences={"league": "wnba", "conference": "western"})[1])
        assert "Team 3 nba" in titles(port.open("standings", preferences={"useLastValue": True})[1])


def test_nba_headlines(data):
    with web(espn) as (origin, _), start("nba-game-viewer", data, origin) as port:
        session, view = port.open("headlines")
        assert titles(view) == ["Big nba *news*"]
        press(port, session, view, "View on ESPN")
        assert opened(port) == ["https://www.espn.com/story"]
        view = press(port, session, view, "Show Article Info")
        assert facts(view)["By"] == "Ann" and "Кто победил" in shown(view)
        assert titles(choose(port, session, view, "wnba")) == ["Big wnba *news*"]


def test_nba_failures_recover(data):
    for command, expected in [("upcoming-games", "Ravens1"), ("scores", "Ravens5"), ("standings", "Team 1 nba"), ("headlines", "Big nba")]:
        recovers("nba-game-viewer", command, data / command, espn, expected, preferences={"numDaysScores": "0"})


# --- polished ---

def test_polished_converts(data):
    with start("polished", data) as port:
        session, view = port.open("convert-hex")
        assert fields(view)["alpha"]["defaultValue"] == "1"
        view = press(port, session, view, "Convert", hex="жук 🎨", alpha="1")
        assert "HEX digits" in fields(view)["hex"]["error"] and fields(view)["hex"]["defaultValue"] == "жук 🎨"
        view = press(port, session, view, "Convert", hex="#1e90ff", alpha="0.5")
        assert titles(view) == ["rgba(30, 144, 255, 0.5)", "hsla(209.6, 100%, 55.9%, 0.5)", "#1e90ff80"]
        press(port, session, view, "Copy to Clipboard", "rgba(30, 144, 255, 0.5)")
        assert "rgba(30, 144, 255, 0.5)" in copied(port)
        assert fields(back(port, session, view))["hex"]["defaultValue"] == "#1e90ff"
        session, view = port.open("convert-rgb")
        view = press(port, session, view, "Convert", red="1", green="300", blue="2")
        assert "0 to 255" in fields(view)["green"]["error"]
        assert titles(press(port, session, view, "Convert", red="30", green="144", blue="255"))[0] == "#1e90ff"


def test_polished_contrast_and_changes(data):
    with start("polished", data) as port:
        session, view = port.open("contrast-ratio")
        view = press(port, session, view, "Calculate", text="#777", background="")
        assert "error" in fields(view)["background"]
        view = press(port, session, view, "Calculate", text="#777", background="white")
        text = props(view)["markdown"]
        assert "# 4.47 : 1" in text and text.count("Pass") == 1 and text.count("Fail") == 3, text
        press(port, session, view, "Copy Ratio")
        assert "4.47" in copied(port)
        session, view = port.open("color-utilities")
        view = press(port, session, view, "Convert", color="#cc3333", lightenInput="0.2", darkenInput="0,2", transparentizeInput="0.25")
        assert dict((i["subtitle"], i["title"]) for i in items(view)) == {
            "Original": "#cc3333", "Lighten": "#e08585", "Darken": "#7a1f1f", "Transparentize": "rgba(204, 51, 51, 0.75)",
            "Complement": "#33cccc", "Grayscale": "#808080", "Invert": "#33cccc", "Readable Color": "#ffffff"}, view


# --- chatgpt3-prompt ---

def prompt_list(method, host, path, query, headers, body):
    if host != "raw.githubusercontent.com" or not path.endswith("/prompts.csv"):
        return 404, ""
    rows = "".join(f'"Role {n}","Act as number {n}, please"\n' for n in range(150))
    return 200, 'act,prompt\n"Поэт ""Ж""","Write a poem,\nin two lines 🎉"\n' + rows


def test_prompts_search_copy_and_paste(data):
    with web(prompt_list) as (origin, _), start("chatgpt3-prompt", data, origin) as port:
        session, view = port.open("index")
        assert len(items(view)) == 100 and props(view)["pagination"]["hasMore"]
        assert offers(view, 'Поэт "Ж"')[:2] == ["Copy Prompt", "Paste Prompt"]
        press(port, session, view, "Copy Prompt", 'Поэт "Ж"')
        assert sent(port, "clipboard.write")[-1]["text"] == "Write a poem,\nin two lines 🎉"
        view = port.search(session, "poem two")
        assert titles(view) == ['Поэт "Ж"']
        view = press(port, session, view, "Show Prompt")
        assert "in two lines 🎉" in props(view)["markdown"]
        assert titles(back(port, session, view)) == ['Поэт "Ж"']
        assert "No prompt matches" in message(port.search(session, "ы" * 5000))
        session, view = port.open("index", preferences={"primaryAction": "paste"})
        first = row(view, "Role 0")["actionIds"][0]
        port.act(session, first)
        assert sent(port, "clipboard.pasteText")[-1]["text"] == "Act as number 0, please"


def test_prompts_recover(data):
    recovers("chatgpt3-prompt", "index", data, prompt_list, "Role 0")


# --- raytyping ---

def test_typing(data):
    with start("raytyping", data) as port:
        session, view = port.open("raytype")

        def text(view):
            return next(n for n in nodes(view["root"]) if n["type"] == "List.Item.Detail")["props"]["markdown"]

        test = text(view)
        assert len(test.split()) == 10 and titles(view) == ["0 wpm"]
        view = port.search(session, test[:3])
        assert text(view).startswith(f"**{test[:3]}**")
        view = port.search(session, test[:3] + "🎉")
        assert "expected is" in text(view) and row(view, titles(view)[0])["icon"]["tintColor"] == "red"
        port.search(session, test[:3])
        time.sleep(0.2)
        view = port.search(session, test)
        found = facts(view)
        assert found["Mistakes"] == "1" and found["Accuracy"] in ("98 %", "99 %") and int(found["Speed"].split()[0]) > 100, found
        press(port, session, view, "Copy Result")
        assert "10 words" in copied(port)
        view = press(port, session, view, "Reload")
        new = text(view)
        assert new != test and titles(view) == ["0 wpm"]
        view = port.search(session, test + new[:2])
        assert text(view).startswith(f"**{new[:2]}**"), "Old text in the field counted"
        assert len(text(choose(port, session, view, "25")).split()) == 25
        assert len(text(port.open("raytype")[1]).split()) == 25


# --- browsers-profiles ---

def browser_home(data):
    """A home folder with Chrome and Firefox as they look on this system."""
    home = data / "home"
    chrome = home / ("Library/Application Support/Google/Chrome" if MAC else "AppData/Local/Google/Chrome/User Data")
    fox = home / ("Library/Application Support/Firefox" if MAC else "AppData/Roaming/Mozilla/Firefox")
    programs = ["Google Chrome.app/Contents/MacOS/Google Chrome", "Firefox.app/Contents/MacOS/firefox"] if MAC else [
        "Google/Chrome/Application/chrome.exe", "Mozilla Firefox/firefox.exe"]
    for folder in (chrome / "Default", chrome / "Profile 2", fox):
        folder.mkdir(parents=True)
    names = {"Default": {"name": "Работа 🎉"}, "Profile 2": {"name": "Home"}, "Profile 3": {"name": "Deleted"}}
    (chrome / "Local State").write_text(json.dumps({"profile": {"info_cache": names}}), encoding="utf-8")
    (fox / "profiles.ini").write_text("[Profile0]\nName=my fox\nPath=x\n[General]\nVersion=2\n", encoding="utf-8")
    for program in programs:
        path = home / "Programs" / program
        path.parent.mkdir(parents=True)
        path.write_bytes(b"")
    return home


def test_browser_profiles_open(data):
    home, tools = browser_home(data), FakeTools(data, open="")
    env = {**tools.env, "TEZBAR_W17_HOME": str(home)}

    def started():
        if MAC:
            call = tools.calls("open")[-1]
            return Path(call[3]).name, call[5:]
        name, arguments = json.loads((home / "started.json").read_text(encoding="utf-8"))
        return name, arguments

    with start("browsers-profiles", data / "state", env=env) as port:
        session, view = port.open("index")
        assert titles(view) == ["Home", "Работа 🎉", "my fox"], titles(view)
        assert titles(view, "List.Section") == ["Google Chrome", "Firefox"]
        assert "Opening Home" in notice(press(port, session, view, "Open Browser", "Home"))
        assert started() == ("Google Chrome.app" if MAC else "chrome.exe", ["--profile-directory=Profile 2"])
        press(port, session, view, "Open Browser", "my fox")
        assert started() == ("Firefox.app" if MAC else "firefox.exe", ["-P", "my fox"])
        assert titles(port.open("index", preferences={"browsers.filter": " firefox ,Vivaldi"})[1]) == ["my fox"]
        assert len(titles(port.open("index", preferences={"browsers.filter": ""})[1])) == 3
        next((home / "Programs").rglob("Google Chrome" if MAC else "chrome.exe")).rename(home / "gone")
        if not MAC:
            port.act(session, action(view, "Open Browser", row(view, "Home")), error="not installed in its usual place")
        session, view = port.open("index", preferences={"browsers.filter": "Orion"})
        assert "No profile" in message(view)
        press(port, session, view, "Open Settings")


def test_browser_profiles_without_a_browser(data):
    (data / "empty").mkdir()
    with start("browsers-profiles", data / "state", env={"TEZBAR_W17_HOME": str(data / "empty")}) as port:
        session, view = port.open("index")
        assert "No profile" in message(press(port, session, view, "Refresh"))


# --- capture-fullpage-of-website ---

def fake_browser(data):
    script = LANE / "tests/fake_browser.py"
    if MAC:
        path = data / "browser"
        path.write_text(f"#!{sys.executable} -B\n" + script.read_text(encoding="utf-8"), encoding="utf-8")
        path.chmod(0o755)
    else:
        path = data / "browser.cmd"
        path.write_text(f'@"{sys.executable}" -B "{script}" %*\n', encoding="utf-8")
    (data / "home/Desktop").mkdir(parents=True)
    log = data / "browser.log"
    return {"TEZBAR_W17_BROWSER": str(path), "TEZBAR_W17_HOME": str(data / "home"), "TEZBAR_FAKE_LOG": str(log)}, log


def test_capture_saves_a_picture(data):
    env, log = fake_browser(data)
    desktop = data / "home/Desktop"
    with start("capture-fullpage-of-website", data / "state", env=env) as port:
        session, view = port.open("screenshot-full-page")
        for typed, wrong in [("file:///x", "not the address"), (" ", "Enter the address")]:
            view = press(port, session, view, "Take Screenshot", website=typed)
            assert wrong in fields(view)["website"]["error"], view
        view = press(port, session, view, "Take Screenshot", website="dialog.example/a b")
        saved = list(desktop.iterdir())
        assert len(saved) == 1 and re.fullmatch(r"dialog\.example_\d+\.png", saved[0].name), saved
        assert saved[0].read_bytes().startswith(b"\x89PNG") and "Screenshot saved" in notice(view)
        press(port, session, view, "Show in Folder")
        assert Path(sent(port, "shell.reveal")[0]["path"]) == saved[0] == Path(facts(view)["File"])
        notes = json.loads(log.read_text(encoding="utf-8").splitlines()[-1])
        calls = {note["method"]: note for note in notes[1:]}
        assert notes[0]["profileWasEmpty"] and "--headless=new" in notes[0]["arguments"], notes[0]
        assert calls["Page.navigate"]["params"]["url"] == "https://dialog.example/a%20b" and calls["Page.navigate"]["session"] == "S1"
        assert calls["Page.captureScreenshot"]["params"]["clip"] == {"x": 0, "y": 0, "width": 1280.0, "height": 2345.5, "scale": 1}
        profile = next(a.partition("=")[2] for a in notes[0]["arguments"] if a.startswith("--user-data-dir="))
        assert not Path(profile).exists() and "Browser.close" in calls
        view = press(port, session, view, "Take Another Screenshot")
        assert fields(view)["website"]["defaultValue"] == ""
        view = press(port, session, view, "Take Screenshot", website="http://huge.example")
        assert "16384 pixels" in props(view)["markdown"] and len(list(desktop.iterdir())) == 2


def test_capture_failures_keep_the_address(data):
    env, _ = fake_browser(data)
    other = data / "Снимки"
    other.mkdir()
    with start("capture-fullpage-of-website", data / "state", env=env) as port:
        session, view = port.open("screenshot-full-page", preferences={"outputDirectory": str(other)})
        for site, reason in [("missing.example", "no website at this address"), ("empty.example", "did not return a picture"), ("dead.example", "connection to the browser was lost")]:
            view = press(port, session, view, "Take Screenshot", website=site)
            assert reason in notice(view) and fields(view)["website"]["defaultValue"] == site, view
        assert not list(other.iterdir())
        press(port, session, view, "Take Screenshot", website="fine.example")
        assert len(list(other.iterdir())) == 1
        session, view = port.open("screenshot-full-page", preferences={"outputDirectory": str(data / "nowhere")})
        view = press(port, session, view, "Take Screenshot", website="fine.example")
        assert "does not exist" in notice(view)
        press(port, session, view, "Open Settings")
    env.pop("TEZBAR_W17_BROWSER")
    with start("capture-fullpage-of-website", data / "state", env=env) as port:
        session, view = port.open("screenshot-full-page")
        assert "No suitable browser" in notice(press(port, session, view, "Take Screenshot", website="fine.example"))


# --- the-blue-cloud ---

TOKEN = {"dropbox_access_token": "secret-token-1"}
APP = {"dropbox_app_key": "app-key-1"}


class Dropbox:
    """The API with one account. `tokens` are accepted access tokens."""

    def __init__(self):
        self.tokens, self.codes, self.refreshes, self.downloads = {"secret-token-1"}, {"good-code"}, 0, []

    def __call__(self, method, host, path, query, headers, body):
        headers = {name.lower(): value for name, value in headers.items()}
        if path == "/oauth2/token":
            form = {name: value[0] for name, value in parse_qs(body.decode()).items()}
            assert form["client_id"] == "app-key-1", form
            if form["grant_type"] == "authorization_code":
                if form["code"] not in self.codes or len(form["code_verifier"]) != 64:
                    return 400, {"error": "invalid_grant"}
                self.tokens.add("access-0")
                return 200, {"access_token": "access-0", "refresh_token": "refresh-secret", "expires_in": 14400}
            if form["refresh_token"] != "refresh-secret":
                return 400, {"error": "invalid_grant"}
            self.refreshes += 1
            self.tokens.add(f"access-{self.refreshes}")
            return 200, {"access_token": f"access-{self.refreshes}", "expires_in": 14400}
        if headers.get("authorization", "").removeprefix("Bearer ") not in self.tokens:
            return 401, {"error_summary": "expired_access_token/.", "error": {".tag": "expired_access_token"}}
        if path == "/2/files/download":
            assert host == "content.dropboxapi.com"
            wanted = json.loads(headers["dropbox-api-arg"])["path"]
            self.downloads.append(wanted)
            return (200, "Привет".encode() * 50_000) if wanted == "id:f1" else (409, {"error_summary": "path/not_found/."})
        data = json.loads(body)
        file = {".tag": "file", "id": "id:f1", "name": "Отчёт 🎉.txt", "path_display": "/Docs/Отчёт 🎉.txt", "path_lower": "/docs/отчёт 🎉.txt",
                "size": 1_500_000, "server_modified": "2026-12-20T10:00:00Z"}
        if path == "/2/files/list_folder":
            if data["path"] == "":
                many = [{**file, "id": f"id:m{n}", "name": f"m{n}"} for n in range(100)]
                return 200, {"entries": [{".tag": "folder", "id": "id:d1", "name": "Docs", "path_display": "/Docs", "path_lower": "/docs"}, *many],
                             "cursor": "c1", "has_more": True}
            return (200, {"entries": [file], "cursor": "c", "has_more": False}) if data["path"] == "id:d1" else (200, {"entries": [], "cursor": "c", "has_more": False})
        if path == "/2/files/list_folder/continue":
            assert data == {"cursor": "c1"}
            return 200, {"entries": [{".tag": "folder", "id": "id:d2", "name": "Last", "path_display": "/Last"}], "cursor": "c2", "has_more": False}
        if path == "/2/files/search_v2":
            found = [{"metadata": {".tag": "metadata", "metadata": file}}, {"metadata": {".tag": "other"}}] if "отч" in data["query"] else []
            return 200, {"matches": found, "has_more": False}
        return 404, {}


def test_dropbox_browses_searches_and_downloads(data):
    with web(Dropbox()) as (origin, seen), start("the-blue-cloud", data, origin) as port:
        folder = data / "Загрузки"
        folder.mkdir()
        chosen = {**TOKEN, "download_directory": str(folder)}
        session, view = port.open("search-dropbox-files", preferences=chosen)
        assert len(items(view)) == 101 and props(view)["pagination"]["hasMore"]
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view)[-1] == "Last" and len(items(view)) == 102
        inside = press(port, session, view, "Open Directory", "Docs")
        assert titles(inside) == ["Отчёт 🎉.txt"] and row(inside, "Отчёт 🎉.txt")["accessories"][1]["text"] == "1.4 MB"
        view = back(port, session, inside)
        view = press(port, session, view, "Open Directory", "Last")
        assert "This folder is empty" in message(view)
        back(port, session, view)
        view = port.search(session, "отч")
        assert titles(view) == ["Отчёт 🎉.txt"] and row(view, "Отчёт 🎉.txt")["subtitle"] == "/Docs/Отчёт 🎉.txt"
        press(port, session, view, "Open in Browser")
        assert opened(port)[0].startswith("https://www.dropbox.com/preview/docs/%D0%BE")
        for name in ("Отчёт 🎉.txt", "Отчёт 🎉 (2).txt"):
            saved = press(port, session, view, "Download")
            assert "Downloaded" in notice(saved) and (folder / name).read_text(encoding="utf-8") == "Привет" * 50_000
            press(port, session, saved, "Show in Folder")
            assert Path(sent(port, "shell.reveal")[-1]["path"]) == folder / name
            view = back(port, session, saved)
        assert len(list(folder.iterdir())) == 2
        assert "found nothing" in message(port.search(session, "🦒" * 2000))
        assert "Sign Out of Dropbox" not in offers(view)
        session, view = port.open("search-dropbox-files", preferences=TOKEN)
        port.act(session, action(view, "Download", row(view, "m5")), error="Choose a download directory")
        session, view = port.open("search-dropbox-files", preferences=chosen)
        port.act(session, action(view, "Download", row(view, "m5")), error="could not find that")
        assert len(list(folder.iterdir())) == 2 and b"secret-token-1" not in everything_on_disk(data)


def test_dropbox_failures_recover(data):
    good, failing = Dropbox(), {"now": None}
    with web(lambda *call: failing["now"] or good(*call)) as (origin, _), start("the-blue-cloud", data, origin) as port:
        session, view = port.open("search-dropbox-files", preferences=TOKEN)
        for answer in BROKEN:
            failing["now"] = answer
            view = press(port, session, view, "Refresh")
            assert "Could not load" in message(view) and "<html>" not in message(view), (answer, view)
        failing["now"] = (401, {"error_summary": "missing_scope/"})
        view = press(port, session, view, "Refresh")
        assert "files.content.read" in message(view) and "secret-token-1" not in json.dumps(view)
        press(port, session, view, "Open Settings")
        failing["now"] = None
        assert "Docs" in titles(press(port, session, view, "Refresh"))
    with start("the-blue-cloud", data / "offline", NOWHERE) as port:
        assert "Could not reach" in message(port.open("search-dropbox-files", preferences=TOKEN)[1])


def test_dropbox_sign_in_is_kept_encrypted(data):
    say, account = {"response": 0}, Dropbox()
    with web(account) as (origin, _):
        with start("the-blue-cloud", data, origin) as port:
            session, view = port.open("search-dropbox-files")
            assert "app key" in message(view) and "Sign In to Dropbox" not in offers(view)
            press(port, session, view, "Open Dropbox App Console")
            session, view = port.open("search-dropbox-files", preferences=APP)
            view = press(port, session, view, "Sign In to Dropbox")
            query = parse_qs(opened(port)[-1].partition("?")[2])
            assert query["client_id"] == ["app-key-1"] and query["code_challenge_method"] == ["S256"] and query["token_access_type"] == ["offline"]
            assert "redirect_uri" not in query
            view = press(port, session, view, "Finish Sign-In", code=" ")
            assert "Paste the code" in fields(view)["code"]["error"]
            view = press(port, session, view, "Finish Sign-In", code="bad-code")
            assert "did not accept the code" in fields(view)["code"]["error"] and "bad-code" not in json.dumps(view)
            view = press(port, session, view, "Finish Sign-In", code=" good-code ")
            assert "Docs" in titles(view) and not notice(view), view
            assert "refresh-secret" not in json.dumps(view) and "access-0" not in json.dumps(view)
        disk = everything_on_disk(data)
        assert disk and b"refresh-secret" not in disk and b"access-0" not in disk
        with start("the-blue-cloud", data, origin, dialog_confirm=lambda _: dict(say)) as port:
            session, view = port.open("search-dropbox-files", preferences=APP)
            assert "Docs" in titles(view) and account.refreshes == 1
            account.tokens.clear()  # The access token ends early.
            view = press(port, session, view, "Refresh")
            assert "Docs" in titles(view) and account.refreshes == 2
            press(port, session, view, "Sign Out of Dropbox")
            view = press(port, session, view, "Refresh")
            assert "Docs" in titles(view)
            say["response"] = 1
            view = press(port, session, view, "Sign Out of Dropbox")
            assert "Connect your Dropbox" in message(view)
        with start("the-blue-cloud", data, origin) as port:
            assert "Connect your Dropbox" in message(port.open("search-dropbox-files", preferences=APP)[1])


# --- rss-reader ---

def rss(title, *stories, head=""):
    entries = "".join(f"<item><guid>{guid}</guid><title>{name}</title><link>https://site.example/{guid}</link>"
                      f"<pubDate>{when}</pubDate><description>&lt;p&gt;Text of <b>{guid}</b>&lt;/p&gt;</description></item>" for guid, name, when in stories)
    return f"<?xml version=\"1.0\"?><rss><channel><title>{title}</title><link>https://site.example/</link>{head}{entries}</channel></rss>"


RECENT = (NOW - timedelta(hours=3)).strftime("%a, %d %b %Y %H:%M:%S GMT")
OLDER = (NOW - timedelta(days=3)).strftime("%a, %d %b %Y %H:%M:%S GMT")


class Feeds:
    def __init__(self):
        self.down, self.extra = None, []

    def __call__(self, method, host, path, query, headers, body):
        if self.down and host in self.down:
            return self.down[host]
        if host == "a.example" and path == "/feed.xml":
            return 200, rss("Первый 🎉", *self.extra, ("a1", "Новость Ж", RECENT), ("a2", "Old one", OLDER))
        if host == "b.example" and path == "/atom":
            when = (NOW - timedelta(days=1)).strftime("%Y-%m-%dT%H:%M:%S")
            return 200, f"<feed><title>Second</title><entry><id>tag:b1</id><title>Zoneless</title><link href='https://b.example/1'/><updated>{when}</updated></entry></feed>"
        if host == "a.example" and path == "/page":
            return 200, "<html><head><link rel='alternate' type='application/rss+xml' href='/feed.xml'></head><body>Blog</body></html>"
        if host == "closed.example":
            given = {name.lower(): value for name, value in headers.items()}.get("authorization")
            return (200, rss("Closed", ("c1", "Hidden", RECENT))) if given == "Basic " + base64.b64encode("ann:pass word".encode()).decode() else (401, "no")
        return 404, "gone"


def subscribe(port, address):
    session, view = port.open("subscription-form")
    return press(port, session, view, "Subscribe", feedURL=address), session


def test_rss_subscribe_read_and_mark(data):
    server = Feeds()
    with web(server) as (origin, _), start("rss-reader", data, origin) as port:
        assert "No subscriptions" in message(port.open("stories")[1])
        view, session = subscribe(port, "https://a.example/page")
        assert "Subscribed to Первый 🎉" in notice(view) and titles(view) == ["Новость Ж", "Old one"], view
        assert "already have" in fields(subscribe(port, "a.example/feed.xml")[0])["feedURL"]["error"]
        for bad, reason in [("nope 🎉", "web address"), ("https://c.example/x", "no feed at this address"), ("", "web address")]:
            assert reason in fields(subscribe(port, bad)[0])["feedURL"]["error"], bad
        subscribe(port, "https://b.example/atom")
        session, view = port.open("stories")
        assert titles(view) == ["Новость Ж", "Zoneless", "Old one"], titles(view)
        assert row(view, "Новость Ж")["accessories"][-1]["text"] == "3h ago" and row(view, "Новость Ж")["subtitle"] == "Первый 🎉"
        story = press(port, session, view, "Read Story", "Новость Ж")
        assert "Text of" in props(story)["markdown"] and facts(story)["Feed"] == "Первый 🎉"
        view = back(port, session, story)
        assert row(view, "Новость Ж")["accessories"][0]["icon"] == "Checkmark"
        view = press(port, session, view, "Open in Browser", "Zoneless")
        assert opened(port) == ["https://b.example/1"]
        for filter, left in [("unread", "Old one"), ("https://b.example/atom", "Zoneless")]:
            view = choose(port, session, view, filter)
            assert titles(view) == [left], filter
        assert titles(port.open("stories")[1]) == ["Zoneless"], "The filter is kept for a while"
        view = choose(port, session, view, "all")
        assert titles(port.search(session, "новость")) == ["Новость Ж"]
        view = port.search(session, "")
        server.extra = [("a0", "Fresh", NOW.strftime("%a, %d %b %Y %H:%M:%S GMT"))]
        view = press(port, session, view, "Refresh Stories")
        assert "icon" in row(view, "Fresh")["accessories"][-1] and "icon" not in row(view, "Old one")["accessories"][-1], view
        assert row(port.open("stories", preferences={"showSubtitle": False})[1], "Old one")["subtitle"] == ""


def test_rss_failures_are_named_and_recover(data):
    server = Feeds()
    with web(server) as (origin, _), start("rss-reader", data, origin) as port:
        subscribe(port, "https://a.example/feed.xml")
        session, view = port.open("stories")
        for answer in BROKEN:
            server.down = {"a.example": answer}
            view = press(port, session, view, "Refresh Stories")
            assert "Could not load" in message(view) and "<html>" not in message(view), (answer, view)
        server.down = None
        assert len(titles(press(port, session, view, "Refresh Stories"))) == 2
        subscribe(port, "https://b.example/atom")
        server.down = {"b.example": (500, "down")}
        session, view = port.open("stories")
        view = press(port, session, view, "Refresh Stories")
        assert titles(view) == ["Новость Ж", "Old one"] and "Not loaded: Second" in notice(view), view
    with start("rss-reader", data, NOWHERE) as port:
        assert "Could not reach the service" in message(port.open("stories")[1])


def test_rss_manages_feeds(data):
    say = {"response": 0}
    with web(Feeds()) as (origin, _), start("rss-reader", data, origin, dialog_confirm=lambda _: dict(say)) as port:
        subscribe(port, "https://a.example/feed.xml")
        subscribe(port, "https://b.example/atom")
        session, view = port.open("feeds")
        assert titles(view) == ["Первый 🎉", "Second"]
        view = press(port, session, view, "Move Up in List", "Second")
        assert titles(view) == ["Second", "Первый 🎉"] and "Move Up in List" not in offers(view, "Second")
        form = press(port, session, view, "Rename Feed", "Second")
        form = press(port, session, form, "Rename", title=" ")
        assert "Enter a title" in fields(form)["title"]["error"]
        view = press(port, session, form, "Rename", title="Моё")
        assert titles(view) == ["Моё", "Первый 🎉"]
        view = press(port, session, press(port, session, view, "Rename Feed", "Моё"), "Restore Original Title")
        assert titles(view) == ["Second", "Первый 🎉"]
        form = press(port, session, view, "Set Time Zone", "Second")
        zones = items(form, "Form.Dropdown.Item")
        assert zones[0]["value"] == "local" and {"value": "Asia/Tokyo", "title": "Asia/Tokyo (UTC+09:00)"} in zones
        view = press(port, session, form, "Save Time Zone", timeZone="Pacific/Kiritimati")
        assert row(view, "Second")["accessories"][0]["tag"] == "Pacific/Kiritimati"
        stories = press(port, session, view, "View Stories", "Second")
        assert row(stories, "Zoneless")["accessories"][-1]["text"] == "1d ago", stories
        view = back(port, session, stories)
        form = press(port, session, view, "Duplicate Feed", "Second")
        form = press(port, session, form, "Duplicate Feed", url="https://b.example/atom", title="x")
        assert "already have" in fields(form)["url"]["error"]
        view = press(port, session, form, "Duplicate Feed", url="https://b.example/other", title="Third")
        assert titles(view) == ["Second", "Первый 🎉", "Third"] and row(view, "Third")["accessories"][0]["tag"] == "Pacific/Kiritimati"
        view = press(port, session, view, "Remove Feed", "Third")
        assert len(titles(view)) == len(titles(port.open("feeds")[1])) == 3
        say["response"] = 1
        view = press(port, session, view, "Remove Feed", "Third")
        assert titles(view) == ["Second", "Первый 🎉"] and "Feed removed" in notice(view)
        press(port, session, view, "Add Feed")
    with start("rss-reader", data, NOWHERE) as port:
        assert titles(port.open("feeds")[1]) == ["Second", "Первый 🎉"]


def test_rss_passwords_are_kept_encrypted(data):
    with web(Feeds()) as (origin, seen), start("rss-reader", data, origin, dialog_confirm=lambda _: {"response": 1}) as port:
        wrong = subscribe(port, "https://ann:wrong@closed.example/feed")[0]
        assert "does not accept the user name" in fields(wrong)["feedURL"]["error"] and "wrong@" not in json.dumps(wrong)
        assert "needs a user name" in fields(subscribe(port, "https://closed.example/feed")[0])["feedURL"]["error"]
        view, _ = subscribe(port, "https://ann:pass%20word@closed.example/feed")
        assert titles(view) == ["Hidden"], view
        disk = everything_on_disk(data)
        assert b"closed.example" in disk and b"pass word" not in disk and b"pass%20word" not in disk
    with web(Feeds()) as (origin, _), start("rss-reader", data, origin, dialog_confirm=lambda _: {"response": 1}) as port:
        assert titles(port.open("stories")[1]) == ["Hidden"]
        session, view = port.open("feeds")
        assert "ann" not in json.dumps(view) and "pass" not in json.dumps(view)
        assert "No subscriptions" in message(press(port, session, view, "Remove Feed"))


if __name__ == "__main__":
    run(globals())
