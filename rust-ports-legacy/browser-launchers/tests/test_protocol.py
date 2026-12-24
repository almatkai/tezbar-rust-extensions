"""Drive the native executables with a synthetic beta.24 host and disposable profiles."""
from contextlib import closing
import importlib.util
import json
import os
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "protocol_harness", ROOT.parent / "productivity/tests/test_protocol.py"
)
qa = importlib.util.module_from_spec(spec)
spec.loader.exec_module(qa)
qa.ROOT = ROOT
qa.BINS = Path(os.getenv("CARGO_TARGET_DIR", ROOT / "target")) / "debug"
Process, act, rows = qa.Process, qa.act, qa.rows


def effects(apps=()):
    return {
        "host.apps.list": lambda _: list(apps),
        "host.clipboard.write": lambda _: True,
        "host.shell.open": lambda _: True,
        "host.shell.openWithApp": lambda _: {"ok": True},
        "host.window.visibility": lambda _: True,
    }


def firefox(root):
    profile = root / "firefox-profile"
    profile.mkdir()
    with closing(sqlite3.connect(profile / "places.sqlite")) as db, db:
        db.executescript("""
            CREATE TABLE moz_places(id INTEGER PRIMARY KEY, url TEXT, title TEXT, last_visit_date INTEGER, hidden INTEGER);
            CREATE TABLE moz_bookmarks(id INTEGER PRIMARY KEY, parent INTEGER, fk INTEGER, type INTEGER, title TEXT, dateAdded INTEGER, guid TEXT);
            INSERT INTO moz_places VALUES
                (1,'https://history.example.test/guide','Recent Guide',20000000,0),
                (2,'https://book.example.test/guide','Book Guide',10000000,0),
                (3,'https://hidden.example.test/','Hidden',30000000,1),
                (4,'https://user:secret@private.example.test/','Credential URL',40000000,0),
                (5,'https://wal.example.test/','WAL Test',5000000,0);
            INSERT INTO moz_bookmarks VALUES
                (10,0,NULL,2,'Tags',0,'tags________'),
                (11,10,NULL,2,'Example',0,'tag1'),
                (12,11,2,1,'Tag Copy',30000000,'tagged'),
                (13,8,2,1,'Book Guide',20000000,'book');
        """)
    before = (profile / "places.sqlite").read_bytes()
    app = root / ("synthetic-firefox.exe" if os.name == "nt" else "Synthetic Firefox.app")
    settings = {"profileDirectory": str(profile), "searchEngine": "Bing"}
    catalog = [{"name": "Firefox", "bundleId": "org.mozilla.firefox", "path": str(app)}]
    with Process("mozilla-firefox", root / "firefox-data", effects(catalog)) as p:
        result = p.open("new", "new-tab", preferences=settings)
        assert rows(result)[0]["title"] == "Open Empty Tab", result
        act(p, "new", result, "Open Empty Tab")
        assert p.calls[-2] == ("host.shell.openWithApp", {"path": "about:newtab", "appPath": str(app)})
        typed = p.search("new", "  cats & dogs  ")
        assert rows(typed)[0]["title"] == 'Search "cats & dogs"'
        p.act("new", rows(result)[0]["actionIds"][0], error="no longer available")
        act(p, "new", typed, 'Search "cats & dogs"')
        assert p.calls[-2][1]["path"] == "https://www.bing.com/search?q=cats%20%26%20dogs"
        invalid = p.search("new", "https://user:secret@invalid.example.test/")
        assert "without embedded credentials" in rows(invalid)[0]["title"]
        history = p.open("history", "search-history", preferences=settings)
        assert [row["title"] for row in rows(history)] == ["Recent Guide", "Book Guide", "WAL Test"]
        edited = act(p, "history", history, "Edit URL in Search Bar", "Recent Guide")
        assert edited["root"]["props"]["searchText"] == "https://history.example.test/guide"
        assert rows(edited)[0]["title"] == "Open URL"
        bookmarked = p.open("books", "search-bookmarks", preferences=settings)
        assert [row["title"] for row in rows(bookmarked)] == ["Book Guide"]
        act(p, "books", bookmarked, "Copy URL", "Book Guide")
        assert p.calls[-1] == ("host.clipboard.write", {"text": "https://book.example.test/guide"})
    assert (profile / "places.sqlite").read_bytes() == before
    assert sorted(f.name for f in profile.iterdir()) == ["places.sqlite"]


