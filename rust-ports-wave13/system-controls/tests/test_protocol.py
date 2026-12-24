"""Protocol tests for the system-controls lane. Run through tools/verify.py.

The executables under test are fixture builds. On Windows their system calls go to a JSON file,
the `Computer` below, and the code for the real system is not compiled into them. On macOS the
real code runs, with stand-ins for `lunar`, `networksetup`, `security` and `diskutil`.
"""
from contextlib import contextmanager
import json
from pathlib import Path
import sys

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, windows_only  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}


class Computer:
    """The synthetic computer one test works on."""

    def __init__(self, data, **world):
        self.path = Path(data) / "computer.json"
        self.path.write_text(json.dumps(world), encoding="utf-8")

    def read(self):
        return json.loads(self.path.read_text(encoding="utf-8"))

    def change(self, **values):
        world = {**self.read(), **values}
        self.path.write_text(json.dumps({k: v for k, v in world.items() if v is not None}), encoding="utf-8")

    @property
    def log(self):
        return self.read().get("log", [])


@contextmanager
def computer(slug, data, effects=None, **world):
    pc = Computer(data, **world)
    with Port(BINS, LANE, slug, data, dict(effects or {}), env={"TEZBAR_SYSTEM_FIXTURE": str(pc.path)}) as port:
        yield port, pc


def notice(view):
    return view["effects"][0]["style"], view["effects"][0]["title"]


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


@windows_only
def test_fixture_builds_cannot_reach_the_real_system(data):
    for slug, command in [("brightness-control", "up"), ("powertoys-tool-runner", "color-picker")]:
        with Port(BINS, LANE, slug, data) as port:
            port.open(command, error="no synthetic computer")
    with Port(BINS, LANE, "ports", data) as port:
        port.open("kill-port", arguments={"portNumber": "3000"}, error="no synthetic computer")
        assert "no synthetic computer" in items(port.open("index")[1], "List.EmptyView")[0]["description"]
    for slug in ["single-disk-eject", "wifi-password-reveal"]:
        with Port(BINS, LANE, slug, data) as port:
            assert "no synthetic computer" in items(port.open("index")[1], "List.EmptyView")[0]["description"]


# Brightness Control

HIDE = {"host.window.visibility": None}


def displays():
    return [{"name": "Dell 🙂", "current": 40, "max": 80}, {"name": "Built-in display", "current": 95, "max": 100}]


@windows_only
def test_brightness_steps_change_every_display_once(data):
    with computer("brightness-control", data, HIDE, displays=displays()) as (port, pc):
        _, reply = port.open("up")
        assert reply["mode"] == "no-view" and reply["message"] == "Brightness set to 60%", reply
        assert pc.log == [{"brightness": "Dell 🙂", "value": 48}, {"brightness": "Built-in display", "value": 100}], pc.log
        assert port.calls == [("host.window.visibility", {"visible": False})], port.calls
        _, reply = port.open("down", preferences={"step": "25", "showDisplayName": True, "closeRaycast": False})
        assert reply["message"] == "Dell 🙂: 35%", reply
        assert [e["value"] for e in pc.log[2:]] == [28, 75], pc.log
        assert len(port.calls) == 1, "closeRaycast off must keep the window"
        _, reply = port.open("down", preferences={"step": "nonsense"})
        assert reply["message"] == "Brightness set to 25%", reply


@windows_only
def test_brightness_exact_maximum_and_minimum(data):
    with computer("brightness-control", data, HIDE, displays=displays()) as (port, pc):
        _, reply = port.open("set-brightness", arguments={"level": "30"}, preferences={"showDisplayName": True})
        assert reply["message"] == "Dell 🙂: 50% to 30%", reply
        assert "maximum" in port.open("max-brightness")[1]["message"]
        assert "minimum" in port.open("min-brightness")[1]["message"]
        assert [e["value"] for e in pc.log] == [24, 30, 80, 100, 0, 0], pc.log


