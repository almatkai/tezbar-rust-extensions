"""Protocol tests for the small-fun lane. Run through tools/verify.py."""
from itertools import combinations
import json
from pathlib import Path
import re
import sys
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
COPY = {"host.clipboard.write": True}


def markdown(view):
    return view["root"]["props"]["markdown"]


def notice(reply):
    return " ".join(e.get("title") or "" for e in reply.get("effects") or [])


def copied(port):
    """The text of the only clipboard write since the last look."""
    calls = [params["text"] for method, params in port.calls if method == "host.clipboard.write"]
    assert len(calls) == 1 == len(port.calls), port.calls
    port.calls.clear()
    return calls[0]


def described(view):
    return {p["title"]: p["text"] for p in items(view, "Form.Description")}


def offered(view):
    return [a["title"] for a in view["actions"]]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


# ---- tabletop-dice-roller ----

def test_tabletop_dice_roller(data):
    with Port(BINS, LANE, "tabletop-dice-roller", data, COPY) as port:
        session, view = port.open("dice-roll")
        assert "History" not in described(view)
        view = port.act(session, action(view, "Roll"), diceRoll="2d6 + 1d1 * 10")
        total = int(copied(port))
        assert 12 <= total <= 22 and f"Rolled {total}, copied" in notice(view), view
        line = described(view)["History"]
        assert re.fullmatch(rf"2d6 \+ 1d1 \* 10 = {total} \(2d6: \d \+ \d = {total - 10}, 1d1: 1\)", line), line
        for bad, reason in [("", "Enter dice"), ("2d", "not a dice roll"), ("101d6", "1 to 100"), ("1/0", "zero"), ("кубик 🎲", "not a dice")]:
            port.act(session, action(view, "Roll"), diceRoll=bad, error=reason)
        assert not port.calls
        view = port.act(session, action(view, "Roll"), diceRoll="7/2")
        assert copied(port) == "3.5"
        assert described(view)["History"].split("\n") == ["7/2 = 3.5", line]
        port.dispose(session)


def test_tabletop_dice_roller_keeps_a_roll_that_was_not_copied(data):
    with Port(BINS, LANE, "tabletop-dice-roller", data, {"host.clipboard.write": False}) as port:
        session, view = port.open("dice-roll")
        view = port.act(session, action(view, "Roll"), diceRoll="1d1")
        assert "could not be copied" in notice(view) and described(view)["History"] == "1d1 = 1 (1d1: 1)", view


# ---- dice-tiles ----

def dice(view):
    found = re.search(r"\*\*Dice:\*\* (\d) \+ (\d) = (\d+)", markdown(view))
    return found and int(found[3])


def tiles(view):
    return [int(n) for n in re.findall(r"\d+", markdown(view).split("```")[1])]


def score(view):
    return tuple(int(n) for n in re.search(r"\*\*Wins\*\* (\d+) · \*\*Losses\*\* (\d+)", markdown(view)).groups())


def turn(port, session, view):
    """One roll: the right tiles if there are any, else nothing."""
    view = port.act(session, action(view, "Roll Dice"))
    wanted, left = dice(view), tiles(view)
    assert 2 <= wanted <= 12, view
    choice = next((c for n in (1, 2, 3, 4) for c in combinations(left, n) if sum(c) == wanted), ())
    for tile in choice:
        view = port.act(session, action(view, f"Select {tile}"))
    assert f"**Selected:** {sum(choice)}" in markdown(view), view
    view = port.act(session, action(view, "Check Selection"))
    if choice:
        assert tiles(view) == [n for n in left if n not in choice] and "is right" in markdown(view) or not tiles(view), view
    else:
        assert f"lose {wanted} health" in markdown(view) or "You lose" in markdown(view), view
    return view


def test_dice_tiles_plays_to_the_end_and_remembers_the_score(data):
    with Port(BINS, LANE, "dice-tiles", data) as port:
        session, view = port.open("index")
        assert score(view) == (0, 0) and tiles(view) == list(range(1, 11)) and "(30)" in markdown(view), view
        games = 0
        while games < 2:
            for _ in range(100):
                view = turn(port, session, view)
                if "New Game" in offered(view):
                    break
            games += 1
            assert sum(score(view)) == games, view
            assert ("You win" in markdown(view)) != ("You lose this game" in markdown(view)), view
            last = score(view)
            view = port.act(session, action(view, "New Game"))
            assert tiles(view) == list(range(1, 11)) and "(30)" in markdown(view), view
    with Port(BINS, LANE, "dice-tiles", data) as port:
        assert score(port.open("index")[1]) == last


