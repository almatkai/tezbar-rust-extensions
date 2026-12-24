"""Protocol tests for the time-b lane. Run through tools/verify.py.

No test depends on today: the fixture build reads the time and the zone from a file. It never
plays a sound either; it writes down what the metronome would have played.
"""
from contextlib import contextmanager
import json
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qs, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
AFTERNOON = "2026-12-24T10:00:00Z Asia/Almaty"  # Thursday, 15:00 there
MENU = {
    "host.tray.set": True, "host.tray.remove": True, "host.settings.open": True, "host.clipboard.write": True,
    "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
    "host.background.release": lambda p: {"retained": False, "key": p["key"]},
}
COPY = {"host.clipboard.write": True}
PASTE = {**COPY, "host.clipboard.pasteText": True}
SETTINGS = {"host.settings.open": True}
YES, NO = {"host.dialog.confirm": {"response": 1}}, {"host.dialog.confirm": {"response": 0}}


@contextmanager
def app(slug, data, effects=None, origin="http://127.0.0.1:9", clock=AFTERNOON):
    """The extension with a fixed clock. Without a server every request fails at once."""
    data.mkdir(parents=True, exist_ok=True)
    set_clock(data, clock)
    env = {"TEZBAR_PORT_CLOCK": str(data / "clock.txt"), "TEZBAR_PORT_SOUNDS": str(data / "sounds.txt")}
    with Port(BINS, LANE, slug, data / "store", dict(effects or {}), origin, env) as port:
        yield port


def set_clock(data, clock):
    (data / "clock.txt").write_text(clock, encoding="utf-8")


def stored(data, name):
    return json.loads((data / "store" / name / "storage.json").read_text(encoding="utf-8"))


def write_store(data, name, text):
    path = data / "store" / name / "storage.json"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    return path


def row(view, title):
    return next(r for r in items(view) if r["title"] == title)


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if n["props"].get("id")}


def dropdown(view):
    return view["root"]["props"]["searchBarAccessory"]["props"]


def described(view, title):
    return next(p["text"] for p in items(view, "Form.Description") if p["title"] == title)


def said(reply):
    return [e["title"] for e in reply["effects"]]


def sent(port, method):
    return [params for name, params in port.calls if name == method]


def last_menu(port):
    return sent(port, "host.tray.set")[-1]


def menu_titles(port):
    return [i["title"] for i in last_menu(port)["items"] if i.get("kind") != "separator"]


def click(port, title):
    entry = next(i for i in last_menu(port)["items"] if i["title"].startswith(title))
    assert "commandName" not in entry and "kind" not in entry, entry
    return port.request("background.event", resourceId=last_menu(port)["resourceId"], actionId=entry["id"])


def menu_icon_exists(port):
    icon = last_menu(port)["icon"]
    assert (port.package / icon).is_file(), icon
    return icon


def refuses_corrupt_store(slug, command, name, keys, data):
    """Opening a command may not write to a file it cannot read, and says which file it is."""
    for number, text in enumerate(['{"x": [{"id"', "[]", json.dumps(dict.fromkeys(keys, 5))]):
        folder = data / str(number)
        path = write_store(folder, name, text)
        with app(slug, folder) as port:
            session, view = port.open(command)
            assert "could not be loaded" in view["root"]["props"]["markdown"], view
            view = port.act(session, action(view, "Refresh"))
            assert "could not be loaded" in view["root"]["props"]["markdown"], view
            assert path.read_text(encoding="utf-8") == text
            path.write_text("{}", encoding="utf-8")
            view = port.act(session, action(view, "Refresh"))
            assert view["root"]["type"] in ("List", "Grid"), view


# Menu bar items

def test_work_time_in_the_menu(data):
    with app("work-time-countdown", data, MENU) as port:
        _, reply = port.open("index")
        assert reply["mode"] == "no-view", reply
        menu = last_menu(port)
        assert (menu["title"], menu["resourceId"]) == ("4h", "index"), menu
        assert menu_icon_exists(port).endswith("clock.png")
        shown = menu_titles(port)
        assert shown[:3] == ["4h left", "■" * 12 + "□" * 8 + " 60%", "Workday: 9:00 to 19:00"], shown
        click(port, "Extension Settings")
        assert sent(port, "host.settings.open") == [{"section": "extensions"}]
        click(port, "Remove This Item")
        assert sent(port, "host.tray.remove") == [{"resourceId": "index"}]
        assert sent(port, "host.background.release") == [{"key": "index"}]


