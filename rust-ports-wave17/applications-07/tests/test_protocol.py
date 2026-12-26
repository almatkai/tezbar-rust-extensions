"""Protocol tests for the applications-07 lane. Run through tools/remote.py."""
import json
import os
from pathlib import Path
import struct
import sys
import time
from urllib.parse import parse_qs
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
OPEN, COPY, PICTURE, ASK = "host.shell.open", "host.clipboard.write", "host.clipboard.writeImage", "host.dialog.confirm"
SETTINGS, HIDE, LAUNCH, LEAVE = "host.settings.open", "host.window.visibility", "host.window.launchCommand", "host.navigation.popToRoot"
FINE = {name: {"ok": True} for name in (OPEN, COPY, PICTURE, SETTINGS, HIDE, LAUNCH, LEAVE)}
YES, NO = {"response": 1}, {"response": 0}


def port(slug, folder, origin=None, answer=YES, env=None, **more):
    return Port(BINS, LANE, slug, folder / "data", {**FINE, ASK: answer, **more}, origin=origin, env=env)


def called(it, method):
    return [params for name, params in it.calls if name == method]


def copied(it):
    return called(it, COPY)[-1]["text"]


def opened(it):
    return called(it, OPEN)[-1]["target"]


def item(view, title):
    return next(props for props in items(view) if props["title"] == title)


def dump(view):
    return json.dumps(view, ensure_ascii=False)


def words(view):
    """The Markdown of a page."""
    return view["root"]["props"]["markdown"]


def names(view, props=None):
    ids = props.get("actionIds") if props else None
    return [entry["title"] for entry in view["actions"] if ids is None or entry["id"] in ids]


def accessories(props):
    return [a.get("text") or a["tag"]["value"] for a in props.get("accessories", [])]


def facts(view):
    """The side panel of a page or of all rows, as pairs."""
    return [(n["props"].get("title"), n["props"].get("text")) for n in nodes(view["root"]) if n["type"].endswith((".Label", ".Link"))]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")}


def pick(it, session, view, value):
    """Chooses an entry of the dropdown beside the search field."""
    return it.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def back(it, session, view):
    return it.act(session, view["root"]["props"]["backActionId"])


def until(it, session, view, good, seconds=20):
    """Asks for updates, as the app does when the extension reports one, until the page is right."""
    end = time.monotonic() + seconds
    while not good(view):
        assert time.monotonic() < end, f"It never became right: {json.dumps(view['root'], ensure_ascii=True)[:1500]}"
        time.sleep(0.05)
        newer = it.refresh(session)
        view = newer if isinstance(newer, dict) and "root" in newer else view
    return view


def kept(folder):
    """Everything the extension wrote for itself."""
    files = [path for path in (folder / "data").rglob("*") if path.is_file()]
    return "\n".join(path.read_bytes().decode("utf-8", "replace") for path in files)


def header(call, name):
    return next((value for key, value in call[4].items() if key.lower() == name), None)


# Leafcast

LAMP, TOKEN = "192.168.1.5", "tOkEn0123456789"


class Lamp:
    def __init__(self):
        self.on, self.level, self.effect, self.effects = True, 50, "Sunset", ["Aurora", "Sunset", "Ocean"]
        self.pairing = self.broken = False
        self.changes = []

    def __call__(self, method, host, path, query, headers, body):
        assert (host, query) == (LAMP, ""), (host, query)
        if self.broken:
            return 500, f"<html>{TOKEN}</html>"
        if (method, path) == ("POST", "/api/v1/new"):
            return (200, {"auth_token": TOKEN}) if self.pairing else (403, "")
        own, _, rest = path.removeprefix("/api/v1/").partition("/")
        if own != TOKEN:
            return 401, ""
        if method == "PUT":
            sent = json.loads(body) if body else None
            self.changes.append((rest, sent))
            if rest == "state":
                self.on = sent.get("on", {}).get("value", self.on)
                self.level = sent.get("brightness", {}).get("value", self.level)
            if rest == "effects":
                self.effect = sent["select"]
            return 204, ""
        if rest == "effects/effectsList":
            return 200, self.effects
        assert rest == "", rest
        state = {"on": {"value": self.on}, "brightness": {"value": self.level, "max": 100}}
        return 200, {"name": "Shapes", "serialNo": "S123", "state": state, "effects": {"select": self.effect, "effectsList": self.effects}}


def paired(it, lamp):
    """Pairs with the lamp the way a user does."""
    lamp.pairing = True
    session, view = it.open("pair-device")
    view = it.act(session, action(view, "Save Device Address"), deviceAddress=LAMP)
    view = it.act(session, action(view, "Pair Device"))
    assert "successfully paired" in dump(view)
    return session, view


def test_leafcast_pairs_and_keeps_the_token_secret(folder):
    lamp = Lamp()
    with web(lamp) as (origin, seen), port("leafcast", folder, origin, env={"TEZBAR_PORT_FIXTURE_LAMPS": f"Shapes|{LAMP};Else|8.8.8.8"}) as it:
        for command in ("identify", "toggle-power", "next-effect", "previous-effect", "brightness-up", "brightness-down"):
            it.open(command, error="Device is not paired")
        session, view = it.open("pair-device")
        view = it.act(session, action(view, "Save Device Address"), error="Check the Form", deviceAddress="8.8.8.8")
        assert "own network" in fields(view)["deviceAddress"]["error"]
        view = it.act(session, action(view, "Attempt Auto-Scan"), deviceAddress="8.8")
        assert (fields(view)["deviceAddress"]["value"], fields(view)["deviceAddress"]["replacementBase"]) == (LAMP, "8.8")
        view = it.act(session, action(view, "Save Device Address"), deviceAddress=LAMP)
        assert "Ready to pair" in dump(view) and not seen
        view = it.act(session, action(view, "Pair Device"), error="Pairing Failed")
        assert "pairing mode" in dump(view) and len(seen) == 1
        lamp.pairing = True
        view = it.act(session, action(view, "Pair Device"))
        assert "successfully paired" in dump(view) and TOKEN not in dump(view) and TOKEN not in kept(folder)
        it.act(session, action(view, "Open Control Lights"))
        assert called(it, LAUNCH)[-1]["commandName"] == "control-lights"
        view = it.act(session, action(view, "Identify Device"))
        assert lamp.changes == [("identify", None)]
        view = it.act(session, action(view, "Change Device Address"))
        assert "Save Device Address" in names(view)


