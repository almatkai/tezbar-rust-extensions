"""Exercise one Apple Silicon fixture worker with synthetic JSONL host replies."""

import hashlib
import importlib.util
import json
from pathlib import Path
import plistlib
import sqlite3
import sys
from tempfile import TemporaryDirectory
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]


def check_pin(slug):
    pin = json.loads((ROOT / "source-pins.json").read_bytes())["sources"][slug]
    manifest = json.loads((ROOT / slug / "extension.json").read_bytes())
    upstream = ROOT / "upstream" / slug
    for path, expected in pin["inspectedFiles"].items():
        assert hashlib.sha256((upstream / path).read_bytes()).hexdigest() == expected, path
    assert manifest["id"] == pin["nativeId"]
    assert manifest["platforms"] == pin["portPlatforms"]
    assert {c["name"]: c["mode"] for c in manifest["commands"]} == pin["commands"]
    for command in manifest["commands"]:
        platforms = command.get("platforms", manifest["platforms"])
        assert platforms and set(platforms) <= set(pin["commandPlatforms"][command["name"]])


def read_effects(path):
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines()]


def expect_visibility(payload):
    assert set(payload) == {"visible"} and isinstance(payload["visible"], bool)
    return {"ok": True}


def screen_saver(wire, work):
    slug = "screen-saver"
    command = "start-screen-saver"
    log = work / "effects.jsonl"
    effects = {"host.window.visibility": expect_visibility}
    with wire.Process(slug, work / "data", "", effects=effects, TEZBAR_FIXTURE_EFFECT_LOG=str(log)) as process:
        assert process.open("ok", command)["mode"] == "no-view"
        assert process.call("ok", "refresh-session")["mode"] == "unchanged"
        process.dispose("ok")
        assert process.calls == [("host.window.visibility", {"visible": False})]
    assert read_effects(log) == [{"kind": "open_app", "app": "ScreenSaverEngine"}]
    with wire.Process(slug, work / "data", "", effects=effects, TEZBAR_FIXTURE_EFFECT_LOG=str(log),
                      TEZBAR_FIXTURE_FAIL_SCREEN_SAVER="1") as process:
        process.open("failed", command, error="Simulated ScreenSaverEngine launch failure")
        assert [params["visible"] for _, params in process.calls] == [False, True]
    assert len(read_effects(log)) == 1


def keyboard_maestro(wire, work):
    path = work / "macros.plist"
    macros = [{"uid": "M1", "name": "Open Notes", "enabled": True, "triggers": [
        {"type": "Hot Key Trigger", "short": "⌃⌥N"},
        {"type": "Typed String Trigger", "short": ";note"},
    ]}, {"uid": "M2", "name": "Archive Notes", "enabled": False}]
    path.write_bytes(plistlib.dumps([
        {"uid": "G1", "name": "Global Macro Group", "enabled": True, "macros": macros},
        {"uid": "G2", "name": "Disabled Group", "enabled": False, "macros": []},
    ]))
    log = work / "effects.jsonl"

    def shell(payload):
        assert payload == {"target": "kmtrigger://macro=M1"}
        return {"ok": True}

    def copy(payload):
        assert payload == {"text": "M1"}
        return {"ok": True}

    slug = "list-keyboard-maestro-macros"
    with wire.Process(slug, work / "data", "", effects={
        "host.shell.open": shell, "host.clipboard.write": copy, "host.window.visibility": expect_visibility,
    }, TEZBAR_FIXTURE_EFFECT_LOG=str(log), TEZBAR_KM_FIXTURE_PLIST=str(path)) as process:
        process.open("invalid", "list", preferences={"filterPattern": "[", "useRegex": True},
                     error="Invalid regular expression")
        view = process.open("macros", "list", preferences={
            "filterPattern": '"Global Macro Group"', "showDisabled": True,
            "displayIcon": True, "displayShortcuts": True, "displayTriggers": True,
        }, arguments={"name": "opn notes"})
        item, = wire.rows(view)
        assert item["title"] == "Open Notes"
        assert item["icon"] == "resources/kmicon_32.png"
        assert [part["tag"]["value"] for part in item["accessories"]] == ["⌃⌥N", ";note"]
        action = lambda v, label: wire.action(v, label, "Open Notes")
        process.act("macros", action(view, "Copy Macro UID"))
        process.act("macros", action(view, "Edit Macro"))
        changed = process.act("macros", action(view, "Disable Macro"))
        assert wire.rows(changed)[0]["subtitle"] == "Open Notes"
        process.act("macros", action(view, "Run Macro"), error="Action is no longer available")
        enabled = process.act("macros", wire.action(changed, "Enable Macro"))
        refreshed = process.act("macros", action(enabled, "Refetch Macros"))
        assert wire.titles(refreshed) == ["Open Notes"]
        assert process.act("macros", action(refreshed, "Run Macro"))["mode"] == "no-view"
        assert [method for method, _ in process.calls] == [
            "host.clipboard.write", "host.window.visibility", "host.shell.open",
        ]
    assert read_effects(log) == [
        {"kind": "km_edit_macro", "uid": "M1"},
        {"kind": "km_set_macro_enable", "uid": "M1", "enabled": False},
        {"kind": "km_set_macro_enable", "uid": "M1", "enabled": True},
    ]


