"""Exercise the four desktop workers without changing macOS or real apps."""
import argparse
import csv
import hashlib
import importlib.util
import json
from pathlib import Path
import plistlib
import shutil
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
SLUGS = ("display-modes", "betterdisplay", "input-switcher", "hide-all-apps")
DISPLAY_MENU = "display-modes-status-menu-bar"
WIRE = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"
SPEC = importlib.util.spec_from_file_location("wire", WIRE)
wire = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(wire)
wire.ROOT = ROOT


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def pins():
    source = json.loads((ROOT / "source-pins.json").read_bytes())["sources"]
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8-sig", newline="") as stream:
        rows = {row[0]: row for row in csv.reader(stream)}
    for slug, pin in source.items():
        assert rows[str(pin["queueRow"])][4:7] == [pin["storeId"], pin["storeUrl"], pin["commit"]]
        up = ROOT / "upstream" / slug
        for relative, digest in pin["inspectedFiles"].items():
            assert sha(up / relative) == digest, relative
        for relative, digest in pin["icons"].items():
            assert sha(ROOT / slug / relative) == digest, relative
        upstream = json.loads((up / "package.json").read_bytes())
        manifest = wire.manifest(slug)
        assert manifest["id"] == pin["nativeId"]
        assert manifest["replaces"] == [f"raycast.{slug}", pin["storeId"]]
        assert manifest["repository"] == pin["repository"]
        assert manifest["author"] == upstream["author"]
        assert manifest["platforms"] == ["macOS"]
        assert manifest["icon"] == "resources/" + upstream["icon"]
        assert manifest["preferences"] == upstream.get("preferences", [])
        assert sha(ROOT / slug / "licenses/RAYCAST-LICENSE") == sha(up / "RAYCAST-LICENSE")
        assert len(manifest["commands"]) == len(upstream["commands"])
        for command, original in zip(manifest["commands"], upstream["commands"]):
            assert command["launcher"]["id"] == f"extcmd:raycast.{slug}:{original['name']}"
            for key in ("name", "title", "description", "mode", "arguments", "preferences"):
                assert command.get(key) == original.get(key), (slug, key)
            if original.get("interval") == "5m":
                assert command["refreshMs"] == 300_000