def test_leafcast_offers_several_devices(folder):
    with port("leafcast", folder, env={"TEZBAR_PORT_FIXTURE_LAMPS": f"One|{LAMP};Two|10.0.0.7"}) as it:
        session, view = it.open("pair-device")
        view = it.act(session, action(view, "Attempt Auto-Scan"), deviceAddress="")
        assert titles(view) == ["One", "Two"]
        view = it.act(session, action(view, "Use This Device", item(view, "Two")))
        assert fields(view)["deviceAddress"]["defaultValue"] == "10.0.0.7"
    with port("leafcast", folder) as it:
        session, view = it.open("pair-device")
        it.act(session, action(view, "Attempt Auto-Scan"), error="No Devices Found", deviceAddress="")


def test_leafcast_acts_without_a_page(folder):
    lamp = Lamp()
    with web(lamp) as (origin, _), port("leafcast", folder, origin) as it:
        paired(it, lamp)
        said = lambda command: it.open(command)[1]["message"]  # noqa: E731
        assert said("toggle-power") == "Lights turned off" and said("toggle-power") == "Lights turned on"
        assert said("next-effect") == "Effect: Ocean" and said("next-effect") == "Effect: Aurora" and said("previous-effect") == "Effect: Ocean"
        assert said("brightness-up") == "Brightness: 60%" and said("brightness-down") == "Brightness: 50%"
        assert said("identify") == "Identifying device"
        lamp.level = 97
        assert said("brightness-up") == "Brightness: 100%"
        before = len(lamp.changes)
        lamp.broken = True
        it.open("toggle-power", error="Couldn't Toggle Power")
        lamp.broken = False
        assert len(lamp.changes) == before and said("toggle-power") == "Lights turned off"


def test_leafcast_controls_the_lights(folder):
    lamp, answers = Lamp(), []
    with web(lamp) as (origin, _), port("leafcast", folder, origin, answer=lambda _: answers.pop(0)) as it:
        session, view = it.open("control-lights")
        assert "Device not paired" in dump(view)
        it.act(session, action(view, "Pair Device"))
        assert called(it, LAUNCH)[-1]["commandName"] == "pair-device"
        paired(it, lamp)
        view = it.act(session, action(view, "Refresh"))
        assert titles(view) == ["Power", "Select effect", "Manage brightness", "Set Color"] and accessories(item(view, "Power")) == ["On"]
        view = it.act(session, action(view, "Turn off"))
        assert lamp.changes[-1] == ("state", {"on": {"value": False}}) and accessories(item(view, "Power")) == ["Off"]

        view = it.act(session, action(view, "Select an Effect"))
        assert titles(view) == lamp.effects
        view = it.act(session, action(view, "Select Effect", item(view, "Aurora")))
        assert lamp.effect == "Aurora" and accessories(item(view, "Select effect")) == ["Aurora"]

        view = it.act(session, action(view, "Add Custom Brightness"))
        view = it.act(session, action(view, "Add Custom Brightness"), error="Check the Form", value="150")
        view = it.act(session, action(view, "Add Custom Brightness"), value="35")
        view = it.act(session, action(view, "Select a Brightness"))
        assert titles(view)[0] == "35% Brightness" and len(titles(view)) == 12
        view = it.act(session, action(view, "Set Brightness", item(view, "35% Brightness")))
        assert lamp.level == 35 and accessories(item(view, "Manage brightness")) == ["35%"]

        view = it.act(session, action(view, "Add Custom Color"))
        view = it.act(session, action(view, "Add Custom Color"), error="Check the Form", color="nope")
        view = it.act(session, action(view, "Add Custom Color"), color="#1e90ff")
        assert lamp.changes[-1] == ("state", {"hue": {"value": 210}, "sat": {"value": 88}})
        assert "Dodgerblue" in names(view, item(view, "Set Color"))
        view = it.act(session, action(view, "Set Color"))
        assert titles(view, "Grid.Item") == ["Add Custom Color", "Dodgerblue"]
        view = it.act(session, action(view, "Delete Color"))
        assert titles(view, "Grid.Item") == ["Add Custom Color"]
        view = back(it, session, view)

        clear = action(view, "Clear Custom Brightness List")
        answers.extend([NO, YES])
        it.act(session, clear)
        view = it.act(session, clear)
        assert not answers and "Clear Custom Brightness List" not in names(view)

        lamp.broken = True
        view = it.act(session, action(view, "Refresh"))
        assert "Service Trouble" in dump(view) and TOKEN not in dump(view)
        lamp.broken = False
        view = it.act(session, action(view, "Refresh"))
        assert len(titles(view)) == 4


# OpenHue

BRIDGE, KEY = "192.168.1.9", "hUeKeY-0123456789"


