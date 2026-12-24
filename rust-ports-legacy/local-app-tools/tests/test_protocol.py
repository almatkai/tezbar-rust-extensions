"""Check pinned metadata and run all 30 commands against synthetic local apps."""

import argparse
from contextlib import contextmanager
import csv
from datetime import date
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import importlib.util
import json
import os
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
FIXTURES = ROOT / "tests/fixtures"


def pin_check(queue, selected):
    with queue.open(encoding="utf-8-sig", newline="") as stream:
        rows = {int(row["position"]): row for row in csv.DictReader(stream)}
    pins = json.loads((ROOT / "source-pins.json").read_bytes())["sources"]
    for slug, pin in pins.items():
        if slug not in selected:
            continue
        row = rows[pin["queueRow"]]
        assert (row["storeId"], row["storeUrl"], row["sourceCommit"]) == (
            pin["storeId"], pin["storeUrl"], pin["commit"]
        )
        for base, files in (
            (ROOT / "upstream" / slug, pin["inspectedFiles"]),
            (ROOT / slug, pin["icons"]),
            (ROOT / slug, pin["licenses"]),
        ):
            for name, digest in files.items():
                assert sha256((base / name).read_bytes()).hexdigest() == digest, name
        upstream = json.loads((ROOT / "upstream" / slug / "package.json").read_bytes())
        native = json.loads((ROOT / slug / "extension.json").read_bytes())
        assert native["id"] == pin["nativeId"]
        assert native["replaces"] == ["raycast." + slug, pin["storeId"]]
        assert native["repository"] == pin["repository"]
        assert native["icon"] == "resources/" + upstream["icon"]
        assert native["preferences"] == upstream.get("preferences", [])
        assert {cmd["name"]:cmd["mode"] for cmd in native["commands"]} == pin["commands"]
        assert len(native["commands"]) == len(upstream["commands"])
        for command, original in zip(native["commands"], upstream["commands"]):
            assert all(command.get(key) == original.get(key) for key in
                       ("name", "mode", "preferences", "disabledByDefault", "arguments"))
            assert command["launcher"]["id"] == f"extcmd:raycast.{slug}:{command['name']}"
    return pins


def cancel_after_acceptance(process, session, action, hold_method, accepted, **values):
    request_id = f"h:{uuid4()}"
    process.send({
        "type": "request", "id": request_id, "method": "session.call",
        "params": {"sessionId": session, "operation": "extension:invoke-action",
                   "payload": {"actionId": action, "formValues": values}},
    })
    while True:
        frame = process.frame()
        assert frame["type"] == "request", frame
        method, params = frame["method"], frame["params"]
        assert (method in process.manifest["capabilities"] or
                method.removeprefix("host.") in process.manifest["capabilities"]), frame
        process.calls.append((method, params))
        if method == hold_method:
            reverse_id = frame["id"]
            accepted()
            break
        result = process.effects[method](params)
        process.send({"type": "response", "id": frame["id"], "result": result})
    process.send({"type": "cancel", "requestId": request_id, "reason": "fixture after accepted write"})
    pending = {request_id, reverse_id}
    while pending:
        frame = process.frame()
        if frame["type"] == "cancel":
            assert frame["requestId"] == reverse_id, frame
            pending.remove(reverse_id)
        else:
            assert frame["type"] == "response" and frame["id"] == request_id, frame
            assert "cancelled" in frame["error"]["message"], frame
            pending.remove(request_id)
    process.send({"type": "response", "id": reverse_id, "result": {"ok": True}})


def form_notice(view):
    return next(child["props"]["text"] for child in view["root"]["children"]
                if child["type"] == "Form.Description")


