"""Exercise the four unmodified production binaries on Apple Silicon with synthetic app data."""

import hashlib
import importlib.util
import json
import platform
import sqlite3
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import parse_qs, urlparse
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
spec = importlib.util.spec_from_file_location(
    "wave4_protocol", REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"
)
wire = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wire)
wire.ROOT = ROOT
BINS = Path(sys.argv[1]).resolve(strict=True)
wire.BINS = BINS
PINS = json.loads((ROOT / "source-pins.json").read_text())["sources"]
HOME_BEAR = "Library/Group Containers/9K33E3U3T4.net.shinyfrog.bear/Application Data"
CRAFT = "com.lukilabs.lukiapp"
HOME_CRAFT = f"Library/Containers/{CRAFT}/Data/Library/Application Support/{CRAFT}/Search"
PRIMARY = "a1a1a1a1-0000-0000-0000-000000000001"
SECONDARY = "a1a1a1a1-0000-0000-0000-000000000002"


def proc(slug, data, home, effects):
    return wire.Process(slug, data, "", effects=effects, HOME=str(home), TMPDIR=str(home))


def parsed(target, action):
    url = urlparse(target)
    assert action in (url.netloc, url.path.rsplit("/", 1)[-1]), target
    return parse_qs(url.query, keep_blank_values=True)


def verify_pins(slug):
    pin = PINS[slug]
    upstream = (ROOT / "upstream" / slug / "package.json").read_bytes()
    manifest = wire.manifest(slug)
    expected = json.loads(upstream)
    assert hashlib.sha256(upstream).hexdigest() == pin["manifestSha256"]
    assert hashlib.sha256((ROOT / slug / manifest["icon"]).read_bytes()).hexdigest() == pin["iconSha256"]
    assert expected["name"] == manifest["slug"] == slug
    assert manifest["id"] == pin["extensionId"]
    assert pin["storeId"] in manifest["replaces"]
    assert manifest["platforms"] == expected["platforms"] == ["macOS"]
    assert [(c["name"], c["mode"]) for c in manifest["commands"]] == [
        (c["name"], c["mode"]) for c in expected["commands"]
    ]
    assert all(c["platforms"] == ["macOS"] and c["runtime"] == "rust" for c in manifest["commands"])


def files(home):
    dest = home / "destination"
    dest.mkdir()
    sample = home / "source.bin"
    sample.write_bytes(b"\x00\xfftest")
    prefs = dict(useFinderDirectory=False, defaultDirectory=str(dest), createdAction="show",
                 createdActions="no", layout="List")
    api = {"host.selection.read": lambda p: [{"path": str(sample)}] if p["kind"] == "files" else "",
           "host.clipboard.read": lambda _: "Selected fallback & clipboard\n",
           "host.shell.reveal": lambda _: True,
           "host.shell.open": lambda _: False}
    with proc("easy-new-file", home / "data", home, api) as p:
        p.open("input", "new-file-now", preferences=prefs,
               arguments={"fileName": "Project.md", "fileContent": "First"})
        p.open("copy", "new-file-now", preferences=prefs,
               arguments={"fileName": "Project.md", "fileContent": "Second"})
        assert (dest / "Project.md").read_text() == "First"
        assert (dest / "Project 2.md").read_text() == "Second"
        assert p.calls == [("host.shell.reveal", {"path": str(dest / "Project.md")}),
                           ("host.shell.reveal", {"path": str(dest / "Project 2.md")})]
        p.calls.clear()
        p.open("from-clip", "new-file-now", preferences=prefs, arguments={"fileName": ".txt"})
        assert [m for m, _ in p.calls] == ["host.selection.read", "host.clipboard.read", "host.shell.reveal"]
        assert (dest / "Text.txt").read_text() == "Selected fallback & clipboard\n"
        p.open("bad", "new-file-now", preferences=prefs, arguments={"fileName": "../escape.txt", "fileContent": "bad"},
               error="single valid file name")
        assert not (home / "escape.txt").exists()
        view = p.open("add", "add-file-template", preferences=prefs)
        assert wire.fields(view)["file"]["defaultValue"] == str(sample)
        action = wire.action(view, "Add File Template")
        p.act("add", action, file=str(sample), name="Binary")
        p.act("add", action, file=str(sample), name="Binary", error="already exists")
        fallback = p.open("fallback", "new-file-now", preferences=prefs)
        assert fallback["root"]["type"] == "List"
        view = p.open("templates", "new-file-with-template", preferences=prefs)
        assert wire.titles(p.search("templates", "binary")) == ["Binary.bin"]
        view = p.search("templates", "")
        p.act("templates", wire.action(view, "Create File", "Binary.bin"))
        assert (dest / "Binary.bin").read_bytes() == sample.read_bytes()
        for label, ext, required in [("Word","docx","word/document.xml"), ("Excel","xlsx","xl/workbook.xml"),
                                     ("PowerPoint","pptx","ppt/presentation.xml")]:
            p.act("templates", wire.action(view, "Create File", label))
            with ZipFile(dest / f"{label}.{ext}") as archive:
                assert required in archive.namelist()
                assert archive.testzip() is None
        view = p.open("form", "new-file-with-template", preferences=dict(prefs, layout="Form"))
        p.act("form", wire.action(view, "Create File"), type="md", name="Details", content="  verbatim\n")
        assert (dest / "Details.md").read_text() == "  verbatim\n"
        result = p.open("failed-open", "new-file-now", preferences=dict(prefs, createdAction="open"),
                        arguments={"fileName": "Keep.txt", "fileContent": "kept"})
        assert "Could not open" in result["message"] and (dest / "Keep.txt").read_text() == "kept"
    return ["explicit name, reveal target, collision and traversal", "selection then clipboard fallback",
            "custom binary import, duplicate rejection, reuse", "Office archives and form creation",
            "open failure preserves the newly created file"]