def test_dice_tiles_selection_help_and_restart(data):
    with Port(BINS, LANE, "dice-tiles", data) as port:
        session, view = port.open("index")
        assert "Select 1" not in offered(view)
        view = port.act(session, action(view, "Roll Dice"))
        view = port.act(session, action(view, "Select 10"))
        assert "[10]" in markdown(view) and "**Selected:** 10" in markdown(view)
        shortcut = next(a for a in view["actions"] if a["title"] == "Deselect 10")["shortcut"]
        assert shortcut["key"] == "0", shortcut
        rolled = dice(view)
        view = port.act(session, action(view, "Show Help"))
        assert "How to play" in markdown(view)
        view = port.act(session, action(view, "Back to the Game"))
        assert dice(view) == rolled and "[10]" in markdown(view)
        view = port.act(session, action(view, "Deselect 10"))
        assert "[10]" not in markdown(view)
        view = port.act(session, action(view, "Check Selection"))
        assert f"({30 - rolled})" in markdown(view), view
        view = port.act(session, action(view, "Start Over"))
        assert "(30)" in markdown(view) and score(view) == (0, 0)


# ---- rollcast ----

def test_rollcast(data):
    with Port(BINS, LANE, "rollcast", data, COPY) as port:
        session, view = port.open("index")
        assert offered(view) == ["Roll"]
        view = port.act(session, action(view, "Roll"), dice="3d20:adv")
        rows = described(view)
        kept = []
        for n in (1, 2, 3):
            value, first, second = map(int, re.findall(r"\d+", rows[f"Roll {n}"]))
            assert value == max(first, second) and 1 <= min(first, second), rows
            kept.append(value)
        assert rows["Total"] == str(sum(kept)) and rows["Last Roll"] == "3d20:adv" and not port.calls, rows
        port.act(session, action(view, "Copy Result"))
        assert copied(port) == rows["Total"]
        port.act(session, action(view, "Roll"), dice="2d20+1", error="Write the roll like")
        view = port.act(session, action(view, "Roll"), dice="1000d1")
        rows = described(view)
        assert rows["Total"] == "1000" and "Roll 100" in rows and "Roll 101" not in rows and "900 more" in rows[""], rows


def test_rollcast_copies_when_asked(data):
    with Port(BINS, LANE, "rollcast", data, COPY) as port:
        session, view = port.open("index", preferences={"copy_to_clipboard": True})
        view = port.act(session, action(view, "Roll"), dice="d8")
        total = described(view)["Total"]
        assert copied(port) == total and f"You rolled {total}" in notice(view), view


# ---- xkcd-password-generator ----

LETTERS = "abcdefghijklmnopqrstuvwxyz"
WORDS = [f"w{a}{b}{c}" for a in LETTERS for b in LETTERS for c in LETTERS][:7776]
DICE = [f"{a}{b}{c}{d}{e}" for a in "123456" for b in "123456" for c in "123456" for d in "123456" for e in "123456"]
LIST = "".join(f"{n}\t{word}\n" for n, word in zip(DICE, WORDS))


def test_xkcd_password_generator(data):
    with web(lambda *_: (200, LIST)) as (origin, seen):
        with Port(BINS, LANE, "xkcd-password-generator", data, COPY, origin) as port:
            session, view = port.open("index")
            first = titles(view)
            assert len(set(first)) == 9 and [len(p) for p in first] == sorted(len(p) for p in first), first
            for password in first:
                assert re.fullmatch(r"W[a-z]{3}\d?(\.\d?W[a-z]{3}\d?){3}", password), password
                assert sum(c.isdigit() for c in password) == 1, password
                assert all(word.lower() in WORDS for word in re.findall(r"[A-Za-z]+", password)), password
            row = items(view)[4]
            port.act(session, action(view, "Copy Password", row))
            assert copied(port) == row["title"]
            view = port.act(session, action(view, "Generate New Passwords", row))
            assert not set(first) & set(titles(view))
        assert [call[1:3] for call in seen] == [("www.eff.org", "/files/2016/07/18/eff_large_wordlist.txt")], seen
        assert not any(password in f.read_text() for f in data.rglob("*.json") for password in first)
    with web(lambda *_: (500, "down")) as (origin, seen):
        with Port(BINS, LANE, "xkcd-password-generator", data, {}, origin) as port:
            assert len(titles(port.open("index")[1])) == 9 and not seen


