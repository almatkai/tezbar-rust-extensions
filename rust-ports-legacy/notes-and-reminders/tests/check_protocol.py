"""Drive the real quick-notes executable with synthetic beta.24 host replies, mocked effects, and disposable profiles."""
import argparse
import csv
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
HARNESS = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"


def load_wire(bins):
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = bins
    return wire


def verify_pins(bins):
    pins = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as f:
        queue_rows = {row["storeId"]: row for row in csv.DictReader(f)}
    pq_entries = {
        e["storeId"]: e
        for e in json.loads(
            (REPO / "docs/rust-ports-store/PORTING-QUEUE.json").read_text(encoding="utf-8")
        )["entries"]
    }
    suffix = ".exe" if os.name == "nt" else ""
    assert list(pins["sources"].keys()) == ["quick-notes"], pins["sources"].keys()
    pin = pins["sources"]["quick-notes"]
    slug = "quick-notes"
    manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
    upstream_bytes = (ROOT / "upstream" / slug / "package.json").read_bytes()
    upstream = json.loads(upstream_bytes)
    assert hashlib.sha256(upstream_bytes).hexdigest() == pin["sourceManifestSha256"]
    assert manifest["schemaVersion"] == 3 and manifest["protocolVersion"] == 1
    assert manifest["runtime"] == "rust" and manifest["execution"] == "process"
    assert manifest["id"] == pin["nativeId"] == "com.tezbar.native.quick-notes"
    assert manifest["slug"] == slug
    assert pin["storeId"] in manifest["replaces"]
    assert (ROOT / slug / manifest["icon"]).is_file()
    assert (ROOT / slug / "NOTICE").is_file()
    assert (ROOT / slug / "licenses/RAYCAST-LICENSE").is_file()
    assert (ROOT / slug / "licenses/UPSTREAM-LICENSE").is_file()
    assert [(c["name"], c["mode"]) for c in manifest["commands"]] == [
        (c["name"], c["mode"]) for c in upstream["commands"]
    ]
    assert [p["name"] for p in manifest.get("preferences", [])] == [
        p["name"] for p in upstream.get("preferences", [])
    ]
    assert all(
        c["runtime"] == "rust"
        and c["launcher"]["id"] == f"extcmd:raycast.{slug}:{c['name']}"
        for c in manifest["commands"]
    )
    pq = pq_entries[pin["storeId"]]
    assert pq["storeUrl"] == pin["storeUrl"]
    assert pq["sourceCommit"] == pin["sourceCommit"]
    assert pq["sourcePath"] == pin["sourcePath"]
    qr = queue_rows[pin["storeId"]]
    assert int(qr["position"]) == pin["queuePosition"]
    assert qr["storeUrl"] == pin["storeUrl"]
    assert qr["sourceCommit"] == pin["sourceCommit"]
    for rel, expected_sha in pin["inspectedFiles"].items():
        assert hashlib.sha256((ROOT / "upstream" / slug / rel).read_bytes()).hexdigest() == expected_sha

    exe = bins / f"{slug}{suffix}"
    assert exe.is_file(), f"Missing binary {exe}"
    info = json.loads(subprocess.check_output([str(exe), "--protocol-info"], text=True, timeout=15))
    assert info["id"] == manifest["id"]
    assert info["version"] == manifest["version"]
    assert info["protocol"] == 1
    assert set(info["commands"]) == set(pin["commands"].keys())
    self_test = subprocess.run([str(exe), "--self-test"], capture_output=True, text=True, timeout=15)
    assert self_test.returncode == 0, self_test.stderr
    return [slug]


def find_nodes(node, kind):
    if node.get("type") == kind:
        yield node
    for child in node.get("children", []):
        yield from find_nodes(child, kind)


