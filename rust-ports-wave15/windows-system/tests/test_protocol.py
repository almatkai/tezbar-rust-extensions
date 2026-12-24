"""Protocol tests for the windows-system lane. Run through tools/verify.py.

The executables under test are fixture builds: their system calls go to a JSON file, the
`Computer` below, and the code for the real system is not compiled into them.
"""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import socket
import struct
import sys
from threading import Thread
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
HIDE = {"host.window.visibility": None}
HIDDEN = ("host.window.visibility", {"visible": False})
COPY = {"host.clipboard.write": True}
LONG = "Очень длинное имя 🙂 " * 200


class Computer:
    """The synthetic computer one test works on."""

    def __init__(self, data, **world):
        self.path = Path(data) / "computer.json"
        self.path.write_text(json.dumps(world), encoding="utf-8")

    def read(self):
        return json.loads(self.path.read_text(encoding="utf-8"))

    def change(self, **values):
        """Sets values; None takes one away."""
        world = {**self.read(), **values}
        self.path.write_text(json.dumps({k: v for k, v in world.items() if v is not None}), encoding="utf-8")

    @property
    def log(self):
        return self.read().get("log", [])

    def since(self, count):
        return self.log[count:]


@contextmanager
def computer(slug, data, effects=None, origin=None, **world):
    pc = Computer(data, **world)
    env = {"TEZBAR_SYSTEM_FIXTURE": str(pc.path)}
    with Port(BINS, LANE, slug, data, dict(effects or {}), origin=origin, env=env) as port:
        yield port, pc


def said(view):
    return view["effects"][0]["title"]