def drafts_db(path):
    with sqlite3.connect(path) as db:
        db.executescript("""
            CREATE TABLE ZMANAGEDDRAFT (ZUUID TEXT, ZCONTENT TEXT, ZCREATED_AT REAL,
                ZCHANGED_AT REAL, ZFLAGGED INTEGER, ZFOLDER INTEGER);
            INSERT INTO ZMANAGEDDRAFT VALUES ('D1', '# Fixture Draft' || char(10) || 'Body & café', 100, 200, 1, 0);
            INSERT INTO ZMANAGEDDRAFT VALUES ('D2', 'Trashed Draft', 100, 300, 0, 10000);
            CREATE TABLE ZMANAGEDACTIONGROUP (ZUUID TEXT, ZNAME TEXT, ZHIDDEN INTEGER, ZVISIBILITY INTEGER,
                ZCREATED_AT REAL, ZMODIFIED_AT REAL, ZSORT_INDEX INTEGER, ZACTIONDATA TEXT, ZCHANGE_TAG TEXT);
            INSERT INTO ZMANAGEDACTIONGROUP VALUES ('AG1', 'Main', 0, 0, 0, 0, 0,
                '[{"uuid":"A1","name":"Copy MD","actionDescription":"Copy as markdown"}]', '1');
            CREATE TABLE ZMANAGEDACTIONREQUEST (ZACTION_NAME TEXT, ZACTION_UUID TEXT, ZEXECUTED_AT REAL, ZHIDDEN INTEGER);
            INSERT INTO ZMANAGEDACTIONREQUEST VALUES ('Copy MD', 'A1', 500, 0);
            CREATE TABLE ZMANAGEDSTORAGE (ZTYPE TEXT, ZVALUE TEXT, ZSORT_INDEX INTEGER);
            INSERT INTO ZMANAGEDSTORAGE VALUES ('workspace', '{"key":"W1","name":"Inbox & Work"}', 0);
        """)