def test_xkcd_password_generator_recovers(data):
    answers = [(503, "down"), (200, "<html>Sign in</html>"), (200, LIST[:5000]), (200, LIST)]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "xkcd-password-generator", data, {}, origin) as port:
            session, view = port.open("index")
            for _ in range(3):
                assert "could not be loaded" in markdown(view), view
                view = port.act(session, action(view, "Refresh"))
            assert len(titles(view)) == 9


# ---- dinopass ----

def test_dinopass(data):
    def routes(method, host, path, *_):
        assert (method, host) == ("GET", "dinopass.com")
        return 200, {"/password/simple": "happycat12", "/password/strong": "H@ppyC4t<>\n"}[path]
    with web(routes) as (origin, _):
        with Port(BINS, LANE, "dinopass", data, COPY, origin) as port:
            for command, password in [("simple-password", "happycat12"), ("strong-password", "H@ppyC4t<>")]:
                _, reply = port.open(command)
                assert reply["mode"] == "no-view" and "Password copied" in json.dumps(reply), reply
                assert password not in json.dumps(reply) and copied(port) == password


def test_dinopass_recovers(data):
    answers = [(503, "down"), (429, "slow"), (200, "<!DOCTYPE html><p>Maintenance</p>"), (200, ""), (200, "redfox77")]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "dinopass", data, COPY, origin) as port:
            for reason in ["having problems", "rate limiting", "did not return a password", "did not return a password"]:
                port.open("simple-password", error=reason)
            assert not port.calls
            port.open("simple-password")
            assert copied(port) == "redfox77"


def test_dinopass_does_not_claim_a_copy_that_failed(data):
    with web(lambda *_: (200, "redfox77")) as (origin, _):
        with Port(BINS, LANE, "dinopass", data, {"host.clipboard.write": False}, origin) as port:
            port.open("strong-password", error="could not write")


# ---- rubiks-cube-timer ----

CUBE = "rubiks-cube-timer"


def big(view):
    return re.search(r"^# (.*)$", markdown(view), re.M)[1]


def shown_scramble(view):
    return markdown(view).split("```")[1].strip()


def saved(data):
    return json.loads((data / "solves" / "storage.json").read_text(encoding="utf-8"))["solves"]


def quiet(port, session):
    """No new drawing is asked for within 0.4 seconds."""
    before = len(port.events)
    time.sleep(0.4)
    port.refresh(session)
    return len(port.events) == before


def until(check, seconds=10):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = check()
        if value:
            return value
        time.sleep(0.02)
    raise AssertionError("Nothing happened in time")


def cs_file(folder, solves, name="import.txt"):
    path = folder / name
    path.write_text(json.dumps({"session1": solves, "properties": {}}), encoding="utf-8")
    return str(path)


def test_rubiks_cube_timer_times_a_solve(data):
    with Port(BINS, LANE, CUBE, data) as port:
        session, view = port.open(CUBE)
        first = shown_scramble(view)
        assert re.fullmatch(r"([RLUDFB]['2]? ){19}[RLUDFB]['2]?", first), first
        assert "Press Enter" in big(view) and "No saved solves" in markdown(view), view
        start = time.monotonic()
        view = port.act(session, action(view, "Start Timer"))
        assert offered(view) == ["Stop Timer"] and shown_scramble(view) == first, view
        time.sleep(0.35)
        view = port.refresh(session)
        assert re.fullmatch(r"0\.[3-9]|[1-9]\.\d", big(view)), view
        time.sleep(0.75)
        # The clock asks for new drawings while the time runs.
        until(lambda: port.refresh(session) and len(port.events) >= 8)
        view = port.act(session, action(view, "Stop Timer"))
        took = time.monotonic() - start
        assert 1.0 <= float(big(view)) <= took + 0.01, view
        assert "1 solve" in markdown(view) and f"**Best** {big(view)}" in markdown(view), view
        assert shown_scramble(view) != first
        [solve] = saved(data)
        assert solve["scramble"] == first and solve["penalty"] == 0 and solve["size"] == "3x3", solve
        # It ends with the solve.
        until(lambda: quiet(port, session))
        old = shown_scramble(view)
        view = port.act(session, action(port.refresh(session), "New Scramble"))
        assert shown_scramble(view) != old and "Press Enter" in big(view)
        port.dispose(session)
    with Port(BINS, LANE, CUBE, data) as port:
        assert "1 solve" in markdown(port.open(CUBE)[1])