@windows_only
def test_brightness_refuses_bad_levels_and_reports_failures(data):
    with computer("brightness-control", data, HIDE, displays=displays()) as (port, pc):
        for bad in ["", "101", "-1", "bright", "🙂"]:
            port.open("set-brightness", arguments={"level": bad}, error="from 0 to 100")
        assert pc.log == []
        pc.change(displays=[{**displays()[0], "refuses": True}])
        port.open("max-brightness", error="did not accept")
        pc.change(displays=[{**displays()[0], "refuses": True}, displays()[1]])
        assert "did not respond: 1" in port.open("max-brightness")[1]["message"]
        pc.change(displays=[])
        port.open("up", error="DDC/CI")


# WiFi Password Reveal

def network(name, security, key=None, protected=False):
    shared = "" if key is None else (
        f"<sharedKey><keyType>passPhrase</keyType><protected>{str(protected).lower()}</protected>"
        f"<keyMaterial>{key}</keyMaterial></sharedKey>")
    xml = ('<?xml version="1.0"?><WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">'
           f"<MSM><security><authEncryption>{security}</authEncryption>{shared}</security></MSM></WLANProfile>")
    return {"name": name, "xml": xml}


PSK = "<authentication>WPA2PSK</authentication><encryption>AES</encryption><useOneX>false</useOneX>"
NETWORKS = [
    network("Кафе 🙂", PSK, "synthetic&amp;*key_1"),
    network("Locked", PSK, "01000000D08C9DDF", protected=True),
    network("Airport", "<authentication>open</authentication><encryption>none</encryption>"),
    network("Office", "<authentication>WPA2</authentication><encryption>AES</encryption><useOneX>true</useOneX>"),
]


@windows_only
def test_wifi_password_is_read_only_on_request(data):
    secret = "synthetic&*key_1"
    with computer("wifi-password-reveal", data, {"host.clipboard.write": True}, networks=NETWORKS) as (port, pc):
        session, view = port.open("index")
        assert titles(view) == ["Кафе 🙂", "Locked", "Airport", "Office"], view
        assert pc.log == [], "listing must not read a key"
        cafe = items(view)[0]
        assert view["actions"][[a["id"] for a in view["actions"]].index(cafe["actionIds"][0])]["title"] == "Show Password"
        port.act(session, action(view, "Copy Password", cafe))
        assert port.calls == [("host.clipboard.write", {"text": secret})], port.calls
        view = port.act(session, action(view, "Show Password", cafe))
        text = view["root"]["props"]["markdown"]
        assert "synthetic\\&\\*key\\_1" in text and "Кафе" in text, text
        assert any(n["props"].get("text") == "WPA2 Personal" for n in nodes(view["root"])), view
        port.act(session, action(view, "Copy Password"))
        assert port.calls[-1] == ("host.clipboard.write", {"text": secret})
        assert pc.log == [{"readKey": "Кафе 🙂"}] * 3, pc.log
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert len(titles(view)) == 4, view
    leaked = [p for p in Path(data).rglob("*") if p.is_file() and p != pc.path and secret.encode() in p.read_bytes()]
    assert not leaked, leaked


@windows_only
def test_wifi_explains_networks_without_a_visible_password(data):
    with computer("wifi-password-reveal", data, networks=NETWORKS) as (port, _):
        session, view = port.open("index")
        for name, words in [("Locked", "administrator"), ("Airport", "open network"), ("Office", "certificate")]:
            row = next(i for i in items(view) if i["title"] == name)
            shown = port.act(session, action(view, "Copy Password", row))
            assert notice(shown)[0] == "failure" and words in notice(shown)[1], shown
            row = next(i for i in items(shown) if i["title"] == name)
            detail = port.act(session, action(shown, "Show Password", row))
            assert words in detail["root"]["props"]["markdown"], detail
            assert "D08C" not in json.dumps(detail), "the encrypted key must stay hidden"
            assert all(a["title"] != "Copy Password" for a in detail["actions"]), detail
            view = port.act(session, action(detail, "Back to Networks"))


