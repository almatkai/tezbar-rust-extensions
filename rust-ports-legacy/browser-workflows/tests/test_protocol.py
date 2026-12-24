"""Exercise all seven commands through real worker JSONL with disposable browser data."""

import argparse
import csv
import hashlib
import importlib.util
import json
import sqlite3
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
PINS = json.loads((ROOT / "source-pins.json").read_bytes())
LIBRARY = Path("Library/Application Support")
CHROME = "/Fixture/Google Chrome.app"
DOCS_URL = "https://example.test/docs"
VIVALDI_URL = "https://example.test/vivaldi"
VISIBILITY = ("host.window.visibility", {"visible": False})


def manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_bytes())


def verify_pins(queue):
    with queue.open(encoding="utf-8", newline="") as stream:
        rows = {int(row["position"]): row for row in csv.DictReader(stream)}
    for slug, pin in PINS.items():
        row = rows[pin["waveRow"]]
        for field in ("storeId", "storeUrl", "sourceCommit"):
            assert row[field] == pin[field], (slug, field)
        source = (ROOT / slug / "upstream/package.json").read_bytes()
        assert hashlib.sha256(source).hexdigest() == pin["sourceManifestSha256"], slug
        upstream = json.loads(source)
        native = manifest(slug)
        assert native["id"] == pin["nativeId"]
        assert native["replaces"] == [f"raycast.{slug}", pin["storeId"]]
        assert native["platforms"] == upstream["platforms"] == pin["platforms"]
        for current in (native, upstream):
            commands = {command["name"]: command["mode"] for command in current["commands"]}
            assert len(commands) == len(current["commands"])
            assert commands == pin["ordinaryModes"], slug


def write_json(path, data):
    path.write_text(json.dumps(data), encoding="utf-8")