class Hue:
    def __init__(self):
        self.bridges = [{"id": "ecb5fafffe", "internalipaddress": BRIDGE, "port": 443}]
        self.pressed, self.certificate, self.changes, self.status = False, "first", [], 200
        self.lights = [
            {"id": "l-1", "owner": {"rid": "d-1", "rtype": "device"}, "metadata": {"name": "Top", "archetype": "ceiling_round"}, "on": {"on": True}, "dimming": {"brightness": 49.6}, "color": {"xy": {"x": 0.3227, "y": 0.329}}, "color_temperature": {"mirek": 300}},
            {"id": "l-2", "owner": {"rid": "d-9", "rtype": "device"}, "metadata": {"name": "Plug"}, "on": {"on": False}},
        ]
        self.rooms = [{"id": "r-1", "metadata": {"name": "Kitchen", "archetype": "kitchen"}, "children": [{"rid": "d-1", "rtype": "device"}], "services": [{"rid": "g-1", "rtype": "grouped_light"}]}]
        self.groups = [{"id": "g-1", "on": {"on": True}, "dimming": {"brightness": 40}}]
        self.scenes = [{"id": "s-1", "metadata": {"name": "Read"}, "group": {"rid": "r-1", "rtype": "room"}, "status": {"active": "static"}}]

    def __call__(self, method, host, path, query, headers, body):
        if host == "discovery.meethue.com":
            return 200, self.bridges
        assert host == BRIDGE, host
        shown = {"x-fixture-certificate": self.certificate}
        if (method, path) == ("GET", "/api/config"):
            assert "hue-application-key" not in {name.lower() for name in headers}
            return 200, {"name": "Hue Bridge", "bridgeid": "ECB5FAFFFE"}, shown
        if (method, path) == ("POST", "/api"):
            assert json.loads(body) == {"devicetype": "tezbar-openhue#tezbar"}
            return 200, [{"success": {"username": KEY}} if self.pressed else {"error": {"type": 101, "description": "link button not pressed"}}], shown
        if {name.lower(): value for name, value in headers.items()}.get("hue-application-key") != KEY:
            return 403, "<html>forbidden</html>", shown
        kind, _, one = path.removeprefix("/clip/v2/resource/").partition("/")
        if method == "PUT":
            self.changes.append((kind, one, json.loads(body)))
            if kind == "light" and "on" in self.changes[-1][2]:
                next(light for light in self.lights if light["id"] == one)["on"] = self.changes[-1][2]["on"]
            return 200, {"errors": [], "data": [{"rid": one}]}, shown
        if self.status != 200:
            return self.status, {"errors": [{"description": "internal error"}], "data": []}, shown
        return 200, {"errors": [], "data": {"light": self.lights, "room": self.rooms, "grouped_light": self.groups, "scene": self.scenes}[kind]}, shown


def test_openhue_connects_and_controls_lights(folder):
    hue = Hue()
    with web(hue) as (origin, seen), port("openhue", folder, origin, env={"TEZBAR_PORT_FIXTURE_HOME": str(folder / "home")}) as it:
        session, view = it.open("lights")
        assert "Hue Bridge Not Configured" in dump(view) and not seen
        it.act(session, action(view, "Setup Hue Bridge"))
        assert called(it, LAUNCH)[-1]["commandName"] == "setup"

        setup, page = it.open("setup")
        assert "Press the Link Button" in words(page) and BRIDGE in words(page)
        hue.pressed = True
        page = until(it, setup, page, lambda page: "Successfully Connected" in dump(page))
        assert KEY not in dump(page) and KEY not in kept(folder)
        it.act(setup, action(page, "Copy Bridge IP"))
        assert copied(it) == BRIDGE

        session, view = it.open("lights")
        assert titles(view, "List.Section") == ["Kitchen", "Unassigned"] and accessories(item(view, "Top")) == ["50%", "On"]
        view = it.act(session, action(view, "Turn off", item(view, "Top")))
        assert hue.changes == [("light", "l-1", {"on": {"on": False}})] and accessories(item(view, "Top")) == ["50%", "Off"]
        view = it.act(session, action(view, "Set to 75%"))
        view = it.act(session, action(view, "Red"))
        view = it.act(session, action(view, "Warm White"))
        assert [change[2] for change in hue.changes[1:]] == [{"dimming": {"brightness": 75}}, {"color": {"xy": {"x": 0.6915, "y": 0.3083}}}, {"color_temperature": {"mirek": 400}}]
        assert names(view, item(view, "Plug")) == ["Turn on", "Refresh"]

        hue.status = 500
        view = it.act(session, action(view, "Refresh"))
        assert "internal error" in dump(view)
        hue.status = 200
        view = it.act(session, action(view, "Refresh"))
        assert titles(view) == ["Top", "Plug"]
        # Another device at the address of the bridge.
        hue.certificate = "second"
        view = it.act(session, action(view, "Refresh"))
        assert "The Bridge Has Changed" in dump(view) and KEY not in dump(view)


def test_openhue_shows_rooms_and_scenes(folder):
    hue = Hue()
    settings = {"bridgeIP": BRIDGE, "applicationKey": KEY}
    with web(hue) as (origin, _), port("openhue", folder, origin, env={"TEZBAR_PORT_FIXTURE_HOME": str(folder / "home")}) as it:
        session, view = it.open("rooms", preferences=settings)
        assert accessories(item(view, "Kitchen")) == ["40%", "1 light", "On"]
        view = it.act(session, action(view, "Turn off All Lights"))
        view = it.act(session, action(view, "Activate Read"))
        view = it.act(session, action(view, "Set to 10%"))
        assert hue.changes == [("grouped_light", "g-1", {"on": {"on": False}}), ("scene", "s-1", {"recall": {"action": "active"}}), ("grouped_light", "g-1", {"dimming": {"brightness": 10}})]
        session, view = it.open("scenes", preferences=settings)
        assert titles(view, "List.Section") == ["Kitchen"] and accessories(item(view, "Read")) == ["Active"]
        view = it.act(session, action(view, "Activate with Dynamic Colors"))
        it.act(session, action(view, "Activate Static"))
        assert [change[2]["recall"]["action"] for change in hue.changes[3:]] == ["dynamic_palette", "static"]
        _, view = it.open("lights", preferences={**settings, "applicationKey": "wrong"})
        assert "Key Refused" in dump(view)
        session, view = it.open("lights", preferences={**settings, "bridgeIP": "8.8.8.8"})
        assert "Bridge Address Not Valid" in dump(view)
        it.act(session, action(view, "Open Settings"))
        assert called(it, SETTINGS)


def test_openhue_uses_the_file_of_its_program(folder):
    hue = Hue()
    config = folder / "home" / ".openhue" / "config.yaml"
    config.parent.mkdir(parents=True)
    config.write_text(f"bridge: {BRIDGE}\nkey: {KEY}\n", encoding="utf-8")
    with web(hue) as (origin, _), port("openhue", folder, origin, env={"TEZBAR_PORT_FIXTURE_HOME": str(folder / "home")}) as it:
        _, view = it.open("scenes")
        assert titles(view) == ["Read"] and KEY not in kept(folder)


