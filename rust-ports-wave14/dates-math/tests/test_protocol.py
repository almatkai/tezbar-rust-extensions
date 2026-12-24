"""Protocol tests for the dates-math lane. Run through tools/verify.py."""
import base64
from datetime import date, datetime
import json
import os
from pathlib import Path
import re
import sys

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
COPY = {"host.clipboard.write": True}
MAIN = "cmd" if sys.platform == "darwin" else "ctrl"
LONG = "привет 🙂 " * 5000


def port(slug, data, effects=None, origin=None, **env):
    return Port(BINS, LANE, slug, data, effects, origin, env)


def press(app, session, view, title, item=None, **values):
    return app.act(session, action(view, title, item), **values)


def copied(app):
    method, params = app.calls[-1]
    assert method == "host.clipboard.write", app.calls[-1]
    return params["text"]


def copy(app, session, view, title, item=None):
    """Presses a copy action and returns the copied text."""
    before = len(app.calls)
    press(app, session, view, title, item)
    assert len(app.calls) == before + 1
    return copied(app)


def back(app, session, view):
    return app.act(session, view["root"]["props"]["backActionId"])


def plain(view):
    """The markdown of a view without the escapes of punctuation."""
    return re.sub(r"\\(\W)", r"\1", view["root"]["props"]["markdown"])


def choose(app, session, view, value):
    return app.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def picture(view):
    found = re.search(r"data:image/svg\+xml;base64,([A-Za-z0-9+/=]+)", view["root"]["props"]["markdown"])
    svg = base64.b64decode(found[1]).decode()
    assert svg.startswith("<svg") and "NaN" not in svg
    return svg


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if "id" in n["props"]}


def said(reply):
    return " ".join([reply.get("message") or "", *(e.get("title") or "" for e in reply.get("effects") or [])])


def empty_view(view, kind="List.EmptyView"):
    return items(view, kind)[0]["title"]


# ---- Bed Time Calculator ----

def test_bed_time_with_a_time(data):
    with port("bed-time-calculator", data, COPY) as app:
        session, view = app.open("sleep-at", arguments={"sleepAtTime": "23:00"})
        assert titles(view)[:4] == ["8:15 AM", "6:45 AM", "5:15 AM", "3:45 AM"], titles(view)
        assert copy(app, session, view, "Copy Time") == "8:15 AM"
        assert copy(app, session, view, "Copy Details") == "Wake up at 8:15 AM after 9h of sleep (6 cycles)", copied(app)
        view = press(app, session, view, "Show More Wake Times")
        assert len(titles(view)) == 6 and titles(view)[-1] == "12:45 AM"
        view = app.search(session, "half past 10 pm")
        assert titles(view)[0] == "7:45 AM"
        for text in ["25:99", "🙂", LONG]:
            assert empty_view(app.search(session, text)) == "That is not a time"
        assert titles(app.search(session, ""))[0] == "8:15 AM"

        session, view = app.open("wake-up-at", arguments={"wakeUpTime": "7:00"})
        assert titles(view)[:4] == ["9:45 PM", "11:15 PM", "12:45 AM", "2:15 AM"], titles(view)
        assert copy(app, session, view, "Copy Time") == "9:45 PM"
        assert len(titles(press(app, session, view, "Show More Bedtimes"))) == 6
        assert empty_view(app.open("wake-up-at", arguments={"wakeUpTime": "later"})[1]) == "That is not a time"


def test_bed_time_now_moves_on(data):
    with port("bed-time-calculator", data, COPY) as app:
        assert next(c for c in app.manifest["commands"] if c["name"] == "sleep-now")["refreshMs"] == 60000
        session, view = app.open("sleep-now")
        assert len(titles(view)) == 5
        copy(app, session, view, "Copy Time")
        assert len(titles(app.refresh(session))) == 5


# ---- Nepali Calendar ----