def snippetslab(wire, home, env):
    app = home / "SnippetsLab Fixture.app"
    helpers = app / "Contents/Helpers"
    helpers.mkdir(parents=True)
    lab = helpers / "lab"
    shutil.copyfile(FIXTURES / "lab", lab)
    shutil.copyfile(FIXTURES / "snippets.json", helpers / "snippets.json")
    lab.chmod(0o700)
    ack = {"ok": True}
    effects = {
        "host.apps.list": lambda _: [{"bundleId": "com.renfei.snippetslab-setapp", "path": str(app)}],
        "host.clipboard.write": lambda _: ack,
        "host.clipboard.pasteText": lambda _: ack,
        "host.shell.open": lambda _: ack,
    }
    with wire.Process("snippetslab", home / "data", "", effects=effects, **env) as p:
        prefs = {"persistSearchFilter": True, "showSearchContext": True}
        view = p.open("index", "index", preferences=prefs)
        assert wire.titles(view) == ["Parser & codec", "Search Filters"]
        assert "matching fixture context" in wire.rows(view)[0]["subtitle"]
        copy = wire.action(view, "Copy to Clipboard", "Parser & codec")
        p.act("index", copy)
        assert p.calls[-1] == ("host.clipboard.write", {"text": "fn main() {}"})
        ack["ok"] = False
        p.act("index", copy, error="did not acknowledge")
        ack["ok"] = True
        detail = p.act("index", wire.action(view, "Show Snippet Details"))
        assert wire.titles(detail) == ["Example", "Implementation", "Back to Snippets"]
        assert "print(42)" in detail["root"]["children"][0]["children"][0]["props"]["markdown"]
        p.act("index", wire.action(detail, "Paste to Active App", "Example"))
        assert p.calls[-1] == ("host.clipboard.pasteText", {"text": "print(42)"})
        p.act("index", wire.action(detail, "Open in SnippetsLab", "Implementation"))
        assert p.calls[-1] == ("host.shell.open", {"target": "snippetslab://snippet/snippet-1/rust/"})
        view = p.act("index", wire.action(detail, "Back to Snippets", "Back to Snippets"))
        filters = p.act("index", wire.action(view, "Choose Search Filter"))
        view = p.act("index", wire.action(filters, "Apply Filter", "Development"))
        assert wire.rows(view)[-1]["subtitle"] == "Development"
        view = p.open("fresh", "index", preferences={**prefs, "cliPath": str(lab)})
        assert wire.rows(view)[-1]["subtitle"] == "Development"
        assert wire.titles(p.search("fresh", "-x; $(touch SHOULD_NOT_RUN)"))[0] == "Parser & codec"
        assert wire.titles(p.search("fresh", "missing")) == ["Search Filters"]
        p.act("fresh", copy, error="Action is no longer available")
        p.call("fresh", "search-text-changed", searchText="error", error="lab request failed")
    print("  SnippetsLab discovery and override, filter persistence, fragment actions, rejected RPC and CLI failure")