def test_openhue_setup_finds_no_or_several_bridges(folder):
    hue = Hue()
    hue.bridges = []
    with web(hue) as (origin, _), port("openhue", folder, origin, env={"TEZBAR_PORT_FIXTURE_HOME": str(folder / "home")}) as it:
        session, view = it.open("setup")
        assert "No Hue Bridges Found" in words(view)
        view = it.act(session, action(view, "Enter IP Manually"))
        view = it.act(session, action(view, "Connect"), error="Check the Form", bridgeIP="example.com")
        view = it.act(session, action(view, "Connect"), bridgeIP=BRIDGE)
        view = it.act(session, action(view, "Cancel"))
        assert "bridgeIP" in fields(view)
        hue.bridges = [{"id": "a", "internalipaddress": BRIDGE}, {"id": "b", "internalipaddress": "192.168.1.10"}, {"id": "c", "internalipaddress": "8.8.8.8"}]
        view = it.act(session, action(view, "Back to Discovery"))
        assert titles(view) == [BRIDGE, "192.168.1.10"]
        view = it.act(session, action(view, "Connect to This Bridge", item(view, BRIDGE)))
        view = until(it, session, view, lambda view: "Timeout" in dump(view))
        hue.bridges = "x"
        view = it.act(session, action(view, "Retry"))
        assert "Something went wrong" in words(view) and "Timeout" not in words(view)


# MultiViewer


class Viewer:
    def __init__(self):
        driver = {"tla": "VER", "firstName": "Max", "lastName": "Verstappen", "teamName": "Red Bull"}
        self.players = [{"id": "1", "state": {"muted": True, "paused": False}, "streamData": {"title": "OBC"}, "driverData": driver}, {"id": "2", "state": {"muted": False, "paused": True}, "streamData": {"title": "F1 Live"}, "driverData": None}]
        self.sent, self.error, self.hosts = [], None, set()

    def __call__(self, method, host, path, query, headers, body):
        assert (method, path) == ("POST", "/api/graphql")
        self.hosts.add(host)
        if self.error:
            return self.error
        asked = json.loads(body)
        if "players {" in asked["query"]:
            return 200, {"data": {"players": self.players}}
        name = next(name for name in ("playerSetPaused", "playerSetMuted", "playerSync") if name in asked["query"])
        self.sent.append((name, asked["variables"]))
        return 200, {"data": {name: True}}


def test_multiviewer(folder):
    viewer = Viewer()
    with web(viewer) as (origin, seen), port("multiviewer", folder, origin) as it:
        assert it.open("start-stop")[1]["message"] == "Toggled player play states"
        assert viewer.sent == [("playerSetPaused", {"id": "1", "paused": True}), ("playerSetPaused", {"id": "2", "paused": True})]
        session, view = it.open("manage-players")
        assert [(row["title"], row["subtitle"]) for row in items(view)] == [("Max Verstappen - Red Bull", "Muted"), ("F1 Live", "Paused")]
        view = it.act(session, action(view, "Unmute"))
        view = it.act(session, action(view, "Play", item(view, "F1 Live")))
        assert [row["subtitle"] for row in items(view)] == ["Playing", "Playing"]
        view = it.act(session, action(view, "Sync to This Player", item(view, "F1 Live")))
        assert viewer.sent[2:] == [("playerSetMuted", {"id": "1"}), ("playerSetPaused", {"id": "2", "paused": False}), ("playerSync", {"id": "2"})]
        viewer.error = 200, {"errors": [{"message": "Player is gone"}], "data": None}
        before = len(seen)
        view = it.act(session, action(view, "Sync to This Player", item(view, "F1 Live")), error="MultiViewer Refused")
        assert len(seen) == before + 1
        viewer.error = 503, "busy"
        view = it.act(session, action(view, "Refresh"))
        assert "Service Trouble" in dump(view)
        it.open("start-stop", error="Service Trouble")
        viewer.error = None
        view = it.act(session, action(view, "Refresh"))
        assert len(items(view)) == 2
        viewer.players = []
        assert "No players" in it.open("start-stop", preferences={"graphql-endpoint": "http://192.168.1.3:10101/api/graphql"})[1]["message"]
        assert viewer.hosts == {"localhost", "192.168.1.3"}
        before = len(seen)
        it.open("start-stop", preferences={"graphql-endpoint": "http://example.com/api/graphql"}, error="Address Not Valid")
        assert len(seen) == before


# V2RayA Control

PROXY = {"username": "me", "password": "pAsSwOrD!"}


class Proxy:
    def __init__(self):
        self.running, self.refuse, self.calls = False, None, []

    def __call__(self, method, host, path, query, headers, body):
        self.calls.append((method, path))
        assert host == "127.0.0.1" and "pAsSwOrD" not in path + query
        if path == "/api/login":
            good = json.loads(body) == {"username": "me", "password": "pAsSwOrD!"}
            return (200, {"code": "SUCCESS", "data": {"token": "jWt.123"}}) if good else (401, {"code": "FAIL", "message": "wrong"})
        assert {name.lower(): value for name, value in headers.items()}["authorization"] == "jWt.123"
        if path == "/api/touch":
            return 200, {"code": "SUCCESS", "data": {"running": self.running, "touch": {}}}
        assert path == "/api/v2ray"
        if self.refuse == "lost":
            raise ConnectionAbortedError("the test ends this connection without an answer")
        if self.refuse:
            return 200, {"code": "FAIL", "message": self.refuse}
        self.running = method == "POST"
        return 200, {"code": "SUCCESS", "data": {}}


