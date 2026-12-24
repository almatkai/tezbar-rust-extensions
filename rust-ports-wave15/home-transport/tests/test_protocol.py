"""Protocol tests for the home-transport lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a car, a door, a lamp or an account.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import hashlib
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode()))
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(data, slug, site, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call other than the opened page, or a file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), "host.window.launchCommand": {"status": "accepted"}, **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        port.say, replies, inner = say, [], port.request

        shown_now = {}

        def request(method, **params):
            session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
            # The extension ignores buttons of a view that was replaced. A test must not press them.
            assert not pressed or f'"{pressed}"' in shown_now[session], "this view was already replaced"
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and reply.get("root"):
                shown_now[session] = json.dumps(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def extras(row):
    shown = []
    for extra in row.get("accessories") or []:
        shown.append(extra["text"] if "text" in extra else extra["tag"]["value"])
    return shown


def facts(view, row=None):
    """Metadata labels of a Detail, or of the side panel of the row called `row`."""
    root = view["root"]
    if row:
        root = next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for method, params in port.calls if method == "host.shell.open"]


def copied(port):
    return json.dumps([params for method, params in port.calls if method == "host.clipboard.write"][-1], ensure_ascii=False)


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def trays(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def click(port, title):
    menu = trays(port)[-1]
    entry = next(i for i in menu["items"] if i["title"] == title)
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def pump(port, count):
    """Serves host calls of background work until the menu was drawn `count` times."""
    while len(trays(port)) < count:
        frame = port._frame(20)
        assert frame["type"] == "request", frame
        port._serve(frame)


# --- NMBS Planner -----------------------------------------------------------------------------

def stop(station, time, delay="0", platform="4", canceled="0"):
    return {"station": station, "time": str(time), "delay": delay, "platform": platform, "canceled": canceled,
            "vehicleinfo": {"shortname": "IC 1827"}, "direction": {"name": "Oostende"}}


CONNECTIONS = {"connection": [
    {"id": "0", "departure": stop("Antwerp-Central", 1798088760, "240"), "arrival": stop("Ghent-Sint-Pieters", 1798092480, platform="9"),
     "duration": "3720", "vias": {"number": "1", "via": [{"id": "0", "station": "Lokeren <b>", "arrival": stop("x", 1798091100, platform="1"),
                                                          "departure": stop("x", 1798091160, platform="2")}]}},
    {"id": "1", "departure": stop("Antwerp-Central", 1798090560, canceled="1"), "arrival": stop("Ghent-Sint-Pieters", 1798094000), "duration": "3440"}]}


def test_nmbs_planner(data):
    site = Site({"GET api.irail.be/v1/connections": CONNECTIONS})
    with drive(data, "nmbs-planner", site) as port:
        trip = {"from": "Antwerpen-Centraal", "to": "Gent-Sint-Pieters"}
        session, view = fails_then_recovers(port, site, "trainride", arguments=trip)
        assert site.calls[-1][1]["from"] == trip["from"] and site.calls[-1][1]["to"] == trip["to"]
        first, second = items(view)
        assert "(+4 min)" in first["title"] and first["subtitle"] == "Platform 4"
        assert "Cancelled" in extras(second) and "Cancelled" not in extras(first)
        shown = facts(view, first["title"])
        assert shown["Duration"] == "1 h 02 min" and shown["Changes"] == "1" and "Lokeren" in shown["Change 1"]
        assert "Platform 9" in shown["Arrival"] and shown["Train 2"].startswith("IC 1827")
        press(port, session, view, "Copy Journey", first["title"])
        assert "Antwerp-Central" in copied(port)

        site.table["GET api.irail.be/v1/connections"] = (400, {"exception": "RequestedStopNotFoundException", "message": "Bad request. Requested stop not found: Нигде"})
        _, view = port.open("trainride", arguments={"from": "Нигде", "to": "Gent"})
        assert "Нигде" in says(view) and "spelling" in says(view)
        site.table["GET api.irail.be/v1/connections"] = {"connection": []}
        assert "No Connections" in says(port.open("trainride", arguments=trip)[1])
        before = len(site.calls)
        assert "Two Stations" in says(port.open("trainride", arguments={"from": " ", "to": "Gent"})[1])
        assert len(site.calls) == before


# --- Bikeshare --------------------------------------------------------------------------------

def bikes(count=140):
    about = [{"station_id": f"s{n}", "name": f"Street {n:03}", "lat": 40.5 + n / 1000, "lon": -73.9} for n in range(count)]
    state = [{"station_id": f"s{n}", "num_bikes_available": n % 9 + 2, "num_ebikes_available": 2, "num_docks_available": 7,
              "is_renting": 1 if n != 3 else 0, "last_reported": 1798080000} for n in range(count)]
    return Site({"GET gbfs.lyft.com/gbfs/2.3/bkn/en/station_information.json": {"data": {"stations": about}},
                 "GET gbfs.lyft.com/gbfs/2.3/bkn/en/station_status.json": {"data": {"stations": state}}})


NYC = {"region": "BKN"}


def test_bikeshare_stations(data):
    site = bikes()
    with drive(data, "bikeshare-station-status", site) as port:
        assert "Choose a Region" in says(port.open("station-status")[1])
        assert not site.calls
        session, view = fails_then_recovers(port, site, "station-status", preferences=NYC)
        assert len(items(view)) == 100 and view["root"]["props"]["__hasServerSearch"]
        assert "first 100 of 140" in items(view, "List.Section")[0]["title"]
        assert extras(item(view, "Street 005")) == ["5 classic", "2 electric", "7 docks"]
        assert extras(item(view, "Street 003"))[0] == "Not renting"

        before = len(site.calls)
        view = port.search(session, "street 13")
        assert titles(view) == ["Street 013", "Street 113", *[f"Street 13{n}" for n in range(10)]] and len(site.calls) == before, "searching downloads nothing"
        assert "No Station" in says(port.search(session, "мост 🌉"))
        view = port.search(session, "139")
        view = press(port, session, view, "Add to Favorites", "Street 139")
        assert "Added to Favorites" in notice(view)
        view = port.search(session, "")
        assert items(view)[0]["title"] == "Street 139" and items(view, "List.Section")[0]["title"] == "Favorites"
        view = press(port, session, view, "Show Details", "Street 139")
        assert facts(view, "Street 139")["Free Docks"] == "7"
        press(port, session, view, "Open in Google Maps", "Street 139")
        assert opened(port) == ["https://google.com/maps?q=40.639,-73.9"]
        view = press(port, session, view, "Remove from Favorites", "Street 139")
        assert items(view)[0]["title"] != "Street 139" or items(view, "List.Section")[0]["title"] != "Favorites"


def test_bikeshare_menu(data):
    site = bikes()
    with drive(data, "bikeshare-station-status", site, effects=TRAY) as port:
        port.open("favorite-stations", error="bike-share system")
        assert not trays(port)
        _, reply = port.open("favorite-stations", preferences=NYC)
        assert reply["mode"] == "no-view" and "No favorite stations yet" in [i["title"] for i in trays(port)[-1]["items"]]
        assert any(i.get("commandName") == "station-status" for i in trays(port)[-1]["items"])
        session, view = port.open("station-status", preferences=NYC)
        view = press(port, session, view, "Add to Favorites", "Street 005")
        pump(port, 2)
        names = [i["title"] for i in trays(port)[-1]["items"]]
        assert "Street 005" in names and "5 classic, 2 electric, 7 docks" in names and not trays(port)[-1]["title"]
        click(port, "Pin to Menu Bar")
        pump(port, 3)
        assert trays(port)[-1]["title"] == "5 / 2" and "Street 005" in trays(port)[-1]["tooltip"]
        click(port, "5 classic, 2 electric, 7 docks")
        assert opened(port) == ["https://google.com/maps?q=40.505,-73.9"]
    # After a restart the menu comes back with the region it was started with.
    with drive(data, "bikeshare-station-status", site, effects=TRAY) as port:
        port.request("background.activate", key="favorite-stations", data={})
        pump(port, 1)
        assert trays(port)[-1]["title"] == "5 / 2"
        site.down = (503, "down")
        port.request("background.activate", key="other", data={}, error="Unknown")
        click(port, "Remove This Item")
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "favorite-stations"})


# --- Spirii Go --------------------------------------------------------------------------------

def charger(number, lat, platform="spirii"):
    return {"id": number, "name": f"Lader {number} 🔌", "address": "Vej 1", "zipCode": "2100", "city": "København", "platform": platform,
            "coordinates": {"latitude": lat, "longitude": 12.5}, "power": {"min": 11, "max": 22}, "evseCount": 4, "available": number % 3}


def prices():
    """One price per quarter of an hour, from the start of this hour."""
    start = datetime.now().replace(minute=0, second=0, microsecond=0)
    found = []
    for n in range(40):
        at = start + timedelta(minutes=15 * n)
        end = at + timedelta(minutes=15)
        found.append({"price_components": [{"type": "ENERGY", "price": 2 + n // 4}],
                      "restrictions": {"start_time": f"{at:%H:%M}", "end_time": f"{end:%H:%M}", "start_date": f"{at:%Y-%m-%d}", "end_date": f"{at + timedelta(days=1):%Y-%m-%d}"}})
    return found


POINT = "DK.SPI.Z7960*1"


def spirii():
    return Site({
        "GET app.spirii.dk/api/v2/locations": [charger(1, 55.9), charger(3, 55.7), charger(2, 55.6, "other")],
        "GET app.spirii.dk/api/v2/location/3": {"name": "Lader", "evse": [
            {"id": POINT, "status": "Available", "type": "sType2", "maxPower": 22, "pricing": {"amount": 3.5, "currency": "DKK"}},
            {"id": "DK.SPI.B*2", "status": "OutOfService", "type": "cCCS2", "maxPower": 150}]},
        f"GET app.spirii.dk/api/evse/{POINT}": {"evseId": POINT, "status": "Available", "type": "sType2", "maxPower": 22,
                                                "price": {"currency": "DKK", "elements": prices()}},
        "GET app.spirii.dk/api/evse/DK.SPI.B*2": {"evseId": "DK.SPI.B*2", "status": "Available", "price": {"perKwh": 4.25, "currency": "DKK"}}})


def test_spirii_nearby(data):
    site = spirii()
    with drive(data, "spirii-go", site) as port:
        place = {"lat": "55,68", "lon": "12.5"}
        assert "Check the Location" in says(port.open("nearby-locations", preferences={"lat": "north", "lon": "1"})[1])
        assert not site.calls
        session, view = fails_then_recovers(port, site, "nearby-locations", preferences=place)
        assert titles(view) == ["Lader 3 🔌", "Lader 1 🔌"] and site.calls[-1][1] == {"lat": "55.68", "lon": "12.5"}
        assert extras(items(view)[0]) == ["11–22 kW", "0/4 free", "2.2 km"]
        press(port, session, view, "Open in Maps", "Lader 3 🔌")
        assert opened(port)[0].startswith("https://maps.apple.com/?q=Lader") and "55.7" in opened(port)[0]
        view = press(port, session, view, "Show Chargepoints", "Lader 3 🔌")
        assert extras(item(view, POINT)) == ["3.50 DKK/kWh", "22 kW", "Available"]
        press(port, session, view, "Copy Chargepoint ID", POINT)
        assert POINT in copied(port)
        view = press(port, session, view, "Show Prices", "DK.SPI.B*2")
        assert item(view, "Out of Service") and item(view, "Price Now")["subtitle"] == "4.25 DKK/kWh"
        view = back(port, session, back(port, session, view))
        assert titles(view) == ["Lader 3 🔌", "Lader 1 🔌"]


@mac_only
def test_spirii_asks_the_mac_where_it_is(data):
    site, tools = spirii(), FakeTools(data)
    with drive(data, "spirii-go", site) as port:
        assert "install CoreLocationCLI" in says(port.open("nearby-locations")[1]) and not site.calls
    tools.put("CoreLocationCLI", "print('55.680000 12.500000')")
    with drive(data, "spirii-go", site, env=tools.env) as port:
        _, view = port.open("nearby-locations")
        assert titles(view) == ["Lader 3 🔌", "Lader 1 🔌"] and site.calls[-1][1] == {"lat": "55.68", "lon": "12.5"}
    assert tools.calls() == [["CoreLocationCLI"]]


def test_spirii_my_chargepoint(data):
    site = spirii()
    with drive(data, "spirii-go", site) as port:
        assert "No Chargepoint Chosen" in says(port.open("my-chargepoint")[1])
        session, view = fails_then_recovers(port, site, "my-chargepoint", preferences={"favoriteEvseId": POINT})
        assert item(view, "Available") and item(view, "Price Now")["subtitle"] == "2.00 DKK/kWh"
        assert [i["subtitle"] for i in items(view) if i["id"].startswith("cheap")] == ["2.00 DKK/kWh", "3.00 DKK/kWh", "4.00 DKK/kWh"]
        hours = [i for i in items(view) if i["id"].startswith("slot")]
        assert len(hours) == 10 and extras(hours[0]) == ["Low"] and extras(hours[-1]) == ["High"]
        press(port, session, view, "Copy Price", "Price Now")
        assert "2.00 DKK/kWh" in copied(port)
        _, view = port.open("my-chargepoint", preferences={"favoriteEvseId": POINT, "priceGranularity": "15min"})
        assert len([i for i in items(view) if i["id"].startswith("slot")]) >= 36
        assert "Unknown Chargepoint" in says(port.open("my-chargepoint", preferences={"favoriteEvseId": "nope"})[1])


# --- Tesla ------------------------------------------------------------------------------------

VIN, TESSIE = "5YJXCAE43LF123456", "tessie-secret-token"
TESLA = {"tessieApiKey": TESSIE, "VIN": VIN, "temperature": "celsius", "distance": "km"}
CAR = {"display_name": "Молния *1*", "state": "online", "vehicle_config": {"car_type": "modely", "exterior_color": "DeepBlue"},
       "vehicle_state": {"car_version": "2026.44.1 abc", "locked": True, "sentry_mode": False, "odometer": 10000, "df": 0, "ft": 1, "timestamp": 1798080000000},
       "charge_state": {"battery_level": 71, "usable_battery_level": 70, "battery_range": 200, "charging_state": "Charging", "minutes_to_full_charge": 95,
                        "charger_power": 11, "charge_limit_soc": 80},
       "climate_state": {"is_climate_on": True, "inside_temp": 21.4, "outside_temp": 3}, "drive_state": {"shift_state": None, "speed": None}}
COMMANDS = {"turnClimateOn": "start_climate", "turnClimateOff": "stop_climate", "turnSentryOn": "enable_sentry", "turnSentryOff": "disable_sentry",
            "honk": "honk", "fart": "remote_boombox", "openChargeDoor": "open_charge_port", "closeChargeDoor": "close_charge_port",
            "startCharging": "start_charging", "stopCharging": "stop_charging", "flashLights": "flash", "startDefrost": "start_max_defrost",
            "stopDefrost": "stop_max_defrost"}


def tesla():
    def known(answer):
        return lambda query, body, headers: answer if headers.get("authorization") == f"Bearer {TESSIE}" else (401, {"error": "Access token required"})
    base = f"api.tessie.com/{VIN}"
    return Site({f"GET {base}/state": known(CAR),
                 f"GET {base}/tire_pressure": known({"front_left": 2.9, "front_right": 2.8, "rear_left": 3.0, "rear_right": 2.9, "timestamp": 1798080000}),
                 f"GET {base}/charges": known({"results": [
                     {"id": 1, "started_at": 1798000000, "ended_at": 1798005400, "starting_battery": 20, "ending_battery": 80, "miles_added": 100, "cost": 12.5, "is_supercharger": True, "location": "Köln"},
                     {"id": 2, "started_at": 1797000000, "ended_at": 1797000600, "starting_battery": 50, "ending_battery": 52, "miles_added": 5, "cost": 0},
                     {"id": 3, "started_at": 1796000000, "ended_at": 1796000600, "starting_battery": 50, "ending_battery": 53, "miles_added": 5, "cost": None}]}),
                 f"GET {base}/drives": known({"results": [
                     {"id": 1, "started_at": 1798000000, "ended_at": 1798003600, "starting_saved_location": "Дом", "ending_location": "Work Street", "starting_battery": 80,
                      "ending_battery": 70, "average_speed": 50, "max_speed": 100, "ending_odometer": 10000, "odometer_distance": 30, "rated_range_used": 40}]}),
                 **{f"POST {base}/command/{name}": known({"result": True}) for name in COMMANDS.values()}})


def test_tesla_views(data):
    site = tesla()
    with drive(data, "tesla", site, [TESSIE, VIN]) as port:
        assert "Connect Your Tesla" in says(port.open("viewCar")[1])
        assert not site.calls
        session, view = fails_then_recovers(port, site, "viewCar", preferences=TESLA)
        shown = facts(view)
        assert shown["Battery"] == "71%, 322 km" and shown["Battery Status"].startswith("Charging, full in 1 h 35 min at ")
        assert shown["Climate"] == "On, 21°C inside" and shown["Security"] == "Locked, sentry mode off" and shown["Odometer"] == "16,093 km"
        assert "Молния \\*1\\*" in view["root"]["props"]["markdown"] and "Model Y v2026.44.1 abc" in says(view)
        before = len(site.calls)
        assert facts(port.refresh(session)) == shown and len(site.calls) == before + 1

        session, view = fails_then_recovers(port, site, "carStatus", preferences={**TESLA, "temperature": "fahrenheit", "distance": "miles"})
        rows = {i["title"]: extras(i)[0] for i in items(view)}
        assert rows["Openings"] == "Open: front trunk" and rows["Inside"] == "71°F" and rows["Range"] == "200 miles"
        assert rows["Front Left"] == "42 PSI" and rows["Charge Rate"] == "11 kW" and rows["Software"] == "v2026.44.1"
        del site.table[f"GET api.tessie.com/{VIN}/tire_pressure"]
        assert extras(item(press(port, session, view, "Refresh"), "Tire Pressure")) == ["Unavailable"]

        assert "API Key Not Accepted" in says(port.open("viewCar", preferences={**TESLA, "tessieApiKey": "other"})[1])
        assert "Check the VIN" in says(port.open("viewCar", preferences={**TESLA, "VIN": "../x"})[1])


def test_tesla_history_and_tires(data):
    site = tesla()
    with drive(data, "tesla", site, [TESSIE, VIN]) as port:
        _, view = fails_then_recovers(port, site, "tires", preferences=TESLA)
        assert [(i["title"], i["subtitle"]) for i in items(view)][:2] == [("Front Left", "42 PSI"), ("Front Right", "41 PSI")]
        _, view = fails_then_recovers(port, site, "viewCharges", preferences=TESLA)
        first, second, third = items(view)
        assert first["title"] == "20% – 80%, 161 km added" and first["subtitle"] == "1 h 30 min"
        assert extras(first)[1:] == ["Supercharger", "$12.50"] and extras(second)[1:] == ["Free"] and extras(third)[1:] == ["Cost unknown"]
        _, view = fails_then_recovers(port, site, "viewDrives", preferences=TESLA)
        shown = facts(view, titles(view)[0])
        assert (shown["From"], shown["To"], shown["Efficiency"], shown["Duration"]) == ("Дом", "Work Street", "75%", "1 h 0 min")
        site.table[f"GET api.tessie.com/{VIN}/drives"] = {"results": []}
        assert "No Drives Yet" in says(port.open("viewDrives", preferences=TESLA)[1])


def test_tesla_picture(data):
    site = tesla()
    with drive(data, "tesla", site, [TESSIE, VIN]) as port:
        _, view = port.open("viewCar", preferences=TESLA)
        own = view["root"]["props"]["markdown"]
        session, view = port.open("changeImage", preferences=TESLA)
        cells = items(view, "Grid.Item")
        assert len(cells) == 21 and len({c["content"] for c in cells}) == 21
        red = next(c for c in cells if c["id"] == "s-red")
        view = port.act(session, red["actionIds"][0])
        assert "Picture Changed" in notice(view) and next(c for c in items(view, "Grid.Item") if c["id"] == "s-red")["subtitle"] == "In use"
        _, view = port.open("viewCar", preferences=TESLA)
        assert red["content"] in view["root"]["props"]["markdown"] and red["content"] not in own


def test_tesla_controls_ask_and_send_once(data):
    site = tesla()
    with drive(data, "tesla", site, [TESSIE, VIN]) as port:
        for command, api in COMMANDS.items():
            path = f"/command/{api}"
            port.say["response"], questions = 0, len(asked(port))
            session, view = port.open(command, preferences=TESLA)
            assert not site.sent(path) and "Nothing Was Sent" in notice(view) and len(asked(port)) == questions + 1, command
            assert asked(port)[-1]["defaultId"] == asked(port)[-1]["cancelId"] == 0 and facts(view)["Status"] == "Online"
            port.refresh(session)
            press(port, session, view, "Refresh")
            assert not site.sent(path), command
            port.say["response"] = 1
            session, view = port.open(command, preferences=TESLA)
            assert len(site.sent(path)) == 1 and "Nothing" not in notice(view) and notice(view), command
            assert site.sent(path)[0][1] == {"wait_for_completion": "true", "max_attempts": "1"}
            port.refresh(session)
            view = press(port, session, view, "Refresh")
            assert len(site.sent(path)) == 1, f"{command} was sent again by a refresh"
        again = f"{next(c['title'] for c in port.manifest['commands'] if c['name'] == 'stopDefrost')} Again"
        view = press(port, session, view, again)
        assert len(site.sent("stop_max_defrost")) == 2 and "Defrosting Stopped" in notice(view)


def test_tesla_failures_are_not_repeated(data):
    site = tesla()
    with drive(data, "tesla", site, [TESSIE, VIN]) as port:
        for answer, words in [((503, "x"), "may still have done it"), ((408, {}), "may still have done it"), ((429, {}), "limits"),
                              ({"result": False, "reason": f"not_plugged {VIN}"}, "not plugged ***"), ((200, "x"), "not valid JSON")]:
            site.table[f"POST api.tessie.com/{VIN}/command/start_charging"] = answer
            before = len(site.sent("/command/"))
            _, view = port.open("startCharging", preferences=TESLA)
            assert words in notice(view) and view["effects"][0]["style"] == "failure", (words, notice(view))
            assert len(site.sent("/command/")) == before + 1, "a failed command was repeated"
        site.calls.clear()
        port.calls.clear()
        assert "Connect Your Tesla" in says(port.open("honk")[1])
        assert not site.calls and not asked(port)


# --- Tesla Energy -----------------------------------------------------------------------------

APP_SECRET, CODE = "app-secret-77", "NA_code_55"
FLEET = "fleet-api.prd.eu.vn.cloud.tesla.com"
SITE_ID = 42001


class Tokens:
    """A token service that replaces the refresh token on each use."""

    def __init__(self, prefix, first):
        self.prefix, self.first, self.round, self.lifetime = prefix, first, 0, 3600

    def __call__(self, query, body, headers):
        if body["grant_type"] == "refresh_token":
            if body["refresh_token"] != f"{self.prefix}-refresh-{self.round}":
                return 401, {"error": "login_required"}
        elif not self.first(body):
            return 400, {"error": "invalid_grant"}
        self.round += 1
        return {"access_token": f"{self.prefix}-access-{self.round}", "refresh_token": f"{self.prefix}-refresh-{self.round}", "expires_in": self.lifetime}

    def guard(self, answer):
        def check(query, body, headers):
            if headers.get("authorization") != f"Bearer {self.prefix}-access-{self.round}":
                return 401, {"error": "token expired"}
            return answer(query, body, headers) if callable(answer) else answer
        return check


def energy_site():
    tokens = Tokens("tesla", lambda body: body["code"] == CODE and body["client_secret"] == APP_SECRET and body["audience"] == f"https://{FLEET}")

    def history(query, body, headers):
        if query["kind"] == "self_consumption":
            return {"response": {"time_series": [{"solar": 60, "battery": 25}]}}
        now = datetime.now().astimezone()
        entry = {"timestamp": now.isoformat(timespec="seconds"), "solar_energy_exported": 1000, "consumer_energy_imported_from_solar": 3000,
                 "battery_energy_imported_from_solar": 500, "battery_energy_exported": 800, "consumer_energy_imported_from_battery": 800,
                 "consumer_energy_imported_from_grid": 200, "grid_energy_imported": 200, "grid_energy_exported_from_solar": 1000}
        return {"response": {"time_series": [entry]}}

    base = f"GET {FLEET}/api/1"
    site = Site({"POST fleet-auth.prd.vn.cloud.tesla.com/oauth2/v3/token": tokens,
                 f"{base}/products": tokens.guard({"response": [{"vin": "car"}, {"energy_site_id": SITE_ID, "site_name": "Home"}]}),
                 f"{base}/energy_sites/{SITE_ID}/site_info": tokens.guard({"response": {"installation_time_zone": "Europe/Berlin", "components": {"battery_count": 2}}}),
                 f"{base}/energy_sites/{SITE_ID}/calendar_history": tokens.guard(history),
                 f"{base}/energy_sites/{SITE_ID}/live_status": tokens.guard({"response": {"solar_power": 4210, "battery_power": -1200, "grid_power": -900,
                                                                                          "load_power": 2110, "percentage_charged": 63.4}})})
    return site, tokens


SECRETS = [APP_SECRET, CODE, "tesla-access", "tesla-refresh"]


def connect_tesla(port, session, view):
    form = {"client": "client-1", "clientSecret": APP_SECRET, "redirect": "https://example.com/cb", "base": f"https://{FLEET}"}
    code_view = press(port, session, view, "Open Tesla Sign-In", **form)
    page = urlsplit(opened(port)[-1])
    query = {name: values[0] for name, values in parse_qs(page.query).items()}
    assert page.netloc == "auth.tesla.com" and query["scope"] == "openid offline_access energy_device_data"
    return query["state"], code_view


def test_tesla_energy_production(data):
    site, tokens = energy_site()
    with drive(data, "tesla-energy", site, SECRETS) as port:
        session, view = port.open("view-solar-production")
        assert view["root"]["type"] == "Form" and not site.calls
        view = press(port, session, view, "Open Tesla Sign-In", client="client-1", clientSecret="", redirect="example", base="")
        fields = {n["props"].get("id"): n["props"] for n in nodes(view["root"])}
        assert fields["clientSecret"]["error"] and fields["redirect"]["error"] and fields["client"]["defaultValue"] == "client-1"
        state, view = connect_tesla(port, session, view)
        reply = press(port, session, view, "Connect", codeSecret="https://example.com/cb?code=x&state=other")
        assert "another sign-in" in notice(reply) and not site.calls
        reply = press(port, session, reply, "Connect", codeSecret="wrong")
        assert "Tesla Refused" in notice(reply)
        view = press(port, session, reply, "Connect", codeSecret=f"https://example.com/cb?code={CODE}&state={state}")
        assert "Tesla Connected" in notice(view), view
        shown = facts(view)
        assert shown["Solar Production"] == "4.5 kWh" and shown["Home Consumption"] == "4.0 kWh" and shown["Self-Powered"] == "85%"
        assert shown["2 Powerwalls Discharged"] == "800 Wh" and shown["Net Sold to Grid"] == "800 Wh" and shown["From Grid"] == "15%"
        assert "So far today" in says(view) and says(view).count("data:image/svg+xml;base64,") == 4
        assert site.sent("calendar_history")[0][1]["time_zone"] == "Europe/Berlin"
        for title, period in [("Show This Week", "week"), ("Show This Month", "month"), ("Show Year to Date", "year")]:
            view = press(port, session, view, title)
            assert site.calls[-1][1]["period"] == period and facts(view)["Solar Production"] == "4.5 kWh" and "So far" not in says(view)
            chart = next(line for line in says(view).splitlines() if line.startswith("![Grid]"))
            assert b"<rect" in base64.b64decode(chart.split("base64,")[1].rstrip(")"))
        before = len(site.calls)
        press(port, session, view, "Show Today")
        assert len(site.calls) == before, "the answer of the last minutes is used again"
        _, view = port.open("view-solar-production", preferences={"showTodaySummary": False})
        assert "So far today" not in says(view)
    # A new start renews the sign-in when Tesla no longer takes the token, and saves the new one.
    guard = site.table[f"GET {FLEET}/api/1/products"]
    refused = []

    def once(query, body, headers):
        if not refused:
            refused.append(1)
            return 401, {}
        return guard(query, body, headers)
    site.table[f"GET {FLEET}/api/1/products"] = once
    with drive(data, "tesla-energy", site, SECRETS) as port:
        _, view = fails_then_recovers(port, site, "view-solar-production")
        assert facts(view)["Solar Production"] == "4.5 kWh" and tokens.round == 2
    with drive(data, "tesla-energy", site, SECRETS) as port:
        session, view = port.open("view-solar-production")
        assert facts(view) and tokens.round == 2
        port.say["response"] = 0
        press(port, session, view, "Sign Out")
        port.say["response"] = 1
        view = press(port, session, view, "Sign Out")
        assert view["root"]["type"] == "Form" and not list(data.glob("tesla*"))


def test_tesla_energy_menu(data):
    site, tokens = energy_site()
    with drive(data, "tesla-energy", site, SECRETS, effects=TRAY) as port:
        port.open("menu-bar-status")
        assert any(i.get("commandName") == "view-solar-production" for i in trays(port)[-1]["items"]) and not site.calls
        session, view = port.open("view-solar-production")
        _, view = connect_tesla(port, session, view)
        view = press(port, session, view, "Connect", codeSecret=CODE)
        pump(port, 2)
        menu = trays(port)[-1]
        assert menu["title"] == "4.2 kW" and menu["tooltip"] == "Solar 4.2 kW, Powerwall 63%"
        names = [i["title"] for i in menu["items"]]
        assert {"Powerwall: 63%, charging with 1.2 kW", "Grid: selling 900 W", "Home: 2.1 kW"} <= set(names)
    site.down = (503, "down")
    with drive(data, "tesla-energy", site, SECRETS, effects=TRAY) as port:
        port.request("background.activate", key="menu-bar-status", data={})
        pump(port, 1)
        assert "HTTP 503" in trays(port)[-1]["tooltip"]
        site.down = None
        click(port, "Refresh Now")
        assert trays(port)[-1]["title"] == "4.2 kW"
        click(port, "Remove This Item")
        assert ("host.background.release", {"key": "menu-bar-status"}) in port.calls


# --- WLED -------------------------------------------------------------------------------------

def strip(ip, on=True):
    state = {"on": on, "bri": 128, "seg": [{"id": 0, "col": [[255, 0, 0], [0, 0, 0], [0, 0, 0]], "fx": 2, "sx": 10, "ix": 20, "pal": 5, "len": 30}]}

    def change(query, body, headers):
        state.update({key: value for key, value in body.items() if key != "seg"})
        segment = body.get("seg")
        if segment:
            state["seg"][0].update(segment[0] if isinstance(segment, list) else segment)
        return {"success": True}
    return {f"GET {ip}/json/state": lambda *_: json.loads(json.dumps(state)), f"GET {ip}/json/info": {"ver": "0.15"},
            f"GET {ip}/json/eff": ["Solid", "Blink", "Breathe", "RSVD", "-", "Огонь"], f"POST {ip}/json/state": change}, state


DESK, WALL = "192.0.2.10", "192.0.2.11"


def add_strip(port, session, view, name, ip, **more):
    form = press(port, session, view, "Add Device")
    return press(port, session, form, "Add Device", name=name, ip=ip, test=True, **more)


def test_wled_devices(data):
    table, state = strip(DESK)
    site = Site(table)
    with drive(data, "wled-controller", site) as port:
        session, view = port.open("index")
        assert "No Devices Yet" in says(view) and not site.calls
        form = press(port, session, view, "Add Device")
        reply = press(port, session, form, "Add Device", name="", ip="not an address", test=True)
        assert {n["props"]["id"] for n in nodes(reply["root"]) if n["props"].get("error")} == {"name", "ip"} and not site.calls
        view = press(port, session, reply, "Add Device", name="Стол 💡", ip=f"http://{DESK}/", test=True)
        assert "Device Added" in notice(view) and extras(item(view, "Стол 💡")) == ["On, 50%"] and not asked(port)
        reply = add_strip(port, session, view, "Twice", DESK)
        assert "already in the list" in json.dumps(reply)
        view = back(port, session, reply)

        view = press(port, session, view, "Turn On or Off", "Стол 💡")
        assert state["on"] is False and "Turned Off" in notice(view) and extras(item(view, "Стол 💡")) == ["Off"]
        view = press(port, session, view, "Set Color", "Стол 💡")
        view = press(port, session, view, "Set Color", "Blue")
        assert state["on"] is True and state["seg"][0]["col"] == [[0, 0, 255]]
        form = press(port, session, view, "Enter a Color", "Other Color")
        reply = press(port, session, form, "Set Color", color="красный")
        assert "Enter a color" in notice(reply)
        view = press(port, session, reply, "Set Color", color="255, 136, 0")
        assert state["seg"][0]["col"] == [[255, 136, 0]] and "#ff8800" in notice(view)
        view = back(port, session, view)
        view = press(port, session, view, "Set Effect", "Стол 💡")
        assert titles(view) == ["Solid", "Blink", "Breathe", "Огонь"] and extras(item(view, "Breathe")) == ["Active"]
        view = press(port, session, view, "Set Effect", "Огонь")
        assert state["seg"][0]["fx"] == 5 and extras(item(view, "Огонь")) == ["Active"]
        view = back(port, session, view)
        view = press(port, session, view, "Set Brightness", "Стол 💡")
        view = press(port, session, view, "Set Brightness", "25%")
        assert state["bri"] == 64
        form = press(port, session, view, "Enter a Value", "Other Value")
        reply = press(port, session, form, "Set Brightness", level="256")
        assert "0 to 255" in notice(reply) and state["bri"] == 64
        view = back(port, session, press(port, session, reply, "Set Brightness", level="200"))
        assert state["bri"] == 200 and extras(item(view, "Стол 💡")) == ["On, 78%"]

        # A strip without power: the list says so, a change is tried once, and a refresh recovers.
        site.down = (500, "x")
        view = press(port, session, view, "Refresh")
        assert extras(item(view, "Стол 💡")) == ["Not reachable"]
        reply = press(port, session, view, "Turn On or Off", "Стол 💡")
        assert "did not answer" in notice(reply) and reply["effects"][0]["style"] == "failure"
        site.down = None
        view = press(port, session, reply, "Refresh")
        assert extras(item(view, "Стол 💡")) == ["On, 78%"]
        port.say["response"] = 0
        press(port, session, view, "Delete Device", "Стол 💡")
        assert titles(port.open("index")[1]) == ["Стол 💡"]
        # An address where nothing answers can be added after a question.
        reply = add_strip(port, session, view, "Later", "192.0.2.99")
        assert asked(port)[-1]["title"] == "Add the Device Anyway?" and reply["root"]["type"] == "Form"
        port.say["response"] = 1
        view = press(port, session, reply, "Add Device", name="Later", ip="192.0.2.99", test=True)
        assert titles(view) == ["Стол 💡", "Later"] and extras(item(view, "Later")) == ["Not reachable"]
        view = press(port, session, view, "Delete Device", "Стол 💡")
        assert titles(view) == ["Later"] and "Device Deleted" in notice(view)


def test_wled_scenes(data):
    desk_table, desk = strip(DESK)
    wall_table, wall = strip(WALL, on=False)
    site = Site({**desk_table, **wall_table})
    with drive(data, "wled-controller", site) as port:
        assert "No Devices Yet" in says(port.open("create-scene")[1]) and "No Scenes Yet" in says(port.open("set-scene")[1])
        session, view = port.open("index")
        view = add_strip(port, session, view, "Desk", DESK)
        add_strip(port, session, view, "Wall", WALL)

        session, view = port.open("create-scene")
        both = {f"device_{DESK}": True, f"device_{WALL}": True}
        assert {"device_" + DESK, "device_" + WALL} <= {n["props"].get("id") for n in nodes(view["root"])}
        view = press(port, session, view, "Save Scene", name="Kino", **{key: False for key in both})
        assert "needs at least one device" in notice(view)
        broken = site.table.pop(f"GET {WALL}/json/state")
        reply = press(port, session, view, "Save Scene", name="Kino", **both)
        assert "Scene Not Saved" in notice(reply) and "Wall" in notice(reply)
        site.table[f"GET {WALL}/json/state"] = broken
        reply = press(port, session, reply, "Save Scene", name="Kino", description="Вечер", **both)
        assert "Scene Saved" in notice(reply)
        press(port, session, reply, "Save Scene", name="Work", **{**both, f"device_{WALL}": False})

        desk.update(on=False, bri=1)
        desk["seg"][0]["col"] = [[0, 0, 0]]
        wall["on"] = True
        session, view = port.open("set-scene")
        assert titles(view) == ["Kino", "Work"] and extras(item(view, "Kino")) == ["2 devices"]
        before = len(site.sent("POST"))
        reply = press(port, session, view, "Apply Scene", "Kino")
        assert "Scene Applied" in notice(reply) and len(site.sent("POST")) == before + 2
        assert (desk["on"], desk["bri"], desk["seg"][0]["col"][0], wall["on"]) == (True, 128, [255, 0, 0], False)
        site.table[f"POST {WALL}/json/state"] = (500, "x")
        reply = press(port, session, reply, "Apply Scene", "Kino")
        assert "Applied to 1 of 2 Devices" in notice(reply) and len(site.sent("POST")) == before + 4

        view = press(port, session, reply, "Move Up", "Work")
        assert titles(view) == ["Work", "Kino"]
        view = press(port, session, view, "Pin Scene", "Kino")
        assert titles(view) == ["Kino", "Work"] and items(view, "List.Section")[0]["title"] == "Pinned"
        detail = press(port, session, view, "Show Details", "Kino")
        assert facts(detail) == {"Desk": "50%, #ff0000, effect 2", "Wall": "Off"}
        view = back(port, session, detail)
        form = press(port, session, view, "Edit Scene", "Kino")
        view = press(port, session, form, "Save Scene", name="Кино", description="")
        assert titles(view) == ["Кино", "Work"]
        port.say["response"] = 0
        press(port, session, view, "Delete Scene", "Work")
        assert titles(port.open("set-scene")[1]) == ["Кино", "Work"]
        port.say["response"] = 1
        assert titles(press(port, session, view, "Delete Scene", "Work")) == ["Кино"]


# --- Ring -------------------------------------------------------------------------------------

EMAIL, PASSWORD, PIN = "anna@example.com", "correct horse", "123456"
DOOR, GATE = {"id": 11, "kind": "intercom_handset_audio", "description": "Подъезд 🚪", "alerts": {"connection": "online"}, "battery_life": "88"}, \
    {"id": 12, "kind": "intercom_handset_video", "description": "Gate", "alerts": {"connection": "offline"}, "battery_life": 12}


def ring(doors):
    def first(body):
        return (body["username"], body["password"]) == (EMAIL, PASSWORD)
    tokens = Tokens("ring", first)

    def log_in(query, body, headers):
        assert headers["user-agent"] == "android:com.ringapp"
        if body["grant_type"] == "password":
            assert len(headers["hardware_id"]) == 32
            if not first(body):
                return 401, {"error": "access_denied", "error_description": "invalid user credentials"}
            if headers.get("2fa-code") != PIN:
                return 412, {"tsv_state": "sms", "phone": "+49xxx55"} if "2fa-code" not in headers else {"error": "Verification Code is invalid"}
        return tokens(query, body, headers)
    site = Site({"POST oauth.ring.com/oauth/token": log_in,
                 "GET api.ring.com/clients_api/ring_devices": tokens.guard({"doorbots": [], "other": [{"id": 1, "kind": "doorbell"}, *doors]}),
                 **{f"PUT api.ring.com/commands/v1/devices/{d['id']}/device_rpc": tokens.guard({"result": "ok"}) for d in doors}})
    return site, tokens


RING_SECRETS = [PASSWORD, PIN, "ring-access", "ring-refresh"]


def ring_sign_in(port):
    session, view = port.open("authenticate")
    form = press(port, session, view, "Sign In", email=EMAIL, password=PASSWORD)
    return session, press(port, session, form, "Sign In", code=PIN)


def test_ring_authenticate(data):
    site, tokens = ring([DOOR])
    with drive(data, "ring-intercom", site, RING_SECRETS) as port:
        port.open("unlock", error="not signed in")
        session, view = port.open("select-intercom")
        assert "Not Signed In" in says(view)
        press(port, session, view, "Sign In")
        assert port.calls[-1] == ("host.window.launchCommand", {"commandName": "authenticate", "launchContext": {}})
        assert not site.calls

        session, view = port.open("authenticate")
        reply = press(port, session, view, "Sign In", email="anna", password="")
        assert not site.calls and {n["props"]["id"] for n in nodes(reply["root"]) if n["props"].get("error")} == {"email", "password"}
        reply = press(port, session, reply, "Sign In", email=EMAIL, password="wrong")
        assert "Check your email address and password" in notice(reply)
        assert next(n["props"] for n in nodes(reply["root"]) if n["props"].get("id") == "email")["defaultValue"] == EMAIL
        site.down = (503, "down")
        reply = press(port, session, reply, "Sign In", email=EMAIL, password=PASSWORD)
        assert "HTTP 503" in notice(reply)
        site.down = None
        view = press(port, session, reply, "Sign In", email=EMAIL, password=PASSWORD)
        assert "+49xxx55" in json.dumps(view)
        before = len(site.calls)
        reply = press(port, session, view, "Sign In", code="12a")
        assert "6 digits" in notice(reply) and len(site.calls) == before
        reply = press(port, session, reply, "Sign In", code="654321")
        assert "Wrong Code" in notice(reply)
        view = press(port, session, reply, "Sign In", code="123 456")
        assert "Signed In to Ring" in notice(view) and facts(view)["Account"] == EMAIL
        ids = {call[3]["hardware_id"] for call in site.sent("oauth") if "hardware_id" in call[3]}
        assert len(ids) == 1
        port.say["response"] = 0
        press(port, session, view, "Sign Out")
        assert facts(port.open("authenticate")[1])
        port.say["response"] = 1
        assert press(port, session, view, "Sign Out")["root"]["type"] == "Form"
        port.open("unlock", error="not signed in")


def test_ring_unlock_asks_and_sends_once(data):
    site, tokens = ring([DOOR])
    door = f"PUT api.ring.com/commands/v1/devices/{DOOR['id']}/device_rpc"
    with drive(data, "ring-intercom", site, RING_SECRETS) as port:
        ring_sign_in(port)
        port.say["response"] = 0
        _, reply = port.open("unlock")
        assert not site.sent("PUT") and len(asked(port)) == 1 and "not unlocked" in reply["message"]
        assert DOOR["description"] in asked(port)[0]["title"] and asked(port)[0]["defaultId"] == 0
        port.say["response"] = 1
        _, reply = port.open("unlock")
        assert reply["mode"] == "no-view" and "Unlocked" in reply["message"] and len(site.sent("PUT")) == 1
        params = site.sent("PUT")[0][2]["request"]
        assert params["method"] == "unlock_door" and params["params"]["door_id"] == 0
        good = site.table[door]
        for answer, words in [((503, "x"), "may have opened"), ((504, "x"), "may have opened"), ((429, {}), "HTTP 429"), ((401, {}), "HTTP 401"),
                              ({"error": {"message": "device offline"}}, "device offline")]:
            site.table[door] = answer
            before = len(site.sent("PUT"))
            port.open("unlock", error=words)
            assert len(site.sent("PUT")) == before + 1, "a failed unlock was repeated"
        site.table[door] = good
        # The dialog itself fails: nothing is sent.
        port.effects["host.dialog.confirm"] = RuntimeError("no dialog")
        before = len(site.sent("PUT"))
        port.open("unlock", error="no dialog")
        assert len(site.sent("PUT")) == before
        site.table["GET api.ring.com/clients_api/ring_devices"] = {"other": []}
        port.open("unlock", error="no Ring Intercom")


def test_ring_select_intercom(data):
    site, tokens = ring([DOOR, GATE])
    with drive(data, "ring-intercom", site, RING_SECRETS) as port:
        ring_sign_in(port)
        _, reply = port.open("unlock")
        assert port.calls[-1] == ("host.window.launchCommand", {"commandName": "select-intercom", "launchContext": {"reason": "no-default"}})
        assert not site.sent("PUT") and "several intercoms" in reply["message"]
        session, view = fails_then_recovers(port, site, "select-intercom")
        assert extras(item(view, DOOR["description"])) == ["Battery 88%", "Online"] and extras(item(view, "Gate")) == ["Battery 12%", "Offline"]
        view = press(port, session, view, "Set as Default", "Gate")
        assert extras(item(view, "Gate"))[0] == "Default" and not site.sent("PUT")
        port.open("unlock")
        assert [call[0] for call in site.sent("PUT")] == [f"PUT api.ring.com/commands/v1/devices/{GATE['id']}/device_rpc"]
        port.say["response"] = 0
        press(port, session, view, "Unlock Door", DOOR["description"])
        assert len(site.sent("PUT")) == 1
        port.say["response"] = 1
        reply = press(port, session, view, "Unlock Door", DOOR["description"])
        assert len(site.sent("PUT")) == 2 and "Unlocked" in notice(reply)
        port.refresh(session)
        press(port, session, reply, "Refresh", "Gate")
        assert len(site.sent("PUT")) == 2
    # The next start renews the sign-in. The new refresh token is saved, so the one after works too.
    for expected in (2, 3):
        guard = site.table["GET api.ring.com/clients_api/ring_devices"]
        refused = []
        site.table["GET api.ring.com/clients_api/ring_devices"] = lambda *call: guard(*call) if refused else refused.append(1) or (401, {})
        with drive(data, "ring-intercom", site, RING_SECRETS) as port:
            assert len(titles(port.open("select-intercom")[1])) == 2 and tokens.round == expected
        site.table["GET api.ring.com/clients_api/ring_devices"] = guard
    tokens.round = 99
    with drive(data, "ring-intercom", site, RING_SECRETS) as port:
        session, view = port.open("select-intercom")
        assert "no longer accepts" in says(view)
        assert "Not Signed In" in says(press(port, session, view, "Refresh"))


# --- Yandex -----------------------------------------------------------------------------------

LAMP, CURTAIN = "lamp-1", "curtain-1"
YANDEX = {"clientId": "yandex-client"}


def yandex():
    verifier = {}

    def first(body):
        digest = base64.urlsafe_b64encode(hashlib.sha256(body["code_verifier"].encode()).digest()).rstrip(b"=").decode()
        return body["code"] == "7654321" and digest == verifier.get("challenge") and body["redirect_uri"] == "https://oauth.yandex.ru/verification_code"
    tokens = Tokens("yandex", first)
    light = {"on": False, "bright": 50}

    def info(query, body, headers):
        return {"status": "ok", "rooms": [{"id": "r", "name": "Кухня"}],
                "scenarios": [{"id": "s 1", "name": "Доброе утро", "is_active": True}, {"id": "s2", "name": "Old", "is_active": False}],
                "devices": [
                    {"id": "t", "name": "Датчик", "type": "devices.types.sensor", "room": None, "capabilities": [],
                     "properties": [{"parameters": {"instance": "temperature", "unit": "unit.temperature.celsius"}, "state": {"instance": "temperature", "value": 21.456}}]},
                    {"id": CURTAIN, "name": "Ворота", "type": "devices.types.openable", "room": "r", "properties": [],
                     "capabilities": [{"type": "devices.capabilities.on_off", "state": {"instance": "on", "value": False}}]},
                    {"id": LAMP, "name": "Лампа", "type": "devices.types.light", "room": "r", "properties": [], "capabilities": [
                        {"type": "devices.capabilities.on_off", "state": {"instance": "on", "value": light["on"]}},
                        {"type": "devices.capabilities.range", "parameters": {"instance": "brightness", "range": {"min": 0, "max": 100, "precision": 25}},
                         "state": {"instance": "brightness", "value": light["bright"]}},
                        {"type": "devices.capabilities.color_setting", "parameters": {"color_model": "hsv", "color_scene": {"scenes": [{"id": "night"}]}}, "state": None}]}]}

    def act(query, body, headers):
        for device in body["devices"]:
            state = device["actions"][0]["state"]
            if state["instance"] == "on" and device["id"] == LAMP:
                light["on"] = state["value"]
            if state["instance"] == "brightness":
                light["bright"] = state["value"]
        return {"status": "ok", "devices": [{"id": d["id"], "capabilities": [{"state": {"action_result": {"status": "DONE"}}}]} for d in body["devices"]]}
    site = Site({"POST oauth.yandex.com/token": tokens, "GET api.iot.yandex.net/v1.0/user/info": tokens.guard(info),
                 "POST api.iot.yandex.net/v1.0/devices/actions": tokens.guard(act),
                 "POST api.iot.yandex.net/v1.0/scenarios/s 1/actions": tokens.guard({"status": "ok"})})
    return site, tokens, verifier, light


def connect_yandex(port, session, view, verifier):
    form = press(port, session, view, "Open Yandex Sign-In")
    query = parse_qs(urlsplit(opened(port)[-1]).query)
    verifier["challenge"] = query["code_challenge"][0]
    assert query["client_id"] == ["yandex-client"] and query["scope"] == ["iot:view iot:control"] and query["code_challenge_method"] == ["S256"]
    return form


def test_yandex_devices(data):
    site, tokens, verifier, light = yandex()
    with drive(data, "yandex-smart-home", site, ["7654321", "yandex-access", "yandex-refresh"]) as port:
        assert "Client ID Needed" in says(port.open("devices")[1])
        session, view = port.open("devices", preferences=YANDEX)
        early = press(port, session, press(port, session, view, "Enter Code"), "Connect", codeSecret="7654321")
        assert "Open Yandex First" in notice(early) and not site.calls
        form = connect_yandex(port, session, back(port, session, early), verifier)
        reply = press(port, session, form, "Connect", codeSecret="1111111")
        assert "Yandex Refused the Code" in notice(reply)
        view = press(port, session, reply, "Connect", codeSecret=" 7654321 ")
        assert "Yandex Connected" in notice(view) and titles(view) == ["Ворота", "Лампа", "Датчик"]
        assert [s["title"] for s in items(view, "List.Section")] == ["Кухня", "No Room"]
        assert extras(item(view, "Датчик")) == ["Temperature 21.46°C"]

        view = press(port, session, view, "Turn On", "Лампа")
        assert light["on"] is True and extras(item(view, "Лампа")) == ["50%", "On"] and not asked(port)
        settings = press(port, session, view, "Light Settings", "Лампа")
        assert extras(item(settings, "50%")) == ["Active"]
        settings = press(port, session, settings, "Set Brightness", "75%")
        assert light["bright"] == 75 and extras(item(settings, "75%")) == ["Active"]
        settings = press(port, session, settings, "Set Color", "Green")
        assert site.sent("devices/actions")[-1][2]["devices"][0]["actions"][0] == {
            "type": "devices.capabilities.color_setting", "state": {"instance": "hsv", "value": {"h": 120, "s": 100, "v": 100}}}
        view = back(port, session, settings)
        view = press(port, session, view, "Show Details", "Датчик")
        assert facts(view, "Датчик")["Temperature"] == "21.46°C"

        # Something that opens asks first.
        before = len(site.sent("devices/actions"))
        port.say["response"] = 0
        press(port, session, view, "Turn On", "Ворота")
        assert len(site.sent("devices/actions")) == before and "Ворота" in asked(port)[-1]["title"]
        port.say["response"] = 1
        view = press(port, session, view, "Turn On", "Ворота")
        assert len(site.sent("devices/actions")) == before + 1

        # A refusal and a broken service are shown and not repeated.
        good = site.table["POST api.iot.yandex.net/v1.0/devices/actions"]
        for answer, words in [({"status": "ok", "devices": [{"capabilities": [{"state": {"action_result": {"status": "ERROR", "error_code": "DEVICE_UNREACHABLE"}}}]}]}, "cannot be reached"),
                              ((503, "x"), "HTTP 503")]:
            site.table["POST api.iot.yandex.net/v1.0/devices/actions"] = answer
            before = len(site.sent("devices/actions"))
            view = press(port, session, view, "Turn Off", "Лампа")
            assert words in notice(view) and len(site.sent("devices/actions")) == before + 1
            view = press(port, session, view, "Refresh", "Лампа")
        site.table["POST api.iot.yandex.net/v1.0/devices/actions"] = good
        session, view = fails_then_recovers(port, site, "devices", preferences=YANDEX)
        assert len(titles(view)) == 3
        # Another application needs its own sign-in.
        assert "Connect Yandex" in says(port.open("devices", preferences={"clientId": "other"})[1])


def test_yandex_scenarios(data):
    site, tokens, verifier, _ = yandex()
    tokens.lifetime = 90
    with drive(data, "yandex-smart-home", site, ["7654321", "yandex-access", "yandex-refresh"]) as port:
        session, view = port.open("scenarios", preferences=YANDEX)
        form = connect_yandex(port, session, view, verifier)
        press(port, session, form, "Connect", codeSecret="7654321")
        session, view = fails_then_recovers(port, site, "scenarios", preferences=YANDEX)
        assert titles(view) == ["Доброе утро"]
        port.say["response"] = 0
        press(port, session, view, "Run Scenario", "Доброе утро")
        assert not site.sent("scenarios")
        port.say["response"] = 1
        reply = press(port, session, view, "Run Scenario", "Доброе утро")
        assert len(site.sent("scenarios")) == 1 and "Scenario Started" in notice(reply)
        port.refresh(session)
        reply = press(port, session, reply, "Refresh")
        assert len(site.sent("scenarios")) == 1
        # Yandex takes the access back.
        tokens.round = 50
        assert "no longer accepts" in says(press(port, session, reply, "Refresh"))
        assert "Connect Yandex" in says(port.open("scenarios", preferences=YANDEX)[1])


# --- BSR --------------------------------------------------------------------------------------

def waste(name, kind, number, color="brown"):
    return {"id": f"ab{number}", "synonymTitle": name, "fractionTitle": kind, "synonymDisposalPositive": ["Biogut-Tonne"], "iconColorVariant": color,
            "widgetsText": [["Entsorgung", "<ul><li>Bitte &amp; danke</li></ul>"]]}


def test_bsr_search(data):
    guide = [waste("Kuchen", "Bioabfall", 1), waste("Käsekuchen", "Bioabfall", 2), *[waste(f"Ding {n}", "Hausmüll", 100 + n, "grey") for n in range(150)]]
    site = Site({"GET www.bsr.de/abc-synonyms.json": guide})
    with drive(data, "bsr-entsorgung", site) as port:
        site.down = (503, "x")
        session, view = port.open("search-waste")
        press(port, session, view, "Search on BSR.de")
        assert opened(port) == ["https://www.bsr.de/suche?q=Abfall"]
        session, view = fails_then_recovers(port, site, "search-waste")
        assert len(items(view)) == 100 and "First 100 of 152" in items(view, "List.Section")[0]["title"]
        before = len(site.calls)
        view = port.search(session, "kuchen")
        assert titles(view) == ["Kuchen", "Käsekuchen"] and len(site.calls) == before, "the guide is downloaded once"
        assert extras(item(view, "Kuchen")) == ["Biogut-Tonne"]
        press(port, session, view, "Copy Disposal Tip", "Kuchen")
        assert "Bitte & danke" in copied(port)
        press(port, session, view, "Open on BSR.de", "Käsekuchen")
        assert opened(port)[-1] == "https://www.bsr.de/k%C3%A4sekuchen-ab2"
        detail = press(port, session, view, "Show Disposal Tip", "Kuchen")
        assert "Bitte & danke" in says(detail) and facts(detail)["Goes Into"] == "Biogut-Tonne"
        assert titles(back(port, session, detail)) == ["Kuchen", "Käsekuchen"]
        view = port.search(session, "космос 🚀")
        assert "Nothing Found" in says(view)
        press(port, session, view, "Search on BSR.de")
        assert unquote(opened(port)[-1]).endswith("космос 🚀")


def test_bsr_calendar(data):
    today = datetime.now().date()

    def ics(*events):
        return "BEGIN:VCALENDAR\r\n" + "".join(f"BEGIN:VEVENT\r\nDTSTART;VALUE=DATE:{day:%Y%m%d}\r\nSUMMARY:{what}\r\nEND:VEVENT\r\n" for day, what in events) + "END:VCALENDAR"

    def month(query, body, headers):
        if int(query["month"]) == today.month:
            return 200, ics((today - timedelta(days=1), "Gestern"), (today, "Abholung Hausmüll"), (today, "Abholung Biogut"))
        return 200, ics((today + timedelta(days=40), "Abholung Wertstoffe"))
    address = "GET umnewforms.bsr.de/p/de.bsr.adressen.app/plzSet/plzSet"
    site = Site({address: [{"value": "0980123", "label": "x"}], "GET umnewforms.bsr.de/p/de.bsr.adressen.app/abfuhr/kalender/ics/0980123": month})
    home = {"street": "Straße der Pariser Kommune", "houseNumber": "8"}
    with drive(data, "bsr-entsorgung", site) as port:
        session, view = port.open("collection-calendar")
        assert "Enter Your Address" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        for down in [(503, "x"), (200, "no json")]:
            site.down = down
            session, view = port.open("collection-calendar", preferences=home)
            assert "BSR" in says(view) and not titles(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        first, second = items(view)
        assert "Hausmüll" in first["subtitle"] and "Biogut" in first["subtitle"] and extras(first) == ["Today"] and extras(second) == ["in 40 days"]
        assert site.sent("plzSet")[-1][1]["searchQuery"] == "Straße der Pariser Kommune:::8"
        press(port, session, view, "Copy Date", first["title"])
        assert "Abholung Hausmüll, Abholung Biogut" in copied(port)
        site.table[address] = []
        assert "Address Not Found" in says(press(port, session, view, "Refresh"))


# --- Hue Palette ------------------------------------------------------------------------------

LEVELS = ["100", "200", "300", "400", "50", "500", "600", "700", "800", "900"]
SHADES = {level: f"#{int(level):06x}" for level in LEVELS}


def hue():
    return Site({"GET raw.githubusercontent.com/ridemountainpig/hue/refs/heads/main/public/hue.json": [
                     {"name": "8008", "colors": [], "tailwind_colors": SHADES}, {"name": "Broken"}, {"name": "nord", "tailwind_colors": SHADES}],
                 "GET www.hue-palette.com/api/hue-generator": lambda query, *_: {"colors": [], "tailwind_colors": SHADES}})


def test_hue_palettes(data):
    site = hue()
    with drive(data, "hue-palette", site) as port:
        session, view = fails_then_recovers(port, site, "hue-palette")
        assert titles(view) == ["8008", "nord"]
        press(port, session, view, "Open in Browser", "nord")
        assert opened(port)[-1] == "https://www.hue-palette.com/nord"
        shown = press(port, session, view, "Show Palette", "8008")
        cells = items(shown, "Grid.Item")
        assert [c["subtitle"] for c in cells] == sorted(LEVELS, key=int) and cells[0]["content"] == {"color": SHADES["50"]}
        port.act(session, cells[2]["actionIds"][0])
        assert SHADES["200"] in copied(port)
        press(port, session, shown, "Copy Tailwind 4 Theme")
        assert "--color-8008-50: #000032;" in copied(port)
        press(port, session, shown, "Copy Tailwind 3 Colors")
        assert "900: " in copied(port)
        assert titles(back(port, session, shown)) == ["8008", "nord"]


def test_hue_generator_and_history(data):
    site = hue()
    with drive(data, "hue-palette", site) as port:
        assert "No Palettes Yet" in says(port.open("hue-generate-record")[1])
        for wrong in [{"hueName": "Море"}, {"hueName": "x" * 15}, {"hueColorOne": "12345"}, {"hueColorTwo": "🎨"}]:
            _, view = port.open("hue-generator", arguments={"hueName": "Sea 2", "hueColorOne": "#f80", "hueColorTwo": "0000FF", **wrong})
            assert "Check the" in says(view)
        assert not site.calls
        session, view = fails_then_recovers(port, site, "hue-generator", arguments={"hueName": "Sea 2", "hueColorOne": "#f80", "hueColorTwo": "0000FF"})
        assert site.calls[-1][1] == {"hueColor": "ff8800-0000ff"} and len(items(view, "Grid.Item")) == 10
        port.refresh(session)
        press(port, session, view, "Open in Browser")
        assert opened(port)[-1] == "https://www.hue-palette.com/hue/Sea%202/000032-000384"
        _, view = fails_then_recovers(port, site, "random-hue-generator")
        name = items(view, "Grid.Section")[0]["title"]
        colors = site.calls[-1][1]["hueColor"].split("-")
        assert name.isalpha() and len(name) <= 14 and len(colors) == 2 and all(len(c) == 6 for c in colors)

        session, view = port.open("hue-generate-record")
        assert titles(view) == [name, "Sea 2"]
        view = press(port, session, view, "Add Star", "Sea 2")
        assert titles(view) == ["Sea 2", name] and "Starred" in extras(item(view, "Sea 2"))
        port.say["response"] = 0
        press(port, session, view, "Remove from History", name)
        assert len(titles(port.open("hue-generate-record")[1])) == 2
        port.say["response"] = 1
        assert titles(press(port, session, view, "Remove from History", name)) == ["Sea 2"]
    with drive(data, "hue-palette", site) as port:
        assert titles(port.open("hue-generate-record")[1]) == ["Sea 2"]


if __name__ == "__main__":
    run(globals())