def inspected(port, session, view, seconds, expected):
    """Inspects for `seconds` and starts the solve. The machine can stall, so `expected` gets the
    shortest and the longest time that the extension can have measured."""
    outer = time.monotonic()
    view = port.act(session, action(view, "Start Inspection"))
    inner = time.monotonic()
    time.sleep(seconds)
    shortest = time.monotonic() - inner
    view = port.act(session, action(view, "Start Solve"))
    return view, {expected(shortest), expected(time.monotonic() - outer)}


def test_rubiks_cube_timer_redraws_after_the_answer(data):
    # The clock of whole seconds is silent for a second after each drawing, so the next one after
    # the stop is the extra redraw. It must not overtake the answer, however long saving takes.
    with Port(BINS, LANE, CUBE, data) as port:
        session, view = port.open(CUBE, preferences={"precision": "whole"})
        for _ in range(5):
            view = port.act(session, action(view, "Start Timer"))
            count = len(port.events)
            until(lambda: port.refresh(session) and len(port.events) > count)
            view, count = port.refresh(session), len(port.events)
            start = time.monotonic()
            view = port.act(session, action(view, "Stop Timer"))
            if time.monotonic() - start < 0.8:
                assert len(port.events) == count, port.events[count:]
            until(lambda: port.refresh(session) and len(port.events) > count)
            view = port.refresh(session)


def test_rubiks_cube_timer_inspection_and_hidden_time(data):
    hidden = {"inspection": True, "inspectionSeconds": "0.2", "hideTimer": True, "cubeSize": "2x2"}

    def penalty(seconds):
        return -1 if seconds > 2.2 else 2000 if seconds > 0.2 else 0

    with Port(BINS, LANE, CUBE, data) as port:
        session, view = port.open(CUBE, preferences=hidden)
        assert re.fullmatch(r"([RUF]['2]? ){8}[RUF]['2]?", shown_scramble(view)), view
        solves = 0
        while True:
            view, allowed = inspected(port, session, view, 0.3, penalty)
            assert big(view) == "Solving…", view
            view = port.act(session, action(view, "Stop Timer"))
            solves += 1
            assert saved(data)[0]["penalty"] in allowed and saved(data)[0]["size"] == "2x2", allowed
            if allowed == {2000}:
                break
            assert solves < 5, "the machine stalls all the time"
        assert big(view).endswith("(+2)") and float(big(view).split()[0]) >= 2, view
        view, allowed = inspected(port, session, view, 2.3, penalty)
        assert allowed == {-1}
        view = port.act(session, action(view, "Stop Timer"))
        assert big(view) == "DNF" and f"{solves + 1} solves" in markdown(view), view
        assert not port.events, "nothing changes on a hidden screen"
        # The other cube has its own history.
        session, view = port.open(CUBE, preferences={"inspection": True, "hideInspection": False})
        assert "No saved solves" in markdown(view)
        start = time.monotonic()
        view = port.act(session, action(view, "Start Inspection"))
        started = time.monotonic()
        assert 15 - int(started - start) <= int(big(view)) <= 15, view
        time.sleep(1.1)
        view = port.refresh(session)
        assert 15 - int(time.monotonic() - start) <= int(big(view)) <= 14, view