def test_nepali_calendar(data):
    effects = {**COPY, "host.settings.open": True}
    with port("nepali-calendar", data, effects, TEZBAR_W14_TODAY="2026-04-14") as app:
        session, view = app.open("index")
        today = copy(app, session, view, "Copy Today's Date")
        assert today.startswith("1 ") and today.endswith(" 2083, Tuesday"), today
        first = plain(view)
        later = press(app, session, view, "Next Month")
        assert plain(later) != first
        assert plain(press(app, session, later, "Previous Month")) == first
        session, view = app.open("index")
        year = press(app, session, view, "Next Year")
        assert "2084" in plain(year)
        view = press(app, session, year, "Go to Today")
        assert plain(view) == first and said(press(app, session, view, "Go to Today"))
        assert "2082" in plain(press(app, session, view, "Previous Year"))
        session, view = app.open("index", preferences={"language": "np", "weekStart": "1"})
        assert "२०८३" in plain(view) and plain(view) != first
        session, view = app.open("index")
        press(app, session, view, "Open Settings")
        assert app.calls[-1][0] == "host.settings.open"


def test_nepali_calendar_ends(data):
    with port("nepali-calendar", data, COPY, TEZBAR_W14_TODAY="1943-04-14") as app:
        session, view = app.open("index")
        app.act(session, action(view, "Previous Month"), error="covers the years 2000 to")
        # The view on screen still works after the notice.
        assert plain(press(app, session, view, "Next Month"))


# ---- Vietnamese Calendar ----

def test_vietnamese_calendar(data):
    with port("vietnamese-calendar", data, COPY, TEZBAR_W14_TODAY="2026-02-17") as app:
        session, view = app.open("view-calendar")
        tiles = items(view, "Grid.Item")
        assert view["title"] == "February 2026" and tiles[0]["id"] == "today" and "1/1" in tiles[0]["keywords"], tiles[0]
        assert len(tiles) % 7 == 1
        assert press(app, session, view, "Next Month")["title"] == "March 2026"
        session, view = app.open("view-calendar")
        assert press(app, session, view, "Previous Year")["title"] == "February 2025"
        session, view = app.open("view-calendar")
        day = press(app, session, view, "View Day Details", items(view, "Grid.Item")[0])
        rows = items(day)
        assert rows[0]["id"] == "2026-02-17" and rows[1]["id"] == "2027-02-06", [r["id"] for r in rows]
        assert copy(app, session, day, "Copy Solar Date") == "17/02/2026"
        assert "2026" in copy(app, session, day, "Copy Lunar Date")
        assert items(choose(app, session, day, "solar"))[1]["id"] == "2027-02-17"
        session, day = app.open("view-calendar")
        day = press(app, session, day, "View Day Details", items(day, "Grid.Item")[0])
        assert back(app, session, day)["title"] == "February 2026"


def test_vietnamese_events(data):
    with port("vietnamese-calendar", data, COPY, TEZBAR_W14_TODAY="2026-02-17") as app:
        session, view = app.open("view-events")
        assert view["title"] == "Holidays in 2026" and items(view)[0]["id"] == "next"
        assert copy(app, session, view, "Copy Event", items(view)[0]).endswith(" - 17/02/2026")
        later = press(app, session, view, "Next Year")
        assert later["title"] == "Holidays in 2027" and any(r["id"].startswith("2027-02-06") for r in items(later))
        assert press(app, session, later, "Go to This Year")["title"] == "Holidays in 2026"


def test_vietnamese_conversion(data):
    with port("vietnamese-calendar", data, COPY, TEZBAR_W14_TODAY="2026-02-17") as app:
        session, view = app.open("convert-date")
        assert titles(view) == ["1/1/2026"]
        view = app.search(session, "2025-07-25")
        assert titles(view) == ["1/6/2025"] and items(view)[0]["subtitle"] == "Leap month", items(view)
        assert copy(app, session, view, "Copy Date") == "1/6/2025"
        view = choose(app, session, view, "lunar-to-solar")
        view = app.search(session, "1/6/2025")
        assert titles(view) == ["25/06/2025", "25/07/2025"], titles(view)
        for text, title in [("31/1/2026", "That lunar date does not exist"), ("1/1/2500", "That year is not covered"), ("🙂", "Enter a date"), (LONG, "Enter a date")]:
            assert empty_view(app.search(session, text)) == title, text


