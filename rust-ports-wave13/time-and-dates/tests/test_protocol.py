"""Protocol tests for the time-and-dates lane. Run through tools/verify.py.

No test depends on today: the fixture build reads the time and the zone from a file.
"""
from contextlib import contextmanager
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
NEW_YEAR = "2026-12-31T19:30:00Z Asia/Almaty"  # 00:30 on 1 January 2027 there
MENU = {
    "host.tray.set": True, "host.tray.remove": True,
    "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
    "host.background.release": lambda p: {"retained": False, "key": p["key"]},
}
YES, NO = {"host.dialog.confirm": {"response": 1}}, {"host.dialog.confirm": {"response": 0}}


@contextmanager
def app(slug, data, effects=None, origin="http://127.0.0.1:9", clock=NEW_YEAR):
    """The extension with a fixed clock. Without a server every request fails at once."""
    data.mkdir(parents=True, exist_ok=True)
    set_clock(data, clock)
    env = {"TEZBAR_PORT_CLOCK": str(data / "clock.txt")}
    with Port(BINS, LANE, slug, data / "store", effects, origin, env) as port:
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


def tags(item):
    return [a.get("text") or a["tag"]["value"] for a in item["accessories"]]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if n["props"].get("id")}


def last_menu(port):
    return next(params for method, params in reversed(port.calls) if method == "host.tray.set")


def menu_titles(port):
    return [i["title"] for i in last_menu(port)["items"] if i.get("kind") != "separator"]


def click(port, title):
    entry = next(i for i in last_menu(port)["items"] if i["title"].startswith(title))
    assert "commandName" not in entry and "kind" not in entry, entry
    return port.request("background.event", resourceId=last_menu(port)["resourceId"], actionId=entry["id"])


def refuses_corrupt_store(slug, command, name, data, menu):
    """Neither opening the command nor its menu may write to a file it cannot read."""
    for number, text in enumerate(['{"buddies": [{"id"', '[]', '{"buddies": 5, "cities": 5, "items": 5, "pinned": 5}']):
        folder = data / str(number)
        path = write_store(folder, name, text)
        with app(slug, folder, MENU) as port:
            session, view = port.open(command)
            assert "could not be loaded" in view["root"]["props"]["markdown"], view
            port.act(session, action(view, "Refresh"))
            if menu:
                port.open(menu)
                assert any("could not be loaded" in title for title in menu_titles(port)), menu_titles(port)
        assert path.read_text(encoding="utf-8") == text


# Timezone Buddy

def add_buddy(port, session, view, name, zone, handle=""):
    form = port.act(session, action(view, "Add Buddy"))
    assert form["root"]["type"] == "Form", form
    return port.act(session, action(form, "Add Buddy"), name=name, timezone=zone, twitter_handle=handle)


def test_buddies_are_added_shown_and_survive_a_restart(data):
    with app("timezone-buddy", data) as port:
        session, view = port.open("timezone-buddy")
        assert items(view, "List.EmptyView")[0]["title"] == "No buddies yet", view
        view = add_buddy(port, session, view, "Айгерим 😀", "kolkata")
        view = add_buddy(port, session, view, "Kai", "Pacific/Honolulu", "@kai o")
        port.dispose(session)
    with app("timezone-buddy", data) as port:
        _, view = port.open("timezone-buddy")
        assert titles(view, "List.Section") == ["Your time: 00:30"], view
        assert titles(view) == ["Айгерим 😀", "Kai"], view
        first, second = items(view)
        # Half an hour less than in Almaty, and still last year's Thursday in Honolulu.
        assert first["subtitle"].startswith("30 min ahead"), first
        assert tags(first) == ["Asia/Kolkata", "01:00"], first
        assert second["subtitle"].startswith("15 h behind"), second
        assert tags(second) == ["Pacific/Honolulu", "09:30 Thu"], second
        assert second["icon"]["source"] == "https://unavatar.io/twitter/kai%20o", second


def test_buddy_form_keeps_problems_on_screen(data):
    with app("timezone-buddy", data) as port:
        session, view = port.open("timezone-buddy")
        form = port.act(session, action(view, "Add Buddy"))
        assert fields(form)["timezone"]["defaultValue"] == "Asia/Almaty", form
        form = port.act(session, action(form, "Add Buddy"), name=" ", timezone="Mars")
        assert fields(form)["name"]["error"] == "Enter a name", form
        assert "Unknown time zone" in fields(form)["timezone"]["error"], form
        assert not (data / "store/timezone-buddy").exists()
        view = port.act(session, form["root"]["props"]["backActionId"])
        assert view["root"]["type"] == "List", view