@windows_only
def test_wifi_recovers_after_failure(data):
    with computer("wifi-password-reveal", data, networks=NETWORKS, fail="Wi-Fi service stopped") as (port, pc):
        session, view = port.open("index")
        assert "service stopped" in items(view, "List.EmptyView")[0]["description"], view
        pc.change(fail=None, networks=[])
        view = port.act(session, action(view, "Refresh"))
        assert items(view, "List.EmptyView")[0]["title"] == "No saved Wi-Fi networks", view
        pc.change(networks=NETWORKS[:1])
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Кафе 🙂"], view
        pc.change(networks=[])
        view = port.act(session, action(view, "Show Password"))
        assert "no longer saved" in view["root"]["props"]["markdown"], view


# Single Disk Eject

def volume(mount, label, disk, external=True, system=False, identity=None):
    return {"mount": mount, "label": label, "identity": identity or f"id-{mount}", "disks": [disk],
            "external": external, "system": system}


DISKS = [
    volume("C:", "Windows", 0, external=True, system=True),
    volume("D:", "Same disk as Windows", 0),
    volume("E:", "Копия 🙂", 1),
    volume("F:", "", 1),
    volume("G:", "Photos", 2),
    volume("H:", "Internal", 3, external=False),
]


@windows_only
def test_eject_never_offers_the_system_disk_and_ejects_once(data):
    with computer("single-disk-eject", data, {"host.dialog.confirm": YES}, volumes=DISKS) as (port, pc):
        session, view = port.open("index")
        assert titles(view) == ["E: (Копия 🙂)", "F: (Removable Drive)", "G: (Photos)"], view
        view = port.act(session, action(view, "Eject Volume", items(view)[0]))
        assert "F: (Removable Drive)" in asked(port)[0]["message"], asked(port)
        assert notice(view)[0] == "success" and "Копия" in notice(view)[1], view
        assert titles(view) == ["G: (Photos)"], view
        assert pc.log == [{"eject": "E:"}], pc.log


@windows_only
def test_eject_stops_when_cancelled_changed_or_refused(data):
    with computer("single-disk-eject", data, {"host.dialog.confirm": NO}, volumes=DISKS) as (port, pc):
        session, view = port.open("index")
        eject = action(view, "Eject Volume", items(view)[2])
        assert port.act(session, eject)["mode"] == "unchanged"
        assert len(asked(port)) == 1 and pc.log == []

        def swap(_):
            # Another disk takes the letter while the question is on screen.
            pc.change(volumes=[*DISKS[:4], volume("G:", "Photos", 9, identity="other")])
            return YES
        port.effects["host.dialog.confirm"] = swap
        view = port.act(session, eject)
        assert notice(view)[0] == "failure" and "changed" in notice(view)[1], view

        def becomes_system(_):
            pc.change(volumes=[volume("C:", "Windows", 1, system=True), *DISKS[2:]])
            return YES
        pc.change(volumes=DISKS)
        view = port.act(session, action(view, "Refresh"))
        port.effects["host.dialog.confirm"] = becomes_system
        view = port.act(session, action(view, "Eject Volume", items(view)[0]))
        assert notice(view)[0] == "failure" and titles(view) == ["G: (Photos)"], view

        pc.change(volumes=DISKS, veto="A program is still using it.")
        port.effects["host.dialog.confirm"] = YES
        view = port.act(session, action(view, "Refresh"))
        view = port.act(session, action(view, "Eject Volume", items(view)[2]))
        assert notice(view)[0] == "failure" and "still using it" in notice(view)[1], view
        assert len(titles(view)) == 3 and pc.log == [], pc.log


@windows_only
def test_eject_ignored_unknown_and_failing_disks(data):
    with computer("single-disk-eject", data, volumes=DISKS) as (port, pc):
        session, view = port.open("index", preferences={"ignoredVolumes": "Photos, F:"})
        assert titles(view) == ["E: (Копия 🙂)"], view
        _, view = port.open("index", preferences={"ignoredVolumes": "E:,F:,G:"})
        assert "Ignored Volumes" in items(view, "List.EmptyView")[0]["description"], view
        pc.change(volumes=DISKS[2:])
        session, view = port.open("index")
        assert "could not be identified" in items(view, "List.EmptyView")[0]["description"], view
        pc.change(fail="Drives are busy")
        view = port.act(session, action(view, "Refresh"))
        assert "Drives are busy" in items(view, "List.EmptyView")[0]["description"], view
        pc.change(fail=None, volumes=DISKS)
        assert len(titles(port.act(session, action(view, "Refresh")))) == 3


