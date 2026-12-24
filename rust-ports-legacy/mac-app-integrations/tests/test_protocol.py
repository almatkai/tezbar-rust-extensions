"""Validate pinned manifests and exercise Apple Silicon workers with isolated JSONL sessions."""

import argparse
import csv
from http.server import BaseHTTPRequestHandler, HTTPServer
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import plistlib
from tempfile import TemporaryDirectory
from threading import Thread
from time import monotonic
from urllib.parse import parse_qs, urlsplit


ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]


def check_pin(slug):
    pin = json.loads((ROOT / "source-pins.json").read_bytes())["sources"][slug]
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8-sig", newline="") as stream:
        row = next(row for row in csv.reader(stream) if row[0] == str(pin["queueRow"]))
    assert row[4:7] == [pin["storeId"], pin["storeUrl"], pin["commit"]]
    upstream = ROOT / "upstream" / slug
    for path, expected in pin["inspectedFiles"].items():
        assert hashlib.sha256((upstream / path).read_bytes()).hexdigest() == expected, path
    for path, expected in pin["icons"].items():
        assert hashlib.sha256((ROOT / slug / path).read_bytes()).hexdigest() == expected, path
    source = json.loads((upstream / "package.json").read_bytes())
    manifest = json.loads((ROOT / slug / "extension.json").read_bytes())
    assert manifest["id"] == pin["nativeId"]
    assert manifest["repository"] == pin["repository"]
    assert manifest["author"] == source["author"]
    assert manifest["icon"] == "resources/" + source["icon"]
    assert manifest["platforms"] == ["macOS"]
    assert pin["storeId"] in manifest["replaces"]
    assert {c["name"]: c["mode"] for c in manifest["commands"]} == pin["commands"]
    assert {c["name"]: c["mode"] for c in source["commands"]} == pin["commands"]
    assert manifest["preferences"] == source.get("preferences", [])
    assert len(manifest["commands"]) == len(source["commands"])
    for command, original in zip(manifest["commands"], source["commands"]):
        assert command["name"] == original["name"]
        assert command.get("arguments") == original.get("arguments")
        assert command.get("preferences") == original.get("preferences")


def collect(log, key):
    def capture(payload):
        log.append(payload[key])
        return {"ok": True}
    return capture


def tableplus(wire, work, env, _fixture):
    app = work / "Fixture.app"
    (app / "Contents").mkdir(parents=True)
    version = app / "Contents/Info.plist"
    version.write_bytes(plistlib.dumps({"CFBundleVersion": "492"}))
    data = work / "Library/Application Support/com.tinyapp.TablePlus-setapp/Data"
    data.mkdir(parents=True)
    connections = data / "Connections.plist"
    connections.write_bytes(plistlib.dumps([
        {"ID": "test&db+1", "ConnectionName": "Events", "Driver": "PostgreSQL",
         "DatabaseName": "demo", "DatabaseHost": "fixture.invalid", "GroupID": "G2", "Enviroment": "staging"},
        {"ID": "cache", "ConnectionName": "Cache", "Driver": "SQLite", "DatabaseHost": str(work / "cache.db")},
        {"ConnectionName": "Invalid"},
    ], fmt=plistlib.FMT_BINARY))
    groups = data / "ConnectionGroups.plist"
    groups.write_bytes(plistlib.dumps([
        {"ID": "G2", "Name": "Analytics", "GroupID": "G1"},
        {"ID": "G1", "Name": "Testing"},
    ]))
    before = (connections.read_bytes(), groups.read_bytes())
    opened = []
    settings = []
    prefs = {"applicationPath": "~/Fixture.app", "searchByGroupName": True, "defaultAction": "tab",
             "showPathInMenubar": True, "subtitleMenubar": "environment"}
    with wire.Process("tableplus", work / "data", "", effects={
        "host.shell.open": collect(opened, "target"), "host.settings.open": collect(settings, "section")
    }, **env) as process:
        original = process.open("list", "database_list", preferences=prefs)
        assert set(wire.titles(original)) == {"Events", "Cache"}
        actions = wire.rows(process.search("list", "testing analytics"))[0]["actionIds"]
        tab = wire.action(original, "Open Database in New Tab", "Events")
        assert actions[0] == tab
        assert process.act("list", tab)["mode"] == "no-view"
        narrow = process.search("list", "")
        driver = wire.dropdown(narrow)
        filtered = process.act("list", driver, value="SQLite")
        assert wire.titles(filtered) == ["Cache"]
        assert wire.rows(filtered)[0]["subtitle"] == "~/cache.db"
        process.act("list", tab, error="Action is no longer available")
        menu = process.open("menu", "menubar", preferences=prefs)
        assert menu["root"]["type"] == "MenuBarExtra"
        group = next(node for node in menu["root"]["children"] if node["props"]["title"] == "Testing - Analytics")
        main, alternate = group["children"]
        assert main["props"]["title"] == "Events · staging"
        for node in (main, alternate):
            updated = process.act("menu", node["props"]["actionIds"][0])
            assert updated["root"]["type"] == "MenuBarExtra"
        process.act("menu", wire.action(menu, "Open Preferences"))
        version.write_bytes(plistlib.dumps({"CFBundleVersion": "491"}))
        older = process.open("older", "database_list", preferences={"path": str(data), **prefs})
        assert not any(action["title"] == "Open Database in New Tab" for action in older["actions"])
    assert opened == [
        "tableplus://?id=test%26db%2B1&windowMode=tabbed",
        "tableplus://?id=test%26db%2B1&windowMode=tabbed",
        "tableplus://?id=test%26db%2B1",
    ]
    assert settings == ["extensions"]
    assert (connections.read_bytes(), groups.read_bytes()) == before