def test_buddies_edit_move_sort_and_delete(data):
    answers = [{"response": 0}, {"response": 1}]
    effects = {"host.dialog.confirm": lambda _: answers.pop(0)}
    with app("timezone-buddy", data, effects) as port:
        session, view = port.open("timezone-buddy")
        for name, zone in [("Cat", "Asia/Tokyo"), ("Ann", "Europe/London"), ("Bob", "America/New_York")]:
            view = add_buddy(port, session, view, name, zone)
        form = port.act(session, action(view, "Edit Buddy", row(view, "Cat")))
        assert fields(form)["name"]["defaultValue"] == "Cat", form
        view = port.act(session, action(form, "Update Buddy"), name="Cleo", timezone="Asia/Tokyo")
        assert titles(view) == ["Cleo", "Ann", "Bob"], view
        view = port.act(session, action(view, "Move Down", row(view, "Cleo")))
        assert titles(view) == ["Ann", "Cleo", "Bob"], view
        view = port.act(session, action(view, "Move Up", row(view, "Bob")))
        assert titles(view) == ["Ann", "Bob", "Cleo"], view
        view = port.act(session, action(view, "Sort by Local Time"))
        assert titles(view) == ["Bob", "Ann", "Cleo"], view
        view = port.act(session, action(view, "Sort by Name"))
        assert titles(view) == ["Ann", "Bob", "Cleo"], view
        remove = action(view, "Delete Buddy", row(view, "Bob"))
        assert port.act(session, remove)["mode"] == "unchanged"
        assert len(stored(data, "timezone-buddy")["buddies"]) == 3
        view = port.act(session, remove)
        assert titles(view) == ["Ann", "Cleo"], view
        assert len(port.calls) == 2, port.calls


def test_buddies_shift_time_across_midnight(data):
    with app("timezone-buddy", data, clock="2026-03-08T06:30:00Z Europe/London") as port:
        session, view = port.open("timezone-buddy")
        view = add_buddy(port, session, view, "Bob", "America/New_York")
        assert tags(items(view)[0])[1] == "01:30", view
        view = port.act(session, action(view, "Add 1 Hour"))
        # New York skips the hour from two to three that night.
        assert tags(items(view)[0])[1] == "03:30", view
        assert titles(view, "List.Section") == ["Your time: 07:30 (+1 hr)"], view
        view = port.act(session, action(view, "Back to the Current Time"))
        for _ in range(2):
            view = port.act(session, action(view, "Subtract 1 Hour"))
        assert tags(items(view)[0])[1] == "23:30 Sat", view


def test_buddies_import_copy_and_add_many(data):
    with app("timezone-buddy", data, {"host.clipboard.write": True}) as port:
        session, view = port.open("timezone-buddy")
        form = port.act(session, action(view, "Import Buddies"))
        form = port.act(session, action(form, "Import Buddies"), list="Ann, Nowhere/Land")
        assert "Line 1" in fields(form)["list"]["error"], form
        text = '"Lee, Sam", London, samlee\nAnn\tAsia/Tokyo'
        view = port.act(session, action(form, "Import Buddies"), list=text)
        assert titles(view) == ["Lee, Sam", "Ann"], view
        port.act(session, action(view, "Copy All Buddies"))
        assert port.calls == [("host.clipboard.write",
                               {"text": '"Lee, Sam", Europe/London, samlee\nAnn, Asia/Tokyo'})], port.calls
        form = port.act(session, action(view, "Add Multiple Buddies"))
        assert "name_2" in fields(form) and "name_3" not in fields(form), form
        form = port.act(session, action(form, "Add Row"))
        assert "name_3" in fields(form), form
        form = port.act(session, action(form, "Add Buddies"), name_0="")
        assert "at least one" in fields(form)["name_0"]["error"], form
        view = port.act(session, action(form, "Add Buddies"), name_0="ANN", tz_0="Asia/Tokyo",
                        name_3="Bob", tz_3="Paris", handle_3="@bob")
        assert titles(view) == ["Lee, Sam", "Ann", "Bob"], view
        assert "Added 1 buddy, skipped 1" in view["effects"][0]["title"], view