# Port Manager

SOCKETS = [
    {"port": 5353, "udp": True, "address": "0.0.0.0", "pid": 30},
    {"port": 3000, "address": "127.0.0.1", "pid": 20},
    {"port": 3000, "address": "[::1]", "pid": 20},
    {"port": 135, "address": "0.0.0.0", "pid": 10},
    {"port": 8080, "address": "0.0.0.0", "pid": 40},
    {"port": 9000, "address": "0.0.0.0", "pid": 50},
]
PROCESSES = [
    {"pid": 10, "name": "svchost.exe", "started": 1},
    {"pid": 20, "name": "node.exe", "started": 2000},
    {"pid": 30, "name": "сервер 🙂.exe", "started": 3000},
    {"pid": 40, "name": "guard.exe", "started": 4000, "critical": True},
    {"pid": 50, "name": "service.exe", "started": None},
]


def ports(data, effects=None):
    return computer("ports", data, effects, sockets=SOCKETS, processes=PROCESSES)


@windows_only
def test_ports_lists_filters_and_copies(data):
    with ports(data, {"host.clipboard.write": True}) as (port, pc):
        session, view = port.open("index")
        assert titles(view) == ["0.0.0.0:135", "127.0.0.1:3000", "[::1]:3000", "0.0.0.0:5353",
                                "0.0.0.0:8080", "0.0.0.0:9000"], view
        assert view["refreshMs"] == 30000
        node = items(view)[1]
        assert node["subtitle"] == "PID: 20" and node["accessories"][0]["text"] == "node.exe", node
        for name, text in [("Copy Port Address", "127.0.0.1:3000"), ("Copy PID", "20"), ("Copy Process Name", "node.exe")]:
            port.act(session, action(view, name, node))
            assert port.calls[-1] == ("host.clipboard.write", {"text": text}), port.calls
        view = port.search(session, "СЕРВЕР")
        assert titles(view) == ["0.0.0.0:5353"], view
        view = port.search(session, "")
        picker = view["root"]["props"]["searchBarAccessory"]["props"]
        view = port.act(session, picker["actionId"], value="udp")
        assert titles(view) == ["0.0.0.0:5353"], view
        view = port.search(session, "node")
        assert items(view, "List.EmptyView")[0]["title"] == "No ports found", view
        pc.change(fail="Table is locked")
        view = port.refresh(session)
        assert "Table is locked" in items(view, "List.EmptyView")[0]["description"], view
        pc.change(fail=None)
        assert titles(port.search(session, "")) == ["0.0.0.0:5353"]


@windows_only
def test_ports_caps_long_lists(data):
    with ports(data) as (port, pc):
        pc.change(sockets=[{"port": 10000 + n, "address": "0.0.0.0", "pid": 20} for n in range(150)])
        session, view = port.open("index")
        assert len(titles(view)) == 100 and "100 of 150" in items(view, "List.Section")[0]["title"], view
        assert titles(port.search(session, "10149")) == ["0.0.0.0:10149"]


@windows_only
def test_ports_kill_confirms_and_acts_once(data):
    with ports(data, {"host.dialog.confirm": NO}) as (port, pc):
        session, view = port.open("index")
        kill = action(view, "Kill Process", items(view)[1])
        assert items(view)[1]["actionIds"][0] == kill
        assert port.act(session, kill)["mode"] == "unchanged"
        assert pc.log == [], pc.log
        port.effects["host.dialog.confirm"] = YES
        view = port.act(session, kill)
        assert "node.exe" in asked(port)[-1]["title"] and "PID 20" in asked(port)[-1]["message"], asked(port)
        assert notice(view)[0] == "success" and "127.0.0.1:3000" not in titles(view), view
        assert pc.log == [{"terminate": 20, "started": 2000}], pc.log
        assert len(asked(port)) == 2


