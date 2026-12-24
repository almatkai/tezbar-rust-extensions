"""Protocol tests for the travel-data lane. Run through tools/verify.py."""
from datetime import date, datetime, timedelta, timezone
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "k-SECRET-77"
WRITE, OPEN, CONFIRM = "host.clipboard.write", "host.shell.open", "host.dialog.confirm"
SETTINGS = "host.settings.open"
EFFECTS = {WRITE: True, OPEN: True, SETTINGS: True}


def start(slug, data, origin=None, **effects):
    named = {f"host.{name.replace('_', '.')}": value for name, value in effects.items()}
    return Port(BINS, LANE, slug, data, {**EFFECTS, **named}, origin)


def text(view):
    """All visible text of a view."""
    keys = ("markdown", "title", "subtitle", "description", "text", "error")
    found = [str(n["props"][k]) for n in nodes(view["root"]) for k in keys if (n.get("props") or {}).get(k)]
    found += [a["text"] for n in nodes(view["root"]) for a in (n.get("props") or {}).get("accessories") or []]
    return "\n".join(found)


def empty(view):
    found = items(view, "List.EmptyView")
    assert found, view
    return found[0]


def rows(view):
    return [n for n in nodes(view["root"]) if n["type"] == "List.Item"]


def side(row):
    return row["children"][0]


def facts(node):
    return {row["props"]["title"]: row["props"].get("text") for row in node["metadata"]["children"] if row["props"].get("title")}


def notes(row):
    return [a["text"] for a in row["props"].get("accessories") or []]


def press(port, session, view, title, item=None, error=None, /, **values):
    return port.act(session, action(view, title, item), error=error, **values)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def notice(reply):
    return reply["effects"][0]["title"]


def copied(port):
    return [params["text"] for method, params in port.calls if method == WRITE][-1]


def opened(port):
    return [params["target"] for method, params in port.calls if method == OPEN][-1]


def query(call):
    return {name: values[0] for name, values in parse_qs(call[3], keep_blank_values=True).items()}


BAD = [(500, "down"), (404, "gone"), (429, "slow"), (200, "not json")]


def flaky(good):
    """Four different failures, then `good` for ever."""
    answers = list(BAD)
    return lambda *call: answers.pop(0) if answers else good(*call)


def fails_then_recovers(port, session, view, title, good):
    """The screen says what went wrong, stays usable, and Refresh loads `good`."""
    for _ in BAD:
        assert title in text(view) and good not in text(view), text(view)
        assert SECRET not in json.dumps(view, ensure_ascii=False), view
        view = press(port, session, view, "Refresh")
    assert good in text(view), text(view)
    return view


def needs_key(data, slug, command, said, arguments=None):
    """Without a key nothing is requested, and the settings are one step away."""
    with web(lambda *_: (200, {})) as (origin, seen):
        with start(slug, data / "no-key", origin) as port:
            session, view = port.open(command, arguments=arguments)
            assert said in text(view) and not seen, (text(view), seen)
            press(port, session, view, "Open Settings")
            assert port.calls == [(SETTINGS, {"section": "extensions"})], port.calls


# ---- air-quality ----

NOW = datetime.now(timezone.utc)


def air(aqi=57, name="Shanghai (上海)"):
    day = lambda n, avg: {"avg": avg, "day": (date.today() + timedelta(n)).isoformat(), "max": 9, "min": 1}  # noqa: E731
    return {"status": "ok", "data": {
        "aqi": aqi, "idx": 1437, "city": {"name": name, "url": "https://aqicn.org/city/shanghai", "geo": [31.2, 121.4]},
        "attributions": [{"url": "https://sthj.sh.gov.cn/", "name": "Shanghai Center"}, {"url": "javascript:1", "name": "Bad"}],
        "time": {"iso": (NOW - timedelta(hours=2)).isoformat()},
        "forecast": {"daily": {"pm25": [day(-1, 10), day(0, 20), day(1, 144), day(2, 301)]}}}}


AIR = {"apiToken": SECRET, "city": "Shanghai"}


def test_air_quality_shows_the_index(data):
    needs_key(data, "air-quality", "show-air-quality", "aqicn.org/data-platform/token")
    with web(lambda *_: (200, air())) as (origin, seen):
        with start("air-quality", data, origin) as port:
            session, view = port.open("show-air-quality", preferences=AIR)
            assert (seen[0][1], seen[0][2], query(seen[0])) == ("api.waqi.info", "/feed/shanghai/", {"token": SECRET})
            head = rows(view)
            assert head[0]["props"]["subtitle"] == "57" and notes(head[0])[-1] == "Moderate", head[0]
            assert head[1]["props"]["subtitle"] == "Shanghai (上海)" and head[2]["props"]["subtitle"] == "2 hours ago"
            tomorrow = date.today() + timedelta(1)
            assert head[3]["props"]["title"] == f"{tomorrow:%A, %B} {tomorrow.day}", head[3]
            assert (notes(head[3]), notes(head[4])) == (["Unhealthy for Sensitive Groups"], ["Hazardous"])
            assert titles(view)[5:] == ["Shanghai Center", "Bad"], titles(view)
            press(port, session, view, "Open in Browser", items(view)[0])
            assert opened(port) == "https://aqicn.org/city/shanghai"
            press(port, session, view, "Open in Browser", items(view)[6], "cannot be opened")
            assert SECRET not in json.dumps(view)


def test_air_quality_recovers(data):
    with web(flaky(lambda *_: (200, air("-")))) as (origin, _):
        with start("air-quality", data, origin) as port:
            session, view = port.open("show-air-quality", preferences=AIR)
            fails_then_recovers(port, session, view, "Could not load the air quality", "no reading now")
    for said, shown in [("Invalid key", "rejected your API token"), ("Unknown station", "This city or station is unknown"),
                        (f"Quota of {SECRET}", "Quota of ***")]:
        with web(lambda *_: (200, {"status": "error", "data": said})) as (origin, _):
            with start("air-quality", data, origin) as port:
                _, view = port.open("show-air-quality", preferences=AIR)
                assert shown in text(view) and SECRET not in text(view), text(view)


TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.release": {"retained": False},
        "host.background.retain": {"retained": True}}