def test_work_time_after_hours_and_after_a_restart(data):
    settings = {"startHour": "9:30", "endHour": "15:30", "includeWeekends": True}
    with app("work-time-countdown", data, MENU) as port:
        port.open("index", preferences=settings)
        assert last_menu(port)["title"] == "30m" and menu_icon_exists(port).endswith("red.png")
        kept = sent(port, "host.background.retain")[-1]
        assert kept["durable"] is True and kept["data"]["startHour"] == "9:30", kept
    with app("work-time-countdown", data, MENU, clock="2026-12-26T14:00:00Z Asia/Almaty") as port:
        assert port.request("background.activate", key=kept["key"], data=kept["data"]) is True
        assert last_menu(port)["title"] == "" and menu_titles(port)[0] == "Outside working hours"


def test_a_refused_menu_is_reported_and_removed(data):
    with app("work-time-countdown", data, {**MENU, "host.background.retain": {"retained": False}}) as port:
        port.open("index", error="could not keep the menu bar item running")
        assert sent(port, "host.tray.remove"), port.calls


def test_week_number_in_the_menu(data):
    with app("week-number", data, MENU) as port:
        port.open("week-number")
        assert last_menu(port)["title"] == "Week 52"
        assert menu_icon_exists(port).endswith("progress-11.png")
        assert menu_titles(port)[:2] == ["Week 52", "Thursday, 24 December 2026"]
        click(port, "Copy Week Number")
        assert sent(port, "host.clipboard.write") == [{"text": "52"}]
        find = next(i for i in last_menu(port)["items"] if i["title"] == "Find Week Number")
        assert find["commandName"] == "find-week-number"
        for icon in ["", "progress", "number-16", "calendar-16", "clock-16", "app-window-grid-3x3-16", "cd-16"]:
            port.open("week-number", preferences={"icon": icon, "weekStart": "Sunday", "prefix": "", "suffix": "."})
            menu_icon_exists(port)
        assert last_menu(port)["title"] == "51."


def test_find_a_week_number(data):
    with app("week-number", data, {**COPY, **SETTINGS}) as port:
        session, view = port.open("find-week-number")
        assert described(view, "Week Number") == "Week 52 (Thursday, 24 December 2026)", view
        change = fields(view)["date"]["actionId"]
        view = port.act(session, change, value="2027-01-0")
        assert described(view, "Week Number") == "Enter a date like 2027-03-31"
        assert "error" not in fields(view)["date"] and "value" not in fields(view)["date"], view
        view = port.act(session, fields(view)["date"]["actionId"], value="2027-01-04")
        assert described(view, "Week Number").startswith("Week 1 ("), view
        port.act(session, action(view, "Copy Week Number"))
        assert sent(port, "host.clipboard.write") == [{"text": "1"}]
        view = port.act(session, action(view, "Show Week Number"), date="завтра")
        assert "not a date" in fields(view)["date"]["error"], view
        view = port.act(session, action(view, "Use Today"))
        assert fields(view)["date"]["value"] == "2026-12-24", view
        port.act(session, action(view, "Extension Settings"))
        assert sent(port, "host.settings.open")


def test_moon_phase_list_and_menu(data):
    with app("moon-phrase", data, MENU) as port:
        session, view = port.open("info")
        facts = {r["title"]: r["subtitle"] for r in items(view)}
        assert facts["Current Time"] == "24 Dec 2026, 3:00 PM" and facts["Moon Phase"] == "Full Moon", facts
        assert facts["Moon Status"].endswith("% visible"), facts
        port.act(session, action(view, "Copy Moon Phase"))
        port.open("menu-bar")
        assert last_menu(port)["title"] == "🌕" and menu_icon_exists(port).endswith("phase-4.png")
        click(port, "Moon Phase")
        assert sent(port, "host.clipboard.write") == [{"text": "Full Moon"}, {"text": "Moon Phase: Full Moon"}]


# Life Progress