@windows_only
def test_ports_never_kill_a_different_or_protected_process(data):
    with ports(data, {"host.dialog.confirm": YES}) as (port, pc):
        session, view = port.open("index")
        rows = {i["title"]: i for i in items(view)}
        kills = {a["id"] for a in view["actions"] if a["title"] == "Kill Process"}
        for safe in ["0.0.0.0:135", "0.0.0.0:8080"]:
            assert not kills & set(rows[safe]["actionIds"]), f"{safe} must not offer a kill"

        def fails(title, words, **change):
            pc.change(**change)
            result = port.act(session, action(view, "Kill Process", rows[title]))
            assert notice(result)[0] == "failure" and words in notice(result)[1], result
            assert pc.log == [], pc.log
            pc.change(sockets=SOCKETS, processes=PROCESSES)
            fresh = port.act(session, action(result, "Refresh"))
            return fresh, {i["title"]: i for i in items(fresh)}

        def node(**values):
            return [p if p["pid"] != 20 else {**p, **values} for p in PROCESSES]
        view, rows = fails("127.0.0.1:3000", "different program", processes=node(started=2001))
        view, rows = fails("127.0.0.1:3000", "different program", processes=node(name="editor.exe"))
        view, rows = fails("127.0.0.1:3000", "part of Windows", processes=node(critical=True))
        view, rows = fails("127.0.0.1:3000", "no longer uses", sockets=SOCKETS[3:])
        view, rows = fails("127.0.0.1:3000", "already ended", processes=PROCESSES[2:])
        view, rows = fails("0.0.0.0:9000", "administrator")


@windows_only
def test_kill_port_frees_the_port(data):
    with ports(data, {"host.dialog.confirm": NO}) as (port, pc):
        _, reply = port.open("kill-port", arguments={"portNumber": "3000"})
        assert "left alone" in reply["message"] and pc.log == [], reply
        port.effects["host.dialog.confirm"] = YES
        _, reply = port.open("kill-port", arguments={"portNumber": ":3000"})
        assert reply["mode"] == "no-view" and "Port 3000 is free" in reply["message"], reply
        assert pc.log == [{"terminate": 20, "started": 2000}], pc.log
        assert "node.exe (PID 20)" in asked(port)[-1]["message"], asked(port)
        _, reply = port.open("kill-port", arguments={"portNumber": "3000"})
        assert "already free" in reply["message"] and len(asked(port)) == 2, reply


@windows_only
def test_kill_port_refuses_bad_protected_and_reused_targets(data):
    with ports(data, {"host.dialog.confirm": YES}) as (port, pc):
        for bad in ["", "0", "65536", "80.5", "порт", "3000 & calc"]:
            port.open("kill-port", arguments={"portNumber": bad}, error="is not a port")
        port.open("kill-port", arguments={"portNumber": "443"}, error="system service")
        port.open("kill-port", arguments={"portNumber": "8080"}, error="part of Windows")
        assert "UDP" in port.open("kill-port", arguments={"portNumber": "5353"})[1]["message"]
        assert asked(port) == [], "nothing above may even ask"
        port.open("kill-port", arguments={"portNumber": "9000"}, error="administrator")

        def reuse(_):
            pc.change(processes=[{"pid": 20, "name": "node.exe", "started": 9999}])
            return YES
        port.effects["host.dialog.confirm"] = reuse
        port.open("kill-port", arguments={"portNumber": "3000"}, error="different program")
        assert pc.log == [], pc.log


# PowerToys Tool Runner