def menus(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def entries(menu):
    return [i["title"] for i in menu["items"] if i.get("kind") != "separator"]


def click(port, title, error=None):
    menu = menus(port)[-1]
    entry = next(i for i in menu["items"] if i["title"].startswith(title))
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"], error=error)


def pump_until(port, ready):
    """Serves host calls of background work until `ready` holds for the newest menu."""
    until = time.monotonic() + 20
    while not (menus(port) and ready(menus(port)[-1])):
        assert time.monotonic() < until, menus(port)
        frame = port._frame(20)
        if frame["type"] == "request":
            port._serve(frame)


def test_air_quality_menu(data):
    now = {"answer": (200, air())}
    with web(lambda *_: now["answer"]) as (origin, _):
        with Port(BINS, LANE, "air-quality", data, {**EFFECTS, **TRAY}, origin) as port:
            port.open("air-quality-menu", error="Add your World Air Quality Index key")
            assert not port.calls, port.calls
            _, reply = port.open("air-quality-menu", preferences=AIR)
            menu = menus(port)[-1]
            assert (menu["title"], menu["tooltip"]) == ("57", "AQI 57, Moderate: Shanghai (上海)"), menu
            assert entries(menu)[0] == "AQI 57: Moderate" and entries(menu)[-3:] == ["Refresh Now", "Open Settings", "Remove This Item"]
            assert menu["items"][0]["commandName"] == "show-air-quality", menu
            assert SECRET not in json.dumps(port.calls), "the key never leaves the extension"
            now["answer"] = (500, "down")
            pump_until(port, lambda menu: menu["title"] == "!")
            now["answer"] = (200, air(180))
            pump_until(port, lambda menu: menu["title"] == "180")
            click(port, "Open Settings")
            assert port.calls[-1] == (SETTINGS, {"section": "extensions"})
        # The app restarts: the lease comes back without any preferences.
        with Port(BINS, LANE, "air-quality", data, {**EFFECTS, **TRAY}, origin) as port:
            port.request("background.activate", key="air-quality-menu", data={})
            pump_until(port, lambda menu: menu["title"] == "180")
            click(port, "Remove This Item")
            assert [m for m, _ in port.calls][-2:] == ["host.background.release", "host.tray.remove"], port.calls
            click(port, "Refresh Now", error="no longer available")
        for file in data.rglob("*"):
            assert not file.is_file() or SECRET.encode() not in file.read_bytes(), file


# ---- email-verifier ----

EMAIL = {"meta": {"code": 20000}, "data": [{
    "email": "it.*@example.com", "reachable": "unknown", "syntax": {"username": "it.*", "domain": "example.com", "valid": True},
    "gravatar": None, "suggestion": "", "disposable": False, "role_account": True, "free": False, "has_mx_records": True, "bounce": None}]}


def test_email_verifier(data):
    with web(lambda *_: (200, EMAIL)) as (origin, seen):
        with start("email-verifier", data, origin) as port:
            session, view = port.open("email-verifier", arguments={"email": " it.*@example.com "})
            assert seen[0][:3] == ("POST", "websites.automizely.com", "/v1/public/email-verify")
            assert json.loads(seen[0][5]) == {"emails": ["it.*@example.com"]}
            shown = view["root"]["props"]["markdown"]
            assert "Role account, such as info@: **Yes**" in shown and "Free email provider: **No**" in shown, shown
            press(port, session, view, "Copy JSON Result")
            assert json.loads(copied(port)) == EMAIL["data"][0]
            press(port, session, view, "Send Email")
            assert unquote(opened(port)) == "mailto:it.*@example.com", opened(port)
            _, view = port.open("email-verifier", arguments={"email": "  "})
            assert "Type an email address" in text(view) and len(seen) == 1
    with web(flaky(lambda *_: (200, EMAIL))) as (origin, _):
        with start("email-verifier", data, origin) as port:
            session, view = port.open("email-verifier", arguments={"email": "a@b.c"})
            fails_then_recovers(port, session, view, "Could not check this address", "Role account")
    with web(lambda *_: (200, {"data": []})) as (origin, _):
        with start("email-verifier", data, origin) as port:
            _, view = port.open("email-verifier", arguments={"email": "a@b.c"})
            assert "no result" in text(view), text(view)


# ---- iata-code-decoder ----

IATA = {
    "airports.json": [
        {"iata_code": "SFO", "name": "San Francisco International Airport", "city_name": "San Francisco", "iata_country_code": "US",
         "latitude": 37.618806, "longitude": -122.375416},
        {"iata_code": "SFB", "name": "Orlando Sanford", "city_name": "Orlando", "iata_country_code": "US", "latitude": 28.7, "longitude": -81.2},
        {"iata_code": "OSL", "name": "Oslo", "iata_country_code": "NO"}, {"iata_code": None}],
    "airlines.json": [{"iata_code": "B6", "name": "jetBlue", "logo_symbol_url": "https://logo.example/b6.svg",
                       "conditions_of_carriage_url": "https://jetblue.example/carriage"}, {"iata_code": "BA", "name": "British Airways"}],
    "aircraft.json": [{"iata_code": "738", "name": "Boeing 737-800"}]}


def iata_site(method, host, path, *_):
    assert host == "raw.githubusercontent.com" and path.startswith("/timrogers/iata-code-decoder-api/"), (host, path)
    return 200, IATA[path.rsplit("/", 1)[1]]


def test_iata_codes_are_decoded(data):
    with web(iata_site) as (origin, seen):
        with start("iata-code-decoder", data, origin) as port:
            session, view = port.open("airports")
            assert empty(view)["title"] == "Type an airport code"
            view = port.search(session, " sf ")
            assert titles(view) == ["SFO", "SFB"], view
            assert notes(rows(view)[0]) == ["San Francisco, United States 🇺🇸"], rows(view)[0]
            press(port, session, view, "Open in Google Maps", items(view)[0])
            press(port, session, view, "Copy Name to Clipboard", items(view)[0])
            assert opened(port) == "https://maps.google.com/maps?q=37.618806,-122.375416"
            assert copied(port) == "San Francisco International Airport"
            for nothing in ["SFOO", "ЖЖ", "🛫", "x" * 5000]:
                assert "starts with" in empty(port.search(session, nothing))["title"]
            session, _ = port.open("airlines")
            view = port.search(session, "b")
            assert titles(view) == ["B6", "BA"] and items(view)[0]["icon"] == "https://logo.example/b6.svg", view
            press(port, session, view, "Open Conditions of Carriage", items(view)[0])
            assert opened(port) == "https://jetblue.example/carriage"
            session, _ = port.open("aircraft")
            assert "Boeing 737-800" in text(port.search(session, "73"))
            assert len(seen) == 3, "each list is loaded once"
    # The copy is used when there is no network.
    with start("iata-code-decoder", data, "http://127.0.0.1:9") as port:
        session, _ = port.open("airports")
        view = port.search(session, "OSL")
        assert titles(view) == ["OSL"], view
        view = press(port, session, view, "Refresh") if "Refresh" in [a["title"] for a in view["actions"]] else view
        assert titles(view) == ["OSL"], view


def test_iata_recovers(data):
    with web(flaky(iata_site)) as (origin, _):
        with start("iata-code-decoder", data, origin) as port:
            session, view = port.open("airports")
            fails_then_recovers(port, session, view, "Could not load the airport list", "Type an airport code")


# ---- just-delete-me ----

SITES = [{"name": f"Site {n:03}", "url": f"https://s{n}.example/delete", "difficulty": "easy", "domains": [f"s{n}.example"]} for n in range(120)]
SITES += [{"name": "Почта*", "url": "https://mail.example/close", "difficulty": "impossible", "domains": ["mail.example"],
           "notes": "Write to [them](javascript:1)", "email": "help@mail.example", "email_subject": "Close & delete", "email_body": "Please"}]


def test_just_delete_me(data):
    with web(lambda *_: (200, SITES)) as (origin, seen):
        with start("just-delete-me", data, origin) as port:
            session, view = port.open("index")
            assert len(rows(view)) == 100 and view["root"]["props"]["pagination"] == {"hasMore": True}
            assert "121 web services" in text(view)
            view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(rows(view)) == 121 and view["root"]["props"]["pagination"] == {"hasMore": False}
            view = port.search(session, "ПОЧТА")
            assert titles(view) == ["Почта*"], titles(view)
            shown = side(rows(view)[0])["props"]["markdown"]
            assert "## Почта\\*" in shown and "\\[them\\]" in shown and "**Subject:** Close" in shown, shown
            press(port, session, view, "Go to Site")
            assert opened(port) == "https://mail.example/close"
            press(port, session, view, "Send Email")
            assert opened(port) == "mailto:help@mail.example?subject=Close%20%26%20delete&body=Please", opened(port)
            assert titles(port.search(session, "s7.exam")) == ["Site 007"]
            assert empty(port.search(session, "🙈" * 3000))["title"] == "No site found"
            assert len(seen) == 1, "the list is loaded once"
    with web(lambda *_: (500, "")) as (origin, _):
        with start("just-delete-me", data, origin) as port:
            session, view = port.open("index")
            view = press(port, session, view, "Refresh")
            assert len(rows(view)) == 100 and "Showing the saved list" in notice(view), view["effects"]


def test_just_delete_me_recovers(data):
    with web(flaky(lambda *_: (200, SITES))) as (origin, _):
        with start("just-delete-me", data, origin) as port:
            session, view = port.open("index")
            fails_then_recovers(port, session, view, "Could not load the list of sites", "Site 001")


# ---- openweathermap ----

HOUR = int(time.time()) // 3600 * 3600


def condition(**more):
    return {"weather": [{"id": 1, "main": "Rain", "description": "light rain", "icon": "10d"}], "humidity": 81, "pressure": 1014,
            "wind_speed": 5, "wind_deg": 270, "uvi": 0.16, "dew_point": 3.456, **more}


def weather_site(method, host, path, query_text, *_):
    asked = parse_qs(query_text)
    assert host == "api.openweathermap.org" and method == "GET"
    if asked["appid"] != [SECRET]:
        return 401, {"cod": 401, "message": "Invalid API key."}
    if path == "/geo/1.0/direct":
        return 200, [] if asked["q"] == ["Нигде"] else [{"name": "London", "lat": 51.5073, "lon": -0.1277, "country": "GB", "state": "England"}]
    assert path == "/data/3.0/onecall", path
    temp = {"day": 9.5, "min": 4.2, "max": 11.6, "night": 5, "eve": 8, "morn": 6}
    return 200, {
        "lat": 51.5, "lon": -0.12, "timezone": "Europe/London", "timezone_offset": 0,
        "current": condition(dt=HOUR, sunrise=28800, sunset=57600, temp=-0.3),
        "hourly": [condition(dt=HOUR + n * 3600, temp=n) for n in range(48)],
        "daily": [condition(dt=1766577600 + n * 86400, sunrise=28800, sunset=57600, temp=temp) for n in range(8)]}


WEATHER = {"apikey": SECRET}


def test_weather(data):
    needs_key(data, "openweathermap", "weather", "openweathermap.org")
    with web(weather_site) as (origin, seen):
        with start("openweathermap", data, origin) as port:
            session, view = port.open("weather", preferences=WEATHER)
            assert empty(view)["title"] == "Search for a place" and not seen
            view = port.search(session, "London")
            assert query(seen[0]) == {"q": "London", "limit": "1", "appid": SECRET}
            assert query(seen[1])["units"] == "metric" and query(seen[1])["lat"] == "51.5073", seen[1]
            assert "Current (London, England, GB)" in text(view), text(view)
            now = rows(view)[0]
            assert now["props"]["title"] == "0 °C" and notes(now) == ["💧 81 %", "💨 18 km/h →"], now
            assert notes(rows(view)[1]) == ["🌅 08:00", "🌇 16:00"], rows(view)[1]
            assert len(rows(view)) == 2 + 3 + 7, titles(view)
            assert titles(view)[5].startswith("Wednesday 24. December") and "⬆️ 12" in notes(rows(view)[5]), rows(view)[5]
            detail = press(port, session, view, "Show Details", items(view)[5])
            assert "Morning 6 °C" in text(detail) and "3.46 °C" in text(detail), text(detail)
            press(port, session, detail, "Copy", items(detail)[2])
            assert copied(port) == "81 %"
            assert len(rows(back(port, session, detail))) == 12
            assert "Нигде" in text(port.search(session, "Нигде"))
            count = len(seen)
            view = port.search(session, "51.5, -0.12")
            assert "Current (51.5, -0.12)" in text(view) and len(seen) == count + 1
            _, view = port.open("weather", preferences={**WEATHER, "defaultquery": "London", "unitsystem": "imperial",
                                                        "hourlyforecastcount": "0", "dailyforecastcount": "-1"})
            assert titles(view) == ["0 °F", "Sun"] and "5 mph" in text(view), text(view)
            assert SECRET not in json.dumps(view)


def test_weather_recovers(data):
    with web(flaky(weather_site)) as (origin, _):
        with start("openweathermap", data, origin) as port:
            session, view = port.open("weather", preferences={**WEATHER, "defaultquery": "1,1"})
            fails_then_recovers(port, session, view, "Could not load the weather", "light rain")
            session, view = port.open("weather", preferences={"apikey": "wrong", "defaultquery": "1,1"})
            assert "One Call by Call" in text(view), text(view)
            action(view, "Open Settings")


# ---- package-tracker ----


class Track17:
    """17TRACK with one account: numbers are registered, answered and deleted."""

    def __init__(self):
        self.registered, self.ready, self.log = set(), False, []

    def __call__(self, method, host, path, _, headers, body):
        assert (method, host) == ("POST", "api.17track.net"), host
        verb, number = path.rsplit("/", 1)[1], json.loads(body)[0]["number"]
        if {k.lower(): v for k, v in headers.items()}["17token"] != SECRET:
            return 401, {"code": 401, "data": {"errors": [{"code": -18010002, "message": "Access token is invalid."}]}}
        self.log.append((verb, number))
        refuse = lambda code, said: (200, {"code": 0, "data": {"accepted": [], "rejected": [  # noqa: E731
            {"number": number, "error": {"code": code, "message": said}}]}})
        if verb == "register":
            if number == "00000":
                return refuse(-18019903, "Carrier can not be detected.")
            if number in self.registered:
                return refuse(-18019901, "Already registered.")
            self.registered.add(number)
        elif verb == "deletetrack":
            self.registered.remove(number)
        elif not self.ready:
            return refuse(-18019909, "No tracking information at this time.")
        event = {"time_utc": "2026-12-01T08:00:00Z", "description": "Posted *here*", "location": "Oslo"}
        info = {"latest_status": {"status": "InTransit"},
                "shipping_info": {"shipper_address": {"city": None, "country": "CN"}, "recipient_address": {"city": "Oslo", "country": "NO"}},
                "time_metrics": {"days_after_order": 5, "days_of_transit": 3, "days_after_last_update": 0,
                                 "estimated_delivery_date": {"from": "2026-12-28T00:00:00Z", "to": None}},
                "tracking": {"providers": [{"provider": {"name": "Posten"}, "events": [event, {**event, "time_utc": "2026-12-02T08:00:00Z", "description": "Left"}]}]}}
        return 200, {"code": 0, "data": {"accepted": [{"number": number, "track_info": info}], "rejected": []}}


KEY17 = {"apiKey": SECRET}


def test_package_tracker(data):
    parcel = {"packageNumber": " rr123 456 "}
    needs_key(data, "package-tracker", "trackParcel", "api.17track.net", parcel)
    site = Track17()
    with web(site) as (origin, _):
        with start("package-tracker", data, origin) as port:
            session, view = port.open("trackParcel", preferences=KEY17, arguments=parcel)
            assert "No information yet" in text(view), text(view)
            assert site.log == [("register", "RR123456"), ("gettrackinfo", "RR123456")], site.log
        site.ready = True
        with start("package-tracker", data, origin) as port:
            session, view = port.open("trackParcel", preferences=KEY17, arguments=parcel)
            assert site.log[2:] == [("gettrackinfo", "RR123456"), ("deletetrack", "RR123456")], site.log
            shown = view["root"]["props"]["markdown"]
            assert shown.startswith("# Status: In Transit") and shown.index("Left") < shown.index("Posted \\*here\\*"), shown
            known = facts(view["root"])
            assert (known["Days in Transit"], known["From"], known["To"]) == ("3", "CN", "Oslo, NO"), known
            press(port, session, view, "Open on 17TRACK")
            assert opened(port) == "https://t.17track.net/en#nums=RR123456"
            # A number that the user registered elsewhere is never deleted.
            site.registered.add("MINE1")
            _, view = port.open("trackParcel", preferences=KEY17, arguments={"packageNumber": "MINE1"})
            assert "In Transit" in text(view) and "MINE1" in site.registered, site.log
            count = len(site.log)
            for bad in ["", "ж" * 9, "a/b", "1" * 60]:
                assert "not a tracking number" in text(port.open("trackParcel", preferences=KEY17, arguments={"packageNumber": bad})[1])
            assert len(site.log) == count
            assert "Carrier can not be detected" in text(port.open("trackParcel", preferences=KEY17, arguments={"packageNumber": "00000"})[1])
            _, view = port.open("trackParcel", preferences={"apiKey": "wrong"}, arguments={"packageNumber": "NEW1"})
            assert "Access token is invalid" in text(view) and action(view, "Open Settings"), text(view)


def test_package_tracker_recovers(data):
    site = Track17()
    site.ready = True
    with web(flaky(site)) as (origin, _):
        with start("package-tracker", data, origin) as port:
            session, view = port.open("trackParcel", preferences=KEY17, arguments={"packageNumber": "AB1"})
            fails_then_recovers(port, session, view, "Could not track this parcel", "In Transit")


# ---- parcel-tracker ----


class Couriers:
    def __init__(self):
        self.done = False

    def __call__(self, method, host, path, *_):
        assert host == "apis.tracker.delivery", host
        if path == "/carriers":
            return 200, [{"id": "kr.epost", "name": "우체국 택배"}, {"id": "kr.cjlogistics", "name": "CJ대한통운"}, {"name": "?"}]
        if path.endswith("/00000000"):
            return 404, {"message": "tracking number not found."}
        state = {"id": "delivered", "text": "배달완료"} if self.done else {"id": "in_transit", "text": "이동중"}
        step = lambda when, status: {"time": when, "status": {"text": status}, "location": {"name": "부산"}, "description": f"{status} - 부산"}  # noqa: E731
        return 200, {"from": {}, "to": {}, "item": "책 📚", "state": state,
                     "progresses": [step("2026-12-02T10:00:00+09:00", "도착"), step("2026-12-01T10:00:00+09:00", "발송")]}


def test_parcel_tracker(data):
    site, answer = Couriers(), {"response": 0}
    with web(site) as (origin, seen):
        with start("parcel-tracker", data, origin, dialog_confirm=lambda _: answer) as port:
            assert empty(port.open("myPackages")[1])["title"] == "No saved packages"
            session, view = port.open("track")
            assert titles(view) == ["우체국 택배", "CJ대한통운"], titles(view)
            view = press(port, session, view, "Next", items(view)[0])
            assert empty(view)["title"] == "Type your tracking number to start" and len(seen) == 1
            assert empty(port.search(session, "1234567"))["title"] == "This number is too short"
            assert "not found" in text(port.search(session, "0000-0000"))
            view = port.search(session, "6863-0123-4567")
            assert seen[-1][2] == "/carriers/kr.epost/tracks/686301234567", seen[-1]
            assert titles(view) == ["Item: 책 📚", "발송", "도착"], titles(view)
            press(port, session, view, "Open in Browser")
            assert opened(port) == "https://tracker.delivery/#/kr.epost/686301234567"
            for _ in range(2):  # saving twice keeps one
                view = press(port, session, view, "Save")
                assert notice(view) == "Saved"
            assert titles(back(port, session, view)) == ["우체국 택배", "CJ대한통운"]

            manage, view = port.open("myPackages")
            assert titles(view) == ["책 📚"] and titles(view, "List.Section") == ["Delivery not completed"], view
            site.done = True
            parcel = press(port, manage, view, "Tracking")
            assert "Delivery completed" in text(parcel), text(parcel)
            view = back(port, manage, parcel)
            assert titles(view, "List.Section") == ["Delivery completed"], view
            press(port, manage, view, "Remove Item")
            assert "책 📚" in port.calls[-1][1]["message"] and titles(port.open("myPackages")[1]) == ["책 📚"]
            answer["response"] = 1
            view = press(port, manage, view, "Remove Item")
            assert notice(view) == "Removed" and empty(view)["title"] == "No saved packages"


def test_parcel_tracker_recovers(data):
    with web(flaky(Couriers())) as (origin, _):
        with start("parcel-tracker", data, origin) as port:
            session, view = port.open("track")
            fails_then_recovers(port, session, view, "Could not load the couriers", "CJ대한통운")
    site, bad = Couriers(), list(BAD)
    with web(lambda *call: bad.pop(0) if bad and "tracks" in call[2] else site(*call)) as (origin, _):
        with start("parcel-tracker", data, origin) as port:
            session, view = port.open("track")
            press(port, session, view, "Next", items(view)[1])
            view = port.search(session, "12345678")
            fails_then_recovers(port, session, view, "Couldn't find your parcel", "책 📚")


# ---- trackflight ----


def flight(new=True):
    def place(name, iata, at, later):
        times = {"scheduledTime": {"utc": f"{at[:10]} 00:05Z", "local": at}, "revisedTime": {"local": later}} if new else {
            "scheduledTimeLocal": at, "actualTimeLocal": later}
        return {"airport": {"name": name, "iata": iata}, "terminal": "5", "gate": "A*", "quality": ["Basic", "Live"], **times}
    return [{"number": "BA 117", "status": "EnRoute", "airline": {"name": "British Airways"}, "aircraft": {"model": "Boeing 777"},
             "greatCircleDistance": {"km": 5540.4}, "isCargo": False, "lastUpdatedUtc": "2026-12-24 09:32Z",
             "departure": place("London", "LHR", "2026-12-24 08:20+00:00", "2026-12-24 08:41+00:00"),
             "arrival": place("New York", "JFK", "2026-12-24 11:10-05:00", "2026-12-24 11:02-05:00")}]


FLIGHT = {"ApiToken": SECRET}


def test_trackflight(data):
    number = {"flightNumber": "ba 117"}
    needs_key(data, "trackflight", "trackFlight", "rapidapi.com", number)
    today = date.today().isoformat()

    def site(method, host, path, _, headers, *__):
        lower = {k.lower(): v for k, v in headers.items()}
        assert (host, lower["x-rapidapi-host"]) == ("aerodatabox.p.rapidapi.com",) * 2
        if lower["x-rapidapi-key"] != SECRET:
            return 403, {"message": f"You are not subscribed: {lower['x-rapidapi-key']}"}
        return (200, flight()) if path.endswith(today) else (200, flight(False)) if path < f"/flights/number/BA117/{today}" else (204, b"")
    with web(site) as (origin, seen):
        with start("trackflight", data, origin) as port:
            session, view = port.open("trackFlight", preferences=FLIGHT, arguments=number)
            assert seen[0][2] == f"/flights/number/BA117/{today}", seen[0]
            assert titles(view) == ["General", "Departure", "Arrival"] and "BA 117 LHR - JFK" in text(view)
            general, departure, arrival = (facts(side(row)) for row in rows(view))
            assert (general["Airline"], general["To"], general["Distance"]) == ("British Airways", "JFK", "5540 km"), general
            assert departure["Scheduled Take-Off (Local Time)"] == "08:20" and departure["Latest Take-Off (Local Time)"] == "08:41"
            assert arrival["Scheduled Landing (Local Time)"] == "11:10" and arrival["Baggage Belt"] == "-", arrival
            view = press(port, session, view, "Tomorrow")
            assert empty(view)["title"] == "No flight found"
            view = press(port, session, view, "Yesterday")
            assert facts(side(rows(view)[1]))["Latest Take-Off (Local Time)"] == "08:41", "the older form of the times"
            assert "Today" in [a["title"] for a in view["actions"]] and "Yesterday" not in [a["title"] for a in view["actions"]]
            count = len(seen)
            _, view = port.open("trackFlight", preferences=FLIGHT, arguments={"flightNumber": "../../x"})
            assert "is not a flight number" in text(view) and len(seen) == count
            _, view = port.open("trackFlight", preferences={"ApiToken": "other-key"}, arguments=number)
            assert "not subscribed: ***" in text(view) and action(view, "Open Settings"), text(view)


def test_trackflight_recovers(data):
    bad = [(500, "down"), (429, "slow"), (200, "not json"), (200, {"message": "odd"})]
    with web(lambda *_: bad.pop(0) if bad else (200, flight())) as (origin, _):
        with start("trackflight", data, origin) as port:
            session, view = port.open("trackFlight", preferences=FLIGHT, arguments={"flightNumber": "U21"})
            fails_then_recovers(port, session, view, "Could not track this flight", "British Airways")


# ---- verify-number ----

COUNTRIES = {"KZ": {"country_name": "Kazakhstan", "dialling_code": "+7"}, "NO": {"country_name": "Norway", "dialling_code": "+47"}}
NUMBER = {"valid": True, "number": "14158586273", "local_format": "4158586273", "international_format": "+14158586273",
          "country_prefix": "+1", "country_code": "US", "country_name": "United States", "location": "Novato", "carrier": "AT&T", "line_type": ""}


def number_site(method, host, path, _, headers, *__):
    assert host == "api.apilayer.com", host
    if {k.lower(): v for k, v in headers.items()}["apikey"] != SECRET:
        return 401, {"message": "Invalid authentication credentials"}
    return 200, COUNTRIES if path.endswith("/countries") else NUMBER


PHONE = {"api_key": SECRET}


def test_verify_number(data):
    needs_key(data, "verify-number", "countries", "apilayer.com")
    with web(number_site) as (origin, seen):
        with start("verify-number", data, origin) as port:
            session, view = port.open("countries", preferences=PHONE)
            assert titles(view) == ["Kazakhstan | KZ", "Norway | NO"] and items(view)[1]["icon"] == "🇳🇴", view
            press(port, session, view, "Copy Dialling Code", items(view)[1])
            assert copied(port) == "+47"
            press(port, session, view, "Copy All Countries as JSON")
            assert json.loads(copied(port)) == COUNTRIES
            port.open("countries", preferences=PHONE)
            assert len(seen) == 1, "the list is kept"
            assert notice(press(port, session, view, "Reload Countries")) == "Countries reloaded" and len(seen) == 2
            session, view = port.open("validate-number", preferences=PHONE, arguments={"number": "+1 (415) 858-6273"})
            assert query(seen[-1]) == {"number": "+14158586273"}, seen[-1]
            known = facts(view["root"])
            assert (known["Valid"], known["Carrier"], known["Line Type"]) == ("Yes", "AT&T", "-"), known
            press(port, session, view, "Copy All as JSON")
            assert json.loads(copied(port)) == NUMBER
            for bad in ["", "позвони", "1&number=2", "9" * 900]:
                _, view = port.open("validate-number", preferences=PHONE, arguments={"number": bad})
                assert "This is not a phone number" in text(view), text(view)
            assert len(seen) == 3
            _, view = port.open("validate-number", preferences={"api_key": "other-key"}, arguments={"number": "1"})
            assert "Invalid authentication" in text(view) and action(view, "Open Settings")


def test_verify_number_recovers(data):
    for command, title, good in [("countries", "Could not load the countries", "Norway"), ("validate-number", "Could not check this number", "Novato")]:
        with web(flaky(number_site)) as (origin, _):
            with start("verify-number", data / command, origin) as port:
                session, view = port.open(command, preferences=PHONE, arguments={"number": "14158586273"})
                fails_then_recovers(port, session, view, title, good)


# ---- what-happened-today ----


def history(method, host, path, *_):
    assert host == "api.wikimedia.org" and path.startswith("/feed/v1/wikipedia/en/onthisday/selected/"), path
    page = {"normalizedtitle": "Oslo (city)", "extract": "The *capital*", "thumbnail": {"source": "https://upload.wikimedia.org/o.jpg"},
            "content_urls": {"desktop": {"page": "https://en.wikipedia.org/wiki/Oslo_(city)"}}}
    return 200, {"selected": [{"text": f"Event of {path[-5:]} 🎉", "year": 1905, "pages": [page]}, {"text": "Old", "year": -44, "pages": []}]}


def test_what_happened_today(data):
    with web(history) as (origin, seen):
        with start("what-happened-today", data, origin) as port:
            session, view = port.open("get-events-today")
            assert seen[0][2].endswith(f"{date.today():%m/%d}"), seen[0]
            assert notes(rows(view)[0]) == ["1905", "1 article"] and notes(rows(view)[1]) == ["44 BC", "0 articles"]
            menu = view["root"]["props"]["searchBarAccessory"]
            assert len(menu["children"]) == 366 and menu["props"]["value"] == f"{date.today():%B} {date.today().day}", menu["props"]
            view = port.act(session, menu["props"]["actionId"], value="February 29")
            assert titles(view)[0] == "Event of 02/29 🎉", titles(view)
            detail = press(port, session, view, "Show Details", items(view)[0])
            shown = detail["root"]["props"]["markdown"]
            assert "## February 29, 1905" in shown and "The \\*capital\\*" in shown and "![](https://upload.wikimedia.org/o.jpg)" in shown, shown
            press(port, session, detail, 'Open "Oslo (city)"')
            assert opened(port) == "https://en.wikipedia.org/wiki/Oslo_(city)"
            assert titles(back(port, session, detail))[0] == "Event of 02/29 🎉" and len(seen) == 2
    with web(flaky(history)) as (origin, _):
        with start("what-happened-today", data, origin) as port:
            session, view = port.open("get-events-today")
            fails_then_recovers(port, session, view, "Could not load the events", "Event of")


# ---- zipcodebase ----


def zip_site(method, host, path, query_text, *_):
    asked = {k: v[0] for k, v in parse_qs(query_text).items()}
    assert host == "app.zipcodebase.com", host
    if asked.pop("apikey") != SECRET:
        return 403, {"error": "Not enough requests."}
    place = {"postal_code": "0150", "country_code": "NO", "latitude": "59.9", "city": "Oslo", "state": None, "province_code": "03"}
    results = {
        "search": {"0150": [place]}, "distance": {"0151": 0.4, "5003": 305}, "code/city": ["0150", "0151"], "code/state": [f"{n:04}" for n in range(150)],
        "radius": [{"code": "0151", "city": "Oslo", "state": "", "distance": 0.4}], "match": [{"code_1": "0150", "code_2": "0151", "distance": 0.4}],
        "country/province": ["Oslo", "Vestland"]}
    path = path.removeprefix("/api/v1/")
    if path == "status":
        return 200, {"remaining_requests": 4998}
    if asked.get("country") == "XX":
        return 200, {"results": {"error": "Country not found"}}
    if asked.get("country") == "EMPTY":
        return 200, {"query": asked, "results": []}
    return 200, {"query": asked, "results": results[path]}


ZIP = {"api_key": SECRET, "default_unit": "km"}


def test_zipcodebase(data):
    needs_key(data, "zipcodebase", "get-states-by-country", "zipcodebase.com", {"country": "NO"})
    with web(zip_site) as (origin, seen):
        with start("zipcodebase", data, origin) as port:
            def ask(name, preferences=ZIP, **arguments):
                session, view = port.open(name, preferences=preferences, arguments=arguments)
                sent = query(seen[-1])
                assert sent.pop("apikey") == SECRET and SECRET not in json.dumps(view), view
                return session, view, sent

            session, view, sent = ask("get-postal-code-location-information", codes="0150 , 0151", country="")
            assert sent == {"codes": "0150,0151"} and facts(side(rows(view)[0]))["City"] == "Oslo", view
            press(port, session, view, "Copy as JSON")
            assert json.loads(copied(port))["postal_code"] == "0150"
            session, view, sent = ask("get-postal-code-distance", code="0150", compare="0151,5003", country="NO")
            assert sent["unit"] == "km" and notes(rows(view)[0]) == ["0.4 km"], view
            press(port, session, view, "Copy Distance", items(view)[1])
            assert copied(port) == "305 km"
            _, view, sent = ask("get-postal-codes-within-radius", {**ZIP, "default_unit": "miles"}, code="0150", radius="2,5", country="NO")
            assert sent == {"code": "0150", "radius": "2.5", "country": "NO", "unit": "miles"} and notes(rows(view)[0]) == ["0.4 miles"]
            _, view, sent = ask("get-postal-codes-within-distance", codes="0150,0151", distance="5", country="NO")
            assert titles(view) == ["0150 - 0151"], view
            session, view, sent = ask("get-postal-codes-by-city", city="Oslo", country="NO", state_name="")
            assert sent == {"city": "Oslo", "country": "NO", "limit": "10"}, sent
            press(port, session, view, "Copy All")
            assert copied(port) == "0150,0151"
            session, view, sent = ask("get-postal-codes-by-state", {**ZIP, "default_limit": "500"}, state_name="Московская", country="RU")
            assert sent["limit"] == "500" and sent["state_name"] == "Московская" and len(rows(view)) == 100, sent
            assert len(rows(port.request("session.call", sessionId=session, operation="extension:load-more", payload={}))) == 150
            assert titles(port.search(session, "0149")) == ["0149"]
            assert empty(port.search(session, "🙂"))["title"] == "No results"
            _, view, _ = ask("get-states-by-country", country="NO")
            assert titles(view) == ["Oslo", "Vestland"]
            assert "Country not found" in text(ask("get-states-by-country", country="XX")[1])
            assert empty(ask("get-postal-code-distance", code="1", compare="2", country="EMPTY")[1])["title"] == "No results"
            _, reply = port.open("get-remaining-requests", preferences=ZIP)
            assert "Remaining requests: 4998" in json.dumps(reply), reply
            port.open("get-remaining-requests", preferences={"api_key": "other-key"}, error="Not enough requests")
            count = len(seen)
            _, view = port.open("get-postal-codes-within-radius", preferences=ZIP, arguments={"code": "1", "radius": "far", "country": "NO"})
            assert "The radius must be a number" in text(view)
            _, view = port.open("get-postal-codes-by-city", preferences={**ZIP, "default_limit": "-1"}, arguments={"city": "x", "country": "NO"})
            assert "Default Limit" in text(view) and action(view, "Open Settings") and len(seen) == count


def test_zipcodebase_recovers(data):
    with web(flaky(zip_site)) as (origin, _):
        with start("zipcodebase", data, origin) as port:
            session, view = port.open("get-states-by-country", preferences=ZIP, arguments={"country": "NO"})
            fails_then_recovers(port, session, view, "Could not ask Zipcodebase", "Vestland")


# ---- ens-name-lookup ----

VITALIK = "0xd8dA6BF26964aF9D7eEd9e03E53415D37aA96045"
RESOLVER = "eeeeeeee14d718c2b47d9923deab1335e144eeee"


def word(value):
    return value.to_bytes(32, "big") if isinstance(value, int) else bytes(32 - len(value)) + value


def abi(*parts):
    """ABI encoding: numbers and addresses in place, `(bytes,)` as dynamic data, `[..]` as string[]."""
    head, tail = b"", b""
    blob = lambda raw: word(len(raw)) + raw + bytes(-len(raw) % 32)  # noqa: E731
    for part in parts:
        if isinstance(part, tuple):
            head, tail = head + word(32 * len(parts) + len(tail)), tail + blob(part[0])
        elif isinstance(part, list):
            texts = abi(*[(t.encode(),) for t in part])
            head, tail = head + word(32 * len(parts) + len(tail)), tail + word(len(part)) + texts
        elif isinstance(part, bytes) and len(part) == 4:
            head += part + bytes(28)
        else:
            head += word(part)
    return head + tail


class Chain:
    def __init__(self):
        self.gateway = []

    def __call__(self, method, host, path, _, headers, body):
        asked = json.loads(body)
        if host == "ccip-v3.ens.xyz":
            self.gateway.append(asked)
            return 200, {"data": "0xc0ffee"}
        call = asked["params"][0]
        assert asked["method"] == "eth_call" and call["to"] == "0x" + RESOLVER, asked
        data = bytes.fromhex(call["data"][2:])
        address = bytes.fromhex(VITALIK[2:])
        good = lambda raw: (200, {"jsonrpc": "2.0", "id": 1, "result": "0x" + raw.hex()})  # noqa: E731
        revert = lambda raw: (200, {"error": {"code": 3, "message": "execution reverted", "data": "0x" + raw.hex()}})  # noqa: E731
        if data[:4].hex() == "9061b923":
            if b"\x07vitalik\x03eth\0" in data:
                return good(abi((word(address),), 5))
            if b"\x07offline\x03eth\0" in data:
                urls = ["x-batch-gateway:true", "http://insecure.example", "https://ccip-v3.ens.xyz"]
                return revert(bytes.fromhex("556f1830") + abi(bytes.fromhex(RESOLVER), urls, (b"question",), b"\1\2\3\4", (b"extra",)))
            if b"\x04evil\x03eth\0" in data:
                return revert(bytes.fromhex("556f1830") + abi(address, ["https://evil.example"], (b"q",), b"\1\2\3\4", (b"e",)))
            return revert(bytes.fromhex("77209fe8") + abi((b"x",)))
        if data[:4] == b"\1\2\3\4":
            assert data[4:] == abi((b"\xc0\xff\xee",), (b"extra",)), data.hex()
            return good(abi((word(address),), 5))
        assert data[:4].hex() == "5d78a217", data.hex()
        return good(abi((b"vitalik.eth" if address in data else b"",), 1, 2))


def test_ens_name_lookup(data):
    chain = Chain()
    with web(chain) as (origin, seen):
        with start("ens-name-lookup", data, origin) as port:
            session, view = port.open("index")
            assert empty(view)["title"] == "Look up a name or an address"
            for part in ["vitalik", "0xd8dA", "a b.eth", "🙂", "x" * 3000]:
                assert "not a whole name" in empty(port.search(session, part))["title"]
            assert not seen
            view = port.search(session, " Vitalik.eth ")
            assert [notes(row) for row in rows(view)] == [["vitalik.eth"], [VITALIK]], view
            press(port, session, view, "Copy Address", items(view)[1])
            assert copied(port) == VITALIK
            press(port, session, view, "View on Etherscan", items(view)[1])
            assert opened(port) == f"https://etherscan.io/address/{VITALIK}"
            view = port.search(session, VITALIK.lower())
            assert [notes(row) for row in rows(view)] == [["vitalik.eth"], [VITALIK]], view
            press(port, session, view, "View on Etherscan", items(view)[0])
            assert opened(port) == "https://etherscan.io/enslookup-search?search=vitalik.eth"
            view = port.search(session, "0x" + "0" * 39 + "1")
            assert notes(rows(view)[0]) == ["Not found"], view
            view = port.search(session, "нет-такого.eth")
            assert notes(rows(view)[1]) == ["Not found"], view
            view = port.search(session, "offline.eth")
            assert notes(rows(view)[1]) == [VITALIK], view
            assert chain.gateway == [{"sender": "0x" + RESOLVER, "data": "0x" + b"question".hex()}], chain.gateway
            assert "refused this question" in text(port.search(session, "evil.eth"))
            assert {call[1] for call in seen} == {"ethereum-rpc.publicnode.com", "ccip-v3.ens.xyz"}


def test_ens_uses_another_server_and_recovers(data):
    chain, down = Chain(), {"hosts": {"ethereum-rpc.publicnode.com"}}
    with web(lambda *call: (503, "busy") if call[1] in down["hosts"] else chain(*call)) as (origin, seen):
        with start("ens-name-lookup", data, origin) as port:
            session, _ = port.open("index")
            assert VITALIK in text(port.search(session, "vitalik.eth")) and seen[-1][1] == "eth.drpc.org"
            down["hosts"] |= {"eth.drpc.org", "cloudflare-eth.com"}
            view = port.search(session, "vitalik.eth")
            assert "The lookup failed" in text(view) and "No public Ethereum server answered" in text(view), text(view)
            down["hosts"].clear()
            assert VITALIK in text(press(port, session, view, "Refresh"))


# ---- brand-dev ----

BRAND = {"domain": "apple.com", "title": "Apple*", "slogan": "Think different", "description": "Phones", "stock": {"ticker": "AAPL", "exchange": "NASDAQ"},
         "colors": [{"hex": "#000000", "name": "Black"}], "logos": [{"url": "https://media.brand.dev/a.png"}], "backdrops": [],
         "socials": [{"type": "x", "url": "https://x.com/apple"}], "address": {"city": "Cupertino"}, "fonts": [{"usage": "title", "name": "SF"}],
         "email": "media@apple.com", "phone": None, "links": {"blog": None, "terms": "https://apple.com/terms"}, "industries": {"eic": []}}
GUIDE = {"mode": "light", "colors": {"accent": "#0071e3"}, "typography": {"headings": {"h1": {"fontSize": "56px"}}}, "elementSpacing": {"xs": "4px"},
         "shadows": {}, "components": {"card": {"backgroundColor": "#ffffff"}}}


def brand_site(method, host, path, query_text, headers, *_):
    assert (method, host) == ("GET", "api.context.dev"), host
    if headers.get("Authorization", headers.get("authorization")) != f"Bearer {SECRET}":
        return 401, {"message": "Invalid API key", "error_code": "UNAUTHORIZED"}
    asked = {k: v[0] for k, v in parse_qs(query_text).items()}
    kind = path.rsplit("/", 1)[1]
    if asked.get("domain") == "missing.com":
        return 400, {"message": [{"message": "Domain has no website"}]}
    if kind == "retrieve":
        return 200, {"status": "ok", "brand": BRAND}
    if kind == "styleguide":
        return 200, {"status": "ok", "domain": asked["domain"], "styleguide": GUIDE, "code": 200}
    return 200, {"status": "ok", "domain": asked["domain"], "screenshot": "https://media.brand.dev/shot.png", "screenshotType": "page"}


CONTEXT = {"api_key": SECRET}


def test_brands(data):
    answer = {"response": 0}
    with web(brand_site) as (origin, seen):
        with start("brand-dev", data, origin, dialog_confirm=lambda _: answer) as port:
            session, view = port.open("retrieve-brands", preferences=CONTEXT)
            assert empty(view)["title"] == "No brands yet" and not seen
            form = press(port, session, view, "Search Brand by Ticker")
            assert items(form, "Form.Dropdown")[0]["defaultValue"] == "Ticker", form
            form = press(port, session, form, "Retrieve Brand", value="apple", by="Domain")
            assert "Enter a domain" in notice(form) and items(form, "Form.TextField")[0]["defaultValue"] == "apple" and not seen
            page = press(port, session, form, "Retrieve Brand", value="https://Apple.com/store", by="Domain")
            assert seen[-1][2] == "/v1/brand/retrieve" and query(seen[-1]) == {"domain": "apple.com"}, seen[-1]
            assert "# Apple\\* (AAPL, NASDAQ)" in text(page) and facts(page["root"])["City"] == "Cupertino", text(page)
            press(port, session, page, "Go to apple.com")
            assert opened(port) == "https://apple.com/"
            view = back(port, session, page)
            assert titles(view) == ["apple.com"] and items(view)[0]["subtitle"] == "Apple* - Think different"
            view = port.search(session, "Тинькофф")
            page = press(port, session, view, 'Search "Тинькофф" by Name')
            assert query(seen[-1]) == {"name": "Тинькофф"} and page["root"]["type"] == "Detail"
            view = port.search(session, "")
            assert titles(view) == ["apple.com"], "a brand is kept once"
            press(port, session, view, "Remove Brand")
            assert titles(port.search(session, "")) == ["apple.com"], "the answer was no"
            count = len(seen)
            _, page = port.open("retrieve-brands", preferences=CONTEXT, arguments={"search": "Apple.com"})
            assert page["root"]["type"] == "Detail" and len(seen) == count, "a saved brand costs no request"
            _, view = port.open("retrieve-brands", preferences={**CONTEXT, "action": "new"}, arguments={"search": "nike.com"})
            assert empty(view)["title"] == "No results"
            _, view = port.open("retrieve-brands", preferences={**CONTEXT, "action": "new"})
            assert [a["title"] for a in view["actions"]] == ["View Brand", "Search Brand", "Remove Brand"], view["actions"]
            answer["response"] = 1
            view = press(port, session, port.search(session, ""), "Remove Brand")
            assert notice(view) == "Removed" and empty(view)["title"] == "No brands yet"


def test_styleguides(data):
    answer = {"response": 1}
    with web(brand_site) as (origin, seen):
        with start("brand-dev", data, origin, dialog_confirm=lambda _: answer) as port:
            session, view = port.open("retrieve-styleguides", preferences=CONTEXT)
            form = press(port, session, view, "Retrieve Styleguide")
            view = press(port, session, form, "Retrieve Styleguide", value="apple.com", prioritize="speed")
            assert query(seen[-1]) == {"domain": "apple.com", "prioritize": "speed"} and notice(view) == "Styleguide saved"
            assert "Colors" in facts(side(rows(view)[0])) and facts(side(rows(view)[0]))["FontSize"] == "56px", view
            press(port, session, view, "Copy Colors as JSON")
            assert json.loads(copied(port)) == {"accent": "#0071e3"}
            view = press(port, session, view, "Remove Styleguide")
            assert empty(view)["title"] == "No styleguides yet"


def test_screenshots(data):
    answer = {"response": 1}
    with web(brand_site) as (origin, seen):
        with start("brand-dev", data, origin, dialog_confirm=lambda _: answer) as port:
            session, view = port.open("take-screenshots", preferences=CONTEXT)
            form = press(port, session, view, "Take Screenshot")
            assert [p["value"] for p in items(form, "Form.Dropdown.Item")][:3] == ["", "login", "signup"]
            view = press(port, session, form, "Take Screenshot", value="apple.com", fullScreenshot=True, page="blog", prioritize="quality")
            assert query(seen[-1]) == {"domain": "apple.com", "fullScreenshot": "true", "prioritize": "quality", "page": "blog"}
            shot = side(rows(view)[0])
            assert shot["props"]["markdown"] == "![](https://media.brand.dev/shot.png)" and facts(shot)["Page"] == "Blog", shot
            press(port, session, view, "Open Screenshot in Browser")
            assert opened(port) == "https://media.brand.dev/shot.png"
            form = press(port, session, view, "Take Screenshot")
            time.sleep(0.01)
            view = press(port, session, form, "Take Screenshot", value="apple.com", fullScreenshot=False, page="", prioritize="speed")
            assert len(rows(view)) == 2 and facts(side(rows(view)[1]))["Page"] == "Landing page", view
            view = press(port, session, view, "Remove Screenshot", items(view)[0])
            assert [facts(side(row))["Page"] for row in rows(view)] == ["Landing page"], "only the chosen one is removed"


def test_brand_dev_recovers(data):
    with web(flaky(brand_site)) as (origin, seen):
        with start("brand-dev", data, origin) as port:
            session, view = port.open("retrieve-brands", preferences=CONTEXT, arguments={"search": "apple.com"})
            form = press(port, session, view, 'Search "apple.com" by Domain')
            for _ in BAD[1:]:
                assert form["effects"][0]["style"] == "failure" and SECRET not in json.dumps(form), form
                form = press(port, session, form, "Retrieve Brand", value="apple.com", by="Domain")
            page = press(port, session, form, "Retrieve Brand", value="apple.com", by="Domain")
            assert "Apple" in text(page) and len(seen) == 5, text(page)
            session, view = port.open("take-screenshots", preferences={"api_key": "wrong"})
            form = press(port, session, view, "Take Screenshot")
            assert "Invalid API key" in notice(press(port, session, form, "Take Screenshot", value="a.com")), form
            session, view = port.open("take-screenshots")
            form = press(port, session, view, "Take Screenshot")
            form = press(port, session, form, "Take Screenshot", value="a.com")
            assert "Add your Context.dev key" in notice(form), form
            press(port, session, form, "Open Settings")
            session, view = port.open("take-screenshots", preferences=CONTEXT)
            form = press(port, session, view, "Take Screenshot")
            assert "no website" in notice(press(port, session, form, "Take Screenshot", value="missing.com"))


if __name__ == "__main__":
    run(globals())