def logseq(wire, home, env):
    graph = home / "Graph & Notes"
    for directory in ("pages", "logseq", "daily logs"):
        (graph / directory).mkdir(parents=True, exist_ok=True)
    shutil.copyfile(FIXTURES / "graph-config.edn", graph / "logseq/config.edn")
    page = graph / "pages/dev___Rust & Notes.org"
    page.write_text("* Existing fixture", encoding="utf-8")
    (graph / "pages/excluded.md").touch()
    (graph / "pages/symlink.org").symlink_to(page)
    expected = graph / "daily logs" / (date.today().isoformat() + ".org")
    confirm = {"response": 0}
    on_confirm = [lambda: None]

    def confirmation(_):
        on_confirm[0]()
        return confirm

    effects = {"host.dialog.confirm": confirmation, "host.shell.open": lambda _: {"ok": True},
               "host.window.visibility": lambda _: {"ok": True}}
    prefs = {"graphPath":str(graph), "taskScopes":"work, home", "addQuickCaptureTag":True, "insertTime":True}
    with wire.Process("logseq", home / "data", "", effects=effects, **env) as p:
        view = p.open("search", "logsearch", preferences=prefs)
        assert wire.titles(view) == ["dev/Rust & Notes"]
        assert wire.titles(p.search("search", "notes dev")) == ["dev/Rust & Notes"]
        p.act("search", wire.action(view, "Open in Logseq"))
        assert p.calls[-1][1]["target"] == "logseq://graph/Graph%20%26%20Notes?page=dev%2FRust%20%26%20Notes"
        form = p.open("note", "index", preferences=prefs)
        action = wire.action(form, "Append to Today's Journal")
        p.act("note", action, entry="First\n  Nested")
        assert not expected.exists()
        confirm["response"] = "1"
        p.act("note", action, entry="First", error="did not acknowledge")
        assert not expected.exists()
        confirm["response"] = 1
        form = p.act("note", action, entry="First\n  Nested")
        captured = expected.read_text(encoding="utf-8")
        assert "[[quick capture]]: First" in captured and "*** Nested" in captured
        assert form["effects"][0]["title"] == "Note added to journal"
        task_form = p.open("task", "tasks", preferences=prefs)
        task = wire.action(task_form, "Append to Today's Journal")
        p.act("task", task, entry="Track fixture", status="BAD", scope="home", error="valid task status")
        p.act("task", task, entry="Track fixture", status="DOING", scope="home")
        assert expected.read_text(encoding="utf-8").endswith("* DOING Track fixture #home\n")
        action = wire.action(form, "Append to Today's Journal")
        p.act("task", action, entry="Wrong session", error="Action is no longer available")
        cancel_after_acceptance(
            p, "note", action, "host.window.visibility",
            lambda: assert_count(expected, "Accepted once", 1), entry="Accepted once",
        )
        original = expected.read_bytes()
        call_count = len(p.calls)
        retry = p.act("note", action, entry="Accepted once")
        assert "Check the journal" in form_notice(retry)
        assert len(p.calls) == call_count and expected.read_bytes() == original
        fresh = wire.action(retry, "Append to Today's Journal")
        assert fresh != action
        p.act("note", action, entry="Stale", error="Action is no longer available")
        form = p.act("note", fresh, entry="An explicitly new note")
        assert_count(expected, "An explicitly new note", 1)
        original = expected.read_bytes()

        for kind in ("parent", "graph", "existing journal", "missing journal"):
            current = wire.action(form, "Append to Today's Journal")
            held = {"parent": expected.parent, "graph": graph}.get(kind, expected)
            backup = held.with_name(held.name + ".before-confirmation")
            if kind == "missing journal":
                held.rename(backup)

            def replace():
                if kind != "missing journal":
                    held.rename(backup)
                if kind in ("parent", "graph"):
                    expected.parent.mkdir(parents=True)
                    if kind == "graph":
                        (graph / "logseq").mkdir()
                        shutil.copyfile(FIXTURES / "graph-config.edn", graph / "logseq/config.edn")
                expected.write_bytes(b"Replacement journal\n")

            on_confirm[0] = replace
            form = p.act("note", current, entry="Must never reach a replacement")
            on_confirm[0] = lambda: None
            assert "changed during confirmation" in form_notice(form)
            assert expected.read_bytes() == b"Replacement journal\n"
            original_path = backup / expected.relative_to(held)
            assert original_path.read_bytes() == original
            if held.is_dir():
                shutil.rmtree(held)
            else:
                held.unlink()
            backup.rename(held)

        action = wire.action(form, "Append to Today's Journal")
        expected.unlink()
        for link in (os.symlink, os.link):
            link(page, expected)
            before = len(p.calls)
            p.act("note", action, entry="Decline link", error="regular, non-linked")
            assert len(p.calls) == before and page.read_text(encoding="utf-8") == "* Existing fixture"
            expected.unlink()
    print("  Logseq pinned commands, acknowledged append cancelled, stale/fresh routes, graph/parent/entry replacement and linked-file refusal")


def assert_count(path, phrase, count):
    assert path.read_text(encoding="utf-8").count(phrase) == count


@contextmanager
def anybox_fixture():
    fixture = json.loads((FIXTURES / "anybox.json").read_bytes())
    requests = []
    invalid = {"path": None}
    class App(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def handle_request(self, body=None):
            url = urlsplit(self.path)
            path = url.path.removeprefix("/")
            query = parse_qs(url.query, keep_blank_values=True)
            key = self.headers.get("x-api-key")
            requests.append((self.command, path, query, body))
            status = 200
            if path == "search" and key != "fixture-key":
                status, value = 401, {"ok":False}
            elif key and path != "search":
                status, value = 400, {"ok":False}
            elif path == invalid["path"]:
                value = {"code":500,"ok":False}
            elif self.command == "GET" and path in fixture:
                value = fixture[path]
            elif self.command == "GET" and path in ("document/bookmark-1", "show/filter/filter-1"):
                value = {"code":200}
            elif self.command == "POST" and path in (
                "show-quick-save", "save-current-tab", "paste", "toggle-anydock", "toggle-stashbox",
                "toggle-link-detection", "switch-profile/profile-1", "open-all-in-profile/profile-1",
            ):
                value = {"code":200}
            elif self.command == "POST" and path == "save":
                value = {"code":200,"url":"anybox://document/fixture-saved"}
            else:
                status, value = 404, {"ok":False}
            content = json.dumps(value).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)

        def do_GET(self):
            self.handle_request()

        def do_POST(self):
            self.handle_request(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))

    # Bind before the workers start. An occupied port aborts verification and
    # no request can reach a live Anybox process.
    with HTTPServer(("127.0.0.1", 6391), App) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield requests, invalid
        finally:
            server.shutdown()
            thread.join()