def test_life_progress_and_countdowns(data):
    with app("life-progress", data, {**YES, **SETTINGS}) as port:
        session, view = port.open("life-progress")
        assert titles(view, "List.Section") == ["Countdown Date", "You have", "You may be able to"], view
        assert "7 days left in the year" in titles(view) and "Lived 11680 days" in titles(view), titles(view)
        assert row(view, "7 days left in the year")["subtitle"] == "■" * 19 + "□ 98%", view
        form = port.act(session, action(view, "Add Countdown Date"))
        bad = port.act(session, action(form, "Add Countdown Date"), date="soon", title="", icon="", description="d")
        assert fields(bad)["date"]["error"] and fields(bad)["title"]["error"], bad
        assert fields(bad)["description"]["defaultValue"] == "d", bad
        view = port.act(session, action(bad, "Add Countdown Date"), date="2027-01-01", title="Жаңа жыл 🎉", icon="🎉", description="")
        assert said(view) == ["Date added"] and "8 days until Жаңа жыл 🎉" in titles(view), titles(view)
        view = port.act(session, dropdown(view)["actionId"], value="You have")
        assert titles(view, "List.Section") == ["You have"], view
        port.dispose(session)
    with app("life-progress", data, {**MENU, **NO}) as port:
        port.open("life-progress-menubar")
        assert last_menu(port)["title"] == "358/365 Day of Year" and menu_icon_exists(port).endswith("color-11.png")
        shown = menu_titles(port)
        assert shown[1] == "Week: 5 of 7 days (71%)" and "8 days until Жаңа жыл 🎉" in shown, shown
        assert "Thursday, 24 December 2026 15:00" in shown, shown
        port.open("life-progress-menubar", preferences={"commandMetadata": "Day", "showTitle": False, "colorIcon": False, "hour24": False})
        assert last_menu(port)["title"] == "" and menu_icon_exists(port).endswith("progress-08.png")
        assert "Thursday, 24 December 2026 3:00 PM" in menu_titles(port)
        session, view = port.open("life-progress", preferences={"countdownDateFirst": False, "showProgressBar": False})
        assert titles(view, "List.Section")[-1] == "Countdown Date", view
        entry = row(view, "8 days until Жаңа жыл 🎉")
        port.act(session, action(view, "Remove Countdown Date", entry))
        assert len(stored(data, "life-progress")["countdownDates"]) == 1
        port.effects.update(YES)
        view = port.act(session, action(view, "Remove Countdown Date", entry))
        assert stored(data, "life-progress")["countdownDates"] == [] and said(view) == ["Date removed"], view
        assert not any("Жаңа" in title for title in menu_titles(port)), "the menu follows the list"


def test_life_progress_with_an_unusable_birthday(data):
    with app("life-progress", data, SETTINGS) as port:
        session, view = port.open("life-progress", preferences={"birthday": "01.01.1990"})
        first = items(view)[0]
        assert first["title"] == "Set your birthday in the settings", view
        port.act(session, action(view, "Open Settings", first))
        assert sent(port, "host.settings.open")
        _, view = port.open("life-progress", preferences={"birthday": "1990-12-24"})
        assert titles(view)[0] == "Happy birthday!", view


def test_corrupt_stores_are_left_alone(data):
    refuses_corrupt_store("life-progress", "life-progress", "life-progress", ["countdownDates"], data / "a")
    refuses_corrupt_store("numpad", "index", "numpad", ["saves"], data / "b")
    refuses_corrupt_store("time-logger", "gcalTimeLogger", "time-logger", ["epics", "working"], data / "c")
    refuses_corrupt_store("sun-moon-times", "index", "sun-moon-times", ["favorites"], data / "d")


# Big Day Countdown

def test_big_day_counts_down(data):
    day = {"bigDayDate": "2026-12-26", "bigDayName": "Той *1*"}
    with app("time-until-i-do", data, SETTINGS) as port:
        session, view = port.open("index", preferences=day)
        text = view["root"]["props"]["markdown"]
        assert "# ⏰ Той \\*1\\*" in text and "**1d 9h 0m 0s**" in text, text
        assert "Hours Left" in titles(view, "Detail.Metadata.Label"), view
        assert port.refresh(session)["mode"] == "unchanged"
        set_clock(data, "2026-12-24T10:00:01Z Asia/Almaty")
        assert "**1d 8h 59m 59s**" in port.refresh(session)["root"]["props"]["markdown"]
        set_clock(data, "2026-12-25T19:00:00Z Asia/Almaty")
        assert "arrived or passed" in port.refresh(session)["root"]["props"]["markdown"]
        assert port.refresh(session)["mode"] == "unchanged"


def test_big_day_needs_settings(data):
    with app("time-until-i-do", data, SETTINGS) as port:
        for settings, expected in [({}, "Set up"), ({"bigDayDate": "June", "bigDayName": "A"}, "not a date")]:
            session, view = port.open("index", preferences=settings)
            assert expected in view["root"]["props"]["markdown"], view
            port.act(session, action(view, "Open Settings"))
        assert len(sent(port, "host.settings.open")) == 2


# Convert Time