def drafts(wire, work):
    db = work / "DraftStore.sqlite"
    drafts_db(db)
    db_bytes = db.read_bytes()
    log = work / "effects.jsonl"
    opened = []
    accepted = False
    selection = "Selected text"
    quicklink_status = "created"

    def confirm(payload):
        assert payload["buttons"] == ["Cancel", "Accept"]
        return {"response": int(accepted)}

    def open_url(payload):
        target = urlsplit(payload["target"])
        assert target.scheme == "drafts"
        opened.append(target)
        return True

    def quicklink(payload):
        assert payload["name"] and payload["link"].startswith("drafts://")
        return {"status": quicklink_status}

    with wire.Process("drafts", work / "data", "", effects={
        "host.apps.list": lambda _: [{"bundleId": "com.agiletortoise.Drafts-OSX"}],
        "host.window.visibility": expect_visibility,
        "host.clipboard.read": lambda _: {"text": "Clip & café"},
        "host.selection.read": lambda _: selection,
        "host.clipboard.write": lambda p: {"ok": p["text"] == "D1"},
        "host.dialog.confirm": confirm, "host.shell.open": open_url, "host.quicklinks.create": quicklink,
    }, TEZBAR_FIXTURE_EFFECT_LOG=str(log), TEZBAR_DRAFTS_DB_PATH=str(db)) as process:
        def act(session, view, label, item=None, **inputs):
            return process.act(session, wire.action(view, label, item), **inputs)

        def replay(session, action_id, **inputs):
            before = len(process.calls)
            process.act(session, action_id, error="Action is no longer available", **inputs)
            assert len(process.calls) == before

        def cancel_after_external_acceptance(session, action_id, **inputs):
            request = f"h:{uuid4()}"
            process.send(dict(type="request", id=request, method="session.call", params={
                "sessionId": session, "operation": "extension:invoke-action",
                "payload": {"actionId": action_id, "formValues": inputs},
            }))
            effect = process.frame()
            assert effect["type"] == "request" and effect["method"] == "host.shell.open", effect
            open_url(effect["params"])
            # The synthetic external handler has accepted the operation. Cancel the
            # parent before the worker gets that acknowledgement and can commit its view.
            process.send(dict(type="cancel", requestId=request, reason="fixture"))
            process.send(dict(type="response", id=effect["id"], result=True))
            while True:
                frame = process.frame()
                if frame["type"] == "response":
                    assert frame["id"] == request and "cancelled" in frame["error"]["message"], frame
                    break
                assert frame["type"] == "cancel" and frame["requestId"] == effect["id"], frame
            replay(session, action_id, **inputs)

        for suffix in ("and-open", "background"):
            command = "create-draft-" + suffix
            title = "Create and Open Draft" if suffix == "and-open" else "Create Draft"
            view = process.open(command, command)
            assert set(wire.fields(view)) == {"content", "recentTags", "tags"}
            submit = wire.action(view, title)
            process.act(command, submit, error="no content provided")
            assert act(command, view, title, content="Line + & café", tags="local, x & y")["mode"] == "no-view"
            replay(command, submit, content="Duplicate", tags="unexpected")
        assert parse_qs(opened[0].query) == {"text": ["Line + & café"], "tag": ["local", "x & y"]}
        for method in ("selection", "clipboard"):
            for suffix in ("and-open", "background"):
                command = f"create-draft-from-{method}-{suffix}"
                assert process.open(command, command)["mode"] == "no-view"
                assert process.call(command, "refresh-session")["mode"] == "unchanged"
        assert parse_qs(opened[-1].query)["text"] == ["Clip & café"]
        selection = {"text": ""}
        start = len(process.calls)
        process.open("empty-selection", "create-draft-from-selection-and-open", error="no text selected")
        assert process.calls[start:] == [
            ("host.apps.list", {}),
            ("host.window.visibility", {"visible": False}),
            ("host.selection.read", {"kind": "text"}),
            ("host.window.visibility", {"visible": True}),
        ]
        for command in ("open-new-draft", "open-drafts-dictate", "capture"):
            assert process.open(command, command, arguments={"content": "Captured text"})["mode"] == "no-view"
        assert opened[-2].netloc == "create" and opened[-1].path == "/dictate"

        for command, title, inputs, row_title in (
            ("workspace-list", "Add Workspace", {"workspaceName": "My Space"}, "My Space"),
            ("action-runner-list", "Add Action", {"actionName": "My Action", "requiresInput": True}, "My Action"),
            ("drafts-list-options", "Add Draft", {"title": "My Draft", "uuid": "D1", "prefix": "+", "preferesPrepend": True}, "My Draft"),
        ):
            view = process.open(command, command)
            form = act(command, view, title)
            assert form["root"]["type"] == "Form"
            view = act(command, form, title, **inputs)
            assert row_title in wire.titles(view)
            process.dispose(command)
            view = process.open(command, command)
            if command == "workspace-list":
                assert act(command, view, "Open Workspace", row_title)["mode"] == "no-view"
                assert parse_qs(opened[-1].query) == {"name": ["My Space"]}
            elif command == "action-runner-list":
                form = act(command, view, "Run Action with Input", row_title)
                assert act(command, form, "Run Action", content="Run me")["mode"] == "no-view"
                assert parse_qs(opened[-1].query) == {"text": ["Run me"], "action": ["My Action"]}
                replay(command, wire.action(form, "Run Action"), content="Run me again")
            else:
                form = act(command, view, "Prepend to Draft", row_title)
                assert act(command, form, 'Prepend to Draft "My Draft"', content="Add me")["mode"] == "no-view"
                assert opened[-1].path == "/prepend"
                assert parse_qs(opened[-1].query) == {"uuid": ["D1"], "text": ["+Add me"]}
                replay(command, wire.action(form, 'Prepend to Draft "My Draft"'), content="Add me")
                other_view = process.open("cancelled-modify", command)
                add_form = act("cancelled-modify", other_view, "Add Draft")
                other_view = act("cancelled-modify", add_form, "Add Draft",
                                 title="Append Fixture", uuid="D1", prefix="+")
                other_form = act("cancelled-modify", other_view, "Append to Draft", "Append Fixture")
                submit = wire.action(other_form, 'Append to Draft "Append Fixture"')
                before = len(opened)
                cancel_after_external_acceptance("cancelled-modify", submit, content="Accepted once")
                assert len(opened) == before + 1 and opened[-1].path == "/append"
                assert parse_qs(opened[-1].query) == {"uuid": ["D1"], "text": ["+Accepted once"]}

        view = process.open("helper", "quicklink-helper")
        assert view["root"]["type"] == "Detail" and len(view["actions"]) == 6
        form = act("helper", view, "Create Quicklink to Create Draft")
        assert set(wire.fields(form)) == {"input"}
        act("helper", form, "Create Quicklink", input="Repeat & café")
        assert parse_qs(urlsplit(process.calls[-1][1]["link"]).query) == {"text": ["Repeat & café"]}
        view = process.open("ql", "quicklink-open-draft-creator", arguments={"title": "Fixture", "uuid": "D1"})
        quicklink_status = "cancelled"
        cancelled = wire.action(view, "Create Quicklink")
        view = process.act("ql", cancelled)
        replay("ql", cancelled)
        quicklink_status = "created"
        created = wire.action(view, "Create Quicklink")
        process.act("ql", created)
        replay("ql", created)
        assert process.calls[-1][1]["link"] == "drafts://open?uuid=D1"

        process.open("denied", "find-drafts", error="Database access not given")
        accepted = True
        view = process.open("find", "find-drafts")
        assert wire.titles(view) == ["Fixture Draft"]
        assert wire.titles(process.search("find", "café")) == ["Fixture Draft"]
        view = process.search("find", "Fixture")
        act("find", view, "Copy UUID", "Fixture Draft")
        view = act("find", view, "Favorite", "Fixture Draft")
        assert wire.action(view, "Unfavorite", "Fixture Draft")
        view = process.open("actions", "find-actions")
        assert wire.titles(view) == ["Copy MD"]
        action_form = act("actions", view, "Run Action with Input", "Copy MD")
        act("actions", action_form, "Run Action with Text", additionalText="Run & copy")
        assert parse_qs(opened[-1].query)["action"] == ["Copy MD"]
        view = process.open("latest", "find-latest-actions")
        assert wire.titles(view) == ["Copy MD"]
        view = process.open("workspaces", "find-workspace")
        assert wire.titles(view) == ["Inbox & Work"]
        act("workspaces", view, "Open Workspace", "Inbox & Work")
        assert parse_qs(opened[-1].query)["name"] == ["Inbox & Work"]
        assert sum(method == "host.dialog.confirm" for method, _ in process.calls) == 2

    assert db.read_bytes() == db_bytes
    creates = [effect for effect in read_effects(log) if effect["kind"] == "drafts_create_applescript"]
    assert [effect["content"] for effect in creates] == [
        "Line + & café", "Selected text", "Clip & café", "Captured text",
    ]
    assert creates[0]["tags"] == ["local", "x & y"]
    drafts_large_view(wire, work)