def anybox(wire, home, env):
    hide_result = [None]
    effects = {
        "host.window.visibility": lambda _: hide_result[0],
        "host.clipboard.read": lambda _: "Fixture clipboard note",
        "host.clipboard.write": lambda _: {"ok":True},
        "host.shell.open": lambda _: {"ok":True},
    }
    with anybox_fixture() as (requests, invalid), wire.Process("anybox", home / "data", "", effects=effects, **env) as p:
        view = p.open("missing", "search")
        assert not requests and view["root"]["children"][0]["props"]["title"] == "Anybox API key required"
        p.open("invalid", "search", preferences={"api_key":"bad-fixture-key"}, error="rejected the API key")
        prefs = {"api_key":"fixture-key", "searchFolders":True}
        view = p.open("search", "search", preferences=prefs)
        assert wire.titles(view) == ["Rust & Notes", "Fixture note", "Rust", "Inbox"]
        assert not any(a["title"] == "Open Link" for a in view["actions"]
                       if a["id"] in wire.rows(view)[1]["actionIds"])
        view = p.search("search", "Rust & Notes")
        assert ("GET", "search", {"q":["Rust & Notes"],"limit":["50"]}, None) in requests
        p.act("search", wire.action(view, "Open Link"))
        assert p.calls[-1][1]["target"] == "https://fixture.invalid/rust?q=a%26b"
        p.act("search", wire.action(view, "Show in Anybox", "Rust & Notes"))
        assert requests[-1][1] == "document/bookmark-1"
        view = p.search("search", "")
        view = p.act("search", wire.action(view, "Search This Scope", "Rust"))
        assert requests[-1][2]["tag"] == ["tag-1"]
        p.act("search", wire.action(view, "Clear Scope"))
        for cmd, path in (
            ("quickSave", "show-quick-save"), ("saveCurrentTab", "save-current-tab"), ("paste", "paste"),
            ("toggleAnydock", "toggle-anydock"), ("toggleStashbox", "toggle-stashbox"),
            ("toggleLinkDetection", "toggle-link-detection"),
        ):
            result = p.open(cmd, cmd)
            assert result["mode"] == "no-view"
            assert requests[-1] == ("POST", path, {}, {})
            assert p.calls[-1] == ("host.window.visibility", {"visible":False})
        invalid["path"] = "toggle-anydock"
        count = len(p.calls)
        p.open("failed", "toggleAnydock", error="did not acknowledge the operation")
        assert len(p.calls) == count
        invalid["path"] = None
        hide_result[0] = {"ok":False}
        p.open("hide-failed", "quickSave", error="did not acknowledge hiding")
        hide_result[0] = None
        for command, destination, endpoint in (
            ("saveCurrentTabWithTags", {"tags":["tag-1"]}, "save-current-tab"),
            ("saveCurrentTabWithFolder", {"folder":"folder-1"}, "save-current-tab"),
            ("pasteWithTags", {"tags":["tag-1"]}, "paste"),
            ("pasteWithFolder", {"folder":"folder-1"}, "paste"),
        ):
            form = p.open(command, command)
            submit = wire.action(form, "Save to Anybox")
            p.act(command, submit, comment="Fixture only", starred=True, **destination)
            assert requests[-1] == ("POST", endpoint, {}, {"comment":"Fixture only","starred":True,**destination})
        form = p.open("note", "saveNote")
        assert wire.fields(form)["note"]["defaultValue"] == "Fixture clipboard note"
        p.act("note", wire.action(form, "Save and Open in Anybox"), note="Synthetic", tags=["tag-1"], folder="folder-1")
        assert requests[-1][3]["note"] == "Synthetic"
        assert p.calls[-2][1]["target"] == "anybox://document/fixture-saved"
        form = p.open("cancel-save", "saveNote")
        save_open = wire.action(form, "Save and Open in Anybox")
        sibling = wire.action(form, "Save to Anybox")
        p.act("note", sibling, note="Wrong session", error="Action is no longer available")
        count = len(requests)

        def accepted_save():
            assert len(requests) == count + 1
            assert requests[-1][:3] == ("POST", "save", {})
            assert requests[-1][3]["note"] == "Accepted before cancellation"

        cancel_after_acceptance(p, "cancel-save", save_open, "host.shell.open", accepted_save,
                                note="Accepted before cancellation")
        before = len(p.calls)
        retry = p.act("cancel-save", sibling, note="Accepted before cancellation")
        assert "Check Anybox" in form_notice(retry)
        assert len(p.calls) == before
        accepted_save()
        fresh = wire.action(retry, "Save to Anybox")
        assert fresh not in (save_open, sibling)
        note = next(child["props"] for child in retry["root"]["children"]
                    if child["props"].get("id") == "note")
        assert note["defaultValue"] == ""
        p.act("cancel-save", save_open, note="Stale", error="Action is no longer available")
        p.act("cancel-save", fresh, note="Explicitly new save")
        assert requests[-1][3]["note"] == "Explicitly new save"
        p.dispose("cancel-save")
        reopened = p.open("cancel-save", "saveNote")
        reopened_id = wire.action(reopened, "Save to Anybox")
        assert reopened_id not in (save_open, sibling, fresh)
        p.act("cancel-save", fresh, note="Stale after reopening", error="Action is no longer available")
        invalid["path"] = "save"
        failed = p.act("cancel-save", reopened_id, note="Unacknowledged")
        assert "did not acknowledge" in form_notice(failed)
        assert wire.action(failed, "Save to Anybox") != reopened_id
        invalid["path"] = None
        for command, endpoint, action_title, row in (
            ("showList", "show/filter/filter-1", "Show List in Anybox", "Read Later"),
            ("switchAnydock", "switch-profile/profile-1", "Switch to Profile", "Work"),
            ("openAnydock", "open-all-in-profile/profile-1", "Open All Items", "Work"),
        ):
            choices = p.open(command, command)
            action = wire.action(choices, action_title, row)
            p.act(command, action)
            assert requests[-1][1] == endpoint
            if command != "showList":
                posts = requests.count(("POST", endpoint, {}, {}))

                def accepted_profile():
                    assert requests.count(("POST", endpoint, {}, {})) == posts + 1

                choices = p.call(command, "refresh-session")
                fresh = wire.action(choices, action_title, row)
                assert fresh != action
                cancel_after_acceptance(p, command, fresh, "host.window.visibility", accepted_profile)
                retry = p.act(command, fresh)
                assert retry["effects"][0]["title"] == "Check Anybox before trying again"
                accepted_profile()
                assert wire.action(retry, action_title, row) != fresh
    print("  Anybox pinned commands, accepted/cancelled save and profile POSTs, sibling replay, refresh and disposal")