def database(path, schema, insert, rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    connection = sqlite3.connect(path)
    connection.execute(schema)
    connection.executemany(insert, rows)
    connection.commit()
    return connection


def chromium(profile, rows):
    return database(profile / "History", "CREATE TABLE urls (url, title, last_visit_time)",
                    "INSERT INTO urls VALUES (?, ?, ?)", rows)


def test_history(wire, directory):
    home = directory / "home"
    chrome = home / LIBRARY / "Google/Chrome/Default"
    firefox = home / LIBRARY / "Firefox/Profiles/synthetic.default-release"
    safari = home / "Library/Safari"
    orion = home / LIBRARY / "Orion/Defaults"
    chrome_stamp = 13_300_000_000_000_000
    with closing(chromium(chrome, [
        (DOCS_URL, "Older duplicate", chrome_stamp),
        ("file:///private/fixture", "Local file", chrome_stamp + 1),
    ])) as writer:
        assert writer.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
        writer.execute("INSERT INTO urls VALUES (?, ?, ?)",
                       (DOCS_URL, "Chromium release notes", chrome_stamp + 2))
        writer.commit()
        with closing(database(
            firefox / "places.sqlite", "CREATE TABLE moz_places (url, title, last_visit_date, hidden)",
            "INSERT INTO moz_places VALUES (?, ?, ?, ?)", [
                ("https://example.test/firefox", "Firefox Fixture", 1_700_000_000_000_000, 0),
                ("https://example.test/hidden", "Hidden Fixture", 1_700_000_000_000_001, 1),
            ],
        )):
            pass
        safari.mkdir(parents=True)
        with closing(sqlite3.connect(safari / "History.db")) as data:
            data.executescript("""
                CREATE TABLE history_items (id, url);
                CREATE TABLE history_visits (history_item, title, visit_time);
                INSERT INTO history_items VALUES (1, 'https://example.test/safari');
                INSERT INTO history_visits VALUES (1, 'Safari Fixture', 700000000);
            """)
        with closing(database(
            orion / "history", "CREATE TABLE history_items (url, title, last_visit_time)",
            "INSERT INTO history_items VALUES (?, ?, ?)",
            [("https://example.test/orion", "Orion Fixture", 700_000_000)],
        )):
            pass

        catalog = [{"name": "Fixture Chrome", "bundleId": "com.google.Chrome", "path": CHROME}]
        effects = {"host.apps.list": lambda _: catalog,
                   "host.shell.openWithApp": lambda _: True,
                   "host.shell.open": lambda _: True,
                   "host.window.visibility": lambda _: True,
                   "host.clipboard.write": lambda _: True,
                   "host.settings.open": lambda _: True}
        env = {"HOME": str(home), "TMPDIR": str(directory)}
        prefs = dict(enableChrome=True, enableFirefox=True, enableSafari=True, enableOrion=True,
                     enableEdge=True, profilePathEdge="relative",
                     firstInResults="Firefox", defaultBrowser="Originator", searchEngine="DuckDuckGo")
        source_before = {name: (chrome / name).read_bytes() for name in ("History", "History-wal")}
        with wire.Process("browser-history", directory / "data", "", effects=effects, **env) as process:
            view = process.open("history", "search-history", preferences=prefs)
            assert wire.titles(view) == [
                "Firefox Fixture", "Chromium release notes", "Orion Fixture", "Safari Fixture",
                "Microsoft Edge history unavailable",
            ]
            assert "absolute profile directory" in wire.rows(view)[-1]["subtitle"]
            stale = wire.action(view, "Copy URL", "Chromium release notes")
            view = process.search("history", "release DOCS")
            assert wire.titles(view) == ["Chromium release notes", "Microsoft Edge history unavailable"]
            process.act("history", stale, error="no longer available")
            assert process.calls == [("host.apps.list", {})]
            process.act("history", wire.action(view, "Copy URL", "Chromium release notes"))
            assert process.calls[-1] == ("host.clipboard.write", {"text": DOCS_URL})
            process.act("history", wire.action(view, "Open in Google Chrome", "Chromium release notes"))
            assert process.calls[-3:] == [
                ("host.apps.list", {}),
                ("host.shell.openWithApp", {"path": DOCS_URL, "appPath": CHROME}),
                VISIBILITY,
            ]
            view = process.search("history", "alpha & beta")
            process.act("history", wire.action(view, "Search in Browser"))
            assert process.calls[-2:] == [
                ("host.shell.open", {"target": "https://duckduckgo.com/?q=alpha%20%26%20beta"}),
                VISIBILITY,
            ]
            view = process.act("history", wire.action(view, "Refresh"))
            assert wire.titles(view)[0] == "Search in Browser"
            process.act("history", wire.action(view, "Open Extension Settings"))
            assert process.calls[-1] == ("host.settings.open", {"section": "extensions"})
            disabled = process.open("disabled", "search-history")
            assert wire.titles(disabled) == ["Enable a browser in Extension Settings"]
            process.dispose("history")
        assert source_before == {name: (chrome / name).read_bytes() for name in source_before}


TABS = [
    dict(browser="Google Chrome", path=CHROME, window="42", id="id:7",
         title="Fixture Docs", url=DOCS_URL, active=False),
    dict(browser="Vivaldi", path="/Fixture/Vivaldi.app", window="53", id="id:8",
         title="Vivaldi Dashboard", url=VIVALDI_URL, active=True),
    dict(browser="Google Chrome", path=CHROME, window="42", id="id:9",
         title="Internal Settings", url="chrome://settings", active=False),
]


def automation(directory, tabs=TABS):
    directory.mkdir(parents=True, exist_ok=True)
    log = directory / "automation.jsonl"
    env = dict(HOME=str(directory), TMPDIR=str(directory), TEZBAR_BROWSER_FIXTURE_LOG=str(log),
               TEZBAR_BROWSER_FIXTURE_TABS=json.dumps(tabs))

    def effects():
        return [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]

    return env, effects


def test_tabs(wire, directory):
    env, automation_log = automation(directory)
    data = directory / "data"
    effects = {"host.window.visibility": lambda _: True, "host.clipboard.write": lambda _: True,
               "host.shell.open": lambda _: True}
    prefs = dict(rememberFilterTag=True, showDomain=False, searchEngine="Brave")
    with wire.Process("browser-tabs", data, "", effects=effects, **env) as process:
        view = process.open("tabs", "index", preferences=prefs)
        assert wire.titles(view) == ["Vivaldi Dashboard", "Fixture Docs", "Internal Settings"]
        assert wire.rows(view)[1]["subtitle"] == "Google Chrome"
        assert automation_log() == [["list", {"vivaldi": False}]]
        process.act("tabs", wire.dropdown(view), value="Unknown", error="selection is unavailable")
        view = process.act("tabs", wire.dropdown(view), value="Google Chrome")
        assert wire.titles(view) == ["Fixture Docs", "Internal Settings"]
        internal = wire.rows(view)[1]["actionIds"]
        assert [a["title"] for a in view["actions"] if a["id"] in internal] == ["Switch to Tab", "Close Tab"]
        view = process.search("tabs", "docs fixture")
        assert wire.titles(view) == ["Fixture Docs", "Search the Web"]
        close = wire.action(view, "Close Tab", "Fixture Docs")
        process.act("tabs", wire.action(view, "Switch to Tab", "Fixture Docs"))
        assert automation_log()[-1] == ["focus", TABS[0]]
        assert process.calls[-1] == VISIBILITY
        process.act("tabs", wire.action(view, "Copy URL", "Fixture Docs"))
        assert process.calls[-1] == ("host.clipboard.write", {"text": DOCS_URL})
        process.act("tabs", wire.action(view, "Open URL in Default Browser", "Fixture Docs"))
        assert process.calls[-2:] == [("host.shell.open", {"target": DOCS_URL}), VISIBILITY]
        process.act("tabs", wire.action(view, "Search the Web"))
        assert process.calls[-2:] == [
            ("host.shell.open", {"target": "https://search.brave.com/search?q=docs%20fixture"}),
            VISIBILITY,
        ]
        view = process.act("tabs", close)
        assert automation_log()[-2:] == [["close", TABS[0]], ["list", {"vivaldi": False}]]
        assert view["root"]["props"]["searchText"] == "docs fixture"
        process.act("tabs", close, error="no longer available")
        process.dispose("tabs")
    with wire.Process("browser-tabs", data, "", **env) as process:
        view = process.open("restart", "index", preferences=dict(rememberFilterTag=True, recentOnTop=False))
        assert wire.titles(view) == ["Fixture Docs", "Internal Settings"]
        assert "example.test" in wire.rows(view)[0]["subtitle"]
        unfiltered = process.open("other", "index", preferences={"recentOnTop": False})
        assert wire.titles(unfiltered) == ["Fixture Docs", "Vivaldi Dashboard", "Internal Settings"]
    with wire.Process("browser-tabs", data, "", **dict(env, TEZBAR_BROWSER_FIXTURE_TABS="{}")) as process:
        view = process.open("unavailable", "index")
        assert wire.titles(view) == ["Could not read open tabs"]
    positional = dict(TABS[0], browser="Safari", id="index:1")
    with wire.Process("browser-tabs", data, "", effects=effects,
                      **dict(env, TEZBAR_BROWSER_FIXTURE_TABS=json.dumps([positional]))) as process:
        view = process.open("positional", "index")
        assert "Close Tab" not in [action["title"] for action in view["actions"]]
        process.act("positional", wire.action(view, "Switch to Tab", "Fixture Docs"))
        assert automation_log()[-1] == ["focus", positional]


def test_vivaldi(wire, directory):
    env, automation_log = automation(directory)
    data = directory / "data"
    vivaldi = directory / LIBRARY / "Vivaldi"
    stamp = 13_300_000_000_000_000
    for profile, title, url in [
        ("Default", "Personal History", DOCS_URL), ("Profile 1", "Work History", VIVALDI_URL),
    ]:
        chromium(vivaldi / profile, [(url, title, stamp)]).close()
    write_json(vivaldi / "Local State", {"profile": {"last_used": "Profile 1", "info_cache": {
        "Default": {"name": "Personal"}, "Profile 1": {"name": "Work"}, "../escape": {"name": "Invalid"},
    }}})
    bookmarks = vivaldi / "Profile 1/Bookmarks"
    write_json(bookmarks, {"roots": {"bookmark_bar": {"name": "Bookmarks Bar", "children": [
        {"type": "folder", "name": "Team", "children": [
            {"type": "url", "name": "Work Bookmark", "url": VIVALDI_URL},
            {"type": "url", "name": "Script Bookmark", "url": "javascript:void(0)"},
        ]},
    ]}}})
    write_json(vivaldi / "Default/Bookmarks", {"roots": {}})
    effects = {"host.window.visibility": lambda _: True, "host.clipboard.write": lambda _: True}
    original = {"openTabInProfile": "profile_original"}
    with wire.Process("vivaldi", data, "", effects=effects, **env) as process:
        window = process.open("window", "new-window")
        assert window["mode"] == "no-view"
        assert automation_log() == [["new-window", {"profile": None, "url": ""}]]
        assert process.calls == []
        tabs = process.open("tabs", "search-tab")
        assert wire.titles(tabs) == ["Vivaldi Dashboard"]
        assert {action["title"] for action in tabs["actions"]} == {"Switch to Tab", "Copy URL"}
        assert "searchBarAccessory" not in tabs["root"]["props"]
        assert wire.titles(process.search("tabs", "Chrome")) == ["No Vivaldi tabs found"]
        tabs = process.search("tabs", "dashboard")
        process.act("tabs", wire.action(tabs, "Switch to Tab"))
        assert automation_log()[-2:] == [["list", {"vivaldi": True}], ["focus", TABS[1]]]
        assert process.calls[-1] == VISIBILITY

        new = process.open("new", "new-tab", preferences=original)
        assert wire.titles(new) == ["Open Empty Tab", "Vivaldi Dashboard", "Work History", "Personal History"]
        process.act("new", wire.action(new, "Open in Vivaldi", "Open Empty Tab"))
        assert automation_log()[-1] == ["new-tab", {"profile": "Profile 1", "url": ""}]
        process.act("new", wire.action(new, "Open in Vivaldi", "Personal History"))
        assert automation_log()[-1] == ["new-tab", {"profile": "Default", "url": DOCS_URL}]
        for query, url in [
            (DOCS_URL, DOCS_URL),
            ("two & words", "https://www.google.com/search?q=two%20%26%20words"),
        ]:
            new = process.search("new", query)
            first = wire.titles(new)[0]
            process.act("new", wire.action(new, "Open in Vivaldi", first))
            assert automation_log()[-1] == ["new-tab", {"profile": "Profile 1", "url": url}]

        history = process.open("history", "search-history", preferences={"openTabInProfile": "profile_current"})
        assert wire.titles(history) == ["Work History"]
        process.act("history", wire.dropdown(history), value="../escape", error="selection is unavailable")
        history = process.act("history", wire.dropdown(history), value="Default")
        assert wire.titles(history) == ["Personal History"]
        process.act("history", wire.action(history, "Open in Vivaldi", "Personal History"))
        assert automation_log()[-1] == ["new-tab", {"profile": "Default", "url": DOCS_URL}]
        assert wire.titles(process.search("history", "work")) == ["No Vivaldi history found"]

    with wire.Process("vivaldi", data, "", effects=effects, **env) as process:
        assert wire.titles(process.open("history", "search-history")) == ["Personal History"]
        view = process.open("bookmarks", "search-bookmarks")
        assert wire.titles(view) == ["No Vivaldi bookmarks found"]
        view = process.act("bookmarks", wire.dropdown(view), value="Profile 1")
        assert wire.titles(view) == ["Work Bookmark"]
        view = process.search("bookmarks", "team bookmark")
        assert wire.titles(view) == ["Work Bookmark"]
        assert "Bookmarks Bar / Team" in wire.rows(view)[0]["subtitle"]
        process.act("bookmarks", wire.action(view, "Copy URL"))
        assert process.calls[-1] == ("host.clipboard.write", {"text": VIVALDI_URL})
        process.act("bookmarks", wire.action(view, "Open in Vivaldi"))
        assert automation_log()[-1] == ["new-tab", {"profile": None, "url": VIVALDI_URL}]
        process.act("bookmarks", wire.action(view, "Open in This Profile"))
        assert automation_log()[-1] == ["new-tab", {"profile": "Profile 1", "url": VIVALDI_URL}]
        view = process.act("bookmarks", wire.dropdown(view), value="Default")
        assert wire.titles(view) == ["No Vivaldi bookmarks found"]
        view = process.act("bookmarks", wire.dropdown(view), value="Profile 1")
        bookmarks.write_text("{", encoding="utf-8")
        view = process.call("bookmarks", "refresh-session")
        assert wire.titles(view) == ["Could not read profile data"]
        process.dispose("bookmarks")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture_binaries", type=Path)
    parser.add_argument("--wire", type=Path, default=REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py")
    parser.add_argument("--queue", type=Path, default=REPO / "rust-ports-wave1/queue.csv")
    args = parser.parse_args()
    verify_pins(args.queue)
    spec = importlib.util.spec_from_file_location("beta24_wire", args.wire)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT, wire.BINS, wire.manifest = ROOT, args.fixture_binaries.resolve(), manifest
    with TemporaryDirectory(prefix="tezbar-browser-workflows-") as folder:
        for slug, test in (("browser-history", test_history), ("browser-tabs", test_tabs), ("vivaldi", test_vivaldi)):
            worker = wire.BINS / slug
            assert b"TEZBAR_BROWSER_FIXTURE_LOG" in worker.read_bytes(), f"{worker} needs protocol-fixtures"
            directory = Path(folder) / slug
            directory.mkdir()
            test(wire, directory)
            print(f"{slug}: passed ({', '.join(PINS[slug]['ordinaryModes'])})", flush=True)


if __name__ == "__main__":
    main()