def drafts_large_view(wire, work):
    db = work / "large.sqlite"
    drafts_db(db)
    long_title = "📖" * 180
    body = "# " + long_title + "\n" + ("\x01é" * 32_768) + "\nsearchable tail"
    action_names = [f"Fixture action {i:02} " + "📝" * 90 for i in range(48)]
    with sqlite3.connect(db) as conn:
        conn.executemany("INSERT INTO ZMANAGEDDRAFT VALUES (?, ?, 100, ?, 0, 0)", [
            (f"large-{i:02}", body if i == 0 else body + str(i), 1000 - i)
            for i in range(90)
        ])
        conn.executemany("INSERT INTO ZMANAGEDACTIONREQUEST VALUES (?, ?, ?, 0)", [
            (name, f"action-{i:02}", 1000 - i) for i, name in enumerate(action_names)
        ])
    store = work / "large-data" / "drafts-store" / "storage.json"
    store.parent.mkdir(parents=True)
    store.write_text(json.dumps({
        "dbConsent": True,
        "favoriteActions": {f"action-{i:02}": True for i in range(len(action_names))},
    }), encoding="utf-8")
    copied = []
    opened = []

    def copy(payload):
        copied.append(payload["text"])
        return True

    def open_url(payload):
        opened.append(parse_qs(urlsplit(payload["target"]).query))
        return True

    with wire.Process("drafts", store.parent.parent, "", effects={
        "host.clipboard.write": copy, "host.shell.open": open_url,
    }, TEZBAR_FIXTURE_MODE="1", TEZBAR_DRAFTS_DB_PATH=str(db)) as process:
        view = process.open("large", "find-drafts")
        assert len(wire.rows(view)) == 41 and len(view["actions"]) <= 601
        assert len(json.dumps(view, ensure_ascii=False).encode("utf-8")) < 2 * 1024 * 1024
        draft = view["root"]["children"][0]
        title = draft["props"]["title"]
        preview = draft["children"][0]["props"]["markdown"]
        assert len(title.encode()) <= 256 and title.endswith("…")
        assert len(preview.encode()) <= 8192 and preview.endswith("…")
        assert "searchable tail" not in preview
        process.act("large", wire.action(view, "Copy Content", title))
        process.act("large", wire.action(view, "Copy MD Title Link", title))
        assert copied == [body, f"[{long_title}](drafts://open?uuid=large-00)"]

        actions = process.act("large", wire.action(view, "More Favorited Actions", title))
        assert len(wire.rows(actions)) == 42 and len(actions["actions"]) == 42
        actions = process.act("large", wire.action(actions, "Next Page"))
        run = wire.action(actions, wire.titles(actions)[-2])
        actions = process.act("large", run)
        assert opened == [{"uuid": ["large-00"], "action": [action_names[-1]]}]
        process.act("large", run, error="Action is no longer available")
        view = process.act("large", wire.action(actions, "Back to Drafts"))

        view = process.act("large", wire.action(view, "Next Page"))
        assert wire.rows(view)[0]["id"] == "large-40"
        view = process.search("large", "searchable tail89")
        assert [row["id"] for row in wire.rows(view)] == ["large-89"]