def chromium(root, slug):
    user_data = root / (slug + "-profile")
    fixtures = [("Default", "Main", "Default Guide"), ("Profile 1", "Work", "Work Guide")]
    for folder, _, title in fixtures:
        profile = user_data / folder
        profile.mkdir(parents=True)
        (profile / "Bookmarks").write_text(json.dumps({"roots": {"bookmark_bar": {
            "type": "folder", "name": "Fixtures", "children": [
                {"type": "url", "name": title, "url": "https://guide.example.test/"},
                {"type": "url", "name": "Second Page", "url": "https://second.example.test/"},
                {"type": "url", "name": "Bookmarklet", "url": "javascript:void(0)"},
            ]}}}), encoding="utf-8")
        with closing(sqlite3.connect(profile / "History")) as db, db:
            db.execute("CREATE TABLE urls(title TEXT, url TEXT, last_visit_time INTEGER)")
            db.execute("INSERT INTO urls VALUES(?,?,?)", (title, "https://visited.example.test/", 11644473600000000))
    (user_data / "Local State").write_text(json.dumps({"profile": {"info_cache": {
        **{folder: {"name": title} for folder, title, _ in fixtures},
        "../outside": {"name": "Outside"},
    }}, "discarded": {"other": "synthetic sentinel"}}), encoding="utf-8")
    prefs = {"userDataPath": str(user_data)}
    with Process(slug, root / (slug + "-data"), effects()) as p:
        bookmarks = p.open("books", "search-bookmarks", preferences=prefs)
        dropdown = bookmarks["root"]["props"]["searchBarAccessory"]
        assert [item["props"]["title"] for item in dropdown["children"]] == ["Main", "Work"]
        assert [row["title"] for row in rows(bookmarks)] == ["Default Guide", "Second Page"]
        p.act("books", "select-profile", value="../outside", error="unavailable")
        switched = p.act("books", "select-profile", value="Profile 1")
        assert [row["title"] for row in rows(switched)] == ["Work Guide", "Second Page"]
        act(p, "books", switched, "Copy URL", "Work Guide")
        assert p.calls[-1] == ("host.clipboard.write", {"text": "https://guide.example.test/"})
        history = p.open("history", "search-history", preferences=prefs)
        assert [row["title"] for row in rows(history)] == ["Work Guide"]
        found = p.search("history", "Work visited")
        assert [row["title"] for row in rows(found)] == ["Work Guide"]
        literal = p.search("history", "%")
        assert rows(literal)[0]["title"] == "No matching results"
        p.open("tabs", "search-tab", error="Unknown command")
        if slug == "brave":
            folders = p.open("folders", "search-bookmark-folders", preferences=prefs)
            assert [(row["title"],row["subtitle"]) for row in rows(folders)] == [("Fixtures", "2 links")]
        else:
            new = p.open("new", "new-tab", preferences=prefs)
            assert [row["title"] for row in rows(new)] == ["Open Empty Tab", "Work Guide", "Default Guide"]
            for command in ["search-workspace", "search-collections", "copy-active-tab-url"]:
                p.open(command, command, error="Unknown command")


def brave_new_tab(root):
    app = root / "synthetic-brave.exe"
    with Process("brave", root / "brave-launch", effects([
        {"name": "Brave Browser", "path": str(app)},
        {"name": "Brave Browser Beta", "path": str(root / "wrong.exe")},
    ])) as p:
        reply = p.open("new", "new-tab")
        assert reply["mode"] == "no-view", reply
        assert p.calls[-1] == ("host.shell.openWithApp", {"path": "brave://newtab/", "appPath": str(app)})
        for command in ["open-new-window", "open-new-incognito-window"]:
            p.open(command, command, preferences={"bravePath": str(root / "missing.exe")},
                   error="existing absolute .exe path")


if __name__ == "__main__":
    if os.name != "nt":
        sys.exit("This synthetic protocol harness targets Windows.")
    import csv
    import subprocess
    with (ROOT.parents[1] / "rust-ports-wave1/queue.csv").open(encoding="utf-8") as stream:
        queue = {row["storeId"]: row for row in csv.DictReader(stream)}
    pins = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    for slug, source in pins["sources"].items():
        manifest = qa.manifest(slug)
        for field in ["title", "storeUrl", "sourceCommit"]:
            assert queue[source["storeId"]][field] == source[field]
        assert {item["name"]:item["mode"] for item in manifest["commands"]} == source["commands"]
        info = json.loads(subprocess.check_output([qa.binary(slug), "--protocol-info"], timeout=10))
        assert info["id"] == manifest["id"] == source["nativeId"]
        assert info["version"] == manifest["version"]
        assert info["protocol"] == 1
        expected = {item["name"] for item in manifest["commands"]
                    if "Windows" in item.get("platforms", manifest["platforms"])}
        assert set(info["commands"]) == expected
    with TemporaryDirectory(prefix="tezbar-browser-launchers-") as directory:
        root = Path(directory)
        firefox(root)
        chromium(root, "brave")
        chromium(root, "microsoft-edge")
        brave_new_tab(root)
    print("Firefox, Edge and Brave pins and Windows launcher protocol verified")
