"""Exercise all four date-text-utilities binaries over beta.24 JSONL and local fixtures."""
import argparse
import csv
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread

ROOT = Path(__file__).resolve().parents[1]
REPO_ROOT = ROOT.parents[1]
WIRE_PATH = REPO_ROOT / "rust-ports-wave4/search-reference/tests/test_protocol.py"

spec = importlib.util.spec_from_file_location("wave4_wire", WIRE_PATH)
wire = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wire)
wire.ROOT = ROOT


def load_manifest(slug):
    return json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))


def check_pins_and_identities(bins, ports=None):
    pins = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    queue_csv = REPO_ROOT / "rust-ports-wave1/queue.csv"
    with queue_csv.open(encoding="utf-8", newline="") as f:
        csv_rows = {row["storeId"]: row for row in csv.DictReader(f)}

    queue_json = json.loads((REPO_ROOT / "docs/rust-ports-store/PORTING-QUEUE.json").read_text(encoding="utf-8"))
    entries = queue_json if isinstance(queue_json, list) else queue_json.get("entries", [])
    if not entries and isinstance(queue_json, dict):
        for v in queue_json.values():
            if isinstance(v, list):
                entries = v
                break
    json_rows = {e["storeId"]: e for e in entries if isinstance(e, dict) and "storeId" in e}

    suffix = ".exe" if os.name == "nt" else ""
    import subprocess
    for slug, pin in pins["sources"].items():
        if ports is not None and slug not in ports:
            continue
        csv_row = csv_rows[pin["storeId"]]
        json_row = json_rows[pin["storeId"]]
        assert csv_row["storeUrl"] == pin["storeUrl"], slug
        assert csv_row["sourceCommit"] == pin["sourceCommit"], slug
        assert json_row["sourcePath"] == pin["sourcePath"], slug

        manifest = load_manifest(slug)
        assert manifest["schemaVersion"] == 3 and manifest["protocolVersion"] == 1
        assert manifest["id"] == pin["nativeId"]
        assert manifest["runtime"] == "rust" and manifest["execution"] == "process"
        assert {c["name"]: c["mode"] for c in manifest["commands"]} == pin["commands"], slug
        assert all(c["launcher"]["id"] == f"extcmd:raycast.{slug}:{c['name']}" for c in manifest["commands"])

        exe = bins / f"{slug}{suffix}"
        assert exe.is_file(), f"Missing binary {exe}"
        info = json.loads(subprocess.check_output([str(exe), "--protocol-info"], text=True, timeout=15))
        assert info["id"] == manifest["id"]
        assert info["version"] == manifest["version"]
        assert info["protocol"] == 1
        assert set(info["commands"]) == set(pin["commands"].keys())
        self_test = subprocess.run([str(exe), "--self-test"], capture_output=True, text=True, timeout=15)
        assert self_test.returncode == 0, self_test.stderr