def test_v2raya_control(folder):
    proxy = Proxy()
    with web(proxy) as (origin, _), port("v2raya-control", folder, origin) as it:
        said = lambda command: it.open(command, preferences=PROXY)[1]["message"]  # noqa: E731
        assert said("status") == "V2rayA Disconnected" and said("toggle") == "V2rayA Connected" and said("toggle") == "V2rayA Disconnected"
        assert [call for call in proxy.calls if call[1] == "/api/v2ray"] == [("POST", "/api/v2ray"), ("DELETE", "/api/v2ray")]
        proxy.refuse = "no server is selected (jWt.123)"
        before = len(proxy.calls)
        it.open("toggle", preferences=PROXY, error="no server is selected ([hidden])")
        assert [call[1] for call in proxy.calls[before:]].count("/api/v2ray") == 1
        proxy.refuse = "lost"
        before = len(proxy.calls)
        it.open("toggle", preferences=PROXY, error="It may have done it anyway")
        assert [call[1] for call in proxy.calls[before:]].count("/api/v2ray") == 1
        proxy.refuse = None
        assert said("toggle") == "V2rayA Connected"
        it.open("status", preferences={**PROXY, "password": "wrong"}, error="Authentication Failed")
        before = len(proxy.calls)
        it.open("status", preferences={**PROXY, "v2rayaHost": "http://proxy.example.com:2017"}, error="Address Not Valid")
        assert len(proxy.calls) == before and "pAsSwOrD" not in kept(folder)


# Contentful

SPACE = {"space": "sp1", "token": "CFPAT-sEcReT"}


class Content:
    def __init__(self):
        self.status = 200

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host) == ("GET", "api.contentful.com") and "sEcReT" not in path + query
        if {name.lower(): value for name, value in headers.items()}.get("authorization") != "Bearer CFPAT-sEcReT":
            return 401, {"message": "The access token you sent could not be found or is invalid."}
        if self.status != 200:
            return self.status, "<html>no</html>"
        asked = {name: values[0] for name, values in parse_qs(query).items()}
        if path == "/spaces/sp1/environments/master/content_types":
            return 200, {"items": [{"sys": {"id": "post"}, "name": "Post", "displayField": "headline"}]}
        if path == "/spaces/sp1/environments/master/entries":
            entries = [("e1", "Hello world", {"version": 5, "publishedVersion": 4}), ("e2", "Second", {"version": 1})]
            found = [entry for entry in entries if asked.get("query", "").lower() in entry[1].lower()]
            assert asked.get("content_type", "post") == "post"
            return 200, {"items": [{"sys": {"id": one, "contentType": {"sys": {"id": "post"}}, **sys}, "fields": {"headline": {"en-US": title}}} for one, title, sys in found]}
        if path == "/spaces/sp1/environments/master/assets":
            skip = int(asked["skip"])
            count = min(100, 150 - skip)
            one = lambda number: {"sys": {"id": f"a{number}"}, "fields": {"title": {"en-US": f"Asset {number}"}, "file": {"en-US": {"contentType": "image/png", "url": f"//images.ctfassets.net/sp1/{number}.png"}}}}  # noqa: E731
            return 200, {"total": 150, "items": [one(skip + number) for number in range(count)]}
        if path == "/spaces/sp1/users":
            return 200, {"items": [{"sys": {"id": "u1", "updatedAt": "2020-01-01T00:00:00Z"}, "firstName": "Ann", "lastName": "Lee", "email": "ann@example.com", "avatarUrl": "https://www.gravatar.com/a", "2faEnabled": True}]}
        assert path == "/spaces/sp1/roles", path
        return 200, {"items": [{"sys": {"id": "r1", "updatedAt": "2020-01-01T00:00:00Z"}, "name": "Editor", "description": "Edits", "policies": [{"effect": "allow", "actions": "all"}], "permissions": {"ContentModel": ["read"]}}]}


def test_contentful_search(folder):
    content = Content()
    with web(content) as (origin, seen), port("contentful", folder, origin) as it:
        session, view = it.open("search", preferences=SPACE)
        assert titles(view) == ["Hello world", "Second"] and accessories(item(view, "Second")) == ["Post", "draft"]
        view = it.search(session, "hello")
        assert titles(view) == ["Hello world"]
        it.act(session, action(view, "Open in Contentful"))
        assert opened(it) == "https://app.contentful.com/spaces/sp1/entries/e1"
        view = it.act(session, action(view, "Show Detail"))
        assert ("Fields: headline", "Hello world") in facts(view)
        view = pick(it, session, view, "post")
        assert "content_type=post" in seen[-1][3] and view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "post"
        content.status = 500
        view = it.search(session, "se")
        assert "Service Trouble" in dump(view) and view["root"]["props"]["searchText"] == "se"
        content.status = 200
        view = it.search(session, "sec")
        assert titles(view) == ["Second"] and "sEcReT" not in dump(view)
        _, view = it.open("search", preferences={**SPACE, "token": "wrong"})
        assert "Not Signed In" in dump(view) and "Open Settings" in names(view)
        before = len(seen)
        _, view = it.open("search", preferences={**SPACE, "space": "../x"})
        assert "Settings Not Valid" in dump(view) and len(seen) == before


def test_contentful_assets_and_users(folder):
    with web(Content()) as (origin, _), port("contentful", folder, origin) as it:
        session, view = it.open("search-assets", preferences=SPACE)
        assert len(items(view, "Grid.Item")) == 100 and items(view, "Grid.Item")[0]["content"] == "https://images.ctfassets.net/sp1/0.png?w=400"
        assert view["root"]["props"]["pagination"]["hasMore"] is True
        view = it.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view, "Grid.Item")) == 150 and view["root"]["props"]["pagination"]["hasMore"] is False
        it.act(session, action(view, "Open in Contentful"))
        assert opened(it) == "https://app.contentful.com/spaces/sp1/assets/a0"
        session, view = it.open("search-users", preferences=SPACE, arguments={"type": "user"})
        assert titles(view) == ["Ann Lee"] and accessories(item(view, "Ann Lee"))[-1] == "2FA"
        it.act(session, action(view, "Open in Contentful"))
        assert opened(it).endswith("/settings/users")
        session, view = it.open("search-users", preferences=SPACE, arguments={"type": "role"})
        view = it.act(session, action(view, "Show Detail"))
        assert "Editor" in titles(view) and "| allow | all |" in dump(view) and "ContentModel" in dump(view)


# Bird

