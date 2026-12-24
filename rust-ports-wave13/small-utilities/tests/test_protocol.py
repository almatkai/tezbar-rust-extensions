"""Protocol tests for the small-utilities lane. Run through tools/verify.py."""
from pathlib import Path
import string
import sys
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OK = {"ok": True}
UPPER, LOWER, DIGITS, SYMBOLS = map(set, (string.ascii_uppercase, string.ascii_lowercase, string.digits,
                                          string.punctuation))


def text(view):
    return view["root"]["props"]["markdown"]


class Clock:
    """The time the extension sees, in fixture builds."""

    def __init__(self, folder, now):
        self.path = folder / "clock.txt"
        self.env = {"TEZBAR_FIXTURE_CLOCK": str(self.path)}
        self.set(now)

    def set(self, now):
        self.path.write_text(now, encoding="utf-8")


# Random Password Generator

def test_passwords_use_every_class_and_copy(data):
    effects = {"host.clipboard.write": OK}
    with Port(BINS, LANE, "random-password-generator", data, effects) as port:
        session, view = port.open("index")
        rows = items(view)
        assert len(rows) == 10 and len(set(titles(view))) == 10, len(rows)
        assert all(len(row["title"]) == 16 for row in rows)
        assert [n["props"]["title"] for n in view["root"]["children"]] == [
            "Letters, Numbers and Symbols", "Letters and Numbers", "Lowercase Letters and Symbols",
            "Symbols", "Letters", "Numbers"]
        classes = [[UPPER, LOWER, DIGITS, SYMBOLS], [UPPER, LOWER, DIGITS], [UPPER, LOWER, DIGITS],
                   [LOWER, SYMBOLS], [SYMBOLS], [LOWER], [UPPER, LOWER], [UPPER, LOWER], [DIGITS], [DIGITS]]
        for index, (row, wanted) in enumerate(zip(rows, classes)):
            body = row["title"].replace("-", "") if index in (1, 7, 9) else row["title"]
            assert all(set(body) & group for group in wanted), f"row {index} lacks a class"
            assert set(body) <= set().union(*wanted), f"row {index} has a foreign character"
        assert [len(part) for part in rows[1]["title"].split("-")] == [4, 3, 3, 3]
        assert rows[3]["actionIds"][0] == action(view, "Copy Password", rows[3]), "copying is not primary"
        port.act(session, rows[3]["actionIds"][0])
        assert port.calls == [("host.clipboard.write", {"text": rows[3]["title"]})]
        # A background refresh must not swap a password the user is looking at.
        assert port.refresh(session)["mode"] == "unchanged"


def test_password_length_details_and_renewal(data):
    with Port(BINS, LANE, "random-password-generator", data) as port:
        session, view = port.open("index")
        before = titles(view)
        view = port.act(session, action(view, "Show Details"))
        assert titles(view) == before, "showing details changed the passwords"
        assert view["root"]["props"]["isShowingDetail"] is True
        labels = {p["title"]: p["text"] for p in items(view, "List.Item.Detail.Metadata.Label")[:7]}
        assert labels["Password"] == before[0] and labels["Strength"] == "100%", labels.keys()
        view = port.act(session, action(view, "Generate New Passwords"))
        assert not set(titles(view)) & set(before)
        picker = view["root"]["props"]["searchBarAccessory"]
        values = [option["props"]["value"] for option in picker["children"]]
        assert values == ["128", "64", "32", "24", "20", "16", "12", "8"], values
        assert picker["props"]["value"] == "16"
        view = port.act(session, picker["props"]["actionId"], value="64")
        assert all(len(title) == 64 for title in titles(view))
        view = port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="7")
        assert all(len(title) == 64 for title in titles(view)), "an unlisted length was used"
        port.dispose(session)
        _, view = port.open("index")
        shown = titles(view)
        assert all(len(title) == 64 for title in shown), "the length was not remembered"
    # Nothing but the length may reach the disk.
    saved = {p.name: p.read_text(encoding="utf-8") for p in data.rglob("*") if p.is_file()}
    assert list(saved) == ["storage.json"], saved.keys()
    assert "".join(saved["storage.json"].split()) == '{"length":64}', "unexpected data was stored"


def test_password_copy_failure_does_not_leak(data):
    with Port(BINS, LANE, "random-password-generator", data, {"host.clipboard.write": False}) as port:
        session, view = port.open("index")
        port.act(session, items(view)[0]["actionIds"][0], error="could not write to clipboard")