def test_buddy_times_refresh_once_a_minute_but_never_in_a_form(data):
    with app("timezone-buddy", data) as port:
        session, view = port.open("timezone-buddy")
        view = add_buddy(port, session, view, "Bob", "UTC")
        set_clock(data, "2026-12-31T19:30:59Z Asia/Almaty")
        assert port.refresh(session)["mode"] == "unchanged"
        set_clock(data, "2026-12-31T19:31:00Z Asia/Almaty")
        view = port.refresh(session)
        assert tags(items(view)[0])[1] == "19:31 Thu", view
        port.act(session, action(view, "Add Buddy"))
        set_clock(data, "2026-12-31T19:40:00Z Asia/Almaty")
        assert port.refresh(session)["mode"] == "unchanged"


def test_buddy_menu_follows_changes_and_restarts(data):
    with app("timezone-buddy", data, MENU) as port:
        _, reply = port.open("timezone-buddy-menubar")
        assert reply["mode"] == "no-view", reply
        assert "No buddies yet" in menu_titles(port), menu_titles(port)
        session, view = port.open("timezone-buddy")
        add_buddy(port, session, view, "Bob", "Asia/Tokyo")
        entry = last_menu(port)["items"][0]
        assert (entry["title"], entry["commandName"]) == ("Bob 04:30", "timezone-buddy"), entry
        lease = next(p for m, p in port.calls if m == "host.background.retain")
        assert lease["durable"] is True and lease["key"] == "timezone-buddy-menubar", lease
    with app("timezone-buddy", data, MENU, clock="2027-01-01T00:00:00Z UTC") as port:
        port.request("background.activate", key=lease["key"], data=lease["data"])
        assert menu_titles(port)[0] == "Bob 09:00", menu_titles(port)
        click(port, "Remove This Item")
        assert [m for m, _ in port.calls[-2:]] == ["host.background.release", "host.tray.remove"], port.calls
        port.request("background.activate", key="other", data={}, error="Unknown background task")


def test_menu_reports_a_refusal(data):
    effects = dict(MENU, **{"host.background.retain": {"retained": False}})
    with app("timezone-buddy", data, effects) as port:
        port.open("timezone-buddy-menubar", error="could not keep the menu bar item")
        assert port.calls[-1][0] == "host.tray.remove", port.calls


def test_buddies_corrupt_store_is_kept(data):
    refuses_corrupt_store("timezone-buddy", "timezone-buddy", "timezone-buddy", data, "timezone-buddy-menubar")


# Team Time

ZONES = "#c\nDE\t+5230+01322\tEurope/Berlin\tmost\nIN\t+2232+08822\tAsia/Kolkata\nKZ\t+4315+07657\tAsia/Almaty\n"
COUNTRIES = "#c\nDE\tGermany\nIN\tIndia\nKZ\tKazakhstan\n"
HAMBURG = {"results": [{"name": "Hamburg", "admin1": "Hamburg", "country": "Germany", "country_code": "DE",
                        "timezone": "Europe/Berlin", "feature_code": "PPLA"}]}


def places(search=lambda query: (200, {})):
    def routes(_method, host, path, query, *_):
        if host == "data.iana.org":
            return 200, ZONES if path.endswith("zone.tab") else COUNTRIES
        assert (host, path) == ("geocoding-api.open-meteo.com", "/v1/search"), (host, path)
        return search(parse_qs(query)["name"][0])
    return routes


def add_city(port, session, text):
    view = port.search(session, text)
    return port.act(session, next(a["id"] for a in view["actions"] if a["title"].startswith("Add ")))