def folders(home):
    dest = home / "folders"
    for name in ["Alpha", "Beta", "Beta/Nested", ".Hidden"]:
        (dest / name).mkdir(parents=True, exist_ok=True)
    downloads = home / "downloads"
    downloads.mkdir()
    for name in ["older.txt", "newer.txt", ".hidden.txt"]:
        (downloads / name).write_text(name)
    (downloads / "subfolder").mkdir()
    (home / ".Trash").mkdir()
    api = {"host.shell.open": lambda _: True, "host.shell.reveal": lambda _: True,
           "host.clipboard.write": lambda _: True, "host.dialog.confirm": lambda _: {"response": 0}}
    store = home / "data"
    file = downloads / "newer.txt"
    expected = min((downloads / "older.txt", file), key=lambda item: (-item.stat().st_birthtime, item.name))
    with proc("open-folders", store, home, api) as p:
        view = p.open("folders", "listFolders", preferences={"homedir":str(dest),"layout":"List"})
        assert wire.titles(view) == ["Alpha", "Beta"]
        view = p.act("folders", wire.action(view, "Toggle Pin", "Beta"))
        assert wire.titles(view) == ["Beta", "Alpha"]
        p.act("folders", wire.action(view, "Copy Path", "Beta"))
        assert p.calls[-1] == ("host.clipboard.write", {"text": str(dest / "Beta")})
        nested = p.act("folders", wire.action(view, "Browse Subfolder", "Beta"))
        assert wire.titles(nested) == ["Nested"]
        p.act("folders", wire.action(nested, "Open Nested", "Nested"))
        assert p.calls[-1][1]["target"] == str(dest / "Beta/Nested")
        view = p.open("downloads", "listDownloads", preferences={"downloadedFilesdir":str(downloads)})
        assert wire.titles(view)[0] == expected.name and len(wire.titles(view)) == 2
        p.act("downloads", wire.action(view, "Move to Trash", file.name))
        assert p.calls[-1][0] == "host.dialog.confirm" and file.exists()
        p.open("last", "mostRecent", preferences={"downloadsdir":str(downloads)})
        assert p.calls[-1][1]["target"] == str(expected)
        for cmd,key in [("downloads","downloadsdir"),("desktop","desktopdir"),
                        ("documents","documentsdir"),("projects","projectsdir")]:
            p.open("direct-" + cmd,cmd,preferences={key:str(dest)})
            assert p.calls[-1][1]["target"] == str(dest)
        p.open("trash","trash")
        assert p.calls[-1][1]["target"] == str(home / ".Trash")
        f = p.open("speed-file","fileSpeedDial",preferences={"fileOne":str(file),"fileTwo":str(dest)})
        assert wire.titles(f) == [file.name]
        d = p.open("speed-folder","folderSpeedDial",preferences={"dirOne":str(dest),"dirTwo":str(file)})
        assert wire.titles(d) == [dest.name]
    with proc("open-folders", store, home, api) as p:
        assert wire.titles(p.open("recents","recentFolders")) == ["folders","Nested"]
        view = p.open("home","listFolders",preferences={"homedir":str(dest)})
        assert wire.titles(view) == ["Beta","Alpha"]
    return ["folder browse, hidden filtering and copy", "download ordering and cancel Trash",
            "every direct open and speed dial", "pin and recent persistence across process restart"]