def test_rubiks_cube_timer_files(data):
    folder = data / "Экспорт 🧊"
    folder.mkdir()
    entries = [[[0, 9000], "R U", "", 1700000300], [[2000, 8000], "U2", "note", 1700000200],
               [[-1, 7000], "F'", "", 1700000100], [[0, 400], "R", "", 1700000000]]
    effects = {"host.shell.reveal": True, "host.dialog.confirm": {"response": 0}}
    with Port(BINS, LANE, CUBE, data, effects) as port:
        session, view = port.open(CUBE)
        port.act(session, action(view, "Export to csTimer"))
        form = port.refresh(session)
        port.act(session, action(form, "Export"), folder=str(folder), minSeconds="0", error="no 3x3 solves")
        view = back(port, session, form)
        form = port.act(session, action(view, "Import from csTimer"))
        port.act(session, action(form, "Import"), error="Choose a file")
        port.act(session, action(form, "Import"), file=[str(folder / "none.txt")], error="could not be opened")
        broken = folder / "broken.txt"
        broken.write_bytes(b"\xff\xfe not json")
        port.act(session, action(form, "Import"), file=[str(broken)], error="not a csTimer")
        source = cs_file(folder, entries)
        port.act(session, action(form, "Import"), file=[source], minSeconds="abc", error="as a number")
        view = port.act(session, action(form, "Import"), file=[source], replace=False, minSeconds="0")
        assert "Imported 4 solves" in notice(view) and "**Best** 0.40" in markdown(view), view
        form = port.act(session, action(view, "Import from csTimer"))
        view = port.act(session, action(form, "Import"), file=[source], replace=False, minSeconds="0")
        assert "Imported 0 solves, 4 were saved already" in notice(view), view
        assert not port.calls, "nothing was removed, so nothing was asked"

        # A limit removes a saved solve, and that needs a confirmation.
        form = port.act(session, action(view, "Import from csTimer"))
        port.act(session, action(form, "Import"), file=[source], replace=False, minSeconds="1")
        assert len(saved(data)) == 4 and "removes 1 saved" in port.calls.pop()[1]["message"], port.calls
        port.effects["host.dialog.confirm"] = {"response": 1}
        view = port.act(session, action(form, "Import"), file=[source], replace=False, minSeconds="1")
        assert len(saved(data)) == 3 and "**Best** 9.00" in markdown(view), view
        port.calls.clear()

        form = port.act(session, action(view, "Export to csTimer"))
        port.act(session, action(form, "Export"), folder="not a folder", minSeconds="0", error="full path")
        view = port.act(session, action(form, "Export"), folder=str(folder), minSeconds="9.5")
        [(method, params)] = port.calls
        written = json.loads(Path(params["path"]).read_text(encoding="utf-8"))
        assert method == "host.shell.reveal" and "Exported 2 solves" in notice(view), view
        assert [e[0] for e in written["session1"]] == [[-1, 7000], [2000, 8000]], written
        about = json.loads(written["properties"]["sessionData"])
        assert len(about) == 15 and about["1"]["date"] == [1700000100, 1700000200], about


def test_rubiks_cube_timer_deletes_only_after_a_yes(data):
    effects = {"host.dialog.confirm": {"response": 0}}
    with Port(BINS, LANE, CUBE, data, effects) as port:
        session, view = port.open(CUBE, preferences={"cubeSize": "2x2"})
        form = port.act(session, action(view, "Import from csTimer"))
        port.act(session, action(form, "Import"), file=[cs_file(data, [[[0, 3000], "R", "", 50]])], minSeconds="0")
        session, view = port.open(CUBE)
        port.act(session, action(view, "Delete Last Time"), error="no saved 3x3")
        port.act(session, action(view, "Clear All Times"), error="no saved 3x3")
        form = port.act(session, action(view, "Import from csTimer"))
        source = cs_file(data, [[[0, 1000 * n], "R", "", 100 + n] for n in range(1, 7)])
        view = port.act(session, action(form, "Import"), file=[source], minSeconds="0")
        assert "**Best** 1.00 · **Ao5** 4.00 · **Ao12** – · 6 solves" in markdown(view), view
        port.act(session, action(view, "Delete Last Time"))
        port.act(session, action(view, "Clear All Times"))
        assert len(port.calls) == 2 and len(saved(data)) == 7, port.calls
        port.effects["host.dialog.confirm"] = {"response": 1}
        view = port.act(session, action(view, "Delete Last Time"))
        assert "Deleted 6.00" in notice(view) and "5 solves" in markdown(view), view
        view = port.act(session, action(view, "Clear All Times"))
        assert "No saved solves" in markdown(view), view
        assert [s["size"] for s in saved(data)] == ["2x2"] and len(port.calls) == 4
        view = port.act(session, action(view, "Cube Notation"))
        assert "clockwise" in markdown(view)
        assert "Start Timer" in offered(back(port, session, view))