BIRD = """
from pathlib import Path
state = json.loads(Path({state!r}).read_text(encoding="utf-8"))
sys.stdout.reconfigure(encoding="utf-8")
if state.get("fail"):
    sys.stderr.write(state["fail"])
    sys.exit(1)
out = state.get(sys.argv[1], "")
if sys.argv[1] in ("bookmarks", "likes"):
    assert sys.argv[2:4] == ["--json", "-n"], sys.argv
    out = {{"tweets": out[:int(sys.argv[4])]}}
if sys.argv[1] == "unbookmark":
    state["bookmarks"] = [one for one in state["bookmarks"] if one["id"] != sys.argv[2]]
    Path({state!r}).write_text(json.dumps(state), encoding="utf-8")
print(out if isinstance(out, str) else json.dumps(out))
"""


class Bird(FakeTools):
    """The `bird` program, with answers that a test can change."""

    def __init__(self, folder):
        self.state = folder / "bird.json"
        super().__init__(folder, bird=BIRD.format(state=str(self.state)))
        if os.name == "nt":
            (self.folder / "bird.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0bird" %*\n', encoding="utf-8")
        self.env["TEZBAR_PORT_FIXTURE_HOME"] = str(folder)

    def set(self, **state):
        self.state.write_text(json.dumps(state), encoding="utf-8")


def tweets(count):
    return [{"id": str(100 + number), "text": f"Tweet {number} 👋\nmore", "createdAt": "Wed Oct 10 20:19:24 +0000 2018", "likeCount": number, "retweetCount": 2, "replyCount": 0, "author": {"username": "ann_l", "name": f"Ann {number}"}, "media": [{"type": "photo", "url": "https://pbs.twimg.com/a.jpg"}]} for number in range(count)]


def test_bird_shows_bookmarks_and_likes(folder):
    bird, answers = Bird(folder), [NO, YES]
    bird.set(bookmarks=tweets(25), likes=tweets(3))
    with port("bird", folder, answer=lambda _: answers.pop(0), env=bird.env) as it:
        session, view = it.open("bookmarks")
        assert len(items(view)) == 21 and titles(view)[-1] == "Load More..." and view["title"] == "Bookmarks (20/500)"
        assert ("Likes", "0") in facts(view) and "https://pbs.twimg.com/a.jpg" in dump(view)
        first = item(view, "Ann 0")
        for title, target in [("Open Tweet", "https://x.com/ann_l/status/100"), ("Open Author Profile", "https://x.com/ann_l")]:
            it.act(session, action(view, title, first))
            assert opened(it) == target
        for title, text in [("Copy Tweet Text", "Tweet 0 👋\nmore"), ("Copy Tweet URL", "https://x.com/ann_l/status/100")]:
            it.act(session, action(view, title, first))
            assert copied(it) == text
        view = it.act(session, action(view, "Load More", item(view, "Load More...")))
        assert len(items(view)) == 25 and view["title"] == "Bookmarks (25)"
        remove = action(view, "Remove Bookmark", item(view, "Ann 0"))
        it.act(session, remove)
        assert "@ann_l" in called(it, ASK)[0]["message"] and not [call for call in bird.calls() if call[1] == "unbookmark"]
        view = it.act(session, remove)
        assert bird.calls()[-2] == ["bird", "unbookmark", "100"] and len(items(view)) == 24
        session, view = it.open("likes")
        assert len(items(view)) == 3 and "Remove Bookmark" not in names(view)
        bird.set(fail="❌ request failed: auth_token=0123456789abcdef; status 401")
        session, view = it.open("likes")
        assert "Failed to Load Likes" in dump(view) and "[hidden]" in words(view).replace("\\", "") and "0123456789abcdef" not in dump(view)
        bird.set(likes=[])
        view = it.act(session, action(view, "Refresh"))
        assert "No Likes" in dump(view)
    assert all("0123456789abcdef" not in " ".join(call) for call in bird.calls())


def test_bird_shows_the_account(folder):
    with port("bird", folder, env={"TEZBAR_PORT_FIXTURE_HOME": str(folder)}) as it:
        session, view = it.open("whoami")
        assert "Bird CLI Not Found" in words(view)
        it.act(session, action(view, "Copy Install Command"))
        assert copied(it) == "npm install -g @steipete/bird"
        it.act(session, action(view, "Open Bird Website"))
        it.act(session, action(view, "Open Extension Settings"))
        assert opened(it) == "https://bird.fast/" and called(it, SETTINGS)
    bird = Bird(folder)
    bird.set(whoami={"id": "42", "username": "ann_l", "name": "Ann"}, check="[ok] auth_token: 0123456789...\n[ok] ct0: abcdef0123...\nReady")
    with port("bird", folder, env=bird.env) as it:
        session, view = it.open("whoami")
        assert "# @ann" in words(view)
        it.act(session, action(view, "Copy Username"))
        assert copied(it) == "@ann_l"
        it.act(session, action(view, "Copy User Id"))
        assert copied(it) == "42"
        it.act(session, action(view, "Open Profile"))
        assert opened(it) == "https://x.com/ann_l"
        session, view = it.open("check")
        assert "Ready" in words(view) and "[hidden]" in words(view) and "0123456789" not in dump(view) and "abcdef0123" not in dump(view)
        bird.set(fail="Missing auth_token")
        view = it.act(session, action(view, "Check Again"))
        assert "Error" in words(view) and "Missing auth_token" in words(view)
        bird.set(whoami="not json")
        session, view = it.open("whoami")
        assert "cannot read" in dump(view)


# PurpleAir

AIR = {"sensor_index": "7, 8,9", "api_key": "aPiKeY", "read_keys": "rEaD"}
COLUMNS = ["sensor_index", "name", "humidity", "temperature", "pm2.5", "pm2.5_10minute", "pm2.5_24hour", "location_type", "latitude", "longitude"]


class Air:
    def __init__(self):
        self.status, self.place = 200, {"success": True, "latitude": 52.52, "longitude": 13.4}
        self.sensors = {7: [7, "Roof", 40, 80, 100.0, 5.0, 60.0, 0, 52.5, 13.4], 8: [8, "Room", 30, 70, 0.0, 0.0, 0.0, 1, 52.5, 13.4]}

    def __call__(self, method, host, path, query, headers, body):
        if host == "ipwho.is":
            assert (path, query) == ("/", "") and "x-api-key" not in {name.lower() for name in headers}
            return 200, self.place
        assert (method, host, path) == ("GET", "api.purpleair.com", "/v1/sensors") and "aPiKeY" not in query
        if {name.lower(): value for name, value in headers.items()}.get("x-api-key") != "aPiKeY":
            return 403, {"error": "ApiKeyInvalidError"}
        if self.status != 200:
            return self.status, "no"
        asked = {name: values[0] for name, values in parse_qs(query).items()}
        if "nwlat" in asked:
            assert (asked["nwlat"], asked["selng"], asked["location_type"]) == ("52.6200", "13.5000", "0")
            return 200, {"fields": COLUMNS, "data": [[1, "Far", 40, 60, 1, 1, 1, 0, 52.6, 13.4], [2, "Near", 40, 60, 1, 1, 1, 0, 52.521, 13.4]]}
        assert asked["read_keys"] == "rEaD"
        return 200, {"fields": COLUMNS, "data": [self.sensors[int(one)] for one in asked["show"].split(",") if int(one) in self.sensors]}


def test_purpleair(folder):
    air = Air()
    with web(air) as (origin, seen), port("purpleair", folder, origin) as it:
        session, view = it.open("index", preferences=AIR)
        assert titles(view) == ["Near", "Roof", "Room", "Sensor 9"] and "aPiKeY" not in dump(view) and "rEaD" not in dump(view)
        roof = item(view, "Roof")
        assert roof["subtitle"] == "AQI: 164 - 🔴 Unhealthy" and accessories(roof) == ["Outside", "Temp: 72.0°F", "Humidity: 44%"], roof
        assert accessories(item(view, "Sensor 9")) == ["Missing Data", "Add Read Key"]
        view = it.act(session, action(view, "View Details", roof))
        assert "The AQI for Roof is: 164" in words(view) and ("Location Type", "Outside") in facts(view) and ("AQI - 30 Minutes", "No data") in facts(view)
        it.act(session, action(view, "Open PurpleAir Map"))
        it.act(session, action(view, "Change Station ID"))
        assert opened(it) == "https://map.purpleair.com/" and called(it, SETTINGS)
        view = back(it, session, view)
        air.status = 500
        view = it.act(session, action(view, "Refresh"))
        assert "Service Trouble" in dump(view)
        air.status, air.place = 200, {"success": False}
        view = it.act(session, action(view, "Refresh"))
        # The nearest sensor is remembered for an hour.
        assert titles(view)[0] == "Near" and len([call for call in seen if call[1] == "ipwho.is"]) == 1


def test_purpleair_opens_one_sensor_directly(folder):
    air = Air()
    air.place = {"success": False}
    with web(air) as (origin, seen), port("purpleair", folder, origin) as it:
        one = {**AIR, "sensor_index": "8", "use_celsius": True}
        session, view = it.open("index", preferences=one)
        assert ("Temperature", "16.7°C") in facts(view) and ("Location Type", "Inside") in facts(view)
        view = back(it, session, view)
        assert titles(view) == ["Nearest sensor not found", "Room"]
        before = len(seen)
        _, view = it.open("index", preferences={**one, "show_nearest": False})
        assert len(seen) == before + 1
        for wrong, title in [({"sensor_index": " , "}, "No Sensor Yet"), ({"sensor_index": "8&x"}, "Sensor Not Valid")]:
            _, view = it.open("index", preferences={**one, "show_nearest": False, **wrong})
            assert title in dump(view) and "Open Settings" in names(view)
        assert len(seen) == before + 1
        _, view = it.open("index", preferences={**one, "api_key": "wrong"})
        assert "Key Not Accepted" in dump(view)


# Ugly Face


def test_ugly_face(folder):
    with port("ugly-face", folder) as it:
        session, view = it.open("index")
        assert "data:image/png;base64,iVBOR" in words(view) and ("Size", "500x500") in facts(view)
        assert "CREATED BY XUAN TANG" in (folder / "data" / "face.svg").read_text(encoding="utf-8")
        view = it.act(session, action(view, "Edit Size"))
        view = it.act(session, action(view, "Save"), error="Check the Form", w="0", h="x")
        assert fields(view)["w"]["error"] and fields(view)["h"]["error"] == "Must be a number"
        view = it.act(session, action(view, "Save"), w="80", h="60")
        face = (folder / "data" / "face.png").read_bytes()
        assert struct.unpack(">II", face[16:24]) == (80, 60) and ("Size", "80x60") in facts(view)
        shown = words(view)
        view = it.act(session, action(view, "Choose Hair Color"))
        assert len(items(view)) == 20
        view = it.act(session, action(view, "Use This Color", item(view, "Lime Green")))
        # The color is for the next face.
        assert ("Hair Color", "Lime Green") in facts(view) and words(view) == shown
        view = it.act(session, action(view, "Choose Background Color"))
        view = it.act(session, action(view, "Use This Color", item(view, "Midnight Blue")))
        view = it.act(session, action(view, "Regenerate"))
        svg = (folder / "data" / "face.svg").read_text(encoding="utf-8")
        assert words(view) != shown and 'fill="rgb(25, 25, 112)"' in svg
        view = it.act(session, action(view, "Choose Hair Color"))
        view = it.act(session, action(view, "Use a Random Color"))
        assert ("Hair Color", "Random") in facts(view)
        it.act(session, action(view, "Copy PNG"))
        assert Path(called(it, PICTURE)[-1]["path"]) == folder / "data" / "face.png"
        for title in ("Download PNG", "Download PNG", "Download SVG"):
            view = it.act(session, action(view, title))
        assert sorted(path.name for path in (folder / "data" / "Downloads").iterdir()) == ["face.png", "face.svg", "face_1.png"]


# Pretty PR Link


def test_pretty_pr_link(folder):
    tab = "https://github.com/rust-lang/rust/pull/100005\nRemove Clean trait by GuillaumeGomez · Pull Request #100005 · rust-lang/rust · GitHub"
    wanted = "[Remove Clean trait](https://github.com/rust-lang/rust/pull/100005)"
    with port("pretty-pr-link", folder, env={"TEZBAR_PORT_FIXTURE_TAB": tab}) as it:
        assert "Copied" in it.open("copy-formatted-link")[1]["message"] and copied(it) == f"📝 {wanted}"
        it.open("copy-formatted-urgent-link", preferences={"urgentPrefix": "NOW"})
        assert copied(it) == f"NOW {wanted}"
    with port("pretty-pr-link", folder, env={"TEZBAR_PORT_FIXTURE_TAB": "https://example.com/\nX"}) as it:
        it.open("copy-formatted-link", error="Not a GitHub Page")
        assert not it.calls
    with port("pretty-pr-link", folder, env={"TEZBAR_PORT_FIXTURE_TAB": tab}, **{COPY: RuntimeError("denied")}) as it:
        it.open("copy-formatted-link", error="denied")


# Windows Screenshot


def picture(path, width=30, height=20):
    """A PNG that stands in for the screen."""
    part = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))  # noqa: E731
    rows = b"".join(b"\0" + bytes([200, y, 7] * width) for y in range(height))
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))
    return path