def bear_db(home, v2):
    db = home / HOME_BEAR / "database.sqlite"
    db.parent.mkdir(parents=True)
    with sqlite3.connect(db) as conn:
        table, nk, tk = ("Z_5TAGS","Z_5NOTES","Z_13TAGS") if v2 else ("Z_7TAGS","Z_7NOTES","Z_14TAGS")
        conn.executescript(f"""
            CREATE TABLE ZSFNOTE(Z_PK INTEGER, ZUNIQUEIDENTIFIER TEXT, ZTITLE TEXT, ZTEXT TEXT,
                ZARCHIVED INTEGER, ZTRASHED INTEGER, ZENCRYPTED INTEGER, ZMODIFICATIONDATE REAL, ZPINNED INTEGER);
            CREATE TABLE {table}({nk} INTEGER, {tk} INTEGER);
            CREATE TABLE ZSFNOTETAG(Z_PK INTEGER, ZTITLE TEXT);
            INSERT INTO ZSFNOTETAG VALUES (1,'work/client'), (2,'a second tag');
            INSERT INTO {table} VALUES (1,1),(1,2);
            INSERT INTO ZSFNOTE VALUES
                (1,'id&A','Fixture Plan','Hello note & 100%',0,0,0,2,1),
                (2,'id-B','Older','Fixture note',0,0,0,1,0),
                (3,'id-C','Trashed Fixture','hidden',0,1,0,9,0),
                (4,'id-D','Archived Fixture','hidden',1,0,0,9,0),
                (5,'id-E','Locked','secrets fixture',0,0,1,0,0);
        """)
    return db


def bear(home):
    db = bear_db(home, True)
    original = db.read_bytes()
    api = {"host.shell.open": lambda _: True, "host.clipboard.write": lambda _: True,
           "host.tray.set": lambda _: True, "host.tray.remove": lambda _: True}
    with proc("bear", home / "data", home, api) as p:
        view = p.open("notes","index", preferences={"focusCursorAtEnd":True})
        assert wire.titles(view) == ["Fixture Plan","Older","Locked"]
        assert wire.titles(p.search("notes", "#work/client# hello")) == ["Fixture Plan"]
        assert not wire.titles(p.search("notes", "secrets"))
        assert not wire.titles(p.search("notes", "' OR 1=1 --"))
        view = p.search("notes", "Fixture")
        p.act("notes",wire.action(view,"Open in New Window","Fixture Plan"))
        url = parsed(p.calls[-1][1]["target"],"open-note")
        assert url == {"id":["id&A"],"edit":["yes"],"new_window":["yes"]}
        detail = p.act("notes",wire.action(view,"Preview Note","Fixture Plan"))
        assert "Hello note & 100%" in detail["root"]["props"]["markdown"]
        view = p.open("create","new-note", preferences={"pinNote":True})
        assert wire.fields(view)["pin"]["defaultValue"] is True
        p.act("create",wire.action(view,"Create Note"),title="# Test +",text="😀 & new\nline",tags="work,a",
              pin=True,openNote="no",timestamp=True)
        data = parsed(p.calls[-1][1]["target"],"create")
        assert data["text"] == ["😀 & new\nline"] and data["open_note"] == ["no"] and data["pin"] == ["yes"]
        view = p.open("capture","grab-url")
        action = wire.action(view,"Capture in New Note")
        p.act("capture", action, url="file:///tmp/private", error="HTTP or HTTPS")
        source = "https://example.invalid/source?a=b&c=d#test"
        p.act("capture", action, url=source, tags="a+b", pin=False)
        assert parsed(p.calls[-1][1]["target"],"grab-url")["url"] == [source]
        p.open("tray","menu-bar")
        tray = p.calls[-1][1]
        assert [i["title"] for i in tray["items"]][:3] == ["Fixture Plan","Older","Locked"]
        p.request("background.event",resourceId=tray["resourceId"],actionId=tray["items"][0]["id"])
        assert parsed(p.calls[-1][1]["target"],"open-note")["id"] == ["id&A"]
        p.request("background.event",resourceId=tray["resourceId"],actionId="remove")
        assert p.calls[-1][0] == "host.tray.remove"
    assert original == db.read_bytes()
    legacy = home / "fake-legacy-home"
    legacy.mkdir()
    bear_db(legacy, False)
    with proc("bear", home / "legacy-data", legacy, api) as p:
        view = p.open("legacy","index")
        assert wire.titles(view) == ["Fixture Plan","Older","Locked"]
    return ["Bear 1 and 2 read-only schemas, matching, tags, locked and excluded notes",
            "preview and encoded window, capture and create effects", "native tray install, item action and removal"]


def craft_db(path, date=None):
    path.parent.mkdir(parents=True,exist_ok=True)
    with sqlite3.connect(path) as conn:
        conn.execute("CREATE VIRTUAL TABLE BlockSearch USING fts5(id UNINDEXED,content,exactMatchContent,"
                     "entityType UNINDEXED,documentId UNINDEXED,customRank UNINDEXED)")
        conn.executemany("INSERT INTO BlockSearch VALUES (?,?,?,?,?,?)", [
            ("main-id", "Fixture Roadmap", "Fixture Roadmap", "document", "main-id", 0),
            ("child&1", "Alpha planning", "Alpha planning", "text", "main-id", 0)])
        if date:
            conn.execute("INSERT INTO BlockSearch VALUES (?,?,?,?,?,?)",
                         ("daily&1", date, date, "document", "daily&1", 0))
    return path