def test_passwords_open_with_damaged_settings(data):
    folder = data / "settings"
    folder.mkdir(parents=True)
    (folder / "storage.json").write_text("{broken", encoding="utf-8")
    with Port(BINS, LANE, "random-password-generator", data) as port:
        session, view = port.open("index")
        assert all(len(title) == 16 for title in titles(view))
        picker = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = port.act(session, picker, value="8")
        assert all(len(title) == 8 for title in titles(view))
        assert view["effects"][0]["title"].startswith("Length not remembered: "), view["effects"]


# BPM Calculator

def test_bpm_counts_beats_and_copies(data):
    clock = Clock(data, "2026-03-01T12:00:00")
    effects = {"host.clipboard.write": OK, "host.settings.open": OK}
    with Port(BINS, LANE, "beat-per-minute", data, effects, env=clock.env) as port:
        session, view = port.open("calculate-bpm")
        assert "Ready" in text(view) and [a["title"] for a in view["actions"]] == ["Beat", "Open Settings"]
        # One id for all beats, as when Enter is pressed again before the reply arrives.
        beat = view["root"]["props"]["actionIds"][0]
        view = port.act(session, beat)
        assert "Keep going" in text(view), text(view)
        for now in ("00.5", "01.0", "01.5"):
            clock.set(f"2026-03-01T12:00:{now}")
            view = port.act(session, beat)
        assert "# 120 BPM" in text(view) and "Half time 60, double time 240" in text(view), text(view)
        assert "4 beats in 1.5 s" in text(view), text(view)
        reply = port.act(session, action(view, "Copy BPM"))
        assert reply["effects"][0]["title"] == "Copied 120 BPM", reply
        port.act(session, action(view, "Open Settings"))
        assert port.calls == [("host.clipboard.write", {"text": "120"}),
                              ("host.settings.open", {"section": "extensions"})], port.calls
        view = port.act(session, action(view, "Reset"))
        assert "Ready" in text(view), text(view)


def test_bpm_restarts_after_the_chosen_time(data):
    clock = Clock(data, "2026-03-01T12:00:00")
    with Port(BINS, LANE, "beat-per-minute", data, env=clock.env) as port:
        for seconds, restarts in (("2", True), ("8", False), ("9999999", False)):
            clock.set("2026-03-01T12:00:00")
            session, view = port.open("calculate-bpm", preferences={"seconds": seconds})
            port.act(session, action(view, "Beat"))
            clock.set("2026-03-01T12:00:03")
            view = port.act(session, action(view, "Beat"))
            assert ("Keep going" in text(view)) is restarts, (seconds, text(view))
            assert ("# 20 BPM" in text(view)) is not restarts, (seconds, text(view))


# Dice & Coin

def once(port, command, **options):
    """Runs a no-view command and closes its session, as the app does."""
    session, reply = port.open(command, **options)
    assert reply["mode"] == "no-view", reply
    port.dispose(session)
    return reply["message"]


def test_toss_coin(data):
    with Port(BINS, LANE, "dice-and-coin", data) as port:
        seen = set()
        for _ in range(60):
            seen.add(once(port, "toss-coin").split()[-1])
        assert seen == {"Heads", "Tails"}, seen


def test_throw_dice(data):
    with Port(BINS, LANE, "dice-and-coin", data) as port:
        seen = set()
        for _ in range(150):
            message = once(port, "throw-dice")
            number = int(message.split()[-1])
            assert message[0] == chr(0x2680 + number - 1), message
            seen.add(number)
        assert seen == {1, 2, 3, 4, 5, 6}, seen


def test_throw_custom_dice(data):
    with Port(BINS, LANE, "dice-and-coin", data, {"host.settings.open": OK}) as port:
        seen = set()
        for _ in range(80):
            message = once(port, "throw-custom-dice", preferences={"min": "-1", "max": "1"})
            assert message.endswith("(from -1 to 1)"), message
            seen.add(int(message.split()[1]))
        assert seen == {-1, 0, 1}, seen
        assert once(port, "throw-custom-dice").endswith("(from 1 to 6)"), "the default range is not used"
        for low, high, problem in (("6", "1", "smaller"), ("x", "6", "Min must"), ("1", "🎲", "Max must")):
            session, view = port.open("throw-custom-dice", preferences={"min": low, "max": high})
            assert problem in text(view), text(view)
            port.act(session, action(view, "Open Settings"))
        assert port.calls == [("host.settings.open", {"section": "extensions"})] * 3, port.calls


# Lorem Picsum

def photos(first, count):
    return [{"id": str(n), "author": f"Author {n}", "width": 5000, "height": 3333,
             "url": f"https://unsplash.com/photos/{n}", "download_url": f"https://picsum.photos/id/{n}/5000/3333"}
            for n in range(first, first + count)]