def test_convert_time(data):
    with app("time-converter", data, PASTE) as port:
        session, view = port.open("convert")
        assert fields(view)["locations"]["placeholder"] == "Austin, London, Tokyo", view
        done = port.act(session, action(view, "Convert Time"), time="3pm", locations="", outputFormat="inline")
        text = "4:00 AM Austin / 10:00 AM London / 7:00 PM Tokyo"
        assert described(done, "Result") == text and said(done) == ["Times converted and pasted"], done
        assert sent(port, "host.clipboard.write") == sent(port, "host.clipboard.pasteText") == [{"text": text}]
        port.calls.clear()
        done = port.act(session, action(done, "Convert and Copy"), time="1 - 3pm tomorrow", locations="nyc, Астана", outputFormat="list")
        assert "“Астана” is not a known place" in fields(done)["locations"]["error"], done
        assert fields(done)["time"]["defaultValue"] == "1 - 3pm tomorrow" and not port.calls, done
        done = port.act(session, action(done, "Convert and Copy"), time="1 - 3pm tomorrow", locations="NYC, astana", outputFormat="list")
        expected = "• 3:00 AM - 5:00 AM (Friday) NYC\n• 1:00 PM - 3:00 PM (Friday) Astana"
        assert sent(port, "host.clipboard.write") == [{"text": expected}] and not sent(port, "host.clipboard.pasteText"), done
        done = port.act(session, action(done, "Convert Time"), time="soon", locations="", outputFormat="list")
        assert fields(done)["time"]["error"] == "“soon” was not understood", done


def test_convert_time_without_pasting(data):
    effects = {**COPY, "host.clipboard.pasteText": Exception("no window")}
    with app("time-converter", data, effects) as port:
        session, view = port.open("convert", preferences={"defaultLocations": "Tokyo", "defaultFormat": "list"})
        assert fields(view)["outputFormat"]["defaultValue"] == "list", view
        done = port.act(session, action(view, "Convert Time"), time="noon", locations="", outputFormat="list")
        assert said(done) == ["Times converted and copied"] and described(done, "Result") == "• 4:00 PM Tokyo", done
        port.effects["host.clipboard.write"] = Exception("clipboard is busy")
        done = port.act(session, action(done, "Convert Time"), time="noon", locations="", outputFormat="list")
        assert "clipboard is busy" in said(done)[0] and described(done, "Result") == "• 4:00 PM Tokyo", done


# Unix Timestamp Converter

def test_timestamps_become_dates(data):
    with app("unix-timestamp-converter", data, COPY) as port:
        session, view = port.open("convert-timestamp")
        values = {"country": "new_york", "format": "us_format"}
        done = port.act(session, action(view, "Convert and Copy"), unixTime="1746277353", **values)
        assert described(done, "Converted Time") == "USA (New York) (EDT): Sat, 05/03/2025, 09:02:33 AM", done
        assert sent(port, "host.clipboard.write") == [{"text": "Sat, 05/03/2025, 09:02:33 AM"}]
        assert fields(done)["country"]["defaultValue"] == "new_york", done
        done = port.act(session, action(done, "Convert and Copy"), unixTime="1746277353", country="thailand", format="iso_format")
        assert described(done, "Converted Time") == "Thailand (UTC): 2025-05-03T13:02:33.000Z", done
        done = port.act(session, action(done, "Convert and Copy"), unixTime="много", **values)
        assert fields(done)["unixTime"]["error"] and len(port.calls) == 2, done


def test_dates_become_timestamps(data):
    with app("unix-timestamp-converter", data, COPY) as port:
        session, view = port.open("generate-timestamp")
        form = fields(view)
        shown = {name: form[name]["defaultValue"] for name in ["year", "month", "day", "hour", "minute", "second"]}
        assert shown == {"year": "2026", "month": "12", "day": "24", "hour": "19", "minute": "0", "second": "0"}, shown
        done = port.act(session, action(view, "Convert and Copy"), country="japan", **shown)
        assert sent(port, "host.clipboard.write") == [{"text": "1798106400"}], port.calls
        assert described(done, "Result") == "Japan 2026/12/24 19:00:00 (JST) is 1798106400", done
        done = port.act(session, action(done, "Convert and Copy"), country="korea", **{**shown, "month": "2", "day": "30"})
        assert fields(done)["day"]["error"] and fields(done)["month"]["defaultValue"] == "2", done
        done = port.act(session, action(done, "Convert and Copy"), country="korea", **{**shown, "hour": "24"})
        assert fields(done)["hour"]["error"] == "Enter a number from 0 to 23" and len(port.calls) == 1, done


# Time Teller