def shortcuts_search(wire, work):
    catalog = work / "catalog"
    (catalog / "macos").mkdir(parents=True)
    apps = [
        {"slug": "editor", "name": "Fixture Editor", "bundleId": "com.apple.Safari"},
        {"slug": "web", "name": "Fixture Website", "hostname": "*.fixture.example"},
    ]
    (catalog / "macos/apps.json").write_text(json.dumps({"apps": apps}), encoding="utf-8")
    (catalog / "key-codes.json").write_text(json.dumps({"keyCodes": [["k", "40"], ["s", "1"], ["+", "24"]]}), encoding="utf-8")
    for app in apps:
        section = {"title": "Edit", "shortcuts": [
            {"title": "Save", "key": "cmd+k cmd+s"},
            {"title": "Zoom", "key": "cmd++"},
            {"title": "Read Only", "comment": "Requires a mouse"},
            {"title": "Unsupported", "key": "win+s"},
        ]}
        collection = dict(app, keymaps=[
            {"title": "Default", "sections": [section]},
            {"title": "Alternate", "platforms": ["macos"], "sections": [section]},
            {"title": "Windows Only", "platforms": ["windows"], "sections": [section]},
        ])
        (catalog / "macos" / f"{app['slug']}.json").write_text(json.dumps(collection), encoding="utf-8")
    log = work / "effects.jsonl"
    effects = {
        "host.window.visibility": expect_visibility,
        "host.clipboard.write": lambda p: {"ok": p == {"text": "com.apple.Safari"}},
    }
    env = {
        "TEZBAR_FIXTURE_EFFECT_LOG": str(log),
        "TEZBAR_SHORTCUTS_CATALOG": str(catalog),
        "TEZBAR_SHORTCUTS_BUNDLE": "com.apple.Safari",
        "TEZBAR_SHORTCUTS_URL": "https://docs.fixture.example/page?x=1",
    }
    with wire.Process("shortcuts-search", work / "data", "", effects=effects, **env) as process:
        view = process.open("all", "all-shortcuts")
        assert wire.titles(view) == ["Fixture Editor", "Fixture Website"]
        view = process.act("all", wire.action(view, "Add to Favorites", "Fixture Editor"))
        view = process.act("all", wire.dropdown(view), value="favorites")
        assert wire.titles(view) == ["Fixture Editor"]
        view = process.act("all", wire.action(view, "Show Shortcuts", "Fixture Editor"))
        assert wire.titles(view) == ["Save", "Zoom", "Read Only", "Unsupported"]
        options = view["root"]["props"]["searchBarAccessory"]["children"]
        assert [item["props"]["value"] for item in options] == ["Default", "Alternate"]
        view = process.act("all", wire.dropdown(view), value="Alternate")
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "Alternate"
        unsupported = [r for r in wire.rows(view) if r["title"] in ("Read Only", "Unsupported")]
        apply_ids = {a["id"] for a in view["actions"] if a["title"] == "Apply"}
        assert all(not apply_ids.intersection(r["actionIds"]) for r in unsupported)
        view = process.search("all", "save")
        assert wire.titles(view) == ["Save"]
        assert process.act("all", wire.action(view, "Apply", "Save"))["mode"] == "no-view"

        view = process.open("desktop", "app-shortcuts", preferences={"delay": "6"})
        assert view["title"] == "Fixture Editor"
        process.act("desktop", wire.action(view, "Apply", "Zoom"), error="Delay must be between")
        view = process.open("web", "web-shortcuts", preferences={"delay": "0.5"})
        assert view["title"] == "Fixture Website"
        process.act("web", wire.action(view, "Apply", "Zoom"))
        assert process.open("copy", "current-app")["message"] == "Copied bundle ID com.apple.Safari"
    desktop, web = read_effects(log)
    assert desktop["target"] == {"bundleId": "com.apple.Safari", "url": None}
    assert desktop["chords"] == [
        {"keyCode": 40, "modifiers": ["command down"]},
        {"keyCode": 1, "modifiers": ["command down"]},
    ]
    assert web["target"]["url"] == env["TEZBAR_SHORTCUTS_URL"]
    assert web["delay"] == 0.5 and web["chords"] == [{"keyCode": 24, "modifiers": ["command down"]}]
    with wire.Process("shortcuts-search", work / "data", "", effects=effects, **env,
                      TEZBAR_SHORTCUTS_TARGET_CHANGED="1") as process:
        view = process.open("web", "web-shortcuts")
        process.act("web", wire.action(view, "Apply", "Zoom"), error="Application focus changed")
        assert [params["visible"] for _, params in process.calls] == [False, True, False, True]


TESTS = {
    "screen-saver": screen_saver,
    "list-keyboard-maestro-macros": keyboard_maestro,
    "drafts": drafts,
    "shortcuts-search": shortcuts_search,
}


def main():
    binary_dir, slug = sys.argv[1:]
    check_pin(slug)
    helper = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"
    spec = importlib.util.spec_from_file_location("beta24_wire", helper)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = Path(binary_dir).resolve()
    with TemporaryDirectory(prefix=f"tezbar-fixture-{slug}-") as folder:
        TESTS[slug](wire, Path(folder))
    print(f"{slug} synthetic executable workflows passed")


if __name__ == "__main__":
    main()