# ---- Date Inserter ----

DATE = {**COPY, "host.clipboard.pasteText": True, "host.settings.open": True, "host.shell.open": True}


def test_date_inserter_pastes(data):
    with port("date-inserter", data, DATE, TEZBAR_W14_TODAY="2026-03-04") as app:
        session, view = app.open("insert-date")
        assert titles(view, "Grid.Item")[0] == "2026-03-04" and len(titles(view, "Grid.Item")) == 43
        press(app, session, view, "Paste Date")
        assert app.calls[-1] == ("host.clipboard.pasteText", {"text": "2026-03-04"})
        assert copy(app, session, view, "Copy Date", items(view, "Grid.Item")[1]) == "2026-03-01"
        for text, expected in [("+7", "2026-03-11"), ("31/12/2027", "2027-12-31"), ("tomorrow", "2026-03-05")]:
            session, _ = app.open("insert-date")
            view = app.search(session, text)
            assert titles(view, "Grid.Item")[0] == expected, text
            assert copy(app, session, view, "Copy Date") == expected
        for text in ["🙂", "привет", LONG]:
            assert empty_view(app.search(session, text), "Grid.EmptyView") == "No such date"
        assert app.search(session, "")["root"]["type"] == "Grid"


def test_date_inserter_moves(data):
    with port("date-inserter", data, DATE, TEZBAR_W14_TODAY="2026-01-31") as app:
        def chosen(view):
            return titles(view, "Grid.Item")[0]

        session, view = app.open("insert-date")
        view = press(app, session, view, "Next Month")
        assert chosen(view) == "2026-02-28"
        view = press(app, session, view, "Next Year")
        assert chosen(view) == "2027-02-28"
        view = press(app, session, view, "Go to Today")
        assert chosen(view) == "2026-01-31"
        view = press(app, session, view, "Go to Month…")
        assert len(titles(view, "Grid.Item")) == 12
        view = press(app, session, view, "Choose Month", items(view, "Grid.Item")[4])
        assert chosen(view) == "2026-05-31"
        view = press(app, session, view, "Go to Year…")
        view = press(app, session, view, "Next Ten Years")
        view = press(app, session, view, "Choose Year", next(i for i in items(view, "Grid.Item") if i["title"] == "2032"))
        view = press(app, session, view, "Choose Month", items(view, "Grid.Item")[1])
        assert chosen(view) == "2032-02-29"
        view = press(app, session, view, "Choose Without Pasting", items(view, "Grid.Item")[1])
        assert not app.calls and chosen(view).startswith("2032-02-")
        view = back(app, session, press(app, session, view, "Go to Month…"))
        assert chosen(view).startswith("2032-02-")


def test_date_inserter_formats(data):
    with port("date-inserter", data, DATE, TEZBAR_W14_TODAY="2026-03-04") as app:
        wishes = {"format1": "EEEE, d. MMMM yyyy", "format2": "dd.MM.yy", "language": "de", "weekStart": "1", "weekNumbers": "iso"}
        session, view = app.open("insert-date", preferences=wishes)
        assert titles(view, "Grid.Item")[0] == "Mittwoch, 4. März 2026"
        assert any("9" in title for title in titles(view, "Grid.Section")[1:2]), titles(view, "Grid.Section")
        view = press(app, session, view, "Use Format 2: dd.MM.yy")
        assert copy(app, session, view, "Copy Date") == "04.03.26"
        session, view = app.open("insert-date", preferences={**wishes, "defaultFormat": "2"})
        assert titles(view, "Grid.Item")[0] == "04.03.26"
        session, view = app.open("insert-date", preferences={"format1": "YYYY-MM-DD"})
        assert "not valid" in titles(view, "Grid.Section")[0]
        press(app, session, view, "Open Date Format Reference")
        assert app.calls[-1][0] == "host.shell.open" and app.calls[-1][1]["target"].startswith("https://")
        press(app, session, view, "Open Settings")
        assert app.calls[-1][0] == "host.settings.open"