def screen_studio(wire, home, env):
    ack = {"ok":True}
    with wire.Process("screen-studio", home / "data", "", effects={"host.shell.open":lambda _: ack}, **env) as p:
        for command in wire.manifest("screen-studio")["commands"]:
            name = command["name"]
            result = p.open(name, name)
            assert result["mode"] == "no-view"
            assert p.calls[-1] == ("host.shell.open", {"target":"screen-studio://" + name})
        count = len(p.calls)
        p.call("record-window", "refresh-session")
        assert len(p.calls) == count
        ack["ok"] = False
        p.open("failure", "record-window", error="did not acknowledge")
    print("  Screen Studio all eleven exact URL routes, refresh without dispatch, rejected host acknowledgement")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path)
    parser.add_argument("--queue", type=Path, default=REPO / "rust-ports-wave1/queue.csv")
    parser.add_argument("--wire", type=Path, default=REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py")
    parser.add_argument("--port", action="append", choices=("snippetslab", "logseq", "anybox", "screen-studio"))
    parser.add_argument("--trace", type=Path)
    args = parser.parse_args()
    selected = args.port or ("snippetslab", "logseq", "anybox", "screen-studio")
    pins = pin_check(args.queue, selected)
    spec = importlib.util.spec_from_file_location("wire", args.wire)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = args.binaries.resolve()
    trace = args.trace.open("w", encoding="utf-8") if args.trace else None
    try:
        if trace:
            class TracedProcess(wire.Process):
                def send(self, frame):
                    print(json.dumps({"port": self.slug, "direction": "host-to-worker", "frame": frame}), file=trace)
                    super().send(frame)

                def frame(self):
                    frame = super().frame()
                    print(json.dumps({"port": self.slug, "direction": "worker-to-host", "frame": frame}), file=trace)
                    return frame

            wire.Process = TracedProcess
        for slug, test in (("snippetslab", snippetslab), ("logseq", logseq), ("anybox", anybox), ("screen-studio", screen_studio)):
            if slug not in selected:
                continue
            with TemporaryDirectory(prefix=f"tezbar-local-app-{slug}-") as folder:
                home = Path(folder)
                env = {"HOME":str(home), "TMPDIR":str(home), "TEZBAR_CONFIG_DIR":str(home / "config"),
                       "TEZBAR_DATA_DIR":str(home / "data")}
                test(wire, home, env)
            print(f"{slug}: {len(pins[slug]['commands'])} commands passed JSONL", flush=True)
    finally:
        if trace:
            trace.close()


if __name__ == "__main__":
    main()