def test_periods_are_read_without_ai(data):
    with app("time-teller", data, COPY) as port:
        session, view = port.open("index")
        assert titles(view, "List.EmptyView") == ["Enter a date or a period"], view
        view = port.search(session, "last week")
        assert titles(view) == ["2026-12-13T19:00:00Z", "2026-12-20T19:00:00Z", "604800000", "604800", "10080", "168", "7"], view
        assert items(view)[0]["subtitle"] == "Mon, 14 Dec 2026, 00:00:00", view
        port.act(session, action(view, "Copy", items(view)[5]))
        assert sent(port, "host.clipboard.write") == [{"text": "168"}]
        assert titles(port.search(session, "in 90 minutes"))[5] == "1.5"


def test_other_phrases_go_to_ai_only_on_request(data):
    reply = {"host.ai.ask": Exception("AI is not set up")}
    with app("time-teller", data, reply) as port:
        session, _ = port.open("index")
        view = port.search(session, "the week after Наурыз")
        assert titles(view) == ["Ask AI about “the week after Наурыз”"] and not port.calls, view
        ask = action(view, "Ask AI")
        port.act(session, ask, error="AI is not set up")
        port.effects["host.ai.ask"] = "I have no idea"
        port.act(session, ask, error="did not find a date")
        port.effects["host.ai.ask"] = "startDate: 2027-03-23T00:00:00Z, endDate: 2027-03-30T00:00:00Z"
        view = port.act(session, ask)
        assert titles(view)[-1] == "7" and "Answered by AI" in said(view)[0], view
        prompt = sent(port, "host.ai.ask")[-1]["prompt"]
        assert "the week after Наурыз" in prompt and "2026-12-24T15:00:00+05:00" in prompt, prompt


# Time Logger

def test_epics_are_logged_in_the_calendar(data):
    with app("time-logger", data, {"host.shell.open": True, **YES}) as port:
        session, view = port.open("gcalTimeLogger")
        assert titles(view, "List.EmptyView") == ["No epics yet"], view
        form = port.act(session, action(view, "Create Epic"))
        form = port.act(session, action(form, "Create Epic"), name=" ", description="d")
        assert fields(form)["name"]["error"] == "Enter a name", form
        view = port.act(session, action(form, "Create Epic"), name="ABC-1 & Ко", description="Login")
        assert said(view) == ["Epic created"], view
        view = port.search(session, "Beta / second one")
        view = port.act(session, action(view, "Create Epic from Search"))
        assert titles(view) == ["Beta"] and row(view, "Beta")["subtitle"] == "second one", view
        port.act(session, action(view, "Create Epic from Search"), error="already an epic with this name")
        view = port.search(session, "")
        assert titles(view) == ["ABC-1 & Ко", "Beta"], view
        view = port.act(session, action(view, "Start Working", row(view, "Beta")))
        assert titles(view) == ["Beta", "ABC-1 & Ко"], "the active epic is first"
        assert row(view, "Beta")["accessories"] == [{"text": "Working since 15:00"}], view
        form = port.act(session, action(view, "Edit Epic", row(view, "Beta")))
        view = port.act(session, action(form, "Save Changes"), name="Гамма", description="")
        assert row(view, "Гамма")["accessories"], "the running time follows the new name"
        port.dispose(session)
    with app("time-logger", data, {"host.shell.open": False}, clock="2026-12-24T11:31:30Z Asia/Almaty") as port:
        session, view = port.open("gcalTimeLogger")
        port.act(session, action(view, "Finish Working"), error="could not open the URL")
        assert len(stored(data, "time-logger")["working"]) == 1, "the time is not lost"
        port.effects["host.shell.open"] = True
        view = port.act(session, action(view, "Finish Working"))
        assert said(view) == ["You worked for 91 minutes"], view
        opened = urlsplit(sent(port, "host.shell.open")[-1]["target"])
        assert opened.netloc == "www.google.com" and parse_qs(opened.query) == {
            "action": ["TEMPLATE"], "text": ["Гамма"], "dates": ["20261224T100000Z/20261224T113130Z"]}, opened
        assert stored(data, "time-logger")["working"] == [], view