def test_cities_are_searched_added_and_removed(data):
    with web(places(lambda query: (200, HAMBURG if query == "hambu" else {}))) as (origin, seen):
        with app("team-time", data, YES, origin) as port:
            session, view = port.open("manageTimeZones", preferences={"timeFormat": "24h"})
            assert titles(view) == ["Almaty, Kazakhstan", "Berlin, Germany", "Kolkata, India"], view
            assert row(view, "Berlin, Germany")["subtitle"] == "20:30 Thu", view
            view = port.search(session, "germ")
            assert titles(view) == ["Berlin, Germany"], view
            view = add_city(port, session, "hambu")
            assert titles(view)[0] == "Hamburg, Hamburg, Germany", view
            view = add_city(port, session, "hambu")
            assert "already" in view["effects"][0]["title"], view
            assert len(stored(data, "team-time")["cities"]) == 1
            view = add_city(port, session, "kolk")
            view = port.search(session, "")
            dropdown = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
            view = port.act(session, dropdown, value="saved")
            assert titles(view) == ["Hamburg, Hamburg, Germany", "Kolkata, India"], view
            view = port.act(session, action(view, "Move Down"))
            assert titles(view) == ["Kolkata, India", "Hamburg, Hamburg, Germany"], view
            view = port.act(session, action(view, "Remove City", row(view, "Kolkata, India")))
            assert titles(view) == ["Hamburg, Hamburg, Germany"], view
        # The zone lists are fetched once and then kept.
        assert sum(call[1] == "data.iana.org" for call in seen) == 2, seen


def test_city_removal_can_be_declined(data):
    write_store(data, "team-time", json.dumps({"cities": [{"id": "1", "city": "X", "timeZone": "UTC", "note": 7}]}))
    with app("team-time", data, NO) as port:
        session, view = port.open("manageTimeZones")
        assert port.act(session, action(view, "Remove City"))["mode"] == "unchanged"
        port.act(session, action(view, "Refresh"))
    assert stored(data, "team-time")["cities"] == [{"id": "1", "city": "X", "timeZone": "UTC", "note": 7}]


def test_city_search_recovers_after_failure(data):
    answers = [(503, "down"), (200, "not json"), (429, ""), (200, HAMBURG)]
    with web(places(lambda _: answers.pop(0))) as (origin, _):
        with app("team-time", data, {}, origin) as port:
            session, _ = port.open("manageTimeZones")
            view = port.search(session, "Hambu")
            for reason in ["HTTP 503", "invalid JSON", "rate limiting"]:
                failed = row(view, "Searching for more cities failed")
                assert reason in failed["subtitle"], failed
                view = port.act(session, action(view, "Refresh", failed))
            assert titles(view) == ["Hamburg, Hamburg, Germany"], view


def test_cities_work_without_a_network(data):
    with app("team-time", data) as port:
        session, view = port.open("manageTimeZones")
        assert len(items(view)) == 100, len(items(view))
        view = port.search(session, "k")
        assert "Karachi" in titles(view), titles(view)


TEAM = {"cities": [
    {"id": "1", "city": "London", "country": "United Kingdom", "isoCode": "GB", "timeZone": "Europe/London"},
    {"id": "2", "city": "Lisbon", "country": "Portugal", "isoCode": "PT", "timeZone": "Europe/Lisbon"},
    {"id": "3", "city": "Mumbai", "country": "India", "isoCode": "IN", "timeZone": "Asia/Kolkata"},
]}
GB, PT, IN = "\U0001F1EC\U0001F1E7", "\U0001F1F5\U0001F1F9", "\U0001F1EE\U0001F1F3"


def test_team_overview_lists_groups(data):
    with app("team-time", data) as port:
        _, reply = port.open("teamTimeOverview")
        assert "No cities yet" in reply["message"], reply
        write_store(data, "team-time", json.dumps(TEAM))
        _, reply = port.open("teamTimeOverview")
        assert reply["message"] == f"{GB} {PT} 7:30 PM Thu   {IN} 1:00 AM", reply
        _, reply = port.open("teamTimeOverview", preferences={"timeFormat": "24h"})
        assert reply["message"] == f"{GB} {PT} 19:30 Thu   {IN} 01:00", reply


def test_labels_are_saved_and_reset(data):
    write_store(data, "team-time", json.dumps(TEAM))
    with app("team-time", data, YES) as port:
        session, form = port.open("editTimeZoneLabel", preferences={"timeFormat": "24h"})
        assert fields(form)["label-0"]["title"] == "19:30 Thu London / Lisbon", form
        assert fields(form)["label-1"]["defaultValue"] == IN, form
        form = port.act(session, action(form, "Save Labels"), **{"label-0": "HQ ☕", "label-1": IN})
        assert fields(form)["label-0"]["defaultValue"] == "HQ ☕", form
        assert stored(data, "team-time")["labels"] == {'["Europe/Lisbon","Europe/London"]': "HQ ☕"}
        _, reply = port.open("teamTimeOverview", preferences={"timeFormat": "24h"})
        assert reply["message"] == f"HQ ☕ 19:30 Thu   {IN} 01:00", reply
        view = port.act(session, action(form, "Reset to Default"))
        form = port.act(session, action(view, "Edit Labels"))
        assert fields(form)["label-0"]["defaultValue"] == f"{GB} {PT}", form
        assert stored(data, "team-time")["cities"] == TEAM["cities"]