def numi(wire, work, env, fixture):
    cli = work / "numi cli fixture"
    cli.write_text('''#!/bin/sh
[ "$#" -eq 1 ] || exit 41
case "$1" in
    --version) printf 'numi-cli fixture\n' ;;
    '15% of 240') printf '36\n' ;;
    '15% of 240 + 1') printf '37\n' ;;
    '1+1; $(touch should-not-exist)') printf 'safe literal argument\n' ;;
    *) printf '%s\n' "$1" ;;
esac
''', encoding="utf-8")
    cli.chmod(0o700)
    values = []
    confirm = [False]
    effects = {
        "host.clipboard.write": collect(values, "text"),
        "host.clipboard.pasteText": collect(values, "text"),
        "host.dialog.confirm": lambda _: {"response": int(confirm[0])},
    }
    prefs = {"numi_cli_binary_path": str(cli), "max_history_elemets": "2"}
    with wire.Process("numi", work / "data", "", effects=effects, **env) as process:
        def settle(session):
            until = monotonic() + 10
            while monotonic() < until:
                frame = process.frame()
                if frame.get("event") == "session.invalidated" and frame.get("sessionId") == session:
                    return process.call(session, "refresh-session")
            raise AssertionError("History never invalidated")
        assert wire.titles(process.open("numi", "index", preferences=prefs,
                                       arguments={"queryArgument": "15% of 240"})) == ["36"]
        first = settle("numi")
        assert wire.titles(first) == ["36", "15% of 240"]
        assert wire.titles(process.search("numi", "15% of 240 + 1"))[0] == "37"
        second = settle("numi")
        assert wire.titles(second) == ["37", "15% of 240 + 1"]
        action = wire.action(second, "Copy to Clipboard", "37")
        process.act("numi", action)
        process.search("numi", "1+1; $(touch should-not-exist)")
        third = settle("numi")
        assert wire.titles(third) == ["safe literal argument", "1+1; $(touch should-not-exist)", "15% of 240 + 1"]
        process.act("numi", action, error="Action is no longer available")
        clear = wire.action(third, "Clear History")
        assert len(wire.rows(process.act("numi", clear))) == 3
        confirm[0] = True
        assert wire.titles(process.act("numi", clear)) == ["safe literal argument"]
        assert wire.titles(process.open("new", "index", preferences=prefs)) == []
        view = process.search("new", "15% of 240")
        assert wire.titles(view) == ["36"]
        settle("new")
    assert values == ["37"]
    with wire.Process("numi", work / "data", "", **env) as process:
        history = process.open("numi", "index", preferences=prefs)
        assert wire.titles(history) == ["15% of 240"]
        used = process.act("numi", wire.action(history, "Use This Query"))
        assert used["root"]["props"]["searchText"] == "15% of 240"
        deleted = process.act("numi", wire.action(used, "Delete Entry"))
        assert wire.titles(deleted) == ["36"]
    if not fixture:
        class NumiApi(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_GET(self):
                assert parse_qs(urlsplit(self.path).query) == {"q": ["4 + 5 & x"]}
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b"legacy result")
        with HTTPServer(("127.0.0.1", 15055), NumiApi) as server:
            worker = Thread(target=server.serve_forever, daemon=True)
            worker.start()
            try:
                with wire.Process("numi", work / "data", "", **env) as process:
                    result = process.open("legacy", "index", preferences={"use_numi_cli": False},
                                          arguments={"queryArgument": "4 + 5 & x"})
                    assert wire.titles(result) == ["legacy result"]
            finally:
                server.shutdown()
                worker.join()