EVENTS = {
    "color-picker": "ShowColorPickerEvent-8c46be2a-3e05-4186-b56b-4ae986ef2525",
    "measure-tool": "MeasureToolEvent-3d46745f-09b3-4671-a577-236be7abd199",
    "shortcut-guide": "ShortcutGuide-TriggerEvent-d4275ad3-2531-4d19-9252-c0becbd9b496",
    "always-on-top": "AlwaysOnTopPinEvent-892e0aa2-cfa8-4cc4-b196-ddeb32314ce8",
    "extract-text": "PowerOCREvent-dc864e06-e1af-4ecc-9078-f98bee745e3a",
    "fancy-zones": "FancyZones-ToggleEditorEvent-1e174338-06a3-472b-874d-073b21c62f14",
    "hosts-editor": "Hosts-ShowHostsEvent-5a0c0aae-5ff5-40f5-95c2-20e37ed671f0",
    "registry-preview": "RegistryPreviewEvent-4C559468-F75A-4E7F-BC4F-9C9688316687",
    "workspaces": "Workspaces-LaunchEditorEvent-a55ff427-cf62-4994-a2cd-9f72139296bf",
    "crop-and-lock-reparent": "PowerToysCropAndLockReparentEvent-6060860a-76a1-44e8-8d0e-6355785e9c36",
    "crop-and-lock-thumbnail": "PowerToysCropAndLockThumbnailEvent-1637be50-da72-46b2-9220-b32b206b2434",
    "environment-variables":
        "PowerToysEnvironmentVariables-ShowEnvironmentVariablesEvent-1021f616-e951-4d64-b231-a8f972159978",
    "light-switch": "PowerToys-LightSwitch-ToggleEvent-d8dc2f29-8c94-4ca1-8c5f-3e2b1e3c4f5a",
    "keyboard-manager": "PowerToysOpenNewKeyboardManagerEvent-9c1d2e3f-4b5a-6c7d-8e9f-0a1b2c3d4e5f",
}
PROGRAM = "C:\\Program Files\\PowerToys\\PowerToys.exe"


@windows_only
def test_powertoys_signals_the_event_of_every_tool(data):
    with computer("powertoys-tool-runner", data, HIDE, running=True, events=list(EVENTS.values())) as (port, pc):
        commands = {c["name"] for c in port.manifest["commands"]}
        assert commands == {*EVENTS, "awake"}, commands
        for command, event in EVENTS.items():
            before = len(pc.log)
            port.effects["host.window.visibility"] = lambda _: pc.log[before:] and AssertionError("signalled too early")
            _, reply = port.open(command)
            assert reply["mode"] == "no-view" and reply["message"].startswith("Opened "), reply
            assert pc.log[before:] == [{"signal": event}], pc.log[before:]


@windows_only
def test_powertoys_awake_opens_settings(data):
    with computer("powertoys-tool-runner", data, HIDE, running=True, program=PROGRAM) as (port, pc):
        assert "settings" in port.open("awake")[1]["message"]
        assert pc.log == [{"settings": "Awake", "program": PROGRAM}], pc.log
        pc.change(program=None)
        port.open("awake", error="not installed")


@windows_only
def test_powertoys_starts_only_when_allowed(data):
    def start(_):
        pc.change(running=True, events=[EVENTS["color-picker"]])
        return {"ok": True}
    effects = {**HIDE, "host.shell.open": start}
    with computer("powertoys-tool-runner", data, effects, running=False, program=PROGRAM) as (port, pc):
        port.open("color-picker", preferences={"autoStartPowerToys": False}, error="not running")
        assert port.calls == [] and pc.log == []
        port.open("color-picker")
        assert port.calls[0] == ("host.shell.open", {"target": PROGRAM}), port.calls
        assert pc.log == [{"signal": EVENTS["color-picker"]}], pc.log
        pc.change(running=False, program=None)
        port.open("color-picker", error="not installed")


@windows_only
def test_powertoys_reports_a_tool_that_is_off(data):
    with computer("powertoys-tool-runner", data, running=True, events=[]) as (port, pc):
        port.open("light-switch", error="Turn it on in PowerToys Settings")
        assert port.calls == [] and pc.log == [], "the window stays and nothing is signalled"


# macOS