def test_year_in_progress(data):
    effects = {
        "host.clipboard.write": lambda _: {"ok": True},
        "host.dialog.confirm": lambda _: {"response": 0},
        "host.settings.open": lambda _: {"ok": True},
        "host.tray.set": lambda _: True,
        "host.tray.remove": lambda _: True,
        "host.background.retain": lambda params: {"retained": True, "key": params["key"]},
        "host.background.release": lambda params: {"retained": False, "key": params["key"]},
    }
    confirm_response = {"response": 0}
    effects["host.dialog.confirm"] = lambda _: dict(confirm_response)

    with wire.Process("year-in-progress", data, "", effects=effects) as p:
        res_year = p.open("s-year", "show-year-progress")
        assert res_year["mode"] == "no-view"
        assert "%" in res_year["message"] and ("■" in res_year["message"] or "□" in res_year["message"])

        res_cmd = p.open("s-cmd", "year-in-progress")
        assert res_cmd["mode"] == "no-view"
        assert res_cmd["message"].startswith("Year ")

        view = p.open("s-view", "x-in-progress", preferences={"weekStartsOn": "1"})
        assert wire.titles(view)[:2] == ["Year In Progress", "Quarter In Progress"]
        assert "Day In Progress" in wire.titles(view)

        # Toggle details
        detailed = p.act("s-view", wire.action(view, "Show Details", "Year In Progress"))
        assert detailed["root"]["props"]["isShowingDetail"] is True

        # Copy progress
        p.act("s-view", wire.action(detailed, "Copy Progress", "Year In Progress"))
        assert p.calls[-1][0] == "host.clipboard.write"

        # Open Add New Progress form & test validation
        form = p.act("s-view", wire.action(detailed, "Add New Progress", "Year In Progress"))
        assert form["root"]["type"] == "Form"
        submit_id = wire.action(form, "Save Progress")
        bad = p.act(
            "s-view",
            submit_id,
            title="",
            menubarTitle="Sprint",
            startDate="2020-02-01 00:00:00",
            endDate="2020-01-01 00:00:00",
            showInMenubar=True,
            showAsCommand=True,
        )
        assert bad["root"]["type"] == "Form"
        bad_fields = wire.fields(bad)
        assert "Enter a progress title" in bad_fields["title"]["error"]
        assert "later than the start date" in bad_fields["endDate"]["error"]

        # Submit valid custom progress in past -> 100%
        added = p.act(
            "s-view",
            wire.action(bad, "Save Progress"),
            title="Release Sprint",
            menubarTitle="Sprint",
            startDate="2020-01-01 00:00:00",
            endDate="2020-02-01 00:00:00",
            showInMenubar=True,
            showAsCommand=True,
        )
        assert added["root"]["type"] == "List"
        sprint_row = next(r for r in wire.rows(added) if r["title"] == "Release Sprint")
        assert sprint_row["subtitle"] == "■■■■■■■■■■ 100%"
        assert sprint_row["accessories"] == [{"tag": "Selected"}]

        # Verify year-in-progress no-view command picks up the custom selection
        res_custom = p.open("s-cmd2", "year-in-progress")
        assert res_custom["message"] == "Sprint ■■■■■■■■■■ 100%"

        # Edit custom progress to far future -> 0%
        edit_form = p.act("s-view", wire.action(added, "Edit Progress", "Release Sprint"))
        edited = p.act(
            "s-view",
            wire.action(edit_form, "Save Progress"),
            title="Release Sprint",
            menubarTitle="Future",
            startDate="2099-01-01 00:00:00",
            endDate="2099-02-01 00:00:00",
            showInMenubar=True,
            showAsCommand=True,
        )
        future_row = next(r for r in wire.rows(edited) if r["title"] == "Release Sprint")
        assert future_row["subtitle"] == "□□□□□□□□□□ 0%"

        # Menu-bar activation & events
        tray_res = p.open("s-tray", "index")
        assert tray_res["mode"] == "unchanged"
        tray_calls = [c for c in p.calls if c[0] == "host.tray.set"]
        assert tray_calls
        tray_items = tray_calls[-1][1]["items"]
        select_id = next(i["id"] for i in tray_items if i["id"].startswith("select-"))
        p.request("background.event", resourceId="index", actionId=select_id)
        p.request("background.event", resourceId="index", actionId="open-preferences")
        assert p.calls[-1][0] == "host.settings.open"
        p.request("background.event", resourceId="index", actionId="refresh")
        assert p.calls[-1][0] == "host.tray.set"

        # Cancel deletion, then confirm deletion
        del_action = wire.action(edited, "Delete Progress", "Release Sprint")
        confirm_response["response"] = 0
        assert p.act("s-view", del_action)["mode"] == "unchanged"
        confirm_response["response"] = 1
        after_del = p.act("s-view", del_action)
        assert "Release Sprint" not in wire.titles(after_del)

        p.request("background.event", resourceId="index", actionId="hide")
        assert p.calls[-1][0] == "host.background.release"

    # Restart process and verify deletion tombstone & fallback persisted
    with wire.Process("year-in-progress", data, "", effects=effects) as p:
        reopened = p.open("s-reopen", "x-in-progress")
        assert "Release Sprint" not in wire.titles(reopened)
        cmd_after = p.open("s-cmd3", "year-in-progress")
        assert cmd_after["message"].startswith("Year ")