def colorslurp(wire, work, env, fixture):
    target = work / "automation.json"
    sample = 'rgb(50%, 10%, 0%) & "literal"'
    data = {"input": sample, "pro": True, "colors": [{"name": "Coral", "hex": "#F08080"}], "formats": [
        {"id": "2", "name": "Hex", "formattedColor": "#F08080"},
        {"id": "rgb", "name": "RGB", "formattedColor": "rgb(240, 128, 128)"},
    ]}
    target.write_text(json.dumps(data), encoding="utf-8")
    env["TEZBAR_COLORSLURP_FIXTURE"] = str(target)
    available = [True]
    opened, values, hidden = [], [], []
    effects = {
        "host.apps.list": lambda _: [{"bundleId": "com.IdeaPunch.ColorSlurp"}] if available[0] else [],
        "host.shell.open": collect(opened, "target"),
        "host.window.visibility": collect(hidden, "visible"),
        "host.clipboard.write": collect(values, "text"),
        "host.clipboard.pasteText": collect(values, "text"),
    }
    with wire.Process("colorslurp", work / "data", "", effects=effects, **env) as process:
        for command, args in [
            ("show-magnifier", {}), ("show-settings", {}), ("show-palettes", {}),
            ("check-contrast", {"foreground": "#abc", "background": "a & b"}),
            ("edit-color", {"color": sample}),
        ]:
            assert process.open(command, command, arguments=args)["mode"] == "no-view"
            assert process.call(command, "refresh-session")["mode"] == "unchanged"
        process.open("invalid", "edit-color", error="Enter a color")
        if fixture:
            view = process.open("convert", "convert-color", arguments={"color": sample},
                                preferences={"primaryAction": "paste"})
            assert wire.titles(view) == ["Hex", "RGB"]
            rgb = wire.action(view, "Paste in Active App", "RGB")
            assert wire.rows(view)[1]["actionIds"][0] == rgb
            assert wire.rows(view)[1]["icon"]["tintColor"] == "#F08080"
            narrowed = process.search("convert", "rgb")
            assert wire.action(narrowed, "Paste in Active App", "RGB") == rgb
            process.act("convert", rgb)
            view = process.open("recent", "recent-colors")
            assert wire.titles(view) == ["Coral"]
            process.act("recent", wire.action(view, "Copy to Clipboard", "Coral"))
            data["pro"] = False
            # The app can report colors even if PRO access is denied.
            target.write_text(json.dumps(data), encoding="utf-8")
            recent = process.call("recent", "refresh-session")
            assert recent["root"]["children"][0]["props"]["title"] == "Recent colors requires ColorSlurp PRO"
        available[0] = False
        for command in ("recent-colors", "convert-color"):
            view = process.open("missing-" + command, command, arguments={"color": sample})
            assert not wire.rows(view)
            assert "unavailable" in view["root"]["children"][0]["props"]["title"]
        process.open("missing", "show-magnifier", error="not installed")
    assert hidden == [False] * 5
    prefix = "colorslurp://x-callback-url/"
    assert opened[:3] == [prefix + command for command in ("show-magnifier", "show-settings", "show-palettes")]
    assert parse_qs(urlsplit(opened[3]).query) == {"foreground": ["#abc"], "background": ["a & b"]}
    assert parse_qs(urlsplit(opened[4]).query) == {"color": [sample]}
    assert values == (["rgb(240, 128, 128)", "#F08080"] if fixture else [])