def craft(home):
    date = subprocess.check_output(["/bin/date","+%Y.%m.%d"],text=True).strip()
    search = home / HOME_CRAFT
    paths = [craft_db(search / (PRIMARY + ".sqlite"), date),
             craft_db(search / ("account||" + SECONDARY + ".sqlite"))]
    originals = [path.read_bytes() for path in paths]
    api = {"host.shell.open": lambda _: True, "host.clipboard.write": lambda _: True}
    store = home / "data"
    with proc("craftdocs", store, home, api) as p:
        view = p.open("search","search")
        assert wire.titles(view).count("Fixture Roadmap") == 2, view
        p.act("search",wire.dropdown(view),value=PRIMARY)
        view = p.search("search","Alph")
        assert wire.titles(view) == ["Alpha planning","Create Document"], view
        p.act("search",wire.action(view,"Open in Craft","Alpha planning"))
        assert parsed(p.calls[-1][1]["target"],"open") == {"blockId":["child&1"],"spaceId":[PRIMARY]}
        p.act("search",wire.action(view,"Create Document","Create Document"))
        assert parsed(p.calls[-1][1]["target"],"createdocument")["title"] == ["Alph"]
        detail = p.open("detail","search",preferences={"useDetailedView":True})
        detail = p.act("detail",wire.action(detail,"Preview Document","Fixture Roadmap"))
        assert "Alpha planning" in detail["root"]["props"]["markdown"]
        view = p.open("dates","dailyNotes")
        assert wire.titles(view) == ["Today","Yesterday","Tomorrow"]
        assert not wire.titles(p.search("dates","2026-02-30"))
        view = p.search("dates","2024-02-29")
        assert wire.titles(view) == ["2024-02-29"]
        p.act("dates",wire.action(view,"Open Daily Note","2024-02-29"))
        assert parsed(p.calls[-1][1]["target"],"openByQuery")["query"] == ["2024-02-29"]
        view = p.open("add","addToDailyNote",preferences={"appendPosition":"beginning",
                      "addTimestamp":False,"contentPrefix":"[","contentSuffix":"]"})
        button = wire.action(view,"Add to Daily Note")
        p.act("add",button,content="text & ✨",spaceId=PRIMARY)
        assert p.calls[-2] == ("host.clipboard.write",{"text":"[text & ✨]"})
        assert parsed(p.calls[-1][1]["target"],"createblock") == {
            "parentBlockId":["daily&1"],"spaceId":[PRIMARY],"index":["0"],"content":["[text & ✨]"]}
        p.act("add",button,content="fallback",spaceId=SECONDARY)
        assert p.calls[-2] == ("host.clipboard.write",{"text":"[fallback]"})
        assert parsed(p.calls[-1][1]["target"],"openByQuery")["query"] == ["today"]
        view = p.open("space","manageSpaces")
        rename = p.act("space",wire.action(view,"Rename Space",SECONDARY))
        view = p.act("space",wire.action(rename,"Save Name"),name="Synthetic Team")
        view = p.act("space",wire.action(view,"Disable Space","Synthetic Team"))
        team = next(row for row in wire.rows(view) if row["title"] == "Synthetic Team")
        assert team["subtitle"] == "Disabled"
        p.act("add",button,content="refuse",spaceId=SECONDARY,error="disabled")
    with proc("craftdocs", store, home, api) as p:
        view = p.open("space","manageSpaces")
        assert wire.titles(view) == ["Primary Space","Synthetic Team"]
        search_view = p.open("search","search")
        assert wire.titles(search_view).count("Fixture Roadmap") == 1
    assert originals == [path.read_bytes() for path in paths]
    return ["read-only FTS5 block and document query plus Space filtering", "encoded open and create targets",
            "daily shortcuts and leap-date validation", "append URL and clipboard fallback",
            "Space rename and disable persistence; originals byte-for-byte unchanged"]


def main():
    assert platform.system() == "Darwin" and platform.machine() == "arm64"
    results = {}
    for slug, scenario in [("easy-new-file",files),("open-folders",folders),("bear",bear),("craftdocs",craft)]:
        verify_pins(slug)
        with TemporaryDirectory(prefix=f"wave6-{slug}-") as folder:
            results[slug] = scenario(Path(folder))
    print(json.dumps(results,ensure_ascii=False,indent=2))


if __name__ == "__main__":
    main()