def test_labels_without_cities_lead_to_the_city_list(data):
    with app("team-time", data, {"host.window.launchCommand": {"status": "accepted"}}) as port:
        session, view = port.open("editTimeZoneLabel")
        port.act(session, action(view, "Manage Time Zones"))
        assert port.calls == [("host.window.launchCommand", {"commandName": "manageTimeZones"})], port.calls


def test_team_menu_chooses_the_title(data):
    write_store(data, "team-time", json.dumps(TEAM))
    effects = dict(MENU, **{"host.settings.open": {"ok": True}})
    with app("team-time", data, effects) as port:
        port.open("teamTimeMenuBar", preferences={"timeFormat": "24h"})
        assert last_menu(port)["title"] == f"{GB} {PT} 19:30 Thu", last_menu(port)
        click(port, IN)
        menu = last_menu(port)
        assert menu["title"] == f"{IN} 01:00", menu
        assert [i["checked"] for i in menu["items"] if "checked" in i] == [False, True], menu
        click(port, "Extension Settings")
        assert port.calls[-1] == ("host.settings.open", {"section": "extensions"}), port.calls
        # Changed settings reach the menu when any command runs.
        port.open("teamTimeOverview", preferences={"timeFormat": "12h", "menuBarTitleGroupCount": "2"})
        assert last_menu(port)["title"] == f"{IN} 1:00 AM {GB} {PT} 7:30 PM Thu", last_menu(port)
    with app("team-time", data, MENU) as port:
        port.request("background.activate", key="teamTimeMenuBar", data={"timeFormat": "24h"})
        assert last_menu(port)["title"] == f"{IN} 01:00", last_menu(port)


def test_team_corrupt_store_is_kept(data):
    refuses_corrupt_store("team-time", "manageTimeZones", "team-time", data / "a", "teamTimeMenuBar")
    refuses_corrupt_store("team-time", "editTimeZoneLabel", "team-time", data / "b", None)


# Upcoming Holidays

NAGER = [{"countryCode": "DE", "name": "Germany"}, {"countryCode": "KZ", "name": "Kazakhstan"}]


def holiday(date, name, **more):
    return {"date": date, "name": name, "localName": name, "global": True, **more}


def nager(answer=None):
    def routes(_method, host, path, *_):
        assert host == "date.nager.at", host
        if path == "/api/v3/AvailableCountries":
            return 200, NAGER
        year, code = path.removeprefix("/api/v3/PublicHolidays/").split("/")
        if answer:
            return answer(year, code)
        return 200, [holiday(f"{year}-01-01", "New Year"), holiday(f"{year}-03-08", "Women's Day", localName="Frauentag"),
                     holiday(f"{year}-12-31", "Eve", **{"global": False})]
    return routes


def detail(view, name):
    for node in (n for s in view["root"]["children"] for n in s["children"]):
        if node["props"]["title"] == name:
            return node["children"][0]["props"]["markdown"]
    raise AssertionError(name)


def test_holidays_load_pin_and_change_period(data):
    with web(nager()) as (origin, seen):
        with app("upcoming-holidays", data, {}, origin) as port:
            session, view = port.open("index")
            assert titles(view) == ["Germany", "Kazakhstan"], view
            assert "Press Enter" in detail(view, "Kazakhstan"), view
            view = port.act(session, action(view, "Show Holidays", row(view, "Kazakhstan")))
            text = detail(view, "Kazakhstan")
            # It is already 1 January 2027 in Almaty.
            assert "### New Year\n\nFriday, January 1 (today)" in text, text
            assert "### Women's Day\n\nMonday, March 8 (in 66 days)\n\n*Frauentag*" in text, text
            assert "Eve" not in text, text
            view = port.act(session, action(view, "Pin Country", row(view, "Kazakhstan")))
            assert titles(view, "List.Section") == ["Pinned Countries", "Countries"], view
            dropdown = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
            view = port.act(session, dropdown, value="this_year")
            assert "December 31 (in 364 days)\n\nOnly in some regions" in detail(view, "Kazakhstan"), view
        assert [call[2] for call in seen if "Public" in call[2]] in (
            [f"/api/v3/PublicHolidays/{a}/KZ", f"/api/v3/PublicHolidays/{b}/KZ"] for a, b in [(2027, 2028), (2028, 2027)]
        ), seen
        with app("upcoming-holidays", data, {}, origin) as port:
            session, view = port.open("index")
            assert titles(view) == ["Kazakhstan", "Germany"], view
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "this_year", view
            assert "New Year" in detail(view, "Kazakhstan"), view
            view = port.act(session, action(view, "Unpin Country"))
            assert titles(view, "List.Section") == ["Countries"], view
    assert stored(data, "holidays")["pinned"] == []