# ---- number-to-stacks ----

def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def test_number_to_stacks(data):
    with Port(BINS, LANE, "number-to-stacks", data, COPY) as port:
        session, view = port.open("number-to-stacks", arguments={"query": "144 to stacks"})
        assert titles(view) == ["2 stacks and 16 items"] and view["root"]["props"]["searchText"] == "144 to stacks"
        port.act(session, action(view, "Copy Result"))
        assert copied(port) == "2 stacks and 16 items"
        view = port.search(session, "1.5 stacks")
        assert titles(view) == ["96 items"]
        view = choose(port, session, view, "16")
        assert titles(view) == ["24 items"] and "16 items per stack" in json.dumps(items(view))
        view = port.search(session, "0.1 stacks")
        assert "not a whole number" in items(view, "List.EmptyView")[0]["description"], view
        view = port.search(session, "пять 🧱")
        assert "Try 144" in items(view, "List.EmptyView")[0]["description"], view
        port.search(session, "9" * 5000)
        assert "Items and stacks" == items(port.search(session, " "), "List.EmptyView")[0]["title"]
    with Port(BINS, LANE, "number-to-stacks", data) as port:
        _, view = port.open("number-to-stacks", arguments={"query": "16"})
        assert titles(view) == ["1 stack"], "the size is remembered"


# ---- party-parrot ----

def frame(n):
    return "\n".join(f"  frame {n} line {i}  " for i in range(8)) + "\n"


def test_party_parrot_dances(data):
    def routes(method, host, path, *_):
        assert host == "raw.githubusercontent.com"
        return 200, frame(int(re.fullmatch(r"/hugomd/parrot\.live/master/frames/(\d)\.txt", path)[1]))
    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "party-parrot", data, {}, origin) as port:
            session, view = port.open("index")
            assert "frame 0" in markdown(view) or "frame 1" in markdown(view), view
            pictures = set()

            def all_seen():
                pictures.add(int(re.search(r"frame (\d)", markdown(port.refresh(session)))[1]))
                return len(pictures) == 10 and len(port.events) >= 8
            until(all_seen)
            assert port.events[0]["event"] == "session.invalidated", port.events[:1]
            port.dispose(session)
            drawings = len(port.events)
            time.sleep(0.4)
        assert len(port.events) <= drawings + 1, "the clock ends with the session"
        assert len(seen) == 10
    with web(lambda *_: (500, "down")) as (origin, seen):
        with Port(BINS, LANE, "party-parrot", data, {}, origin) as port:
            assert "frame" in markdown(port.open("index")[1]) and not seen


def test_party_parrot_recovers(data):
    state = {"answer": (503, "down")}
    with web(lambda *_: state["answer"]) as (origin, _):
        with Port(BINS, LANE, "party-parrot", data, {}, origin) as port:
            session, view = port.open("index")
            assert "having problems" in markdown(view), view
            state["answer"] = (200, "```\n# Not a parrot\n")
            view = port.act(session, action(view, "Refresh"))
            assert "have changed" in markdown(view) and "Not a parrot" not in markdown(view), view
            state["answer"] = (200, frame(3))
            view = port.act(session, action(view, "Refresh"))
            assert "frame 3 line 7" in markdown(view), view


# ---- equation-solver ----

def solution(view):
    row = view["root"]["children"][0]["children"][0]
    return row["props"]["title"], row["children"][0]["props"]["markdown"]


def test_equation_solver(data):
    with Port(BINS, LANE, "equation-solver", data, COPY) as port:
        session, view = port.open("equation-solver")
        assert len(titles(view)) == 4 and items(view)[0]["subtitle"] == "x = 5", view
        example = port.act(session, action(view, "Solve This Example", items(view)[3]))
        assert solution(example)[0] == "z = 5 or z = 2", example
        assert len(titles(back(port, session, example))) == 4
        view = port.search(session, " 2x/(x-3) = 8/(x-3) ")
        title, text = solution(view)
        assert title == "x = 4" and "≠ 3" in text and "## Steps" in text and view["root"]["props"]["isShowingDetail"], view
        port.act(session, action(view, "Copy Answer"))
        assert copied(port) == "x = 4"
        port.act(session, action(view, "Copy Equation and Answer"))
        assert copied(port) == "2x/(x-3) = 8/(x-3)  →  x = 4"
        for bad, reason in [("x+y=10", "x, y"), ("x^3=8", "degree 3"), ("x", "one = sign"), ("=🎲", "both sides"), ("(" * 5000 + "=1", "at most")]:
            title, text = solution(port.search(session, bad))
            assert "cannot be solved" in title and reason in text and "Not supported" in text, text
        assert len(titles(port.search(session, ""))) == 4