def superwhisper(wire, work, env, _fixture):
    documents = work / "Documents/superwhisper"
    modes = documents / "modes"
    modes.mkdir(parents=True)
    mode_file = modes / "work.json"
    mode_file.write_text(json.dumps({"key": "work&focus=1", "name": "Work", "language": "en", "diarize": True}),
                         encoding="utf-8")
    (modes / "broken.json").write_text("{", encoding="utf-8")
    recordings = documents / "recordings"
    for index in range(52):
        path = recordings / str(index) / "meta.json"
        path.parent.mkdir(parents=True)
        value = {"rawResult": f"raw {index}"}
        if index == 51:
            value["llmResult"] = "processed 51"
        path.write_text(json.dumps(value), encoding="utf-8")
        os.utime(path, (1_750_000_000 + index,) * 2)
    broken = recordings / "100" / "meta.json"
    broken.parent.mkdir()
    broken.write_text("{", encoding="utf-8")
    values, opened, revealed, hidden = [], [], [], []
    fail_paste = [True]
    available = [True]

    def paste(payload):
        values.append(payload["text"])
        return not fail_paste[0]

    with wire.Process("superwhisper", work / "data", "", effects={
        "host.apps.list": lambda _: [{"bundleId": "com.superduper.superwhisper-setapp"}] if available[0] else [],
        "host.shell.open": collect(opened, "target"), "host.shell.reveal": collect(revealed, "path"),
        "host.clipboard.write": collect(values, "text"), "host.clipboard.pasteText": paste,
        "host.window.visibility": collect(hidden, "visible"),
    }, **env) as process:
        for name in ("toggle-record", "open-settings"):
            assert process.open(name, name)["mode"] == "no-view"
        assert process.open("copy", "copy-last-history")["message"] == "Copied last transcript"
        assert "after paste failed" in process.open("paste", "paste-last-history",
                                                     preferences={"transcriptVariant": "unprocessed"})["message"]
        fail_paste[0] = False
        assert process.open("paste2", "paste-last-history")["message"] == "Pasted last transcript"
        view = process.open("history", "search-history")
        assert len(wire.rows(view)) == 51
        one = process.search("history", "processed 51")
        title = wire.titles(one)[0]
        assert len(wire.rows(one)) == 1 and "processed 51" in wire.rows(one)[0]["subtitle"]
        first_action = wire.action(one, "Copy Raw Result", title)
        process.act("history", first_action)
        process.act("history", wire.action(one, "Show in Finder", title))
        page = process.search("history", "")
        next_page = process.act("history", wire.action(page, "Next Recordings"))
        assert {"raw 0", "raw 1"} <= {row["subtitle"] for row in wire.rows(next_page)}
        process.act("history", first_action, error="Action is no longer available")
        mode = process.open("modes", "select-mode")
        assert wire.titles(mode) == ["Work"]
        assert wire.titles(process.search("modes", "en")) == ["Work"]
        process.act("modes", wire.action(mode, "Select Work Mode"))
        empty = recordings / "52" / "meta.json"
        empty.parent.mkdir()
        empty.write_text('{"rawResult":"raw latest"}', encoding="utf-8")
        process.open("missing-variant", "copy-last-history", error="latest recording has no AI processed")
        available[0] = False
        process.open("missing-app", "toggle-record", error="not installed")
    assert opened == ["superwhisper://record", "superwhisper://settings", "superwhisper://mode?key=work%26focus%3D1"]
    assert values == ["processed 51", "raw 51", "raw 51", "processed 51", "raw 51"]
    assert hidden == [False, False]
    assert revealed == [str(recordings / "51")]


TESTS = {"tableplus": tableplus, "numi": numi, "colorslurp": colorslurp, "superwhisper": superwhisper}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path)
    parser.add_argument("ports", nargs="*")
    parser.add_argument("--fixture", action="store_true")
    args = parser.parse_args()
    ports = args.ports or TESTS
    helper = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"
    spec = importlib.util.spec_from_file_location("port_wire", helper)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = args.binaries.resolve()
    for slug in ports:
        check_pin(slug)
        with TemporaryDirectory(prefix=f"tezbar-wave11-{slug}-") as folder:
            home = Path(folder)
            TESTS[slug](wire, home, {"HOME": str(home), "TMPDIR": str(home)}, args.fixture)
        print(f"{slug} {'fixture' if args.fixture else 'default'} JSONL workflows passed", flush=True)


if __name__ == "__main__":
    main()