def put(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")


def read(path):
    return json.loads(path.read_bytes())


class Host:
    def __init__(self, leases=None):
        self.approve = False
        self.before_reply = None
        self.dialogs = []
        self.visibility = []
        self.opened = []
        self.settings = []
        self.apps = []
        self.leases = {} if leases is None else leases
        self.trays = {}

    def retain(self, params):
        assert params == {"key": DISPLAY_MENU, "durable": True, "data": {}}, params
        self.leases[params["key"]] = params["data"]
        return {"retained": True, "key": params["key"]}

    def release(self, params):
        assert params == {"key": DISPLAY_MENU}, params
        self.leases.pop(params["key"])
        return {"retained": False, "key": params["key"]}

    def set_tray(self, params):
        assert params["resourceId"] == DISPLAY_MENU and DISPLAY_MENU in self.leases
        assert params["title"] == "Display Modes" and params["tooltip"]
        assert params["icon"] == "resources/display-icon.png"
        ids = set()

        def check(items):
            for item in items:
                assert item["title"] and item["id"] not in ids, item
                ids.add(item["id"])
                assert item.get("kind") in (None, "section", "submenu"), item
                if item.get("kind") == "submenu":
                    assert item["items"]
                    check(item["items"])
                else:
                    assert "items" not in item

        check(params["items"])
        assert len(ids) <= 128
        self.trays[DISPLAY_MENU] = params
        return True

    def remove_tray(self, params):
        assert params == {"resourceId": DISPLAY_MENU}, params
        self.trays.pop(DISPLAY_MENU)
        return True

    def confirm(self, details):
        assert details["buttons"][0] == "Cancel", details
        self.dialogs.append(details)
        if self.before_reply:
            self.before_reply()
            self.before_reply = None
        return {"response": int(self.approve)}

    def effects(self):
        def capture(values, key):
            def handler(params):
                values.append(params[key])
                return {"ok": True}
            return handler
        return {
            "host.dialog.confirm": self.confirm,
            "host.window.visibility": capture(self.visibility, "visible"),
            "host.shell.open": capture(self.opened, "target"),
            "host.settings.open": capture(self.settings, "section"),
            "host.apps.list": lambda _: self.apps,
            "host.background.retain": self.retain,
            "host.background.release": self.release,
            "host.tray.set": self.set_tray,
            "host.tray.remove": self.remove_tray,
        }


def worker(slug, home, host, fixture):
    env = {"HOME": str(home), "TMPDIR": str(home)}
    if fixture:
        env["TEZBAR_DESKTOP_FIXTURE"] = str(home)
    return wire.Process(slug, home / "data", "", host.effects(), **env)


def mode(id_, height, hz=60.0, safe=True):
    return {"id": id_, "width": height * 16 // 9, "height": height, "pixels_wide": height * 16 // 9,
            "pixels_high": height, "hz": hz, "safe": safe, "suitable": True}


def tray_action(proc, item, resource=DISPLAY_MENU):
    return proc.request("background.event", resourceId=resource, actionId=item["id"])


def tray_item(host, title):
    return next(item for item in host.trays[DISPLAY_MENU]["items"] if item["title"] == title)


def menu_target(host, hz):
    submenu = next(item for item in host.trays[DISPLAY_MENU]["items"] if item.get("kind") == "submenu")
    return next(item for item in submenu["items"] if "kind" not in item and f"· {hz} Hz" in item["title"])


def displays(home, fixture):
    host = Host()
    data = home / "displays.json"
    item = {"id": 7, "uuid": "display-uuid", "built_in": False, "current": mode(1, 1080),
            "modes": [mode(1, 1080), mode(2, 1440, 120.0), mode(3, 1440, 144.0, False),
                      {**mode(4, 1440, 165.0), "suitable": False},
                      mode(5, 1440, 75.0), mode(5, 1440, 85.0)]}
    put(data, [item])
    with worker("display-modes", home, host, fixture) as proc:
        if not fixture:
            view = proc.open("native-display", "index")
            assert view["root"]["type"] == "List"
            assert proc.open("native-menu", DISPLAY_MENU)["mode"] == "no-view"
            proc.dispose("native-menu")
            first = host.trays[DISPLAY_MENU]
            assert first["items"][0].get("kind") == "submenu", first
            assert first["items"][0]["items"][0]["title"].startswith("Current: ")
            print("Installed worker host.tray.set:", json.dumps(first), flush=True)
            tray_action(proc, tray_item(host, "Refresh Displays"))
            assert host.trays[DISPLAY_MENU] != first
            tray_action(proc, tray_item(host, "Remove Display Modes"))
            assert not host.trays and not host.leases and not host.dialogs
            assert [method for method, _ in proc.calls] == [
                "host.background.retain", "host.tray.set", "host.tray.set",
                "host.background.release", "host.tray.remove",
            ]
            print("CoreGraphics read-only listing, typed menu refresh and removal", flush=True)
            return
        view = proc.open("display", "index")
        assert "144 Hz" not in str(view) and "120 Hz" in str(view)
        assert len(wire.rows(proc.search("display", "120 hz"))) == 1
        selected = wire.action(view, "Set Display Mode")
        proc.act("display", selected, error="Action expired")
        view = proc.search("display", "")
        selected = wire.action(view, "Set Display Mode")
        proc.act("display", selected)
        assert read(data)[0]["current"]["id"] == 1
        proc.act("display", selected, error="Action expired")
        args = {"display": "7", "height": "1438", "refreshRate": "144"}
        assert "cancelled" in proc.open("quick-cancel", "quick-display-mode", arguments=args)["message"]
        proc.open("quick-invalid", "quick-display-mode", arguments={**args, "display": "7x"}, error="positive integer")
        proc.open("quick-unknown", "quick-display-mode", arguments={**args, "display": "8"}, error="Connected display IDs: 7")
        host.approve = True
        host.before_reply = lambda: put(data, [{**item, "uuid": "replacement"}])
        proc.open("quick-stale", "quick-display-mode", arguments=args, error="no longer connected")
        assert read(data)[0]["current"]["id"] == 1
        put(data, [item])
        quick = proc.open("quick-ok", "quick-display-mode", arguments=args)
        assert "120 Hz" in quick["message"] and read(data)[0]["current"]["id"] == 2
        assert not host.trays and not host.leases
        assert proc.open("menu", DISPLAY_MENU)["mode"] == "no-view"
        assert host.leases == {DISPLAY_MENU: {}}
        menu = host.trays[DISPLAY_MENU]
        assert proc.call("menu", "refresh-session")["mode"] == "unchanged"
        assert host.trays[DISPLAY_MENU] != menu
        proc.dispose("menu")
        submenu = tray_item(host, "Display 7 (External)")
        assert submenu["kind"] == "submenu"
        assert submenu["items"][0]["kind"] == "section" and "120 Hz" in submenu["items"][0]["title"]
        assert not any(f"· {hz} Hz" in str(submenu) for hz in (144, 165, 75, 85))
        assert tray_item(host, "Browse All Modes…")["commandName"] == "index"
        target = menu_target(host, 60)
        before = len(proc.calls)
        assert tray_action(proc, target, "foreign")["mode"] == "unchanged"
        assert len(proc.calls) == before
        host.approve = False
        assert "cancelled" in tray_action(proc, target)["message"]
        assert read(data)[0]["current"]["id"] == 2
        assert tray_action(proc, target)["mode"] == "unchanged"
        host.approve = True
        host.before_reply = lambda: put(data, [{**read(data)[0], "uuid": "replacement"}])
        assert "no longer connected" in tray_action(proc, menu_target(host, 60))["message"]
        assert read(data)[0]["current"]["id"] == 2
        put(data, [{**item, "current": item["modes"][1]}])
        tray_action(proc, tray_item(host, "Refresh Displays"))
        host.before_reply = lambda: put(data, [{**read(data)[0],
                                                "modes": [{**item["modes"][0], "safe": False}, *item["modes"][1:]]}])
        assert "no longer safe" in tray_action(proc, menu_target(host, 60))["message"]
        assert read(data)[0]["current"]["id"] == 2
        put(data, [{**item, "current": item["modes"][1]}])
        tray_action(proc, tray_item(host, "Refresh Displays"))
        assert "changed" in tray_action(proc, menu_target(host, 60))["message"]
        assert read(data)[0]["current"]["id"] == 1
        assert "60 Hz" in tray_item(host, "Display 7 (External)")["items"][0]["title"]
        print("Fixture worker host.tray.set after approved selection:", json.dumps(host.trays[DISPLAY_MENU]), flush=True)
    assert not host.trays and host.leases == {DISPLAY_MENU: {}}
    assert proc.calls[-1] == ("host.tray.remove", {"resourceId": DISPLAY_MENU})
    with worker("display-modes", home, host, fixture) as restarted:
        restarted.request("background.activate", key="unknown", error="Unknown Display Modes background lease")
        assert not host.trays
        assert restarted.request("background.activate", key=DISPLAY_MENU, data=host.leases[DISPLAY_MENU]) is True
        target = menu_target(host, 120)
        tray_action(restarted, tray_item(host, "Remove Display Modes"))
        assert not host.trays and not host.leases
        assert tray_action(restarted, target)["mode"] == "unchanged"
        assert [method for method, _ in restarted.calls] == [
            "host.background.retain", "host.tray.set", "host.background.release", "host.tray.remove",
        ]
    print("Display view/search and quick match, typed tray set/update/remove, session disposal, stale UUID, unsafe mode filtering, durable restoration and unpin", flush=True)


def keyboard(home, fixture):
    host = Host()
    data = home / "layouts.json"
    old = [{"id": "com.fixture.one", "name": "Alpha", "active": True},
           {"id": "com.fixture.two", "name": "Beta", "active": False}]
    put(data, old)
    with worker("input-switcher", home, host, fixture) as proc:
        if not fixture:
            result = proc.open("native-keyboard", "switch")
            assert result["root"]["type"] == "List"
            print("Text Input Sources read-only layout listing", flush=True)
            return
        view = proc.open("keyboard", "switch", preferences={"closeRaycast": False})
        assert wire.titles(view) == ["Alpha", "Beta"] and wire.rows(view)[0]["subtitle"] == "Current Layout"
        found = proc.search("keyboard", "com.fixture.two")
        assert wire.titles(found) == ["Beta"]
        proc.act("keyboard", wire.action(found, "Open Keyboard Settings"))
        assert host.opened == ["x-apple.systempreferences:com.apple.Keyboard-Settings.extension"]
        view = proc.search("keyboard", "")
        selected = wire.action(view, "Activate Layout", "Beta")
        result = proc.act("keyboard", selected)
        assert wire.rows(result)[0]["subtitle"] == "Current Layout"
        host.approve = True
        host.before_reply = lambda: put(data, [old[0], {**old[1], "name": "Replaced"}])
        proc.act("keyboard", wire.action(result, "Activate Layout", "Beta"), error="no longer selectable")
        assert read(data)[0]["active"]
        put(data, old)
        view = proc.call("keyboard", "refresh-session")
        result = proc.act("keyboard", wire.action(view, "Activate Layout", "Beta"))
        assert wire.rows(result)[1]["subtitle"] == "Current Layout" and host.visibility == []
        next_layout = proc.open("next", "toggle")
        assert "Alpha" in next_layout["message"]
        assert read(data)[0]["active"] and host.visibility == [False]
    print("Keyboard search, current marker, settings, stale source check, switch and wraparound toggle", flush=True)


def hide(home, fixture):
    host = Host()
    data = home / "apps.json"
    apps = [
        {"pid": 111, "bundle_id": "com.apple.finder", "path": "/System/Finder.app", "name": "Finder", "launched": 1.0, "visible": True},
        {"pid": 222, "bundle_id": "com.fixture.Editor", "path": "/Users/Fixture/Editor.app", "name": "Editor", "launched": 2.0, "visible": True},
        {"pid": 333, "bundle_id": "com.tezbar.app", "path": "/Applications/Tezbar.app", "name": "Tezbar", "launched": 3.0, "visible": True},
        {"pid": 444, "bundle_id": "com.fixture.Background", "path": "/Users/Fixture/Bg.app", "name": "Background", "launched": 4.0, "visible": False},
    ]
    put(data, apps)
    with worker("hide-all-apps", home, host, fixture) as proc:
        if not fixture:
            result = proc.open("native-hide-cancel", "index")
            assert result["message"] == "Hide cancelled"
            assert not host.visibility
            print("AppKit read-only application snapshot, cancelled confirmation", flush=True)
            return
        assert "cancelled" in proc.open("cancel", "index")["message"]
        assert read(data) == apps and not host.visibility
        host.approve = True
        replacement = {**apps[1], "launched": 9.0}
        added = {**apps[1], "pid": 555, "name": "New"}
        host.before_reply = lambda: put(data, [apps[0], replacement, *apps[2:], added])
        result = proc.open("hide", "index", preferences={"alsoHideRaycast": False})
        assert "skipped: 1" in result["message"]
        actual = read(data)
        assert not actual[0]["visible"] and actual[1:] == [replacement, *apps[2:], added]
        assert host.visibility == []
        put(data, [apps[2]])
        proc.open("close", "index")
        assert host.visibility == [False] and read(data) == [apps[2]]
    print("Hide apps, Finder, cancel, PID reuse, new apps and Tezbar opt-out", flush=True)


def make_app(home, name, identity="pro.betterdisplay.BetterDisplay"):
    app = home / name
    binary = app / "Contents/MacOS/BetterDisplay"
    binary.parent.mkdir(parents=True)
    shutil.copyfile(ROOT / "tests/better_fixture.py", binary)
    binary.chmod(0o755)
    (app / "Contents/Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": identity,
        "CFBundleExecutable": "BetterDisplay",
    }))
    return app, binary