def check_quick_notes(wire, temp):
    data = temp / "qn-data"
    autosave = temp / "qn-autosave"
    export_dir = temp / "qn-export"
    import_dir = temp / "qn-import"
    for d in (autosave, export_dir, import_dir):
        d.mkdir(parents=True)

    # Plant unrelated markdown in export_dir to verify non-overwriting export preservation.
    unrelated_export = export_dir / "sprint-plan.md"
    unrelated_export.write_text("# Unrelated Export\n\nKeep intact\n", encoding="utf-8")

    prefs = {"fileLocation": str(autosave)}
    confirm_response = 0

    def confirm(_params):
        return {"response": confirm_response}

    effects = {
        "host.clipboard.write": lambda _: {"ok": True},
        "host.shell.open": lambda _: {"ok": True},
        "host.dialog.confirm": confirm,
    }

    with wire.Process("quick-notes", data, "", effects=effects) as proc:
        # 1. Create note via command arguments -> form -> submit
        form = proc.open(
            "create",
            "create",
            preferences=prefs,
            arguments={"title": "Sprint Plan", "note": "Initial body"},
        )
        assert form["root"]["type"] == "Form"
        assert wire.fields(form)["title"]["defaultValue"] == "Sprint Plan"
        res = proc.act(
            "create",
            wire.action(form, "Save Note"),
            title="Sprint Plan",
            icon="Book",
            note="# Sprint Plan\n\nShip beta.24 ports",
            tags=[],
        )
        assert res["mode"] == "no-view" and "Note Saved" in res["message"]
        assert (autosave / "sprint-plan.md").is_file()

        # 2. Manage tags: create tag, edit tag (verifies edit-tag state borrow fix)
        tags_view = proc.open("tags", "manage-tags", preferences=prefs)
        assert not any(a["title"] == "Delete All Tags" for a in tags_view["actions"])
        tag_form = proc.act("tags", wire.action(tags_view, "Create Tag"))
        tags_view = proc.act("tags", wire.action(tag_form, "Create Tag"), name="work", color="sky")
        assert wire.titles(tags_view) == ["work"]
        edit_tag_form = proc.act("tags", wire.action(tags_view, "Edit Tag", "work"))
        assert wire.fields(edit_tag_form)["name"]["defaultValue"] == "work"
        tags_view = proc.act("tags", wire.action(edit_tag_form, "Save Tag"), name="engineering", color="green")
        assert wire.titles(tags_view) == ["engineering"]

        # 3. View notes, apply tag, toggle info panel, copy, open external, verify no bulk disposal
        notes_view = proc.open("idx", "index", preferences=prefs)
        assert wire.titles(notes_view) == ["Sprint Plan"]
        assert not any(a["title"] == "Delete All Notes" for a in notes_view["actions"])
        notes_view = proc.act("idx", wire.action(notes_view, "Apply Tag: engineering", "Sprint Plan"))
        notes_view = proc.act("idx", wire.action(notes_view, "Toggle Info Panel", "Sprint Plan"))
        item = next(n for n in find_nodes(notes_view["root"], "List.Item") if n["props"]["title"] == "Sprint Plan")
        meta = item["children"][0]["children"][0]["children"]
        assert any(m["props"].get("title") == "Word Count" for m in meta)
        proc.act("idx", wire.action(notes_view, "Copy Note", "Sprint Plan"))
        assert proc.calls[-1] == ("host.clipboard.write", {"text": "# Sprint Plan\n\nShip beta.24 ports"})
        proc.act("idx", wire.action(notes_view, "Open Note Externally", "Sprint Plan"))
        assert proc.calls[-1][0] == "host.shell.open"
        assert proc.calls[-1][1]["target"].endswith("sprint-plan.md")

        # 4. Search command with arguments + live search
        search_view = proc.open(
            "srch",
            "search",
            preferences=prefs,
            arguments={"text": "beta.24", "tag": "engineering"},
        )
        assert wire.titles(search_view) == ["Sprint Plan"]
        assert not wire.titles(proc.search("srch", "nonexistent"))

        # 5. Non-overwriting export preserves unrelated Markdown and uses deterministic unique filename
        exp_form = proc.open("exp", "export", preferences=prefs)
        export_action = wire.action(exp_form, "Export Notes")
        exp_res = proc.act("exp", export_action, folders=[str(export_dir)], folderPath="")
        proc.act("exp", export_action, folders=[str(export_dir)], error="no longer available")
        assert exp_res["mode"] == "no-view" and "Exported 1 note(s)" in exp_res["message"]
        assert unrelated_export.read_text(encoding="utf-8") == "# Unrelated Export\n\nKeep intact\n"
        exported_candidates = [p for p in export_dir.glob("sprint-plan-*.md")]
        assert len(exported_candidates) == 1
        exported_md = exported_candidates[0].read_text(encoding="utf-8")
        assert 'title: "Sprint Plan"' in exported_md and '"engineering"' in exported_md

        # A post-claim failure returns a fresh action. The original remains unusable.
        if os.name != "nt":
            blocked_dir = temp / "blocked-export"
            blocked_dir.mkdir()
            blocker = blocked_dir / "sprint-plan.md"
            blocker.symlink_to(unrelated_export)
            retry_form = proc.open("exp-retry", "export", preferences=prefs)
            stale_action = wire.action(retry_form, "Export Notes")
            failed_form = proc.act("exp-retry", stale_action, folders=[str(blocked_dir)])
            assert "symlink" in failed_form["message"].lower()
            assert wire.fields(failed_form)["folderPath"]["defaultValue"] == str(blocked_dir)
            fresh_action = wire.action(failed_form, "Export Notes")
            assert stale_action != fresh_action
            blocker.unlink()
            proc.act("exp-retry", stale_action, folders=[str(blocked_dir)], error="no longer available")
            assert list(blocked_dir.iterdir()) == []
            assert proc.act("exp-retry", fresh_action, folders=[str(blocked_dir)])["mode"] == "no-view"
            assert [p.name for p in blocked_dir.iterdir()] == ["sprint-plan.md"]

        # 6. Import markdown files: reports real counts, skips non-md, rejects symlinked file
        md_file = import_dir / "Imported Idea.md"
        md_file.write_text(
            "---\ntitle: \"Imported Idea\"\ntags:\n  - idea\n---\n\n# Imported Idea\n\nKeep it simple\n",
            encoding="utf-8",
        )
        txt_file = import_dir / "ignore.txt"
        txt_file.write_text("skip", encoding="utf-8")
        bad_paths = [str(md_file), str(txt_file)]
        if hasattr(os, "symlink"):
            secret = temp / "outside-secret.md"
            secret.write_text("# Secret\n", encoding="utf-8")
            link_md = import_dir / "link.md"
            os.symlink(secret, link_md)
            bad_paths.append(str(link_md))
        imp_form = proc.open("imp", "import-notes", preferences=prefs)
        imp_res = proc.act("imp", wire.action(imp_form, "Import Notes"), files=bad_paths, filePaths="")
        assert imp_res["mode"] == "no-view"
        if hasattr(os, "symlink"):
            assert imp_res["message"] == "1 Note Imported (1 skipped, 1 failed)"
        else:
            assert imp_res["message"] == "1 Note Imported (1 skipped, 0 failed)"

        # 7. Manual sync: safe read-only import for unmanaged file preserves it untouched on disk,
        # preserves custom frontmatter and indented code blocks, and edited copy stays protected.
        unmanaged = autosave / "external-sync.md"
        unmanaged_body = (
            "---\ntitle: \"External Sync\"\ntags: [\"synced\"]\nauthor: alice\n---\n\n"
            "    fn synced_code() {}\n"
        )
        unmanaged.write_text(unmanaged_body, encoding="utf-8")
        sync_res = proc.open("sync", "sync", preferences=prefs)
        assert sync_res["mode"] == "no-view" and sync_res["message"] == "Notes Synced (2 updated, 1 imported)"
        assert unmanaged.is_file() and unmanaged.read_text(encoding="utf-8") == unmanaged_body

        # 7b. Explicit draft workflow: Save as Draft -> appears in Drafts section -> publish later
        draft_form = proc.open("dft", "create", preferences=prefs)
        dft_res = proc.act(
            "dft",
            wire.action(draft_form, "Save as Draft"),
            title="WIP Note",
            icon="Document",
            note="Draft body",
            tags=[],
        )
        assert dft_res["mode"] == "no-view" and dft_res["message"] == "Draft Saved"
        drafts_view = proc.open("idx-dft", "index", preferences=prefs)
        assert any(
            sec["props"].get("title") == "Drafts"
            for sec in find_nodes(drafts_view["root"], "List.Section")
        )
        edit_draft = proc.act("idx-dft", wire.action(drafts_view, "Edit Note", "WIP Note"))
        proc.act(
            "idx-dft",
            wire.action(edit_draft, "Save Note"),
            title="WIP Note",
            icon="Document",
            note="Published body",
            tags=[],
        )

        # 8. Edit/rename managed note commits new export before removing old managed file
        notes_view = proc.open("idx-ren", "index", preferences=prefs)
        edit_form = proc.act("idx-ren", wire.action(notes_view, "Edit Note", "Imported Idea"))
        notes_view = proc.act(
            "idx-ren",
            wire.action(edit_form, "Save Note"),
            title="Renamed Idea",
            icon="LightBulb",
            note="# Renamed Idea\n\nUpdated body",
            tags=["idea"],
        )
        assert (autosave / "renamed-idea.md").is_file()
        assert not (autosave / "imported-idea.md").exists()

        # 9. Cancel delete preserves note; confirm delete removes note and managed file
        confirm_response = 0
        assert proc.act("idx-ren", wire.action(notes_view, "Delete Note", "Renamed Idea"))["mode"] == "unchanged"
        assert (autosave / "renamed-idea.md").is_file()
        confirm_response = 1
        notes_view = proc.act("idx-ren", wire.action(notes_view, "Delete Note", "Renamed Idea"))
        assert "Renamed Idea" not in wire.titles(notes_view)
        assert not (autosave / "renamed-idea.md").exists()

        # Deleting a safely read-only imported note leaves unmanaged source untouched on disk
        notes_view = proc.act("idx-ren", wire.action(notes_view, "Delete Note", "External Sync"))
        assert "External Sync" not in wire.titles(notes_view)
        assert unmanaged.is_file() and unmanaged.read_text(encoding="utf-8") == unmanaged_body

        # Delete WIP Note so final restart check has clean expected state
        notes_view = proc.act("idx-ren", wire.action(notes_view, "Delete Note", "WIP Note"))
        assert "WIP Note" not in wire.titles(notes_view)

    # 10. Verify persistence across process restart
    with wire.Process("quick-notes", data, "", effects=effects) as proc2:
        view2 = proc2.open("verify", "index", preferences=prefs)
        assert wire.titles(view2) == ["Sprint Plan"]
        assert "engineering" in wire.titles(proc2.open("t2", "manage-tags", preferences=prefs))

    return (
        "create, edit/rename commit-before-dispose, tags create/edit, info panel, search, "
        "non-overwriting single-use export and fresh action after failure, bounded import counters + symlink rejection, safe readonly sync, "
        "no bulk disposal, cancel/confirm single delete, restart persistence"
    )