@windows_only
def test_windows_screenshot_saves_and_copies(folder):
    screen, shots, seen = picture(folder / "screen.png"), folder / "home" / "Pictures" / "Screenshots", []

    def copy(params):
        seen.append(struct.unpack(">II", Path(params["path"]).read_bytes()[16:24]))
        return {"ok": True}

    env = {"TEZBAR_PORT_FIXTURE_SCREEN": str(screen), "TEZBAR_PORT_FIXTURE_HOME": str(folder / "home")}
    with port("windows-screenshot", folder, env=env, **{PICTURE: copy}) as it:
        for number, command in enumerate(("capture-screen", "capture-window", "capture-region"), 1):
            said = it.open(command)[1]["message"]
            assert said.startswith("Screenshot saved and copied: Screenshot ") and len(list(shots.iterdir())) == number
        assert seen == [(30, 20)] * 3 and called(it, HIDE) == [{"visible": False}] * 3
        assert "copied to clipboard" in it.open("capture-screen", preferences={"output": "copy"})[1]["message"]
        assert len(list(shots.iterdir())) == 3 and not list((folder / "data").rglob("screenshot-*.png")) and len(seen) == 4
        other = folder / "other place"
        assert "Screenshot saved:" in it.open("capture-screen", preferences={"output": "save", "saveLocation": str(other)})[1]["message"]
        assert len(list(other.iterdir())) == 1 and len(seen) == 4
        it.open("capture-screen", preferences={"saveLocation": "somewhere"}, error="full path")
    with port("windows-screenshot", folder, env={**env, "TEZBAR_PORT_FIXTURE_SCREEN": "cancel"}) as it:
        for command in ("capture-screen", "capture-window", "capture-region"):
            assert "message" not in it.open(command)[1]
        assert not called(it, PICTURE) and len(list(shots.iterdir())) == 3
    with port("windows-screenshot", folder, env={**env, "TEZBAR_PORT_FIXTURE_SCREEN": str(folder / "none")}) as it:
        it.open("capture-region", error="did not hand out")