# ---- Dated Folder ----

def folder_port(data, effects=None):
    log = data / "launch.json"
    env = {"TEZBAR_W14_HOME": str(data / "home"), "LOCALAPPDATA": str(data / "local"), "TEZBAR_W14_LAUNCH_LOG": str(log)}
    return port("dated-folder", data / "data", effects, **env), log


def test_dated_folder_opens_a_terminal(data):
    app, log = folder_port(data, {"host.shell.reveal": True})
    with app:
        before = date.today()
        _, reply = app.open("create-dated-folder")
        folders = [data / "home" / "Desktop" / "temp" / f"{day}" for day in {before, date.today()}]
        folder = next(f for f in folders if f.is_dir())
        launch = json.loads(log.read_text(encoding="utf-8"))
        assert launch["folder"] == str(folder) and reply["mode"] == "no-view" and folder.name in said(reply), (launch, reply)
        assert not app.calls
        (folder / "kept.txt").write_text("x")
        app.open("create-dated-folder", preferences={"revealInFinder": True})
        assert app.calls == [("host.shell.reveal", {"path": str(folder)})] and (folder / "kept.txt").exists()


def test_dated_folder_settings(data):
    app, log = folder_port(data)
    with app:
        wishes = {"parentDir": str(data / "мои папки"), "dateFormat": "yyyy/MM/'день' dd"}
        app.open("create-dated-folder", preferences=wishes)
        made = Path(json.loads(log.read_text(encoding="utf-8"))["folder"])
        assert made.is_dir() and made.name.startswith("день ") and made.parents[2] == data / "мои папки"
        app.open("create-dated-folder", preferences={"dateFormat": "../../x"}, error="stay inside")
        app.open("create-dated-folder", preferences={"parentDir": "relative"}, error="full path")
        (data / "file").write_text("x")
        app.open("create-dated-folder", preferences={"parentDir": str(data), "dateFormat": "'file'"}, error="is a file")


@windows_only
def test_dated_folder_with_a_chosen_app(data):
    app, log = folder_port(data)
    alias = data / "local" / "Microsoft" / "WindowsApps" / "wt.exe"
    alias.parent.mkdir(parents=True)
    alias.write_text("")
    tool = data / "Alacritty.exe"
    tool.write_text("")
    app.effects["host.apps.list"] = [{"name": "Alacritty", "path": str(tool)}, {"name": "Warp", "path": "shell:AppsFolder\\Warp!App"}]
    with app:
        app.open("create-dated-folder", preferences={"terminal": "Windows Terminal"})
        launch = json.loads(log.read_text(encoding="utf-8"))
        assert launch["program"] == str(alias) and launch["arguments"] == ["-d", launch["folder"]]
        _, reply = app.open("create-dated-folder", preferences={"terminal": "Alacritty"})
        assert json.loads(log.read_text(encoding="utf-8"))["program"] == str(tool) and "Alacritty" in said(reply)
        app.open("create-dated-folder", preferences={"terminal": "Warp"}, error="cannot be started in a folder")
        app.open("create-dated-folder", preferences={"terminal": "Nothing"}, error="Nothing was not found")


@mac_only
def test_dated_folder_with_a_chosen_mac_app(data):
    app, _ = folder_port(data, {"host.shell.openWithApp": True})
    with app:
        app.open("create-dated-folder", preferences={"terminal": "/Applications/iTerm.app"})
        assert app.calls[-1][1]["appPath"] == "/Applications/iTerm.app"


# ---- Real Calc ----

RATES = [{"data": "01/01/2024", "valor": "1.00"}, {"data": "01/02/2024", "valor": "2.00"}, {"data": "01/03/2024", "valor": "3.00"}]
FORM = {"value": "R$ 1.000,00", "start": "01/01/2024", "end": "01/03/2024", "index": "433"}