def test_holiday_countries_recover_after_failure(data):
    answers = [(503, "down"), (200, "not json"), (200, []), (200, NAGER)]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with app("upcoming-holidays", data, {}, origin) as port:
            session, view = port.open("index")
            for reason in ["HTTP 503", "invalid JSON", "no countries"]:
                assert reason in view["root"]["props"]["markdown"], view
                view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Germany", "Kazakhstan"], view


def test_one_countrys_failure_can_be_retried(data):
    failing = [True]
    answers = lambda year, code: (429, "") if failing[0] else (404, "") if code == "DE" else (200, [])
    with web(nager(answers)) as (origin, _):
        with app("upcoming-holidays", data, {}, origin) as port:
            session, view = port.open("index")
            view = port.act(session, action(view, "Show Holidays", row(view, "Germany")))
            assert "rate limiting" in detail(view, "Germany"), view
            failing[0] = False
            view = port.act(session, action(view, "Try Again", row(view, "Germany")))
            assert detail(view, "Germany") == "No public holidays in this period.", view


def test_holidays_corrupt_store_is_kept(data):
    refuses_corrupt_store("upcoming-holidays", "index", "holidays", data, None)


# Adhan Time

CITY = {"city": "Tromsø", "country": "Norway"}
TIMES = {"Fajr": "05:40", "Sunrise": "07:20", "Dhuhr": "12:00", "Asr": "14:20", "Sunset": "16:40",
         "Maghrib": "16:40", "Isha": "18:10 (+05)", "Imsak": "05:30", "Midnight": "00:01",
         "Firstthird": "21:34", "Lastthird": "02:27"}


def aladhan(zone="Asia/Almaty", times=TIMES):
    hijri = {"day": "22", "month": {"en": "Rajab"}, "year": "1448"}
    return {"code": 200, "data": {"timings": times, "date": {"hijri": hijri}, "meta": {"timezone": zone}}}


def test_prayer_times_are_listed_and_copied(data):
    with web(lambda *_: (200, aladhan())) as (origin, seen):
        effects = {"host.clipboard.write": True, "host.settings.open": {"ok": True}}
        with app("adhan-time", data, effects, origin, "2026-12-31T08:00:00Z Asia/Almaty") as port:
            session, view = port.open("adhan-search", preferences={**CITY, "hanfi": True})
            assert titles(view)[:5] == ["Dhuhr", "Asr", "Maghrib", "Isha", "Fajr"], view
            assert titles(view, "List.Section")[0] == "Tromsø · 22 Rajab 1448", view
            assert tags(items(view)[0]) == ["Time left: 1 h 20 min", "Current"], view
            assert (items(view)[1]["subtitle"], tags(items(view)[1])) == ("14:20", ["Next"]), view
            assert row(view, "Fajr")["subtitle"] == "05:40 (tomorrow)", view
            port.act(session, action(view, "Copy to Clipboard", row(view, "Asr")))
            port.act(session, action(view, "Change Preferences"))
            assert port.calls == [("host.clipboard.write", {"text": "Asr: 14:20"}),
                                  ("host.settings.open", {"section": "extensions"})], port.calls
            assert port.refresh(session)["mode"] == "unchanged"
            set_clock(data, "2026-12-31T09:20:00Z Asia/Almaty")
            view = port.refresh(session)
            assert tags(items(view)[0]) == ["Time left: 2 h 20 min", "Current"] and titles(view)[0] == "Asr", view
        # Three days in all: later openings and refreshes use the saved copy.
        assert sorted(call[2].rsplit("/", 1)[1] for call in seen) == ["01-01-2027", "30-12-2026", "31-12-2026"], seen
        assert parse_qs(seen[0][3]) == {"city": ["Tromsø"], "country": ["Norway"], "method": ["4"], "school": ["1"]}, seen