def test_picsum_random_link(data):
    effects = {"host.clipboard.write": OK, "host.clipboard.pasteText": OK}
    with Port(BINS, LANE, "lorem-picsum", data, effects) as port:
        _, reply = port.open("index", arguments={"width": "300"})
        assert reply["message"] == "Image link copied", reply
        port.open("index", arguments={"width": "300", "height": "200", "grayscale": "true"},
                  preferences={"action": "clipboard"})
        port.open("index", arguments={"width": "64", "height": ""}, preferences={"action": "paste"})
        assert port.calls == [
            ("host.clipboard.write", {"text": "https://picsum.photos/300"}),
            ("host.clipboard.write", {"text": "https://picsum.photos/300/200?grayscale"}),
            ("host.clipboard.pasteText", {"text": "https://picsum.photos/64"})], port.calls
        port.open("index", arguments={"width": "wide"}, error="Width must be a whole number from 1 to 5000")
        port.open("index", arguments={"width": "9", "height": "0"}, error="Height must be")
        assert len(port.calls) == 3, "a bad size still reached the clipboard"


def test_picsum_list_pages_and_actions(data):
    def routes(_method, _host, _path, query, *_):
        if "page=1&" in query:
            return 200, photos(0, 100), {"Link": '<https://picsum.photos/v2/list?page=2&limit=100>; rel="next"'}
        # The second page repeats an entry, as when the list shifts, and is the last.
        return 200, photos(99, 6), {"Link": '<https://picsum.photos/v2/list?page=1&limit=100>; rel="prev"'}

    effects = {"host.clipboard.write": OK, "host.shell.open": OK}
    with web(routes) as (origin, seen), Port(BINS, LANE, "lorem-picsum", data, effects, origin) as port:
        session, view = port.open("list")
        rows = items(view, "Grid.Item")
        assert len(rows) == 100 and view["root"]["props"]["pagination"]["hasMore"] is True
        assert rows[0]["content"] == "https://picsum.photos/id/0/200/133", rows[0]
        assert (rows[0]["title"], rows[0]["subtitle"]) == ("Author 0", "5000 x 3333")
        for name in ("Open Original Page", "Open Image in Browser", "Copy Image URL"):
            port.act(session, action(view, name, rows[7]))
        assert port.calls == [
            ("host.shell.open", {"target": "https://unsplash.com/photos/7"}),
            ("host.shell.open", {"target": "https://picsum.photos/id/7/5000/3333"}),
            ("host.clipboard.write", {"text": "https://picsum.photos/id/7/5000/3333"})], port.calls
        more = lambda: port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        view = more()
        ids = [row["id"] for row in items(view, "Grid.Item")]
        assert ids == [f"photo-{n}" for n in range(105)], ids[-8:]
        assert view["root"]["props"]["pagination"]["hasMore"] is False
        assert more()["mode"] == "unchanged"
        assert [call[1:4] for call in seen] == [
            ("picsum.photos", "/v2/list", "page=1&limit=100"),
            ("picsum.photos", "/v2/list", "page=2&limit=100")], seen


def test_picsum_list_recovers_after_failures(data):
    link = {"Link": '<x>; rel="next"'}
    answers = [(503, "down"), (429, "slow"), (404, "gone"), (200, "not json"), (200, {"a": 1}), (200, []),
               (200, photos(0, 3), link), (500, "down"), (200, photos(3, 1))]
    with web(lambda *_: answers.pop(0)) as (origin, _), Port(BINS, LANE, "lorem-picsum", data, {}, origin) as port:
        session, view = port.open("list")
        for reason in ("HTTP 503", "rate limiting", "could not find", "invalid JSON", "changed its format", None):
            empty = items(view, "Grid.EmptyView")[0]
            if reason:
                assert empty["title"] == "Could not load the photos" and reason in empty["description"], empty
            else:
                assert empty["title"] == "No photos", empty
            view = port.act(session, action(view, "Refresh", empty))
        assert len(items(view, "Grid.Item")) == 3, view
        more = lambda: port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        failed = more()
        assert failed["mode"] == "no-view" and failed["effects"][0]["title"].startswith("Could not load more photos: "), failed
        assert len(items(more(), "Grid.Item")) == 4, "the failed page was not fetched again"


# Days Until Christmas

RETAINED = {"host.tray.set": True, "host.tray.remove": True,
            "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
            "host.background.release": lambda p: {"retained": False, "key": p["key"]}}