# ---- nterm-calculator ----

def grades(view):
    return {row["title"]: row["accessories"][0]["tag"]["value"] for row in items(view)}


def test_nterm_calculator_points_table(data):
    with Port(BINS, LANE, "nterm-calculator", data, COPY) as port:
        session, form = port.open("nterm-calculator")
        fields = {"maxPunten": "150", "modus": "nterm", "nTerm": "1.0", "behaaldePunten": "x"}
        view = port.act(session, action(form, "Generate Table"), **fields)
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"], view
        assert grades(view)["0 points"] == "1.0" and grades(view)["75 points"] == "5.5"
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(titles(view)) == 151 and grades(view)["150 points"] == "10.0"
        assert not view["root"]["props"]["pagination"]["hasMore"]
        view = port.search(session, "140 pt")
        assert titles(view)[0] == "140 points" and titles(view)[11] == "0 points", titles(view)
        row = items(view)[0]
        port.act(session, action(view, "Copy This Grade", row))
        assert copied(port) == row["accessories"][0]["tag"]["value"] == "9.4"
        view = port.act(session, action(view, "Increase N-Term", row))
        assert "N-term 1.1" in notice(view) and grades(view)["140 points"] == "9.5", view
        view = port.act(session, action(view, "Decrease N-Term"))
        port.act(session, action(view, "Copy Table as CSV"))
        lines = copied(port).split("\n")
        assert lines[0] == "Points,Grade" and len(lines) == 152 and lines[76] == "75,5.5", lines[:3]
        form = back(port, session, view)
        assert {f["id"]: f["defaultValue"] for f in items(form, "Form.TextField")}["maxPunten"] == "150", form


def test_nterm_calculator_score_table_and_mistakes(data):
    with Port(BINS, LANE, "nterm-calculator", data, COPY) as port:
        session, form = port.open("nterm-calculator")
        fields = {"maxPunten": "75.5", "modus": "punten", "nTerm": "1.0", "behaaldePunten": "40"}
        form = port.act(session, action(form, "Generate Table"), **fields)
        errors = {f["id"]: f.get("error") for f in items(form, "Form.TextField")}
        assert "1 to 500" in errors["maxPunten"] and not errors["behaaldePunten"], errors
        fields.update(maxPunten="80", behaaldePunten="81")
        form = port.act(session, action(form, "Generate Table"), **fields)
        errors = {f["id"]: f.get("error") for f in items(form, "Form.TextField")}
        assert "0 to 80" in errors["behaaldePunten"] and not errors["maxPunten"], errors
        view = port.act(session, action(form, "Generate Table"), **{**fields, "behaaldePunten": "40"})
        assert len(titles(view)) == 26 and grades(view)["N = 1.0"] == "5.5", grades(view)
        assert (grades(view)["N = 0.0"], grades(view)["N = 2.5"]) == ("4.5", "7.0")
        assert titles(port.search(session, "1,3"))[0] == "N = 1.3"
        view = port.act(session, action(port.search(session, ""), "Decrease Points"))
        assert "39 points" in notice(view)
        ask = port.act(session, action(view, "Change Maximum Points"))
        assert items(ask, "Form.TextField")[0]["defaultValue"] == "80", ask
        ask = port.act(session, action(ask, "Change Maximum"), maxPunten="0")
        assert "1 to 500" in items(ask, "Form.TextField")[0]["error"], ask
        view = port.act(session, action(ask, "Change Maximum"), maxPunten="20")
        assert "20 of 20 points (100%)" in json.dumps(view["root"]) and grades(view)["N = 1.0"] == "10.0", view
        ask = port.act(session, action(view, "Change Maximum Points"))
        assert len(titles(back(port, session, ask))) == 26


if __name__ == "__main__":
    run(globals())