LUNAR = """
import pathlib
state = pathlib.Path(__file__).with_name("lunar.json")
world = json.loads(state.read_text())
args = sys.argv[2:]
if args == ["--json"]:
    print("Lunar 6", json.dumps(world["displays"]))
elif args == ["cursor", "serial"]:
    print("Serial: " + world["cursor"])
elif world.get("refuses"):
    sys.exit("Display is asleep")
else:
    display = world["displays"][args[0]]
    if args[1] == "adaptive":
        display["adaptive"] = False
    elif args[2] == "--":
        display["brightness"] += int(args[3])
    else:
        display["brightness"] = int(args[2])
    state.write_text(json.dumps(world))
"""


@mac_only
def test_mac_builds_for_tests_fail_closed(data):
    with Port(BINS, LANE, "brightness-control", data) as port:
        port.open("up", error="Install Lunar")
    with Port(BINS, LANE, "wifi-password-reveal", data) as port:
        assert "could not be started" in items(port.open("index")[1], "List.EmptyView")[0]["description"]
    with Port(BINS, LANE, "single-disk-eject", data) as port:
        assert "/nonexistent" in items(port.open("index")[1], "List.EmptyView")[0]["description"]


@mac_only
def test_mac_brightness_follows_the_pointer(data):
    tools = FakeTools(data, lunar=LUNAR)
    state = tools.folder / "lunar.json"
    world = {"cursor": "A-1", "displays": {
        "A-1": {"id": 1, "name": "Dell 🙂", "brightness": 40, "main": False, "active": True, "adaptive": True},
        "B-2": {"id": 2, "name": "Built-in", "brightness": 70, "main": True, "active": True, "adaptive": False}}}
    state.write_text(json.dumps(world))
    show = {"showDisplayName": True}
    with Port(BINS, LANE, "brightness-control", data, dict(HIDE), env=tools.env) as port:
        assert port.open("up", preferences=show)[1]["message"] == "Dell 🙂: 50%"
        assert tools.calls("lunar")[-1] == ["lunar", "displays", "A-1", "brightness", "--", "+10"], tools.calls()
        assert port.open("down", preferences={"step": "25"})[1]["message"] == "Brightness set to 25%"
        assert json.loads(state.read_text())["displays"]["A-1"]["adaptive"], "a step works with the adaptive mode"
        assert port.open("set-brightness", arguments={"level": "30"}, preferences=show)[1]["message"] == "Dell 🙂: 25% to 30%"
        assert [c[3:] for c in tools.calls("lunar")[-2:]] == [["adaptive", "off"], ["brightness", "30"]], tools.calls()
        state.write_text(json.dumps({**world, "cursor": "gone"}))
        assert port.open("max-brightness", preferences=show)[1]["message"] == "Built-in: 100%"
        assert port.open("min-brightness", preferences=show)[1]["message"] == "Built-in: 0%"
        before = len(tools.calls())
        port.open("set-brightness", arguments={"level": "101"}, error="from 0 to 100")
        assert len(tools.calls()) == before
        state.write_text(json.dumps({**world, "refuses": True}))
        port.open("up", error="Display is asleep")
        state.write_text(json.dumps({"cursor": "", "displays": {}}))
        port.open("up", error="no active display")


NETWORKSETUP = """
if sys.argv[1] == "-listallhardwareports":
    print("\\nHardware Port: Ethernet\\nDevice: en0\\n\\nHardware Port: Wi-Fi\\nDevice: en1\\nEthernet Address: aa")
elif sys.argv[1:] == ["-listpreferredwirelessnetworks", "en1"]:
    sys.stdout.buffer.write("Preferred networks on en1:\\n\\tКафе 🙂\\n\\tLocked\\n".encode())
else:
    sys.exit("unexpected")
"""
SECURITY = """
if sys.argv[1:5] != ["find-generic-password", "-D", "AirPort network password", "-a"] or sys.argv[6:] != ["-w"]:
    sys.exit("unexpected")
if sys.argv[5] == "Locked":
    sys.exit("User canceled the operation.")
print("synthetic&*key_1 ")
"""