def test_link_cleaner(data):
    state = {"clip": "", "sel": "", "sel_err": False}

    def read_clip(_):
        return state["clip"]

    def read_sel(_):
        if state["sel_err"]:
            return None
        return state["sel"]

    effects = {
        "host.clipboard.read": read_clip,
        "host.clipboard.write": lambda _: {"ok": True},
        "host.selection.read": read_sel,
        "host.window.visibility": lambda _: {"ok": True},
    }

    with wire.Process("link-cleaner", data, "", effects=effects) as p:
        state["clip"] = "Look at https://www.google.com/search?q=rust&oq=rust&ie=UTF-8 and https://www.youtube.com/watch?v=abc123&si=track"
        r1 = p.open("c1", "clean-clipboard-text")
        assert r1["mode"] == "no-view" and r1["message"] == "Tracking parameters removed"
        assert p.calls[-1] == (
            "host.clipboard.write",
            {"text": "Look at https://www.google.com/search?q=rust&ie=UTF-8 and https://www.youtube.com/watch?v=abc123"},
        )

        # Exit after cleaning preference
        state["clip"] = "https://open.spotify.com/track/42?si=xyz&t=15"
        r2 = p.open("c2", "clean-clipboard-text", preferences={"exitAfterCleaning": True})
        assert r2["mode"] == "no-view"
        assert p.calls[-2] == ("host.clipboard.write", {"text": "https://open.spotify.com/track/42?t=15"})
        assert p.calls[-1] == ("host.window.visibility", {"visible": False})

        # No URL found does not write clipboard
        calls_before = len(p.calls)
        state["clip"] = "plain text only"
        r3 = p.open("c3", "clean-clipboard-text")
        assert r3["message"] == "No URL found"
        assert len(p.calls) == calls_before + 1  # only clipboard.read

        # Empty clipboard
        state["clip"] = ""
        r4 = p.open("c4", "clean-clipboard-text")
        assert r4["message"] == "Failed to get clipboard text"

        # Selected text
        state["sel"] = "https://www.instagram.com/reel/xyz/?igsh=track https://example.com/item?utm_medium=social"
        r5 = p.open("s1", "clean-selected-text")
        assert r5["message"] == "Tracking parameters removed"
        assert p.calls[-1] == (
            "host.clipboard.write",
            {"text": "https://www.instagram.com/reel/xyz/ https://example.com/item"},
        )

        # Failed selection
        state["sel_err"] = True
        r6 = p.open("s2", "clean-selected-text")
        assert r6["message"] == "Failed to get selected text"


def test_kaomoji_search(data):
    bear_text = "(￣(エ)￣)"
    effects = {
        "host.clipboard.write": lambda _: {"ok": True},
        "host.clipboard.pasteText": lambda _: {"ok": True},
        "host.settings.open": lambda _: {"ok": True},
    }
    with wire.Process("kaomoji-search", data, "", effects=effects) as p:
        view = p.open("k1", "index", preferences={"displayMode": "list", "primaryAction": "paste-to-active-app"})
        assert view["root"]["type"] == "List"
        section_titles = [c["props"]["title"] for c in view["root"]["children"] if c["type"] == "List.Section"]
        assert section_titles[-1] == "UNASSIGNED"

        # Search for bear
        bears = p.search("k1", "bear")
        assert any(r["title"] == bear_text for r in wire.rows(bears))

        # Primary action is Paste in Active App
        bear_row = next(r for r in wire.rows(bears) if r["title"] == bear_text)
        first_action = next(a for a in bears["actions"] if a["id"] == bear_row["actionIds"][0])
        assert first_action["title"] == "Paste in Active App"
        bears = p.act("k1", first_action["id"])
        assert p.calls[-1] == ("host.clipboard.pasteText", {"text": bear_text})

        # Pin to favorites and verify Pinned Favorites vs Frequently Used deduplication
        p.act("k1", wire.action(bears, "Pin to Favorites", bear_text))
        cleared = p.search("k1", "")
        sections = {c["props"]["title"]: c["children"] for c in cleared["root"]["children"] if c["type"] == "List.Section"}
        assert "Pinned Favorites" in sections
        assert any(item["props"]["title"] == bear_text for item in sections["Pinned Favorites"])
        if "Frequently Used" in sections:
            assert not any(item["props"]["title"] == bear_text for item in sections["Frequently Used"])

        # Pagination load-more
        more = p.call("k1", "load-more")
        assert len(wire.rows(more)) > len(wire.rows(cleared))

        # Grid mode + copy-to-clipboard primary
        grid = p.open("k2", "index", preferences={"displayMode": "grid", "primaryAction": "copy-to-clipboard"})
        assert grid["root"]["type"] == "Grid"
        first_grid = wire.rows(grid)[0]
        assert first_grid["content"]["source"]["dark"].startswith("data:image/svg+xml;base64,")
        grid = p.act("k2", first_grid["actionIds"][0])
        assert p.calls[-1][0] == "host.clipboard.write"

        # Open preferences
        p.act("k2", wire.action(grid, "Open Extension Preferences", first_grid["title"]))
        assert p.calls[-1][0] == "host.settings.open"

    # Restart and verify favorites persisted
    with wire.Process("kaomoji-search", data, "", effects=effects) as p:
        reopened = p.open("k3", "index")
        sections = {c["props"]["title"]: c["children"] for c in reopened["root"]["children"] if c["type"] == "List.Section"}
        assert "Pinned Favorites" in sections