def test_real_calc_form(data):
    with web(lambda *_: (200, RATES)) as (origin, seen), port("real-calc", data, COPY, origin) as app:
        session, view = app.open("update-value-by-index")
        assert list(fields(view)) == ["value", "start", "end", "index"] and fields(view)["index"]["value"] == "433"
        view = press(app, session, view, "Calculate", value="много", start="99/99/2024", end="01/01/2999", index="433")
        assert all("error" in fields(view)[key] for key in ["value", "start", "end"]) and not seen
        view = press(app, session, view, "Calculate", **FORM)
        assert plain(view).startswith("# R$ 1.030,20"), plain(view)
        _, host, path, query, _, _ = seen[-1]
        assert (host, path) == ("api.bcb.gov.br", "/dados/serie/bcdata.sgs.433/dados") and "01/03/2024" in query.replace("%2F", "/")
        assert copy(app, session, view, "Copy Updated Value") == "R$ 1.030,20"
        assert copy(app, session, view, "Copy Factor") == "1,0302000000"
        assert "02/2024 2,00%" in copy(app, session, view, "Copy Report")
        assert fields(back(app, session, view))["value"]["value"] == "R$ 1.000,00"


def test_real_calc_recovers(data):
    answers = [(500, "x"), (429, "x"), (200, "<html>"), (200, []), (200, {"erro": "x"}), (404, "x"), (200, RATES)]
    with web(lambda *_: answers.pop(0)) as (origin, _), port("real-calc", data, COPY, origin) as app:
        session, view = app.open("update-value-by-index")
        view = press(app, session, view, "Calculate", **FORM)
        while len(answers) > 1:
            assert plain(view).startswith("# No result"), plain(view)
            view = press(app, session, view, "Refresh")
        assert fields(press(app, session, view, "Change Values"))["start"]["value"] == "01/01/2024"
        session, view = app.open("update-value-by-index")
        assert plain(press(app, session, view, "Calculate", **FORM)).startswith("# R$ 1.030,20")
    with port("real-calc", data, COPY, "http://127.0.0.1:9") as app:
        session, view = app.open("update-value-by-index")
        assert plain(press(app, session, view, "Calculate", **FORM)).startswith("# No result")


def test_real_calc_factors(data):
    answers = [(503, "x")]
    selection = {"text": "Datas:\n01/01/2024\t01/02/2024\n01/01/2024; 🙂 99/99/9999"}
    effects = {**COPY, "host.selection.read": lambda _: dict(selection)}
    wish = {"endDate": "01/03/2024", "indexName": "188"}
    with web(lambda *_: answers.pop() if answers else (200, RATES)) as (origin, seen), port("real-calc", data, effects, origin) as app:
        app.open("get-adjustment-factors", arguments=wish, error="503")
        assert [name for name, _ in app.calls] == ["host.selection.read"]
        _, reply = app.open("get-adjustment-factors", arguments=wish)
        assert copied(app) == "1,0302000000\n1,0200000000\n1,0302000000" and "3 factors" in said(reply)
        assert "sgs.188" in seen[-1][2]
        selection["text"] = LONG
        app.open("get-adjustment-factors", arguments=wish, error="Select one or more dates")
        selection["text"] = "02/03/2024"
        app.open("get-adjustment-factors", arguments=wish, error="after the end date")
        app.open("get-adjustment-factors", arguments={**wish, "endDate": "soon"}, error="not a date")


# ---- Yield Calculator ----

def test_yield_calculator(data):
    with port("yield-calculator", data, COPY) as app:
        session, view = app.open("yield-calculator")
        view = press(app, session, view, "Show Growth", deposit="", monthly="🙂", rate="x", kind="1", years=LONG)
        assert sum("error" in field for field in fields(view).values()) >= 3
        view = press(app, session, view, "Show Growth", deposit="10,000", monthly="", rate="5", kind="1", years="10")
        assert "16,288.95" in plain(view), plain(view)[:300]
        picture(view)
        assert copy(app, session, view, "Copy Balance") == "16288.95"
        assert copy(app, session, view, "Copy Interest") == "6288.95"
        assert fields(back(app, session, view))["deposit"]["value"] == "10,000"