def test_prayer_times_use_the_citys_clock(data):
    # The computer is in New York on the evening of the 30th; in Tokyo it is the 31st.
    with web(lambda *_: (200, aladhan("Asia/Tokyo"))) as (origin, seen):
        with app("adhan-time", data, {}, origin, "2026-12-31T03:10:00Z America/New_York") as port:
            _, view = port.open("adhan-search", preferences={**CITY, "twelve_hours_system": True})
            assert (titles(view)[0], items(view)[0]["subtitle"]) == ("Dhuhr", "12:00 PM"), view
            assert tags(items(view)[0])[0] == "Time left: 2 h 10 min", view
        assert sorted(call[2].rsplit("/", 1)[1] for call in seen) == ["01-01-2027", "30-12-2026", "31-12-2026"], seen


def test_prayer_times_recover_after_failure(data):
    broken = {**TIMES, "Asr": "soon"}
    answers = [(503, "down"), (200, "not json"), (400, {"code": 400}), (429, ""), (200, aladhan(times=broken))]
    with web(lambda *_: answers.pop(0) if answers else (200, aladhan())) as (origin, _):
        with app("adhan-time", data, {"host.settings.open": True}, origin) as port:
            session, view = port.open("adhan-search", preferences=CITY)
            for reason in ["HTTP 503", "invalid JSON", "does not know Tromsø, Norway", "rate limiting", "unknown form"]:
                assert reason in view["root"]["props"]["markdown"], view
                action(view, "Open Settings")
                view = port.act(session, action(view, "Refresh"))
            assert len(items(view)) == 11, view


def test_prayer_times_ask_for_the_city(data):
    effects = dict(MENU, **{"host.settings.open": True})
    with app("adhan-time", data, effects) as port:
        session, view = port.open("adhan-search")
        assert "city and country" in view["root"]["props"]["markdown"], view
        port.act(session, action(view, "Open Settings"))
        assert port.calls == [("host.settings.open", {"section": "extensions"})], port.calls
        port.open("adhan", preferences=CITY)
        assert "Prayer times are not available" in menu_titles(port), menu_titles(port)


def test_prayer_menu_shows_the_next_prayer(data):
    with web(lambda *_: (200, aladhan())) as (origin, _):
        effects = dict(MENU, **{"host.clipboard.write": True})
        with app("adhan-time", data, effects, origin, "2026-12-31T08:00:00Z Asia/Almaty") as port:
            port.open("adhan", preferences={**CITY, "menu_bar_icon_only": False})
            menu = last_menu(port)
            assert menu["title"] == "Asr: 14:20" and "Asr: 14:20" in menu["tooltip"], menu
            entries = menu_titles(port)
            assert entries[:4] == ["Prayers", "Dhuhr: 12:00", "1 h 20 min until Asr", "Asr: 14:20"], entries
            assert "22 Rajab 1448" in entries, entries
            click(port, "1 h 20 min")
            assert port.calls[-1] == ("host.clipboard.write", {"text": "1 h 20 min until Asr"}), port.calls
            port.open("adhan", preferences={**CITY, "menu_bar_icon_only": True})
            assert last_menu(port)["title"] == "", last_menu(port)


def test_a_damaged_copy_of_prayer_times_is_ignored(data):
    path = write_store(data, "prayer-times", "{")
    with web(lambda *_: (200, aladhan())) as (origin, _):
        with app("adhan-time", data, {}, origin) as port:
            _, view = port.open("adhan-search", preferences=CITY)
            assert len(items(view)) == 11, view
    assert path.read_text(encoding="utf-8") == "{"


# Remember the Date

def create(port, name, date, **more):
    session, form = port.open("index")
    values = {"subtitle": "", "repeat": "none", "icon": "Calendar", "color": "", **more}
    return session, port.act(session, action(form, "Create Date"), name=name, date=date, **values)