def test_discarding_and_deleting_ask_first(data):
    epics = [{"name": n, "addedTimestamp": i, "extra": i} for i, n in enumerate(["A", "B"])]
    write_store(data, "time-logger", json.dumps({"epics": epics, "working": [{"name": "A", "workStartedTimestamp": 0}]}))
    with app("time-logger", data, NO) as port:
        session, view = port.open("gcalTimeLogger", preferences={"bringActiveEpicToTop": False, "epicSortMethod": "nameDesc"})
        assert titles(view) == ["B", "A"], view
        before = stored(data, "time-logger")
        for title, item in [("Start Working", "B"), ("Discard Time", "A"), ("Delete Epic", "B")]:
            assert port.act(session, action(view, title, row(view, item)))["mode"] == "unchanged"
            assert stored(data, "time-logger") == before and len(port.calls) == 1, title
            port.calls.clear()
        port.effects.update(YES)
        view = port.act(session, action(view, "Start Working", row(view, "B")))
        assert stored(data, "time-logger")["working"][0]["name"] == "B", view
        view = port.act(session, action(view, "Discard Time", row(view, "B")))
        view = port.act(session, action(view, "Delete Epic", row(view, "B")))
        assert stored(data, "time-logger") == {"epics": [{**epics[0], "description": "", "lastUsedTimestamp": 0}], "working": []}


def test_a_broken_calendar_template_is_explained(data):
    work = {"epics": [{"name": "A"}], "working": [{"name": "A", "workStartedTimestamp": 0}]}
    write_store(data, "time-logger", json.dumps(work))
    with app("time-logger", data) as port:
        session, view = port.open("gcalTimeLogger", preferences={"templateEventUrl": "calendar"})
        port.act(session, action(view, "Finish Working"), error="template event in the settings")


# Sun and Moon Times

CITY = {"geoname_id": "1526384", "name": "Almaty", "country_code": "KZ", "cou_name_en": "Kazakhstan",
        "coordinates": {"lon": 76.92861, "lat": 43.25}, "timezone": "Asia/Almaty"}
TROMSO = {**CITY, "geoname_id": "3133895", "name": "Tromsø", "country_code": "NO", "cou_name_en": "Norway",
          "coordinates": {"lon": 18.96, "lat": 69.65}, "timezone": "Europe/Oslo"}


def facts(view, title):
    item = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return {n["props"]["title"]: n["props"].get("text") for n in nodes(item) if n["type"].endswith(".Label")}


def test_city_times_and_favorites(data):
    def service(method, host, path, query, headers, body):
        assert host == "public.opendatasoft.com" and path.endswith("-1000/records"), path
        return 200, {"results": [CITY, TROMSO, {**CITY, "coordinates": None}]}

    with web(service) as (origin, seen), app("sun-moon-times", data, {"host.shell.open": True, **YES}, origin) as port:
        session, view = port.open("index")
        assert titles(view, "List.EmptyView") == ["No favorite cities yet"] and not seen, view
        view = port.search(session, 'Алм"')
        assert parse_qs(seen[0][3])["where"] == ['name like "Алм*" or alternate_names like "Алм*"'], seen
        assert titles(view) == ["Almaty", "Tromsø"], view
        day = facts(view, "Almaty")
        assert day["Date"] == "Thursday, 24 December 2026" and day["Coordinates"] == "N 43.25, E 76.93", day
        assert (day["☀️ Sunrise"], day["Sunset"], day["Moon Phase"]) == ("07:22", "16:21", "🌕 Full Moon"), day
        assert facts(view, "Tromsø")["Sunset"] == "Down all day", view
        port.act(session, action(view, "Open on timeanddate.com", row(view, "Almaty")))
        assert sent(port, "host.shell.open")[0]["target"] == "https://www.timeanddate.com/sun/kazakstan/almaty"
        view = port.act(session, action(view, "Add to Favorites", row(view, "Almaty")))
        view = port.act(session, action(view, "Add to Favorites", row(view, "Tromsø")))
        assert action(view, "Remove from Favorites", row(view, "Tromsø")) and len(seen) == 1, view
        port.dispose(session)
        session, view = port.open("index")
        view = port.act(session, action(view, "Move Favorite Up", row(view, "Tromsø")))
        assert titles(view) == ["Tromsø", "Almaty"], view
        view = port.act(session, dropdown(view)["actionId"], value="2026-12-30")
        assert facts(view, "Almaty")["Date"] == "Wednesday, 30 December 2026", view
        form = port.act(session, dropdown(view)["actionId"], value="choose")
        form = port.act(session, action(form, "Show This Date"), date="2026-13-01")
        assert fields(form)["date"]["error"], form
        view = port.act(session, action(form, "Show This Date"), date="2027-06-20")
        assert facts(view, "Tromsø")["☀️ Sunrise"] == "Up all day", view
        assert dropdown(view)["value"] == "2027-06-20", view
        remove = action(view, "Remove from Favorites", row(view, "Tromsø"))
        port.effects.update(NO)
        assert port.act(session, remove)["mode"] == "unchanged"
        port.effects.update(YES)
        assert titles(port.act(session, remove)) == ["Almaty"]