# ---- UnSure Calculator ----

def test_unsure_calc(data):
    board = {"text": "100~130 / 2~4"}
    effects = {**COPY, "host.clipboard.read": lambda _: dict(board)}
    with port("unsure-calc", data, effects) as app:
        session, view = app.open("calc")
        view = app.search(session, "7~10 * 17~23")
        detail = items(view, "List.Item.Detail")[0]["markdown"]
        assert "119" in detail and "230" in detail and "█" in detail, detail
        assert "119" in copy(app, session, view, "Copy Summary")
        view = press(app, session, view, "Paste Expression")
        assert titles(view) == ["100~130 / 2~4"]
        assert titles(press(app, session, view, "Clear")) == ["Type an expression"]
        for text in ["7~", "1/0", "🙂", "привет", "(" * 5000, LONG, "9^9^9^9"]:
            assert len(titles(app.search(session, text))) == 1, text
        board["text"] = " "
        view = app.search(session, "2~3")
        app.act(session, action(view, "Paste Expression"), error="no text")
        session, _ = app.open("calc", preferences={"samples": "-5", "histogramBins": "3", "barChar": "#", "histogramWidth": "x"})
        assert "###" in items(app.search(session, "1~2"), "List.Item.Detail")[0]["markdown"]


# ---- Qalc ----

FAKE = """import json, os, sys
log, arguments = sys.argv[1], sys.argv[2:]
with open(log, "a", encoding="utf-8") as out:
    out.write(json.dumps([arguments, os.environ["QALCULATE_USER_DIR"]]) + "\\n")
updated = log + ".updated"
sys.stdout.buffer.write(b"Calculating.....\\n")
text = arguments[-1]
say = lambda line: sys.stdout.buffer.write((line + "\\n").encode())
if "-e" in arguments and not os.path.exists(log + ".offline"):
    open(updated, "w").close()
if "USD" in text and not os.path.exists(updated):
    say("warning: It has been 90 days since the exchange rates last were updated.")
if text == "nothing":
    pass
elif text == "bad":
    say('error: "bad" is not a valid variable.')
else:
    say(text + " = approx. 42")
"""


def fake_qalc(data):
    folder = data / "my tools"
    folder.mkdir()
    script, log = folder / "fake.py", folder / "calls.log"
    script.write_text(FAKE, encoding="utf-8")
    program = folder / ("qalc.cmd" if os.name == "nt" else "qalc")
    if os.name == "nt":
        program.write_text(f'@"{sys.executable}" -IB "{script}" "{log}" %*\n', encoding="utf-8")
    else:
        program.write_text(f'#!/bin/sh\nexec "{sys.executable}" -IB "{script}" "{log}" "$@"\n', encoding="utf-8")
        program.chmod(0o755)
    return program, log


def qalc_port(data, effects, origin=None):
    nothing = data / "empty"
    nothing.mkdir(exist_ok=True)
    return port("qalc", data / "data", effects, origin, PATH=str(nothing), TEZBAR_W14_HOME=str(nothing))