def tray(call):
    """The countdown a host.tray.set call shows, after checking that all places agree."""
    method, params = call
    assert method == "host.tray.set" and params["resourceId"] == "menu-bar", call
    assert (LANE / "days-until-christmas" / params["icon"]).is_file(), params["icon"]
    assert params["title"] == params["tooltip"] == params["items"][0]["title"], params
    return params["title"].split(" ", 1)[1]


def until(port, session, count):
    """Serves host calls until `count` arrived. The countdown sends them on its own."""
    deadline = time.monotonic() + 15
    while len(port.calls) < count:
        assert time.monotonic() < deadline, port.calls
        time.sleep(0.05)
        assert port.refresh(session)["mode"] == "unchanged"


def test_christmas_index(data):
    clock = Clock(data, "2026-12-24T00:00:00")
    with Port(BINS, LANE, "days-until-christmas", data, env=clock.env) as port:
        for now, expected in (("2026-12-23T18:30:00", "1 day and 5 hours until Christmas"),
                              ("2026-12-24T23:30:00", "Less than an hour until Christmas"),
                              ("2026-12-25T09:00:00", "Merry Christmas!"),
                              ("2027-12-26T00:00:00", "365 days until Christmas")):
            clock.set(now)
            _, reply = port.open("index")
            assert reply["mode"] == "no-view" and reply["message"].split(" ", 1)[1] == expected, reply


def test_christmas_menu_bar_follows_the_clock_and_releases(data):
    clock = Clock(data, "2026-12-24T22:10:00")
    with Port(BINS, LANE, "days-until-christmas", data, RETAINED, env=clock.env) as port:
        session, reply = port.open("menu-bar")
        assert reply["mode"] == "no-view" and "countdown is in" in reply["message"], reply
        assert tray(port.calls[0]) == "1 hour until Christmas"
        assert port.calls[1:] == [("host.background.retain", {"key": "menu-bar", "durable": True, "data": {}})]
        clock.set("2026-12-24T22:40:00")
        time.sleep(0.3)
        port.refresh(session)
        assert len(port.calls) == 2, "the tray was updated although nothing changed"
        clock.set("2026-12-25T00:00:00")
        until(port, session, 3)
        assert tray(port.calls[2]) == "Merry Christmas!"
        clock.set("2026-12-26T00:00:00")
        until(port, session, 4)
        assert tray(port.calls[3]) == "364 days until Christmas"
        port.request("background.event", resourceId="menu-bar", actionId="remove")
        assert port.calls[4:] == [("host.background.release", {"key": "menu-bar"}),
                                  ("host.tray.remove", {"resourceId": "menu-bar"})], port.calls[4:]
        clock.set("2026-12-27T00:00:00")
        time.sleep(0.3)
        port.refresh(session)
        assert len(port.calls) == 6, "the countdown went on after it was removed"


def test_christmas_menu_bar_returns_after_restart(data):
    clock = Clock(data, "2026-12-24T12:00:00")
    with Port(BINS, LANE, "days-until-christmas", data, RETAINED, env=clock.env) as port:
        port.request("background.activate", key="other", data={}, error="Unknown background key")
        port.request("background.activate", key="menu-bar", data={})
        assert tray(port.calls[0]) == "12 hours until Christmas"
        assert [call[0] for call in port.calls[1:]] == ["host.background.retain"], port.calls


def test_christmas_menu_bar_failures(data):
    clock = Clock(data, "2026-12-24T12:00:00")
    effects = dict(RETAINED, **{"host.background.retain": RuntimeError("full")})
    with Port(BINS, LANE, "days-until-christmas", data, effects, env=clock.env) as port:
        port.open("menu-bar", error="could not keep the countdown running")
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "menu-bar"}), port.calls
        effects["host.background.retain"] = RETAINED["host.background.retain"]
        session, _ = port.open("menu-bar")
        # A failed release leaves the entry in place and working, and a second try removes it.
        effects["host.background.release"] = RuntimeError("busy")
        port.request("background.event", resourceId="menu-bar", actionId="remove", error="busy")
        assert port.calls[-1][0] == "host.background.release", port.calls[-1]
        count = len(port.calls)
        clock.set("2026-12-24T13:00:00")
        until(port, session, count + 1)
        assert tray(port.calls[-1]) == "11 hours until Christmas"
        effects["host.background.release"] = RETAINED["host.background.release"]
        port.request("background.event", resourceId="menu-bar", actionId="remove")
        assert [call[0] for call in port.calls[-2:]] == ["host.background.release", "host.tray.remove"]


if __name__ == "__main__":
    run(globals())