def test_city_search_recovers_from_failures(data):
    answers = [(500, {}), (429, {}), (404, {}), (200, "<html>"), (200, {}), (200, {"results": []}), (200, {"results": [CITY]})]
    expected = ["HTTP 500", "rate limiting", "could not find", "invalid JSON", "unknown form", "English name"]
    pending = iter(answers)
    with web(lambda *_: next(pending)) as (origin, _), app("sun-moon-times", data, origin=origin) as port:
        session, _ = port.open("index")
        view = port.search(session, "Almaty")
        for text in expected:
            assert text in items(view, "List.EmptyView")[0]["description"], (text, view)
            view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Almaty"], view
    with app("sun-moon-times", data) as port:
        session, _ = port.open("index")
        view = port.search(session, "Almaty")
        assert "Could not reach" in items(view, "List.EmptyView")[0]["description"], view


# NumPad Keyboard

def press(port, session, view, *keys):
    for key in keys:
        item = next(i for i in items(view, "Grid.Item") if i["id"] == key)
        view = port.act(session, action(view, "Push", item))
    return view


def test_numpad_builds_and_pastes_a_value(data):
    with app("numpad", data, PASTE) as port:
        session, view = port.open("index")
        keys = [i["id"] for i in items(view, "Grid.Item")]
        assert keys == [*"789=*/", "save", *"456.-+", "unSave", *"1230", "undo", "clean", "finish"], keys
        port.act(session, action(view, "Paste"), error="Enter a value first")
        view = press(port, session, view, "1", "2", "*", "3", "undo", "4")
        assert titles(view, "Grid.Section") == ["12*4"], view
        view = press(port, session, view, "save")
        assert said(view) == ["Saved 12*4"], view
        view = press(port, session, view, "finish")
        assert sent(port, "host.clipboard.write") == sent(port, "host.clipboard.pasteText") == [{"text": "12*4"}]
        assert titles(view, "Grid.Section") == ["Nothing entered yet"], view
        view = press(port, session, view, "7")
        view = port.act(session, action(view, "Copy Text"))
        assert sent(port, "host.clipboard.write")[-1] == {"text": "7"} and len(sent(port, "host.clipboard.pasteText")) == 1
        view = press(port, session, view, "7")
        port.effects["host.clipboard.pasteText"] = Exception("no window")
        port.act(session, action(view, "Paste"), error="no window")
        assert titles(port.act(session, action(view, "Undo")), "Grid.Section") == ["Nothing entered yet"], "the value was kept"


def test_numpad_favorites(data):
    write_store(data, "numpad", json.dumps({"saves": ["42", "7+8"]}))
    with app("numpad", data, NO) as port:
        session, view = port.open("index")
        options = [n["props"]["title"] for n in view["root"]["props"]["searchBarAccessory"]["children"]]
        assert options == ["Nothing entered yet", "42", "7+8"], view
        view = port.act(session, dropdown(view)["actionId"], value="save:42")
        assert titles(view, "Grid.Section") == ["42"], view
        view = press(port, session, view, "unSave")
        assert stored(data, "numpad")["saves"] == ["7+8"] and said(view) == ["42 is no longer saved"], view
        port.act(session, action(view, "Delete All Saves"))
        assert stored(data, "numpad")["saves"] == ["7+8"]
        port.effects.update(YES)
        port.act(session, action(view, "Delete All Saves"))
        assert stored(data, "numpad")["saves"] == []


# VAT Calculator

def test_vat_list(data):
    with app("vat-calculator", data, PASTE) as port:
        session, view = port.open("vat")
        assert titles(view, "List.EmptyView") == ["Enter an amount"], view
        view = port.search(session, "3 * 100")
        assert titles(view) == ["Gross Value: 348.00", "VAT: 48.00", "Net Price: 258.62"], view
        port.act(session, action(view, "Copy to Clipboard", items(view)[1]))
        port.act(session, action(view, "Paste to Active App", items(view)[2]))
        assert port.calls == [("host.clipboard.write", {"text": "48.00"}), ("host.clipboard.pasteText", {"text": "258.62"})]
        view = port.search(session, "сто")
        assert titles(view, "List.EmptyView") == ["This is not a number or a calculation"], view