def check_large_notes(wire, temp):
    data = temp / "qn-large-data"
    storage = data / "quick-notes" / "storage.json"
    storage.parent.mkdir(parents=True)
    tags = [f"Tag {index:03d} " + "x" * 80 for index in range(30)]
    # Pinned import limits allow these Markdown bodies. The tail is absent from previews.
    body = ("Markdown ?? preview line\n" * 5000) + "\nFull note tail fixture"
    notes = [
        {"id": f"large-{i}", "title": f"Large {i:02d}", "body": body, "tags": tags,
         "createdAtMs": i + 1, "updatedAtMs": i + 1}
        for i in range(32)
    ]
    storage.write_text(json.dumps({
        "notes": notes, "tags": [{"name": t, "color": "sky"} for t in tags],
        "sort": "tags", "showInfoPanel": True,
    }), encoding="utf-8")
    effects = {"host.clipboard.write": lambda _: {"ok": True}}
    with wire.Process("quick-notes", data, "", effects=effects) as proc:
        view = proc.open("large-list", "index")
        rows = list(find_nodes(view["root"], "List.Item"))
        assert 32 <= len(rows) <= 200, len(rows)
        assert len({row["props"]["id"] for row in rows}) == len(rows)
        assert len(json.dumps(view, ensure_ascii=False).encode("utf-8")) < 2 * 1024 * 1024
        assert set(a["id"] for a in view["actions"]) >= {
            action for row in rows for action in row["props"]["actionIds"]
        }
        for row in rows:
            markdown = row["children"][0]["props"]["markdown"]
            assert len(markdown.encode("utf-8")) <= 4096
            assert markdown.endswith("Preview truncated")
            assert "Full note tail fixture" not in markdown
        proc.act("large-list", wire.action(view, "Copy Note", rows[0]["props"]["title"]))
        assert proc.calls[-1] == ("host.clipboard.write", {"text": body})
        search = proc.open("large-search", "search", arguments={"text": "Full note tail fixture", "tag": tags[-1]})
        assert len(set(wire.titles(search))) == 32
    return "Large UTF-8 previews, grouped row and action budgets, full-copy and tail search"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--fixture-desktop", action="store_true")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()

    bins = args.bins.resolve(strict=True)
    wire = load_wire(bins)
    verified_pins = verify_pins(bins)

    tmp_kwargs = {"ignore_cleanup_errors": True} if sys.version_info >= (3, 10) else {}
    with TemporaryDirectory(prefix="quick-notes-jsonl-", **tmp_kwargs) as tmp:
        temp = Path(tmp).resolve()
        results = {
            "pinnedSources": verified_pins,
            "fixtureDesktop": args.fixture_desktop,
            "platform": platform.system(),
            "quick-notes": check_quick_notes(wire, temp),
            "largeNotes": check_large_notes(wire, temp),
        }
    output = json.dumps(results, indent=2)
    if args.report:
        args.report.write_text(output + "\n", encoding="utf-8")
    print(output)


if __name__ == "__main__":
    main()