@windows_only
def test_windows_screenshot_extracts_text(folder):
    screen, home = picture(folder / "screen.png"), folder / "home"
    env = {"TEZBAR_PORT_FIXTURE_SCREEN": str(screen), "TEZBAR_PORT_FIXTURE_HOME": str(home), "TEZBAR_PORT_FIXTURE_OCR": "Hello " * 20}
    with port("windows-screenshot", folder, env=env) as it:
        session, view = it.open("extract-text")
        assert not it.calls
        for title in ("Take Screenshot (Region)", "Take Screenshot (Window)", "Take Screenshot (Full Screen)"):
            session, view = it.open("extract-text")
            said = it.act(session, action(view, title))["message"]
            assert said.startswith("Text Copied to Clipboard! Hello") and said.endswith("...") and copied(it) == "Hello " * 20
        session, view = it.open("extract-text")
        view = it.act(session, action(view, "Extract Text from Image"))
        view = it.act(session, action(view, "Extract Text from Image"), error="Check the Form", files=[])
        view = it.act(session, action(view, "Extract Text from Image"), error="Check the Form", files=[str(folder / "a.txt")])
        assert "PNG" in fields(view)["files"]["error"]
        before = len(called(it, COPY))
        assert "Text Copied" in it.act(session, action(view, "Extract Text from Image"), files=[str(screen)])["message"]
        assert len(called(it, COPY)) == before + 1 and called(it, LEAVE)
    with port("windows-screenshot", folder, env={**env, "TEZBAR_PORT_FIXTURE_OCR": "fail"}) as it:
        session, view = it.open("extract-text")
        view = it.act(session, action(view, "Extract Text from Image"))
        it.act(session, action(view, "Extract Text from Image"), error="OCR Failed", files=[str(screen)])
        session, view = it.open("extract-text")
        assert "OCR Failed" in it.act(session, action(view, "Take Screenshot (Region)"))["message"]
    with port("windows-screenshot", folder, env={**env, "TEZBAR_PORT_FIXTURE_OCR": " "}) as it:
        session, view = it.open("extract-text")
        assert "No Text Found" in it.act(session, action(view, "Take Screenshot (Region)"))["message"]
        session, view = it.open("extract-text")
        view = it.act(session, action(view, "Extract Text from Image"))
        it.act(session, action(view, "Extract Text from Image"), error="No Text Found", files=[str(screen)])
        assert not called(it, COPY)
    with port("windows-screenshot", folder, env={**env, "TEZBAR_PORT_FIXTURE_SCREEN": "cancel"}) as it:
        session, view = it.open("extract-text")
        it.act(session, action(view, "Take Screenshot (Region)"))
        assert called(it, LEAVE) and not called(it, COPY)


if __name__ == "__main__":
    run(globals())