def better(home, fixture):
    host = Host()
    app, binary = make_app(home, "Fixture BetterDisplay.app")
    wrong, _ = make_app(home, "Other.app", "com.fixture.Other")
    records = home / "fixture-state.json"
    mutations = home / "mutations.jsonl"
    uuid = "11111111-2222-3333-4444-555555555555"
    devices = [
        {"tagID": "7", "UUID": uuid, "deviceType": "Display", "name": "Desk Monitor"},
        {"tagID": "8", "UUID": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "deviceType": "VirtualScreen", "name": "Virtual"},
        {"tagID": "9", "UUID": "eeeeeeee-aaaa-bbbb-cccc-dddddddddddd", "deviceType": "Display", "name": "Backup"},
    ]
    info = {"devices": devices, "values": {
        "7": {"connected": "on", "brightness": "0.5", "contrast": "-0.2", "pip": "off", "resolution": "1920x1080",
              "displayModeList": "1 - 1920x1080 60Hz 8bpc Current\n2 - 2560x1440 HiDPI 120Hz 10bpc\n3 - 4x4 60Hz 8bpc Unsafe"},
        "8": {"connected": "on"}, "9": {"connected": "off"},
    }}
    put(records, info)
    put(home / "better-inputs.json", [
        {"value": 9, "description": "HDMI", "ddc2ab": False, "priority": 1},
        {"value": 11, "description": "USB-C", "ddc2ab": True, "priority": 2},
        {"value": 15, "description": "Hidden DP", "ddc2ab": False, "priority": 0},
    ])

    def changes():
        return [json.loads(line) for line in mutations.read_text().splitlines()] if mutations.exists() else []

    with worker("betterdisplay", home, host, fixture) as proc:
        bad = proc.open("bad-app", "manage-displays", preferences={"betterdisplayApp": {"path": str(wrong)}})
        assert "bundle identity" in str(bad) and not changes()
        proc.act("bad-app", wire.action(bad, "Open Extension Settings"))
        assert host.settings == ["extensions"]
        prefs = {"betterdisplayApp": {"path": str(app)}, "brightnessIncrement": "0.1"}
        host.apps = [{"bundleId": "pro.betterdisplay.BetterDisplay", "path": str(app)}]
        via_picker = proc.open("picker", "manage-displays", preferences={"betterdisplayApp": "pro.betterdisplay.BetterDisplay"})
        assert "Desk Monitor" in wire.titles(via_picker)
        view = proc.open("better", "manage-displays", preferences=prefs)
        assert set(wire.titles(view)) == {"Desk Monitor", "Virtual", "Backup"}
        assert "Main Display" in str(view) and "1920x1080" in str(view)
        view = proc.search("better", "desk")
        assert wire.titles(view) == ["Desk Monitor"]
        view = proc.act("better", wire.action(view, "Increase brightness"))
        assert not changes()
        host.approve = True
        host.before_reply = lambda: put(records, {**info, "devices": [{**devices[0], "UUID": devices[1]["UUID"]}, *devices[1:]]})
        proc.act("better", wire.action(view, "Increase brightness"), error="selected display changed")
        assert not changes()
        put(records, info)
        view = proc.call("better", "refresh-session")
        view = proc.act("better", wire.action(view, "Increase brightness"))
        assert changes()[-1] == ["set", f"-UUID={uuid}", "-feature=brightness", "-value=0.600000"]
        view = proc.act("better", wire.action(view, "Decrease contrast"))
        assert changes()[-1][-2:] == ["-feature=contrast", "-value=-0.250000"]
        view = proc.act("better", wire.action(view, "Turn PIP On"))
        assert changes()[-1][-2:] == ["-feature=pip", "-value=on"]
        proc.act("better", wire.action(view, "Disconnect Display"), error="at least one physical")
        assert changes()[-1][-2:] == ["-feature=pip", "-value=on"]
        view = proc.search("better", "")
        view = proc.act("better", wire.action(view, "Connect Display", "Backup"))
        assert changes()[-1] == ["set", f"-UUID={devices[2]['UUID']}", "-feature=connected", "-value=on"]
        view = proc.act("better", wire.action(view, "Change Resolution", "Desk Monitor"))
        assert "Unsafe" not in str(view)
        view = proc.act("better", wire.action(view, "Set Resolution"))
        assert changes()[-1][-2:] == ["-feature=displayModeNumber", "-value=2"]
        if fixture:
            view = proc.act("better", wire.action(view, "Change Input Source", "Desk Monitor"))
            assert "Hidden DP" in str(view) and len(wire.rows(view)[-1]["actionIds"]) == 0
            view = proc.act("better", wire.action(view, "Switch to This Input", "USB-C"))
            assert changes()[-1][-3:] == ["-ddcAlt", "-vcp=inputSelectAlt", "-value=11"]
            view = proc.act("better", wire.action(view, "Switch to This Input", "HDMI"))
            assert changes()[-1][-3:] == ["-ddc", "-vcp=inputSelect", "-value=9"]
            view = proc.act("better", wire.action(view, "Back to Displays"))
        before = changes()
        def replace_binary():
            replacement = binary.with_name("Next")
            shutil.copy2(binary, replacement)
            replacement.replace(binary)
        host.before_reply = replace_binary
        proc.act("better", wire.action(view, "Decrease brightness", "Desk Monitor"), error="app changed")
        assert changes() == before
        binary.unlink()
        binary.symlink_to(wrong / "Contents/MacOS/BetterDisplay")
        rejected = proc.open("linked", "manage-displays", preferences=prefs)
        assert "redirected file" in str(rejected) and changes() == before
    print("BetterDisplay local app bundle, display identity, PIP, levels, resolution, last-screen guard, app replacement"
          + (", and both DDC inputs" if fixture else ""), flush=True)


TESTS = dict(zip(SLUGS, (displays, better, keyboard, hide)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path)
    parser.add_argument("--fixture", action="store_true")
    parser.add_argument("--port", choices=SLUGS, action="append")
    args = parser.parse_args()
    pins()
    wire.BINS = args.binaries.resolve()
    for slug in args.port or SLUGS:
        with TemporaryDirectory(prefix=f"tezbar-wave12-{slug}-") as folder:
            TESTS[slug](Path(folder), args.fixture)
        print(f"{slug} {'fixture' if args.fixture else 'production'} JSONL passed", flush=True)


if __name__ == "__main__":
    main()