def notice(view):
    return view["effects"][0]["style"], said(view)


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def named(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def by_id(view, key):
    return next(props for props in items(view) if props["id"] == key)


def offered(view, item):
    return [a["title"] for a in view["actions"] if a["id"] in item["actionIds"]]


def empty(view, kind="List.EmptyView"):
    found = items(view, kind)
    assert len(found) == 1, view["root"]
    return found[0]


def labels(view, key=None):
    """The label rows of a view, or of the side panel of one row."""
    root = view["root"] if key is None else next(
        n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["id"] == key)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def sections(view, kind="List.Section"):
    found = {}
    for node in nodes(view["root"]):
        if node["type"] == kind:
            found[node["props"]["title"]] = [child["props"]["title"] for child in node["children"]]
    return found


def test_fixture_builds_cannot_reach_the_real_system(data):
    folder, program = pictures_and_program(data)
    settings = {"screenshotsFolder": str(folder), "cliPath": str(program)}
    with Port(BINS, LANE, "flameshot", data, HIDE) as port:
        port.open("capture-screen", preferences=settings, error="no synthetic computer")
    for slug, command in [("lemniscate-system-monitor", "show-information"), ("tuneblade", "control-device")]:
        with Port(BINS, LANE, slug, data) as port:
            assert "no synthetic computer" in empty(port.open(command)[1])["description"]
    if os.name != "nt":
        return
    with Port(BINS, LANE, "blackr", data, HIDE) as port:
        port.open("blackr", error="no synthetic computer")
    with Port(BINS, LANE, "sharex", data, HIDE) as port:
        port.open("capture-video", preferences={"sharexPath": str(program)}, error="no synthetic computer")
    with Port(BINS, LANE, "system-status", data) as port:
        port.open("system-status", error="no synthetic computer")
    with Port(BINS, LANE, "virtual-desktop-manager", data, HIDE) as port:
        port.open("go-to-next-desktop", error="no synthetic computer")
    for slug, command in [("hdr-toggle", "toggle-hdr"), ("media-switcher", "switch-media")]:
        with Port(BINS, LANE, slug, data) as port:
            assert "no synthetic computer" in empty(port.open(command)[1])["description"]


# HDR Toggle

def monitors():
    return [{"id": "path-1", "name": "Экран 🙂", "enabled": False}, {"id": "path-2", "name": "TV", "enabled": True}]


@windows_only
def test_hdr_switches_one_monitor_once(data):
    with computer("hdr-toggle", data, monitors=monitors()) as (port, pc):
        session, view = port.open("toggle-hdr")
        assert titles(view) == ["Экран 🙂", "TV"]
        assert [i["accessories"][0]["text"] for i in items(view)] == ["HDR off", "HDR on"], items(view)
        view = port.act(session, action(view, "Turn HDR On", named(view, "Экран 🙂")))
        assert notice(view) == ("success", "Экран 🙂: HDR on")
        assert "Turn HDR Off" in offered(view, named(view, "Экран 🙂"))
        assert pc.log == [{"hdr": "path-1", "on": True}]
        pc.change(stuck=True)
        view = port.act(session, action(view, "Turn HDR Off", named(view, "TV")))
        assert notice(view) == ("failure", "Windows did not change HDR on TV")
        pc.change(refuse="Access denied")
        view = port.act(session, action(view, "Turn HDR Off", named(view, "TV")))
        assert notice(view) == ("failure", "Access denied")


@windows_only
def test_hdr_shortcuts_remember_their_monitor(data):
    with computer("hdr-toggle", data, monitors=monitors()) as (port, pc):
        for command in ["toggle-hdr-1", "toggle-hdr-2", "toggle-hdr-3", "toggle-hdr-4"]:
            port.open(command, error=f"Shortcut {command[-1]} has no monitor yet")
        assert pc.log == []
        session, view = port.open("toggle-hdr")
        view = port.act(session, action(view, "Assign to Shortcut 1", named(view, "TV")))
        assert notice(view) == ("success", "TV is now Shortcut 1")
        view = port.act(session, action(view, "Assign to Shortcut 3", named(view, "TV")))
        assert named(view, "TV")["subtitle"] == "Shortcut 3"
        port.open("toggle-hdr-1", error="no monitor yet")
        assert port.open("toggle-hdr-3")[1]["message"] == "TV: HDR off"
        assert pc.log == [{"hdr": "path-2", "on": False}]
    with computer("hdr-toggle", data, monitors=monitors()[:1]) as (port, pc):
        port.open("toggle-hdr-3", error="TV, the monitor of Shortcut 3, is not connected")
        assert pc.log == []
        pc.change(monitors=monitors())
        session, view = port.open("toggle-hdr")
        view = port.act(session, action(view, "Remove from Shortcut 3", named(view, "TV")))
        assert notice(view) == ("success", "Shortcut 3 is free")
        port.open("toggle-hdr-3", error="no monitor yet")


@windows_only
def test_hdr_without_monitors_and_after_a_failure(data):
    with computer("hdr-toggle", data, monitors=[]) as (port, pc):
        session, view = port.open("toggle-hdr")
        assert empty(view)["title"] == "No HDR monitor found"
        pc.change(fail="Driver is busy")
        view = port.act(session, action(view, "Refresh"))
        assert empty(view)["description"] == "Driver is busy"
        pc.change(fail=None, monitors=monitors())
        assert len(items(port.act(session, action(view, "Refresh")))) == 2


# Blackr

@windows_only
def test_blackr_starts_one_overlay_for_the_chosen_time(data):
    with computer("blackr", data, HIDE) as (port, pc):
        reply = port.open("blackr")[1]
        assert (reply["mode"], reply["message"]) == ("no-view", ""), reply
        assert [e["arguments"] for e in pc.log] == [["--overlay", "60"]], pc.log
        assert Path(pc.log[0]["start"]).stem == "blackr"
        assert port.calls == [HIDDEN]
        for typed in ["5", "9999", "минута"]:
            port.open("blackr", preferences={"durationSeconds": typed})
        assert [e["arguments"][1] for e in pc.log[1:]] == ["10", "600", "60"]
        pc.change(refuse="Blocked")
        port.open("blackr", error="Blocked")
        assert len(pc.log) == 4


# System Status

def status_world(**changes):
    return {"now": "2026-03-05T14:07:09",
            "network": {"connected": True, "kind": "Wi-Fi", "name": "Дом 🙂", "signal": 88},
            "volume": {"level": 35, "muted": False, "device": "Speakers"},
            "battery": {"present": True, "percent": 80, "charging": False, "plugged": False, "saver": False,
                        "seconds_left": 5400}, **changes}


@windows_only
def test_status_shows_and_copies_everything(data):
    with computer("system-status", data, COPY, **status_world()) as (port, _):
        session, view = port.open("system-status")
        assert titles(view) == ["Дом 🙂", "35%", "80%", "2:07 PM", "5/03/2026"], titles(view)
        assert labels(view, "internet") == {"Status": "Connected", "Connection": "Wi-Fi", "Network": "Дом 🙂",
                                            "Signal": "88%"}
        assert labels(view, "battery")["Time Left"] == "1 hour 30 minutes"
        assert labels(view, "date")["Today"] == "Thursday, 5 March 2026"
        reply = port.act(session, action(view, "Copy Details", by_id(view, "volume")))
        assert said(reply) == "Copied the details"
        assert port.calls == [("host.clipboard.write", {"text": "Level: 35%\nMuted: No\nOutput: Speakers"})]


@windows_only
def test_status_formats_and_subpage(data):
    chosen = {"showSeconds": True, "timeFormat": "24h-long", "dateFormat": "YYYY-MM-DD",
              "dateDetailFormat": "D Month YYYY", "detailViewMode": "subpage"}
    with computer("system-status", data, COPY, **status_world()) as (port, pc):
        session, view = port.open("system-status", preferences=chosen)
        assert titles(view)[3:] == ["14:07:09", "2026-03-05"]
        view = port.act(session, action(view, "Show Details", by_id(view, "date")))
        assert view["root"]["type"] == "Detail" and labels(view)["Today"] == "5 March 2026"
        view = port.act(session, view["root"]["props"]["backActionId"])
        view = port.act(session, action(view, "Show Details", by_id(view, "time")))
        pc.change(now="2026-03-05T14:07:10")
        assert labels(port.refresh(session))["Time"] == "14:07:10"


@windows_only
def test_status_ticks_calmly_and_survives_failures(data):
    with computer("system-status", data, COPY, **status_world()) as (port, pc):
        session, view = port.open("system-status", preferences={"detailViewMode": "subpage"})
        pc.change(now="2026-03-05T14:07:10", volume={"level": 90, "muted": True, "device": ""})
        assert port.refresh(session)["mode"] == "unchanged", "nothing on the screen changed"
        pc.change(now="2026-03-05T14:07:25", battery={"error": "The battery did not answer"})
        view = port.refresh(session)
        assert titles(view)[1] == "90% (muted)" and titles(view)[2] == "80%", titles(view)
        assert by_id(view, "problem")["title"] == "One value could not be read"
        view = port.act(session, action(view, "Show Details", by_id(view, "problem")))
        assert labels(view)["Problem"] == "The battery did not answer"
        view = port.act(session, view["root"]["props"]["backActionId"])
        pc.change(battery={**status_world()["battery"], "present": False}, network={
            "connected": False, "kind": "", "name": "", "signal": None})
        view = port.act(session, action(view, "Refresh"))
        assert titles(view)[0] == "Not connected" and titles(view)[2] == "No battery" and len(titles(view)) == 5


# Lemniscate System Monitor

def process(pid, parent, name, cpu, memory=1 << 20, description="", started=5):
    return {"pid": pid, "parent": parent, "started": started, "name": name, "description": description, "cpu": cpu,
            "memory": memory}


def reading(at, busy, browser, tool):
    return {"at": at, "cores": [[busy, at], [0, at]], "memory_used": 6 << 30, "memory_total": 8 << 30, "processes": [
        process(100, 1, "browser", browser, 1 << 30, "Браузер 🙂"), process(101, 100, "browser", 0, 1 << 30, "Браузер 🙂"),
        process(200, 1, "tool", tool), process(300, 1, "idle", 0, 1 << 10, LONG)]}


READINGS = [reading(1000, 0, 0, 0), reading(2000, 500, 1000, 200), reading(3000, 500, 1000, 1200)]


def monitor(data, answer=YES, **world):
    return computer("lemniscate-system-monitor", data, {**COPY, "host.dialog.confirm": answer}, readings=READINGS, **world)


def test_monitor_shows_use_and_top_programs(data):
    with monitor(data) as (port, _):
        session, view = port.open("show-information")
        assert titles(view)[:3] == ["System Stats", "Браузер 🙂", "tool"], titles(view)
        stats = labels(view, "system-stats")
        assert stats["Memory Used"] == "6.0 GB of 8.0 GB" and stats["Memory"].endswith(" 75%"), stats
        assert stats["CPU"].endswith(" 25%") and stats["Core 1"].endswith(" 50%") and stats["Core 2"].endswith(" 0%")
        browser = labels(view, "100:5")
        assert (browser["CPU"], browser["Memory"], browser["Running Processes"]) == ("50.0%", "2.0 GB (25.0%)", "2")
        assert said(port.act(session, action(view, "Copy PID", named(view, "tool")))) == "Copied the PID"
        assert port.calls == [("host.clipboard.write", {"text": "200"})]
        view = port.refresh(session)
        assert titles(view)[1] == "tool" and labels(view, "200:5")["CPU"] == "50.0%", titles(view)


def test_monitor_search(data):
    with monitor(data) as (port, _):
        session, _ = port.open("show-information")
        assert titles(port.search(session, "БРАУ")) == ["Браузер 🙂"]
        assert titles(port.search(session, "101")) == ["Браузер 🙂"]
        assert titles(port.search(session, "idle"))[0].startswith("Очень")
        assert empty(port.search(session, "🙃"))["title"] == "Nothing found"
        assert titles(port.search(session, ""))[0] == "System Stats"


def test_monitor_kills_only_after_a_yes(data):
    stops = lambda pc: [e for e in pc.log if "stop" in e]  # noqa: E731
    with monitor(data, NO) as (port, pc):
        session, view = port.open("show-information")
        assert port.act(session, action(view, "Kill App"))["mode"] == "unchanged"
        assert asked(port)[0]["title"] == "Kill Браузер 🙂?" and "all 2 processes" in asked(port)[0]["message"]
        assert stops(pc) == []
        port.effects["host.dialog.confirm"] = YES
        view = port.act(session, action(view, "Kill App"))
        assert notice(view) == ("success", "Killed Браузер 🙂")
        assert stops(pc) == [{"stop": 100, "started": 5}, {"stop": 101, "started": 5}], pc.log
        pc.change(critical=200, gone=[300])
        view = port.act(session, action(view, "Kill Process", named(view, "tool")))
        assert notice(view) == ("failure", "tool was not ended completely: The system needs this process")
        idle = next(i for i in items(view) if i["title"].startswith("Очень"))
        view = port.act(session, action(view, "Kill Process", idle))
        assert said(view).endswith("was already closed")
        assert len(stops(pc)) == 2


def test_monitor_recovers_from_a_failed_reading(data):
    with monitor(data, fail="No access to the process list") as (port, pc):
        session, view = port.open("show-information")
        assert empty(view)["description"] == "No access to the process list"
        pc.change(fail=None)
        assert titles(port.act(session, action(view, "Try Again")))[0] == "System Stats"


# Printer Status: a printer that speaks SNMP over UDP

def element(data):
    tag, length, start = data[0], data[1], 2
    if length & 0x80:
        size = length & 0x7F
        length, start = int.from_bytes(data[2:2 + size], "big"), 2 + size
    return tag, data[start:start + length], data[start + length:]


def pack(tag, content):
    size = len(content)
    return bytes([tag]) + (bytes([size]) if size < 128 else b"\x82" + size.to_bytes(2, "big")) + content


def oid_bytes(text):
    first, second, *rest = map(int, text.split("."))
    out = b""
    for value in [first * 40 + second, *rest]:
        part = [value & 0x7F]
        while value := value >> 7:
            part.insert(0, value & 0x7F | 0x80)
        out += bytes(part)
    return out


def oid_text(raw):
    parts, value = [], 0
    for byte in raw:
        value = value << 7 | byte & 0x7F
        if not byte & 0x80:
            parts.append(value)
            value = 0
    return ".".join(map(str, [parts[0] // 40, parts[0] % 40, *parts[1:]]))


class Printer:
    """Answers GET and GETNEXT. `versions` lists the protocol versions it knows (0 is v1)."""

    def __init__(self, values, versions=(0, 1), community="public"):
        self.values, self.versions, self.community, self.silent = values, versions, community, False
        self.kinds = set()

    def __enter__(self):
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.bind(("127.0.0.1", 0))
        self.address = "127.0.0.1:%d" % self.socket.getsockname()[1]
        Thread(target=self._serve, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.socket.close()

    def _serve(self):
        while True:
            try:
                packet, sender = self.socket.recvfrom(65536)
                reply = self._answer(packet)
                if reply:
                    self.socket.sendto(reply, sender)
            except ConnectionResetError:
                continue
            except OSError:
                return

    def _answer(self, packet):
        _, message, _ = element(packet)
        _, version, rest = element(message)
        _, community, rest = element(rest)
        kind, body, _ = element(rest)
        self.kinds.add(kind)
        if self.silent or version[0] not in self.versions or community.decode() != self.community:
            return None
        _, number, _ = element(body)
        asked_oid = oid_text(self._oid(body))
        key = lambda text: tuple(map(int, text.split(".")))  # noqa: E731
        if kind == 0xA1:
            later = sorted((o for o in self.values if key(o) > key(asked_oid)), key=key)
            found = later[0] if later else None
        else:
            found = asked_oid if asked_oid in self.values else None
        error = b"\0"
        if found is None:
            found, value = asked_oid, (pack(0x80, b"") if version[0] else pack(5, b""))
            error = b"\0" if version[0] else b"\2"
        else:
            value = self._value(self.values[found])
        pair = pack(0x30, pack(6, oid_bytes(found)) + value)
        body = pack(2, number) + pack(2, error) + pack(2, b"\0") + pack(0x30, pair)
        return pack(0x30, pack(2, version) + pack(4, community) + pack(0xA2, body))

    @staticmethod
    def _oid(body):
        rest = body
        for _ in range(3):
            rest = element(rest)[2]
        _, pairs, _ = element(rest)
        _, pair, _ = element(pairs)
        return element(pair)[1]

    @staticmethod
    def _value(value):
        if isinstance(value, int):
            return pack(2, value.to_bytes(value.bit_length() // 8 + 1, "big", signed=True))
        return pack(4, value.encode())


PRT, SYSTEM = "1.3.6.1.2.1.43", "1.3.6.1.2.1.1"
PRINTER = {
    f"{SYSTEM}.1.0": "WorkCentre 🙂", f"{SYSTEM}.3.0": 100 * (86400 + 7260), f"{SYSTEM}.5.0": "Офис",
    "1.3.6.1.2.1.25.3.5.1.1.1": 3, f"{PRT}.5.1.1.17.1": "SN-1", f"{PRT}.10.2.1.4.1.1": 1234,
    f"{PRT}.11.1.1.6.1.1": "Black Toner", f"{PRT}.11.1.1.8.1.1": 200, f"{PRT}.11.1.1.9.1.1": 50,
    f"{PRT}.11.1.1.6.1.2": "Cyan Toner", f"{PRT}.11.1.1.8.1.2": 100, f"{PRT}.11.1.1.9.1.2": -3,
    f"{PRT}.16.5.1.2.1.1": "Готов к печати",
}


def printed(view):
    return {i["title"]: i["accessories"][0]["text"] for i in items(view)}


def test_printer_values_and_copy(data):
    with Printer(PRINTER) as printer, Port(BINS, LANE, "printer-status", data, COPY) as port:
        session, view = port.open("xerox", preferences={"printerIp": printer.address})
        shown = printed(view)
        assert list(sections(view)) == ["Status", "General Information", "Page Counts", "Ink Levels"]
        for label, text in {"General Status": "Idle", "Display Line 1": "Готов к печати", "Network Name": "Офис",
                            "Uptime": "1d 2h 1m", "Model": "WorkCentre 🙂", "Serial Number": "SN-1",
                            "Total": "1234 pages", "Color": "Not reported", "Black": "25%",
                            "Cyan": "Not reported", "Yellow": "Not reported"}.items():
            assert shown[label] == text, (label, shown)
        assert "Waste Toner Bottle" not in shown
        port.act(session, action(view, "Copy Total"))
        assert port.calls == [("host.clipboard.write", {"text": "1234 pages"})]


def test_printer_version_one_and_own_settings(data):
    values = {**PRINTER, "1.3.6.1.4.1.9.9": 77}
    with Printer(values, versions=(0,), community="тайна") as printer, Port(BINS, LANE, "printer-status", data) as port:
        view = port.open("xerox", preferences={
            "printerIp": printer.address, "snmpCommunity": "тайна", "colorPagesOid": ".1.3.6.1.4.1.9.9"})[1]
        assert (printed(view)["Total"], printed(view)["Color"]) == ("1234 pages", "77 pages")
        assert "тайна" not in json.dumps(view, ensure_ascii=False)
        assert printer.kinds == {0xA0, 0xA1}, "only reading"


def test_printer_failure_then_recovery(data):
    effects = {"host.settings.open": None}
    with Printer(PRINTER) as printer, Port(BINS, LANE, "printer-status", data, effects) as port:
        printer.silent = True
        session, view = port.open("xerox", preferences={"printerIp": printer.address, "snmpCommunity": "public"})
        assert "did not answer" in empty(view)["description"]
        port.act(session, action(view, "Open Settings"))
        assert port.calls == [("host.settings.open", {"section": "extensions"})]
        printer.silent = False
        assert printed(port.act(session, action(view, "Try Again")))["Black"] == "25%"
        for bad in ["", "принтер", "http://x"]:
            assert "Enter the address" in empty(port.open("xerox", preferences={"printerIp": bad})[1])["description"]
        view = port.open("xerox", preferences={"printerIp": printer.address, "totalPagesOid": "все"})[1]
        assert "not a valid OID" in empty(view)["description"]


# Media Switcher

def players():
    return [{"id": "music", "app": "music", "app_name": "Музыка", "title": "Песня 🙂", "artist": "Группа",
             "album": "Альбом", "playing": True, "can_next": True, "can_previous": False,
             "art": "data:image/png;base64,AA=="},
            {"id": "web", "app": "web", "app_name": "Browser", "title": "Video", "artist": "", "playing": False,
             "can_next": False, "can_previous": True},
            {"id": "old", "app": "old", "app_name": "Old", "title": "", "artist": ""}]


@windows_only
def test_media_controls_only_the_chosen_session(data):
    with computer("media-switcher", data, sessions=players(), volume=50) as (port, pc):
        session, view = port.open("switch-media")
        assert titles(view) == ["Песня 🙂", "Video", "Playback Unavailable"]
        assert labels(view, "music") == {"Title": "Песня 🙂", "Artist": "Группа", "Album": "Альбом", "App": "Музыка",
                                         "Status": "Playing"}
        assert "Play" not in offered(view, by_id(view, "old")) and "Pause" not in offered(view, by_id(view, "old"))
        view = port.act(session, action(view, "Switch to This Session", by_id(view, "web")))
        assert pc.log == [{"control": "Pause", "session": "music"}, {"control": "Play", "session": "web"}]
        assert labels(view, "music")["Status"] == "Paused" and labels(view, "web")["Status"] == "Playing"
        view = port.act(session, action(view, "Pause"))
        view = port.act(session, action(view, "Next Track", by_id(view, "music")))
        assert by_id(view, "music")["title"] == "Next song"
        view = port.act(session, action(view, "Previous Track", by_id(view, "web")))
        view = port.act(session, action(view, "Play", by_id(view, "web")))
        assert [e["control"] for e in pc.since(2)] == ["Pause", "Next", "Previous", "Play"]
        pc.change(refuse="The player did not react")
        assert notice(port.act(session, action(view, "Pause"))) == ("failure", "The player did not react")


@windows_only
def test_media_volume_copy_lyrics_and_reveal(data):
    effects = {**COPY, **HIDE, "host.shell.open": {"ok": True}}
    with computer("media-switcher", data, effects, sessions=players(), volume=95) as (port, pc):
        session, view = port.open("switch-media", preferences={"volumeStep": "10"})
        assert said(port.act(session, action(view, "Turn Volume Up"))) == "Volume 100%"
        assert said(port.act(session, action(view, "Turn Volume Down"))) == "Volume 90%"
        port.act(session, action(view, "Copy Track Info"))
        port.act(session, action(view, "Search Web for Lyrics"))
        port.act(session, action(view, "Reveal Application"))
        assert pc.log == [{"volume": 100}, {"volume": 90}, {"reveal": "music"}]
        assert port.calls[0] == ("host.clipboard.write", {"text": "Песня 🙂 — Группа"})
        assert port.calls[1][1]["target"].startswith("https://www.google.com/search?q=%D0%9F")
        assert port.calls[2] == HIDDEN
        pc.change(volume=None)
        port.act(session, action(view, "Turn Volume Up"), error="no sound output")


@windows_only
def test_media_pins_groups_and_detail_are_kept(data):
    with computer("media-switcher", data, sessions=players()) as (port, _):
        session, view = port.open("switch-media", preferences={"groupPlayingSessions": True})
        assert list(sections(view)) == ["Playing", "Sessions"]
        view = port.act(session, action(view, "Pin", by_id(view, "web")))
        assert sections(view)["Pinned"] == ["Video"]
        view = port.act(session, action(view, "Hide Detail"))
        assert view["root"]["props"]["isShowingDetail"] is False
    with computer("media-switcher", data, sessions=players()) as (port, _):
        session, view = port.open("switch-media")
        assert sections(view)["Pinned"] == ["Video"] and view["root"]["props"]["isShowingDetail"] is False
        assert "Pinned" not in sections(port.act(session, action(view, "Unpin")))


@windows_only
def test_media_updates_failure_and_nothing_playing(data):
    with computer("media-switcher", data, sessions=[]) as (port, pc):
        session, view = port.open("switch-media", preferences={"refreshInterval": "0.1"})
        assert empty(view)["title"] == "Nothing is playing"
        assert port.refresh(session)["mode"] == "unchanged"
        pc.change(fail="Service stopped")
        assert empty(port.refresh(session))["description"] == "Service stopped"
        pc.change(fail=None, sessions=players())
        assert len(titles(port.refresh(session))) == 3
        session, _ = port.open("switch-media", preferences={"refreshInterval": "0"})
        pc.change(sessions=[])
        assert port.refresh(session)["mode"] == "unchanged", "0 turns updates off"


# Flameshot

def pictures_and_program(data):
    folder, program = Path(data) / "Снимки 🙂", Path(data) / "fake-program"
    folder.mkdir(exist_ok=True)
    program.write_text("never started", encoding="utf-8")
    return folder, program


FLAMESHOT = {**HIDE, "host.clipboard.writeFiles": True, "host.notifications.show": None,
             "host.notifications.remove": None}


def test_flameshot_takes_copies_and_reports_pictures(data):
    folder, program = pictures_and_program(data)
    picture = folder / "one.png"
    picture.write_bytes(b"x")
    chosen = {"screenshotsFolder": str(folder), "cliPath": str(program)}
    output = f"flameshot: info: Capture saved as {picture.as_posix()}\n"
    with computer("flameshot", data, FLAMESHOT, output=output) as (port, pc):
        for command, words, arguments in [
                ("capture-screen", "Captured the screen", ["screen", "-n", "0", "-p", str(folder)]),
                ("capture-selection", "Captured the selection", ["gui", "-p", str(folder)]),
                ("capture-all-screens", "Captured all screens", ["full", "-p", str(folder)])]:
            reply = port.open(command, preferences=chosen)[1]
            assert reply["message"] == words, reply
            assert pc.log[-1] == {"run": str(program), "arguments": arguments}, pc.log[-1]
        assert len(pc.log) == 3
        copies = [params for method, params in port.calls if method == "host.clipboard.writeFiles"]
        assert copies == [{"paths": [str(picture)]}] * 2, "all screens are only saved"
        port.open("capture-screen", preferences={**chosen, "copyToClipboard": False})
        assert len([m for m, _ in port.calls if m == "host.clipboard.writeFiles"]) == 2


def test_flameshot_countdown_and_pin(data):
    folder, program = pictures_and_program(data)
    chosen = {"screenshotsFolder": str(folder), "cliPath": str(program), "acceptOnSelect": True}
    with computer("flameshot", data, FLAMESHOT) as (port, pc):
        reply = port.open("capture-selection", preferences=chosen, arguments={"delay": "1000", "pin": "yes"})[1]
        assert reply["message"] == ""
        assert pc.log == [{"start": str(program), "arguments": ["gui", "-p", str(folder), "-s", "--pin", "-c"]}]
        assert [m for m, _ in port.calls] == ["host.window.visibility", "host.notifications.show",
                                              "host.notifications.remove"], port.calls
        assert port.calls[1][1]["body"] == "Screenshot in 1 second", port.calls[1]


def test_flameshot_problems_are_explained(data):
    folder, program = pictures_and_program(data)
    chosen = {"screenshotsFolder": str(folder), "cliPath": str(program)}
    with computer("flameshot", data, FLAMESHOT, exit=1, output="Не удалось 🙂\n") as (port, pc):
        assert port.open("capture-selection", preferences=chosen)[1]["message"] == "", "Escape is not an error"
        port.open("capture-screen", preferences=chosen, error="did not save a picture: Не удалось 🙂")
        before = len(pc.log)
        port.open("capture-screen", preferences={**chosen, "screenshotsFolder": ""}, error="Choose a Screenshots Folder")
        port.open("capture-screen", preferences={**chosen, "screenshotsFolder": str(folder / "no")}, error="does not exist")
        port.open("capture-screen", preferences={**chosen, "cliPath": str(folder / "no")}, error="was not found")
        port.open("capture-screen", preferences=chosen, arguments={"delay": "скоро"}, error="number of milliseconds")
        assert len(pc.log) == before


# ShareX

def png(width, height, colour):
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = (b"\0" + bytes(colour) * width) * height
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


@windows_only
def test_sharex_tools_start_with_their_switch(data):
    _, program = pictures_and_program(data)
    chosen = {"sharexPath": str(program)}
    with computer("sharex", data, HIDE) as (port, pc):
        for command, switch in [
                ("capture-screenshot", "-RectangleRegion"), ("capture-video", "-ScreenRecorder"),
                ("capture-gif", "-ScreenRecorderGIF"), ("ocr", "-OCR"), ("color-picker", "-ScreenColorPicker"),
                ("image-effects", "-ImageEffects"), ("image-splitter", "-ImageSplitter"), ("qr-code", "-QRCode")]:
            assert port.open(command, preferences=chosen)[1]["message"] == ""
            assert pc.log[-1] == {"start": str(program), "arguments": [switch]}
        assert len(pc.log) == 8 and port.calls == [HIDDEN] * 8
        port.open("capture-screenshot-delayed", preferences=chosen, arguments={"delay": "1"})
        assert pc.log[-1]["arguments"] == ["-RectangleRegion"]
        port.open("capture-screenshot-delayed", preferences=chosen, arguments={"delay": "потом"}, error="number of seconds")
        port.open("ocr", preferences={"sharexPath": str(program) + "-no"}, error="ShareX was not found")
        assert len(pc.log) == 9


@windows_only
def test_sharex_uploads_only_after_a_yes(data):
    _, program = pictures_and_program(data)
    with computer("sharex", data, {**HIDE, "host.dialog.confirm": NO}) as (port, pc):
        port.open("clipboard-upload", preferences={"sharexPath": str(program)})
        assert pc.log == [] and len(asked(port)) == 1
        port.effects["host.dialog.confirm"] = YES
        port.open("clipboard-upload", preferences={"sharexPath": str(program)})
        assert pc.log == [{"start": str(program), "arguments": ["-ClipboardUpload"]}]


@windows_only
def test_sharex_library(data):
    root = Path(data) / "shots"
    month = root / "2026-03"
    month.mkdir(parents=True)
    picture = month / "Снимок 🙂.png"
    picture.write_bytes(png(64, 48, (200, 30, 30)))
    (month / "clip.mp4").write_bytes(b"x")
    (month / "broken.png").write_bytes(b"not a picture")
    (month / "notes.txt").write_bytes(b"x")
    effects = {**COPY, "host.dialog.confirm": NO, "host.shell.open": {"ok": True}, "host.shell.reveal": None,
               "host.clipboard.writeFiles": True}
    with computer("sharex", data, effects) as (port, pc):
        session, view = port.open("browse-library", preferences={"screenshotsPath": str(root), "gridColumns": "3"})
        assert set(titles(view, "Grid.Item")) == {"Снимок 🙂.png", "clip.mp4", "broken.png"}
        assert list(sections(view, "Grid.Section")) == ["2026-03"] and view["root"]["props"]["columns"] == 3
        source = lambda name: named(view, name, "Grid.Item")["content"]["source"]  # noqa: E731
        assert source("Снимок 🙂.png").startswith("data:image/jpeg;base64,"), source("Снимок 🙂.png")[:60]
        assert source("clip.mp4") == "🎬" and source("broken.png") == "🖼️"
        shot = named(view, "Снимок 🙂.png", "Grid.Item")
        for title in ["Open", "Show in Explorer", "Copy File", "Copy Path"]:
            port.act(session, action(view, title, shot))
        path = str(picture)
        assert port.calls == [
            ("host.shell.open", {"target": path}), ("host.shell.reveal", {"path": path}),
            ("host.clipboard.writeFiles", {"paths": [path]}), ("host.clipboard.write", {"text": path})], port.calls
        assert port.act(session, action(view, "Delete File", shot))["mode"] == "unchanged"
        assert picture.exists() and pc.log == []
        port.effects["host.dialog.confirm"] = YES
        after = port.act(session, action(view, "Delete File", shot))
        assert notice(after) == ("success", "Deleted Снимок 🙂.png") and pc.log == [{"trash": path}]
        assert not picture.exists() and len(titles(after, "Grid.Item")) == 2
        (month / "clip.mp4").unlink()
        after = port.act(session, action(after, "Open", named(after, "clip.mp4", "Grid.Item")))
        assert notice(after) == ("failure", "That file is no longer there")
        assert titles(after, "Grid.Item") == ["broken.png"]


@windows_only
def test_sharex_library_pages_search_and_recovery(data):
    root = Path(data) / "shots"
    chosen = {"screenshotsPath": str(root)}
    with computer("sharex", data, {"host.settings.open": None}) as (port, _):
        session, view = port.open("browse-library", preferences=chosen)
        assert "There is no folder" in empty(view, "Grid.EmptyView")["description"]
        port.act(session, action(view, "Open Settings"))
        root.mkdir()
        view = port.act(session, action(view, "Refresh"))
        assert empty(view, "Grid.EmptyView")["title"] == "No captures yet"
        for n in range(45):
            (root / f"видео {n}.mp4").write_bytes(b"")
        view = port.act(session, action(view, "Refresh"))
        assert len(items(view, "Grid.Item")) == 40 and view["root"]["props"]["pagination"]["hasMore"] is True
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert len(items(view, "Grid.Item")) == 45 and view["root"]["props"]["pagination"]["hasMore"] is False
        assert titles(port.search(session, "ВИДЕО 44"), "Grid.Item") == ["видео 44.mp4"]
        assert empty(port.search(session, "🙃"), "Grid.EmptyView")["title"] == "Nothing found"
        view = port.open("browse-library", preferences={**chosen, "mockMode": True})[1]
        assert len(items(view, "Grid.Item")) == 30
        assert list(sections(view, "Grid.Section")) == ["Sample pictures (Mock Mode)"]
        assert "Delete File" not in [a["title"] for a in view["actions"]]


# TuneBlade

class Speakers:
    """The remote control of TuneBlade."""

    def __init__(self):
        self.status, self.volume, self.broken = "0", 40, None

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host) == ("GET", "192.168.1.5"), (method, host)
        if self.broken:
            return self.broken
        if path == "/v2/":
            return 200, f"AA:BB {self.status} {self.volume} Кухня 🙂\r\nCC 200 10 Living Room\r\n"
        prefix = "/v2/AA%3ABB/"
        assert path.startswith(prefix), path
        verb, _, value = path[len(prefix):].partition("/")
        if verb == "Volume":
            self.volume = int(value)
            return 200, value
        self.status = {"Connect": "100", "Disconnect": "0"}[value]
        return 200, self.status


SERVICE = {"name": "Компьютер 🙂", "address": "192.168.1.5", "port": 54412}


def tuneblade(data, origin, services=(SERVICE,)):
    return computer("tuneblade", data, origin=origin, services=list(services))


def test_tuneblade_connects_and_sets_the_volume(data):
    speakers = Speakers()
    with web(speakers) as (origin, seen), tuneblade(data, origin) as (port, _):
        session, view = port.open("control-device")
        assert titles(view) == ["Компьютер 🙂"] and seen == []
        assert port.refresh(session)["mode"] == "unchanged" and seen == []
        view = port.act(session, action(view, "Control"))
        assert titles(view) == ["Кухня 🙂", "Living Room"]
        assert [i["subtitle"] for i in items(view)] == ["Disconnected", "Standby"]
        view = port.act(session, action(view, "Connect", named(view, "Кухня 🙂")))
        assert notice(view) == ("success", "Кухня 🙂: connected")
        view = port.act(session, action(view, "Set Volume", named(view, "Кухня 🙂")))
        assert items(view, "Form.TextField")[0]["defaultValue"] == "40"
        for bad in ["", "101", "-1", "громко", "5.5"]:
            port.act(session, action(view, "Set Volume"), volume=bad, error="whole number from 0 to 100")
        assert port.refresh(session)["mode"] == "unchanged", "typing is not interrupted"
        view = port.act(session, action(view, "Set Volume"), volume="75")
        assert notice(view) == ("success", "Кухня 🙂: volume 75%")
        assert named(view, "Кухня 🙂")["accessories"][0]["text"] == "Volume 75%"
        view = port.act(session, action(view, "Disconnect", named(view, "Кухня 🙂")))
        assert notice(view) == ("success", "Кухня 🙂: disconnected")
        changes = [path for _, _, path, *_ in seen if path != "/v2/"]
        assert changes == ["/v2/AA%3ABB/Status/Connect", "/v2/AA%3ABB/Volume/75", "/v2/AA%3ABB/Status/Disconnect"]
        assert port.refresh(session)["mode"] == "unchanged"
        speakers.volume = 12
        assert named(port.refresh(session), "Кухня 🙂")["accessories"][0]["text"] == "Volume 12%"
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert titles(view) == ["Компьютер 🙂"]


def test_tuneblade_failure_then_recovery(data):
    speakers = Speakers()
    with web(speakers) as (origin, _), tuneblade(data, origin, []) as (port, pc):
        session, view = port.open("control-device")
        assert empty(view)["title"] == "No TuneBlade found"
        pc.change(fail="The network is down")
        view = port.act(session, action(view, "Search Again"))
        assert empty(view)["description"] == "The network is down"
        pc.change(fail=None, services=[SERVICE])
        services = port.act(session, action(view, "Search Again"))
        speakers.broken = 503, "busy"
        view = port.act(session, action(services, "Control"))
        for broken in [(401, "no"), (404, "no"), (429, "slow"), (500, "oops"), (200, "<html>Router login</html>"),
                       (200, b"\xff\xfe\x00")]:
            speakers.broken = broken
            view = port.act(session, action(view, "Try Again"))
            assert empty(view)["title"] == "No answer from TuneBlade" and len(empty(view)["description"]) > 20, view
        speakers.broken = 200, ""
        view = port.act(session, action(view, "Try Again"))
        assert empty(view)["title"] == "No speakers"
        speakers.broken = None
        view = port.act(session, action(view, "Try Again"))
        assert titles(view) == ["Кухня 🙂", "Living Room"]
        speakers.broken = 500, "oops"
        port.act(session, action(view, "Connect"), error="500")


# Virtual Desktop Manager

DESK = {**HIDE, **COPY, "host.dialog.confirm": YES}


def desk(data, effects=None, **world):
    base = {"desktops": 3, "current": 1, "window": {"desktop": 1, "pinned": False, "appPinned": False}}
    return computer("virtual-desktop-manager", data, {**DESK, **(effects or {})}, **{**base, **world})


@windows_only
def test_desktop_commands(data):
    window = {"desktop": 2, "pinned": True, "appPinned": True}
    cases = [
        ("go-to-desktop-1", {}, "Desktop 1", []),
        ("go-to-desktop-2", {}, "Desktop 2", [{"switch": 2}]),
        ("go-to-desktop-3", {}, "Desktop 3", [{"switch": 3}]),
        ("go-to-desktop-4", {}, "Desktop 4", ["create", {"switch": 4}]),
        ("go-to-desktop-5", {}, "Desktop 5", ["create", "create", {"switch": 5}]),
        ("go-to-next-desktop", {"current": 3}, "Desktop 1", [{"switch": 1}]),
        ("go-to-previous-desktop", {}, "Desktop 3", [{"switch": 3}]),
        ("move-to-desktop-1", {"current": 2}, "desktop 1", [{"move": 1}, {"switch": 1}, "focus"]),
        ("move-to-desktop-2", {}, "desktop 2", [{"move": 2}, {"switch": 2}, "focus"]),
        ("move-to-desktop-3", {}, "desktop 3", [{"move": 3}, {"switch": 3}, "focus"]),
        ("move-to-desktop-4", {}, "desktop 4", ["create", {"move": 4}, {"switch": 4}, "focus"]),
        ("move-to-desktop-5", {}, "desktop 5", ["create", "create", {"move": 5}, {"switch": 5}, "focus"]),
        ("move-window-stay-1", {"current": 2}, "desktop 1", [{"move": 1}]),
        ("move-window-stay-2", {}, "desktop 2", [{"move": 2}]),
        ("move-window-stay-3", {}, "desktop 3", [{"move": 3}]),
        ("move-window-next-desktop", {}, "desktop 2", [{"move": 2}, {"switch": 2}, "focus"]),
        ("move-window-previous-desktop", {}, "desktop 3", [{"move": 3}, {"switch": 3}, "focus"]),
        ("create-desktop", {}, "Created desktop 4", ["create", {"switch": 4}]),
        ("create-desktop-stay", {}, "Created desktop 4", ["create"]),
        ("ensure-desktops", {}, "Created 2 desktops, now 5", ["create", "create"]),
        ("ensure-desktops", {"desktops": 6}, "There are already 6 desktops", []),
        ("pin-window", {}, "Pinned the window to all desktops", [{"pinned": True}]),
        ("pin-window", {"window": window}, "Unpinned the window", [{"pinned": False}]),
        ("explicit-pin-window", {}, "Pinned the window to all desktops", [{"pinned": True}]),
        ("explicit-unpin-window", {}, "Unpinned the window", []),
        ("check-window-pinned", {"window": window}, "This window is pinned to all desktops", []),
        ("pin-app", {}, "Pinned the app to all desktops", [{"appPinned": True}]),
        ("explicit-pin-app", {"window": window}, "Pinned the app to all desktops", []),
        ("explicit-unpin-app", {"window": window}, "Unpinned the app", [{"appPinned": False}]),
        ("check-app-pinned", {}, "This app is not pinned", []),
        ("get-current-desktop", {}, "Desktop 1 of 3", []),
        ("get-desktop-count", {}, "3 desktops", []),
        ("get-desktop-count", {"desktops": 1}, "1 desktop", []),
    ]
    with desk(data) as (port, pc):
        start = pc.read()
        for command, world, words, log in cases:
            pc.change(**{**start, **world, "log": []})
            reply = port.open(command)[1]
            assert reply["mode"] == "no-view" and reply["message"].endswith(words), (command, reply)
            assert pc.log == log, (command, pc.log)
        assert asked(port) == []
        pc.change(**{**start, "window": None, "log": []})
        for command in ["move-to-desktop-5", "pin-app", "check-window-pinned"]:
            port.open(command, error="No window is active")
        assert pc.log == [], "no desktop is left behind"
        pc.change(refuse="Windows refused")
        port.open("go-to-desktop-2", error="Windows refused")


@windows_only
def test_removing_a_desktop_asks_first(data):
    with desk(data, {"host.dialog.confirm": NO}, current=2) as (port, pc):
        assert port.open("remove-desktop")[1]["message"] == ""
        assert pc.log == [] and len(asked(port)) == 1
        port.effects["host.dialog.confirm"] = YES
        assert port.open("remove-desktop")[1]["message"] == "Removed desktop 2"
        assert pc.log == [{"remove": 2}]
        pc.change(desktops=1, current=1)
        port.open("remove-desktop", error="The last desktop cannot be removed")
        assert pc.log == [{"remove": 2}]


@windows_only
def test_shortcut_program_starts_and_stops(data):
    with desk(data) as (port, pc):
        assert port.open("stop-keybindings-daemon")[1]["message"] == "The shortcuts were not running"
        session, view = port.open("view-shortcuts")
        assert "not active" in view["root"]["props"]["markdown"]
        view = port.act(session, action(view, "Start Shortcuts"))
        assert notice(view) == ("success", "28 shortcuts are active")
        assert len(pc.log) == 1 and ["goto-1", "$numpad1"] in pc.log[0]["start"]
        assert said(port.act(session, action(view, "Copy as Text"))) == "Copied the shortcuts"
        assert "Previous Desktop: Ctrl + Shift + Win + Left" in port.calls[-1][1]["text"].splitlines()
        view = port.act(session, action(view, "Stop Shortcuts"))
        assert notice(view) == ("success", "The shortcuts are stopped") and pc.read()["running"] is False
        pc.change(taken="$f1")
        words = port.open("run-keybindings-daemon")[1]["message"]
        assert words == "27 shortcuts are active. Another program uses the keys of: Show Current Desktop", words
        assert port.open("stop-keybindings-daemon")[1]["message"] == "The shortcuts are stopped"


@windows_only
def test_shortcuts_can_be_changed(data):
    with desk(data) as (port, pc):
        session, view = port.open("edit-keybindings")
        assert len(items(view)) == 28

        form = port.act(session, action(view, "Change Shortcut", by_id(view, "goto-1")))
        save = action(form, "Save Shortcut")
        for bad in ["🙂", "ctrl+", "Ф5"]:
            port.act(session, save, keys=bad, error="is not a key")
        port.act(session, save, keys="Shift + Ctrl + Win + Left", error="is already used by Previous Desktop")
        view = port.act(session, save, keys="Ctrl + Alt + F5")
        assert notice(view) == ("success", "Go to Desktop 1: Ctrl + Alt + F5")
        row = by_id(view, "goto-1")
        assert (row["subtitle"], row["accessories"][0]["text"]) == ("Changed", "Ctrl + Alt + F5")
        assert pc.log == [], "nothing starts while the shortcuts are off"
        pc.change(running=True)
        view = port.act(session, action(view, "Turn Off", by_id(view, "goto-2")))
        assert notice(view) == ("success", "Go to Desktop 2: off. 27 shortcuts are active")
        started = dict(pc.log[-1]["start"])
        assert "goto-2" not in started and started["goto-1"] == "Ctrl + Alt + F5"
        view = port.act(session, action(view, "Reset to Default", by_id(view, "goto-1")))
        assert by_id(view, "goto-1")["accessories"][0]["text"] == "Numpad 1"
        port.effects["host.dialog.confirm"] = NO
        assert port.act(session, action(view, "Reset All Shortcuts"))["mode"] == "unchanged"
        port.effects["host.dialog.confirm"] = YES
        view = port.act(session, action(view, "Reset All Shortcuts"))
        assert said(view) == "All shortcuts are standard again. 28 shortcuts are active"
        assert not [i for i in items(view) if i["subtitle"]]


if __name__ == "__main__":
    run(globals())