@contextmanager
def tldr_fixture_server():
    import io
    import zipfile

    requests = []
    mode = {"value": "ok"}
    pages = {
        "common/tar.md": "# tar\n\n> Archiving utility.\n> More information: <https://www.gnu.org/software/tar/>.\n\n- Create an archive from files:\n\n`tar cf {{target.tar}} {{file1}} {{file2}}`\n",
        "osx/tar.md": "# tar\n\n> BSD tar on macOS.\n\n- Extract archive:\n\n`tar xf {{archive.tar}}`\n",
        "linux/ls.md": "# ls\n\n> List directory contents.\n\n- List all files:\n\n`ls -la`\n",
        "common/../../escape.md": "# escape\n\n`echo escape`\n",
        "../evil.md": "# evil\n\n`echo evil`\n",
        "common/nested/sub.md": "# nested\n\n`echo nested`\n",
        "dos/dir.md": "# dir\n\n`dir`\n",
    }

    def build_zip(entries, *, compress=zipfile.ZIP_DEFLATED, dirs=()):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", compression=compress) as zf:
            for d in dirs:
                zf.writestr(d, "")
            for name, content in entries:
                zf.writestr(name, content)
        return buf.getvalue()

    valid_en_zip = build_zip(
        [(k, v.encode("utf-8")) for k, v in pages.items()] + [("LICENSE.md", b"MIT\n")],
        dirs=("common/", "osx/", "linux/"),
    )
    traversal_only_zip = build_zip([
        ("common/../../escape.md", b"# escape\n"),
        ("../evil.md", b"# evil\n"),
        ("common/nested/sub.md", b"# nested\n"),
        ("LICENSE.md", b"MIT\n"),
    ])
    oversize_expanded_zip = build_zip([
        ("common/huge.md", b"a" * (600 * 1024)),
    ])
    oversize_records_zip = build_zip(
        [(f"common/r{i}.md", b"") for i in range(25_001)],
        compress=zipfile.ZIP_STORED,
    )

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def send_bytes(self, status, content_type, body):
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            requests.append(self.path)
            current = mode["value"]
            if self.path == "/tldr-pages/tldr/releases/latest/download/tldr-pages.en.zip":
                if current == "ok":
                    self.send_response(302)
                    self.send_header("Location", "/tldr-pages/tldr/releases/download/v2.3/tldr-pages.en.zip")
                    self.end_headers()
                elif current == "bad_redirect":
                    self.send_response(302)
                    self.send_header("Location", "https://evil.example/tldr-pages.en.zip")
                    self.end_headers()
                elif current == "invalid_archive":
                    self.send_bytes(200, "application/zip", b"not-a-valid-zip")
                elif current == "traversal_only":
                    self.send_bytes(200, "application/zip", traversal_only_zip)
                elif current == "oversize_compressed":
                    self.send_response(200)
                    self.send_header("Content-Type", "application/zip")
                    self.send_header("Content-Length", str(16 * 1024 * 1024 + 1))
                    self.end_headers()
                elif current == "oversize_expanded":
                    self.send_bytes(200, "application/zip", oversize_expanded_zip)
                elif current == "oversize_records":
                    self.send_bytes(200, "application/zip", oversize_records_zip)
                else:
                    self.send_response(500)
                    self.end_headers()
            elif self.path == "/tldr-pages/tldr/releases/download/v2.3/tldr-pages.en.zip":
                self.send_response(302)
                self.send_header("Location", "/cdn/tldr-pages.en.zip")
                self.end_headers()
            elif self.path == "/cdn/tldr-pages.en.zip":
                self.send_bytes(200, "application/zip", valid_en_zip)
            else:
                self.send_response(404)
                self.end_headers()

    srv = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = Thread(target=srv.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{srv.server_port}", requests, mode
    finally:
        srv.shutdown()
        srv.server_close()
        thread.join(timeout=5)


def test_tldr(data):
    effects = {"host.clipboard.write": lambda _: {"ok": True}}
    with tldr_fixture_server() as (origin, requests, mode):
        with wire.Process("tldr", data, "", effects=effects, TEZBAR_TLDR_FIXTURE_ORIGIN=origin) as p:
            view = p.open("t1", "search", preferences={"language": "en", "platform": "osx"})
            assert wire.titles(view) == ["ls", "tar"]
            tar_row = next(r for r in wire.rows(view) if r["title"] == "tar")
            assert tar_row["subtitle"] == "osx"
            assert tar_row["accessories"] == [{"text": "2 platforms"}]
            assert requests == [
                "/tldr-pages/tldr/releases/latest/download/tldr-pages.en.zip",
                "/tldr-pages/tldr/releases/download/v2.3/tldr-pages.en.zip",
                "/cdn/tldr-pages.en.zip",
            ]

            # Platform filter dropdown
            linux_only = p.act("t1", wire.dropdown(view), value="linux")
            assert wire.titles(linux_only) == ["ls"]
            all_plat = p.act("t1", wire.dropdown(linux_only), value="all")
            assert wire.titles(all_plat) == ["ls", "tar"]

            # Search by content keyword
            found = p.search("t1", "Archiving")
            assert wire.titles(found) == ["tar"]
            assert wire.rows(found)[0]["subtitle"] == "common"

            # Open Detail view & verify actions
            found = p.search("t1", "tar")
            detail = p.act("t1", wire.action(found, "View Page", "tar"))
            assert detail["root"]["type"] == "Detail"
            assert "BSD tar on macOS" in detail["root"]["props"]["markdown"]

            # Switch platform inside Detail
            switched = p.act("t1", wire.action(detail, "Switch Platform: common"))
            assert "Archiving utility" in switched["root"]["props"]["markdown"]

            p.act("t1", wire.action(switched, "Copy First Example"))
            assert p.calls[-1] == ("host.clipboard.write", {"text": "tar cf <placeholder> <placeholder> <placeholder>"})

            # Back restores filtered List
            restored = p.act("t1", switched["root"]["props"]["backActionId"])
            assert restored["root"]["type"] == "List"
            assert wire.titles(restored) == ["tar"]

            # Clear search before testing failed refresh cache retention
            full = p.search("t1", "")
            assert wire.titles(full) == ["ls", "tar"]

            # Failed refreshes must retain last good cache and show failure toast
            cur = full
            for bad_mode in (
                "bad_redirect",
                "invalid_archive",
                "traversal_only",
                "oversize_compressed",
                "oversize_expanded",
                "oversize_records",
            ):
                mode["value"] = bad_mode
                cur = p.act("t1", wire.action(cur, "Update Cache", "tar"))
                assert wire.titles(cur) == ["ls", "tar"], bad_mode
                assert any(e.get("style") == "failure" for e in cur.get("effects", [])), bad_mode

            # Clear cache & Update cache
            mode["value"] = "ok"
            cleared = p.act("t1", wire.action(cur, "Clear Cache", "tar"))
            assert wire.titles(cleared) == []
            assert cleared["root"]["children"][0]["type"] == "List.EmptyView"

            updated = p.act("t1", wire.action(cleared, "Update Cache"))
            assert wire.titles(updated) == ["ls", "tar"]

        # Reopen in fresh process -> must hit cache without network requests!
        req_count_before = len(requests)
        with wire.Process("tldr", data, "", effects=effects, TEZBAR_TLDR_FIXTURE_ORIGIN=origin) as p:
            cached = p.open("t2", "search", preferences={"language": "en", "platform": "osx"})
            assert wire.titles(cached) == ["ls", "tar"]
            assert len(requests) == req_count_before

        # Cold startup with invalid archive must return empty view + failure toast without hanging
        mode["value"] = "invalid_archive"
        with wire.Process("tldr", data / "cold-fail", "", effects=effects, TEZBAR_TLDR_FIXTURE_ORIGIN=origin) as p:
            cold_fail = p.open("t-fail", "search", preferences={"language": "en", "platform": "osx"})
            assert cold_fail["root"]["children"][0]["type"] == "List.EmptyView"
            assert any(e.get("style") == "failure" for e in cold_fail.get("effects", []))

        # Non-loopback fixture origin must be rejected
        with wire.Process("tldr", data / "bad", "", effects=effects, TEZBAR_TLDR_FIXTURE_ORIGIN="http://192.0.2.1:8080") as p:
            bad_view = p.open("t3", "search", preferences={"language": "es", "platform": "common"})
            assert any("numeric loopback" in e.get("message", "") for e in bad_view.get("effects", []))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bins", type=Path, default=ROOT / "target/debug")
    tests = {
        "year-in-progress": test_year_in_progress,
        "link-cleaner": test_link_cleaner,
        "kaomoji-search": test_kaomoji_search,
        "tldr": test_tldr,
    }
    parser.add_argument("--port", action="append", choices=tests, help="Run only the named port; repeat for a batch")
    args = parser.parse_args()
    bins = args.bins.resolve()
    wire.BINS = bins

    ports = args.port or list(tests)
    check_pins_and_identities(bins, ports)
    print("Pins & Identities: PASS")

    scratch = ROOT / "target"
    scratch.mkdir(exist_ok=True)
    with TemporaryDirectory(prefix="jsonl-fixtures-", dir=scratch) as tmp:
        tmp_path = Path(tmp)
        for slug in ports:
            tests[slug](tmp_path / slug)
            print(f"{slug} JSONL: PASS")


if __name__ == "__main__":
    main()