@mac_only
def test_mac_wifi_password_is_read_only_on_request(data):
    tools, secret = FakeTools(data, networksetup=NETWORKSETUP, security=SECURITY), "synthetic&*key_1 "
    with Port(BINS, LANE, "wifi-password-reveal", data, {"host.clipboard.write": True}, env=tools.env) as port:
        session, view = port.open("index")
        assert titles(view) == ["Кафе 🙂", "Locked"], view
        assert tools.calls("security") == [], "listing must not read a key"
        cafe = items(view)[0]
        port.act(session, action(view, "Copy Password", cafe))
        assert port.calls == [("host.clipboard.write", {"text": secret})], port.calls
        assert [c[5] for c in tools.calls("security")] == ["Кафе 🙂"], tools.calls()
        shown = port.act(session, action(view, "Show Password", cafe))
        assert "synthetic\\&\\*key\\_1" in shown["root"]["props"]["markdown"], shown
        assert any(n["props"].get("text") == "Saved in the keychain" for n in nodes(shown["root"])), shown
        view = port.act(session, action(shown, "Back to Networks"))
        view = port.act(session, action(view, "Copy Password", items(view)[1]))
        assert notice(view)[0] == "failure" and "did not give out" in notice(view)[1], view
        shown = port.act(session, action(view, "Show Password", items(view)[1]))
        assert "User canceled" in shown["root"]["props"]["markdown"], shown
        tools.put("networksetup", "sys.exit('Wi-Fi service stopped')")
        view = port.act(session, action(shown, "Back to Networks"))
        assert "service stopped" in items(view, "List.EmptyView")[0]["description"], view
    leaked = [p for p in Path(data).rglob("*") if p.is_file() and p.parent != tools.folder and b"key_1" in p.read_bytes()]
    assert not leaked, leaked


DISKUTIL = """
import pathlib
path = pathlib.Path(sys.argv[2])
if sys.argv[1] != "eject" or path.name == "Busy":
    sys.exit("Volume Busy on disk4 failed to unmount")
path.rmdir()
"""


@mac_only
def test_mac_eject_offers_only_other_disks(data):
    tools = FakeTools(data, diskutil=DISKUTIL)
    root = tools.folder / "Volumes"
    root.mkdir()
    for name in ["Копия 🙂", "Photos", "Busy", "Ignored", ".hidden", "com.apple.TimeMachine.localsnapshots"]:
        (root / name).mkdir()
    (root / "Macintosh HD").symlink_to("/")
    settings = {"ignoredVolumes": "Ignored, Pho"}
    with Port(BINS, LANE, "single-disk-eject", data, {"host.dialog.confirm": NO}, env=tools.env) as port:
        session, view = port.open("index", preferences=settings)
        assert titles(view) == ["Busy", "Photos", "Копия 🙂"], view
        photos = action(view, "Eject Volume", items(view)[1])
        assert port.act(session, photos)["mode"] == "unchanged" and tools.calls() == []
        assert "Every volume on the same disk" in asked(port)[0]["message"], asked(port)

        def swap(_):
            # Another disk takes the name while the question is on screen.
            (root / "Photos").rename(data / "old")
            (root / "Photos").mkdir()
            return YES
        port.effects["host.dialog.confirm"] = swap
        view = port.act(session, photos)
        assert notice(view)[0] == "failure" and "changed" in notice(view)[1] and tools.calls() == [], view
        port.effects["host.dialog.confirm"] = YES
        view = port.act(session, action(view, "Eject Volume", items(view)[0]))
        assert notice(view)[0] == "failure" and "failed to unmount" in notice(view)[1], view
        view = port.act(session, action(view, "Eject Volume", items(view)[2]))
        assert notice(view) == ("success", "Ejected Копия 🙂. You can unplug it."), view
        assert tools.calls()[-1] == ["diskutil", "eject", str(root / "Копия 🙂")], tools.calls()
        assert titles(view) == ["Busy", "Photos"], view


if __name__ == "__main__":
    run(globals())