def test_dates_are_saved_listed_and_survive_a_restart(data):
    with app("remember-the-date", data) as port:
        create(port, "Leap day", "2024-02-29", repeat="yearly", subtitle="Born 😀", icon="🎂", color="red")
        create(port, "Eve", "2026-12-31")
        _, view = create(port, "Новый год", "2026-12-31T19:00:00.000Z")
        assert view["effects"][0]["title"] == "Date saved", view
    with app("remember-the-date", data) as port:
        _, view = port.open("list", preferences={"showDate": True, "showCountdownByDay": True})
        assert titles(view, "List.Section") == ["Upcoming Dates", "Past Dates"], view
        assert titles(view) == ["Новый год", "Leap day", "Eve"], view
        assert tags(row(view, "Новый год")) == ["2027-01-01", "today"], view
        leap = row(view, "Leap day")
        assert tags(leap) == ["Yearly", "2027-02-28", "in 58 days"], leap
        assert leap["icon"] == {"source": "🎂", "tintColor": "#EF4444"} and leap["subtitle"] == "Born 😀", leap
        assert tags(row(view, "Eve")) == ["2026-12-31", "yesterday"], view
        _, view = port.open("list")
        assert tags(row(view, "Leap day")) == ["Yearly", "in 2 months"], view


def test_date_form_checks_its_fields(data):
    with app("remember-the-date", data) as port:
        _, form = create(port, "", "2026-02-29")
        assert fields(form)["name"]["error"] == "Enter a name", form
        assert "not a date" in fields(form)["date"]["error"], form
        _, form = create(port, "x" * 5000, "")
        assert fields(form)["date"]["error"] == "Enter a date" and "error" not in fields(form)["name"], form
    assert not (data / "store/dates").exists()


def test_dates_are_edited_and_removed(data):
    saved = {"items": [{"id": "a", "name": "Trip", "date": "2027-01-10", "colour": "kept"},
                       {"id": "b", "name": "Odd", "date": "soon"}], "other": 1}
    write_store(data, "dates", json.dumps(saved))
    answers = [{"response": 0}, {"response": 1}]
    with app("remember-the-date", data, {"host.dialog.confirm": lambda _: answers.pop(0)}) as port:
        session, view = port.open("list")
        assert titles(view, "List.Section") == ["Upcoming Dates", "Date Not Readable, Edit to Correct"], view
        form = port.act(session, action(view, "Edit Item", row(view, "Trip")))
        assert fields(form)["date"]["defaultValue"] == "2027-01-10" and form["root"]["props"]["backActionId"], form
        view = port.act(session, action(form, "Save Changes"), name="Long trip", date="2027-01-11", repeat="weekly",
                        subtitle="", icon="Star", color="blue")
        assert tags(row(view, "Long trip")) == ["Weekly", "in 10 days"], view
        remove = action(view, "Remove Item", row(view, "Odd"))
        assert port.act(session, remove)["mode"] == "unchanged"
        assert len(stored(data, "dates")["items"]) == 2
        view = port.act(session, remove)
        assert titles(view) == ["Long trip"], view
        assert len(port.calls) == 2, port.calls
    after = stored(data, "dates")
    assert after["other"] == 1 and after["items"][0]["colour"] == "kept", after


def test_up_next_names_the_next_date(data):
    with app("remember-the-date", data) as port:
        _, reply = port.open("up-next")
        assert reply["message"] == "No upcoming dates", reply
        create(port, "Grandmother's birthday", "1950-01-06", repeat="yearly")
        create(port, "Later", "2027-02-01")
        _, reply = port.open("up-next")
        assert reply["message"] == "Grandmother's b… in 5 days", reply


def test_dates_menu_follows_changes(data):
    with app("remember-the-date", data, MENU) as port:
        port.open("menu-bar")
        assert menu_titles(port)[:2] == ["No upcoming dates", "Create Date"], menu_titles(port)
        create(port, "Party", "2027-01-02", icon="🎉")
        menu = last_menu(port)
        assert menu["title"] == "Party tomorrow", menu
        assert (menu["items"][0]["title"], menu["items"][0]["commandName"]) == ("🎉 Party tomorrow", "list"), menu
        lease = next(p for m, p in port.calls if m == "host.background.retain")
    with app("remember-the-date", data, MENU, clock="2027-01-02T12:00:00Z Asia/Almaty") as port:
        port.request("background.activate", key=lease["key"], data=lease["data"])
        assert last_menu(port)["title"] == "Party today", last_menu(port)


def test_dates_corrupt_store_is_kept(data):
    refuses_corrupt_store("remember-the-date", "list", "dates", data, "menu-bar")


if __name__ == "__main__":
    run(globals())