def test_qalc_calculates(data):
    program, log = fake_qalc(data)
    replies = [{"response": 0}, {"response": 1}]
    effects = {**COPY, "host.settings.open": True, "host.dialog.confirm": lambda _: replies.pop(0)}
    wishes = {"qalcPath": "", "qalcPathText": str(program)}
    with qalc_port(data, effects) as app:
        session, view = app.open("qalc", preferences=wishes)
        assert empty_view(view) == "Type a calculation"
        view = app.search(session, "6 * 7")
        assert titles(view) == ["42"] and copy(app, session, view, "Copy Result") == "42"
        arguments, folder = json.loads(log.read_text(encoding="utf-8").splitlines()[-1])
        assert arguments == ["-c=0", "--", "6 * 7"] and Path(folder) == data / "data" / "settings"
        calls = len(log.read_text(encoding="utf-8").splitlines())
        view = press(app, session, view, "Save to History")
        assert titles(view, "List.Section")[1] == "History" and len(titles(view)) == 2
        assert len(log.read_text(encoding="utf-8").splitlines()) == calls, "Saving must not calculate again"
        view = app.search(session, "5 км")
        view = press(app, session, view, "Save to History")
        assert titles(view)[1:] == ["5 км", "6 * 7"]
        view = press(app, session, view, "Replace Input", items(view)[2])
        assert titles(view, "List.Section")[0].startswith("6 * 7")
        view = press(app, session, view, "Delete from History", items(view)[1])
        assert titles(view)[1:] == ["6 * 7"]
        press(app, session, view, "Clear History")
        assert titles(app.open("qalc", preferences=wishes)[1]) == ["6 * 7"], "Cancel must keep the history"
        session, view = app.open("qalc", preferences=wishes)
        view = press(app, session, view, "Clear History")
        assert empty_view(view) == "Type a calculation" and not replies
        assert titles(app.search(session, "bad")) == ['"bad" is not a valid variable.']
        view = app.search(session, "nothing")
        assert titles(view) == ["qalc gave no answer"]
        press(app, session, view, "Open Settings")
        assert app.calls[-1][0] == "host.settings.open"
        assert titles(app.search(session, LONG)) == ["42"]


def test_qalc_exchange_rates(data):
    program, log = fake_qalc(data)
    offline = Path(f"{log}.offline")
    offline.touch()
    with qalc_port(data, COPY) as app:
        session, _ = app.open("qalc", preferences={"qalcPath": "", "qalcPathText": str(program)})
        view = app.search(session, "1 USD")
        assert len(titles(view)) == 2 and "90 days" in copy(app, session, view, "Copy Message")
        app.act(session, action(view, "Update Exchange Rates"), error="could not be updated")
        offline.unlink()
        assert titles(press(app, session, view, "Update Exchange Rates")) == ["42"]


def test_qalc_missing(data):
    effects = {"host.settings.open": True, "host.shell.open": True}
    with qalc_port(data, effects) as app:
        session, view = app.open("qalc", preferences={"qalcPath": "", "qalcPathText": str(data / "nowhere")})
        assert "Qalc is not installed" in plain(view) and "nowhere" in plain(view)
        press(app, session, view, "Open Settings")
        press(app, session, view, "Open Download Page")
        assert [name for name, _ in app.calls] == ["host.settings.open", "host.shell.open"]
        program, _ = fake_qalc(data)
        program.replace(data / "nowhere")
        if os.name != "nt":  # Windows needs the ending of the file to start a script.
            assert empty_view(press(app, session, view, "Try Again")) == "Type a calculation"


@windows_only
def test_qalc_installation_is_checked(data):
    answers = [(404, "x"), (200, b"not the archive"), (500, "x")]
    with web(lambda *_: answers.pop(0)) as (origin, seen), qalc_port(data, {}, origin) as app:
        session, view = app.open("qalc")
        view = press(app, session, view, "Install Qalc")
        assert "could not find" in plain(view), plain(view)
        view = press(app, session, view, "Install Qalc")
        assert "not the expected version" in plain(view), plain(view)
        view = press(app, session, view, "Install Qalc")
        assert "Install Qalc" in plain(view) and len(seen) == 3
        assert seen[0][1] == "github.com" and seen[0][2].endswith("/qalculate-5.12.0-x64.zip")
        assert not (data / "data" / "qalc").exists()


# ---- GraphCalc ----