def test_quick_vat(data):
    with app("vat-calculator", data, PASTE) as port:
        _, reply = port.open("noview", arguments={"number": "1.234,50"})
        assert reply["mode"] == "no-view" and port.calls == [("host.clipboard.write", {"text": "1432.02"})], port.calls
        port.open("noviewnet", arguments={"number": "119"}, preferences={"vat": "19%", "autopaste": True})
        assert port.calls[1:] == [("host.clipboard.pasteText", {"text": "100.00"})], port.calls
        port.open("noview", arguments={"number": "1/0"}, error="not a usable amount")
        port.open("noviewnet", arguments={"number": "abc"}, error="not a number")
        port.open("noview", arguments={"number": "1"}, preferences={"vat": "x"}, error="VAT percentage in the settings")
        assert len(port.calls) == 2, port.calls


def test_a_wrong_vat_rate_leads_to_the_settings(data):
    with app("vat-calculator", data, SETTINGS) as port:
        session, view = port.open("vat", preferences={"vat": "-100"})
        assert "from 0 to 1000" in view["root"]["props"]["markdown"], view
        port.act(session, action(view, "Open Settings"))
        assert sent(port, "host.settings.open")


# Metronome

def heard(data, count):
    """What the test build noted instead of playing, once there are `count` lines."""
    path = data / "sounds.txt"
    for _ in range(100):
        lines = path.read_text(encoding="utf-8").splitlines() if path.exists() else []
        if len(lines) >= count:
            break
        time.sleep(0.05)
    return lines


def clicks(view):
    return int(re.search(r"\*\*(\d+)\*\* click", view["root"]["props"]["markdown"])[1])


def test_metronome_plays_and_pauses(data):
    size = 44 + 2 * (119 * 11025 + 661)
    with app("metronome", data) as port:
        before = time.time()
        session, view = port.open("index", arguments={"bpm": "120", "group": "4"})
        after = time.time()
        assert "# 120 BPM" in view["root"]["props"]["markdown"], view
        lines = heard(data, 1)
        assert lines == [f"play {size}"], lines
        time.sleep(1.1)
        least = int((time.time() - after) * 2) + 1
        view = port.refresh(session)
        most = int((time.time() - before) * 2) + 1
        assert 3 <= least <= clicks(view) <= most, (least, most, view)
        dots = ["○"] * 4
        dots[(clicks(view) - 1) % 4] = "●"
        assert " ".join(dots) in view["root"]["props"]["markdown"], view
        view = port.act(session, action(view, "Pause"))
        assert "Paused" in view["root"]["props"]["markdown"], view
        assert heard(data, 2)[1:] == ["stop"], heard(data, 2)
        view = port.refresh(session)
        assert view["mode"] == "unchanged", view
        view = port.act(session, "play")
        assert clicks(view) < 3, "counting starts again"
        assert [line.split()[0] for line in heard(data, 3)] == ["play", "stop", "play"], heard(data, 3)
        port.dispose(session)
        assert heard(data, 4)[3:] == ["stop"], heard(data, 4)
        for _ in range(100):
            left = list((data / "store").glob("metronome-*"))
            if not left:
                break
            time.sleep(0.05)
        assert not left, "sound files are removed"

def test_only_one_metronome_sounds(data):
    with app("metronome", data) as port:
        first, _ = port.open("index", arguments={"bpm": "60"})
        heard(data, 1)
        second, view = port.open("index", arguments={"bpm": "61.5"})
        assert "# 61.5 BPM" in view["root"]["props"]["markdown"], view
        assert [line.split()[0] for line in heard(data, 2)] == ["play", "play"], "the second replaces the first"
        assert "Paused" in port.refresh(first)["root"]["props"]["markdown"]
        port.dispose(first)
        assert len(heard(data, 3)) == 2, "closing the silent one does not stop the other"
        port.dispose(second)
        assert heard(data, 3)[2:] == ["stop"]


def test_metronome_explains_problems(data):
    (data / "sounds.txt").mkdir(parents=True)
    with app("metronome", data) as port:
        for values in [{"bpm": "fast"}, {"bpm": "0"}, {"bpm": "500"}]:
            port.open("index", arguments=values, error="number from 1 to 499")
        port.open("index", arguments={"bpm": "90", "group": "1.5"}, error="whole number")
        session, _ = port.open("index", arguments={"bpm": "90"})
        for _ in range(50):
            time.sleep(0.1)
            view = port.refresh(session)
            if view["mode"] == "view" and "Stopped" in view["root"]["props"]["markdown"]:
                break
        assert "**Stopped.**" in view["root"]["props"]["markdown"], view
        assert action(view, "Play")


if __name__ == "__main__":
    run(globals())