def test_graphcalc_plots(data):
    replies = [{"response": 0}, {"response": 1}]
    with port("graphcalc", data, {**COPY, "host.dialog.confirm": lambda _: replies.pop(0)}) as app:
        session, view = app.open("index")
        assert empty_view(view) == "Type a formula"
        view = app.search(session, "sin(x)")
        view = press(app, session, view, "Plot Graph")
        first = picture(view)
        near = press(app, session, view, "Zoom In")
        assert picture(near) != first
        # The first view is restored after a move there and back.
        moved = press(app, session, near, "Move Right")
        assert picture(press(app, session, moved, "Reset View")) == first
        session, view = app.open("index", arguments={"operation": "1/x"})
        assert "1/x" in plain(view)
        form = press(app, session, view, "Edit Expression")
        assert fields(form)["expression"]["value"] == "1/x"
        form = press(app, session, form, "Plot Graph", expression="2 +")
        assert "not finished" in fields(form)["expression"]["error"]
        view = press(app, session, form, "Plot Graph", expression="x^2")
        view = back(app, session, view)
        view = app.search(session, "")
        assert titles(view) == ["x^2", "1/x", "sin(x)"], titles(view)
        view = press(app, session, view, "Delete from History", items(view)[1])
        assert titles(view) == ["x^2", "sin(x)"]
        press(app, session, view, "Clear History")
        session, view = app.open("index")
        assert titles(view) == ["x^2", "sin(x)"]
        assert empty_view(press(app, session, view, "Clear History")) == "Type a formula" and not replies


def test_graphcalc_values_and_limits(data):
    with port("graphcalc", data, COPY) as app:
        session, view = app.open("index", arguments={"operation": "2+2*3"})
        assert plain(view).startswith("# 2+2*3 = 8") and copy(app, session, view, "Copy Result") == "8"
        for text in ["🙂", "привет(x)", "(" * 3000, LONG]:
            _, view = app.open("index", arguments={"operation": text})
            assert fields(view)["expression"]["error"], text
        session, view = app.open("index", arguments={"operation": "tan(x)"}, preferences={"plotDetail": "12000"})
        for _ in range(10):
            view = press(app, session, view, "Move Up")
        app.act(session, action(view, "Move Up"), error="cannot be moved further")
        for _ in range(10):
            view = press(app, session, view, "Zoom Out")
        app.act(session, action(view, "Zoom Out"), error="widest view")
        assert len(picture(view)) < 256 * 1024


def test_graphcalc_themes_stay(data):
    with port("graphcalc", data, COPY) as app:
        session, view = app.open("index", arguments={"operation": "x"})
        first = picture(view)
        view = press(app, session, view, "Next Theme")
        paper = picture(view)
        assert paper != first
        view = press(app, session, view, "Theme: Noir")
        assert picture(view) not in (first, paper)
        noir = picture(view)
    with port("graphcalc", data, COPY) as app:
        assert picture(app.open("index", arguments={"operation": "x"})[1]) == noir


def test_graphcalc_images(data):
    images = []
    effects = {**COPY, "host.clipboard.writeImage": lambda p: images.append(Path(p["file"]).read_bytes()) or True, "host.clipboard.paste": True}
    with port("graphcalc", data / "data", effects, TEZBAR_W14_HOME=str(data / "home")) as app:
        session, view = app.open("index", arguments={"operation": "sin(x)/x"})
        press(app, session, view, "Copy Image")
        press(app, session, view, "Paste Image")
        assert [name for name, _ in app.calls] == ["host.clipboard.writeImage", "host.clipboard.writeImage", "host.clipboard.paste"]
        assert images[0].startswith(b"\x89PNG") and images[0] == images[1]
        assert copy(app, session, view, "Copy SVG") == picture(view)
        for _ in range(2):
            assert "Saved to Downloads" in said(press(app, session, view, "Save Image to Downloads"))
        saved = sorted((data / "home" / "Downloads").iterdir())
        assert len(saved) == 2 and all(re.match(r"graphcalc-sin-x-x-\d{8}-\d{4}(-2)?\.png$", p.name) for p in saved), saved
        assert datetime.now().strftime("%Y") in saved[0].name and saved[0].read_bytes() == images[0]
        effects["host.clipboard.writeImage"] = False
        app.act(session, action(view, "Copy Image"), error="could not copy the image")


if __name__ == "__main__":
    run(globals())
