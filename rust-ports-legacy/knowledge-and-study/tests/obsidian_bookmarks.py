import argparse
import csv
from hashlib import sha256
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


def verify(wire, work, binary):
    vault = work / "Disposable Vault"
    bookmarks = vault / "Bookmarks"
    bookmarks.mkdir(parents=True)
    outside = work / "outside"
    outside.mkdir()
    (bookmarks / "escape").symlink_to(outside, target_is_directory=True)
    copied = []
    opened = []

    def effect(value, results):
        def run(params):
            results.append(params[value])
            return {"ok": True}
        return run

    effects = {
        "host.clipboard.write": effect("text", copied),
        "host.shell.open": effect("target", opened),
    }
    prefs = {"vaultPath": str(vault), "requiredTags": "bookmark"}
    url = "https://example.org/fixture"
    inputs = dict(url=url, title="Fixture bookmark", tags="reading", notes="Fixture notes")
    with wire.Process(binary, work / "runtime", effects=effects, TEZBAR_READING_FIXTURE_TAB=url, TEZBAR_BOOKMARK_FIXTURE_PAGE="Fixture captured page") as worker:
        form = worker.open("save", "save-bookmark", preferences=prefs)
        assert wire.fields(form)["url"]["value"] == url
        assert wire.fields(form)["title"]["value"] == "Fixture browser title"
        capture = wire.action(form, "Capture Page Text")
        invalid = worker.act("save", capture, **dict(inputs, url="https://example.org/another-tab"))
        assert invalid["effects"][0]["style"] == "failure"
        form = worker.act("save", wire.action(invalid, "Capture Page Text"), **inputs)
        assert wire.fields(form)["notes"]["value"] == "Fixture notes\n\nFixture captured page"
        assert list(bookmarks.iterdir()) == [bookmarks / "escape"]
        action = wire.action(form, "Save and Copy Link")
        assert next(a for a in form["actions"] if a["id"] == action)["kind"] == "submit-form"
        saved = worker.act("save", action, **inputs)
        assert saved["effects"][0]["kind"] == "toast" and saved["effects"][0]["style"] == "success"
        assert copied == [url]
        note, = bookmarks.glob("*.md")
        original = note.read_text()
        assert "Fixture notes" in original and "bookmark" in original and "reading" in original
        worker.act("save", action, error="expired", **dict(inputs, title="Replay"))
        assert list(bookmarks.glob("*.md")) == [note]
        duplicate = worker.act("save", wire.action(saved, "Save Bookmark"), **dict(inputs, title="Different title"))
        assert "already bookmarked" in duplicate["effects"][0]["title"]
        unsafe = worker.open("unsafe", "save-bookmark", preferences=dict(prefs, saveSubfolder="Bookmarks/escape"))
        result = worker.act("unsafe", wire.action(unsafe, "Save Bookmark"),
                            **dict(inputs, url="https://example.org/escape"))
        assert result["effects"][0]["style"] == "failure" and not list(outside.iterdir())

        view = worker.open("search", "search-bookmarks", preferences=prefs)
        assert wire.titles(view) == ["Fixture bookmark"]
        assert wire.titles(worker.search("search", "#missing")) == []
        view = worker.search("search", "#reading fixture")
        worker.act("search", wire.action(view, "Open Obsidian", "Fixture bookmark"))
        assert opened[-1].startswith("obsidian://open?path=") and "Fixture%20bookmark.md" in opened[-1]
        form = worker.act("search", wire.action(view, "Edit Bookmark", "Fixture bookmark"))
        update = wire.action(form, "Update Bookmark")
        assert wire.fields(form)["notes"]["value"].strip() == "Fixture notes"
        note.write_text(original.replace("read: false", "read: true").replace("---\n#", "custom: keep\n---\n#"))
        stale = worker.act("search", update, **dict(inputs, title="Should not replace"))
        assert "changed since" in stale["effects"][0]["title"]
        view = worker.act("search", wire.action(stale, "Back to Search"))
        form = worker.act("search", wire.action(view, "Edit Bookmark", "Fixture bookmark"))
        replacement = note.with_suffix(".replacement")
        original_inode = note.stat().st_ino
        same_bytes = note.read_bytes()
        replacement.write_bytes(same_bytes)
        replacement.replace(note)
        replacement_inode = note.stat().st_ino
        assert replacement_inode != original_inode
        stale = worker.act("search", wire.action(form, "Update Bookmark"), **inputs)
        assert "changed since" in stale["effects"][0]["title"]
        assert note.read_bytes() == same_bytes and note.stat().st_ino == replacement_inode
        view = worker.act("search", wire.action(stale, "Back to Search"))
        form = worker.act("search", wire.action(view, "Edit Bookmark", "Fixture bookmark"))
        view = worker.act("search", wire.action(form, "Update Bookmark"), **dict(inputs, title="Renamed fixture"))
        assert wire.titles(view) == ["Renamed fixture"]
        updated = note.read_text()
        assert "read: true" in updated and "custom: keep" in updated and "Renamed fixture" in updated

        new_file = bookmarks / "External.md"
        new_file.write_text(updated.replace("Renamed fixture", "External fixture"))
        cleared = worker.open("cache", "clear-cache")
        assert cleared["mode"] == "no-view" and cleared["effects"][0]["kind"] == "toast"
        view = worker.search("search", "fixture")
        assert "External fixture" in wire.titles(view)
        view = worker.act("search", "filter", value="folder:Bookmarks")
        assert wire.titles(view) == ["External fixture", "Renamed fixture"]
        view = worker.act("search", "filter", value="last7d")
        assert wire.titles(view) == ["External fixture", "Renamed fixture"]
        view = worker.act("search", "filter", value="tag:reading")
        view = worker.act("search", wire.action(view, "Add to Favorites", "Renamed fixture"))
        assert wire.titles(view)[0] == "Renamed fixture"
        assert "favorite: 1" in note.read_text()
        view = worker.act("search", wire.action(view, "Mark Unread", "Renamed fixture"))
        assert "read: false" in note.read_text() and "custom: keep" in note.read_text()
        inspector = worker.act("search", wire.action(view, "Inspect Vault"))
        assert "Disposable Vault" in inspector["root"]["props"]["markdown"]
        view = worker.act("search", wire.action(inspector, "Back to Search"))
        prompt = worker.act("search", wire.action(view, "Delete Bookmark", "Renamed fixture"))
        confirm = wire.action(prompt, "Confirm Delete Bookmark")
        view = worker.act("search", wire.action(prompt, "Cancel"))
        assert note.exists()
        worker.act("search", confirm, error="Unknown bookmark action")
        prompt = worker.act("search", wire.action(view, "Delete Bookmark", "Renamed fixture"))
        note.write_text(note.read_text() + "\nExternal change\n")
        stale = worker.act("search", wire.action(prompt, "Confirm Delete Bookmark"))
        assert stale["effects"][0]["style"] == "failure" and note.exists()
        prompt = worker.act("search", wire.action(stale, "Delete Bookmark", "Renamed fixture"))
        content = note.read_bytes()
        original_inode = note.stat().st_ino
        replacement.write_bytes(content)
        replacement.replace(note)
        replacement_inode = note.stat().st_ino
        assert original_inode != replacement_inode
        stale = worker.act("search", wire.action(prompt, "Confirm Delete Bookmark"))
        assert "changed since" in stale["effects"][0]["title"]
        assert note.read_bytes() == content and note.stat().st_ino == replacement_inode
        assert not (vault / ".trash").exists()
        prompt = worker.act("search", wire.action(stale, "Delete Bookmark", "Renamed fixture"))
        confirm = wire.action(prompt, "Confirm Delete Bookmark")
        content = note.read_text()
        result = worker.act("search", confirm)
        assert result["effects"][0]["style"] == "success" and not note.exists()
        trashed, = (vault / ".trash").glob("*.md")
        assert trashed.read_text() == content
        assert trashed.stat().st_ino == replacement_inode and trashed.stat().st_nlink == 1
        assert not list(bookmarks.glob(".tezbar-bookmark-stage-*"))
        worker.act("search", confirm, error="Unknown bookmark action")
    return ["three ordinary commands", "fixture tab prefill, save, copy and Obsidian URI",
            "single-use submit, duplicate and symlink refusal", "tag search and cache invalidation",
            "stale edit rejection and preservation of filename, read state and custom frontmatter",
            "explicit current-tab text capture without a write", "folder, tag and date filters",
            "vault inspector, favorite and unread actions", "delete confirmation, cancellation, staleness, trash and replay",
            "same-byte inode replacement rejected by edit and confirmed trash",
            "successful trash preserves the selected inode and leaves no staging directory"]


def main():
    import wire

    parser = argparse.ArgumentParser(description="Verify the Obsidian Bookmarks row 322 fixture")
    parser.add_argument("binary", type=Path)
    parser.add_argument("receipt", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve()
    source = wire.ROOT / "obsidian-bookmarks"
    pin = json.loads((source / "source-pin.json").read_bytes())
    queue = wire.ROOT.parents[1] / "rust-ports-wave1" / "queue.csv"
    with queue.open(encoding="utf-8", newline="") as stream:
        row = next(row for row in csv.DictReader(stream) if row["position"] == "322")
    for key in ("storeId", "storeUrl", "sourceCommit"):
        assert pin[key] == row[key], key
    manifest = wire.manifest("obsidian-bookmarks")
    reference = (source / "reference/package.json").read_bytes()
    assert sha256(reference).hexdigest() == pin["sourceManifestSha256"]
    assert sha256((source / manifest["icon"]).read_bytes()).hexdigest() == pin["iconSha256"]
    assert b"MIT License" in (source / "licenses/RAYCAST-LICENSE").read_bytes()
    assert manifest["id"] == pin["nativeId"]
    assert manifest["replaces"] == ["raycast.obsidian-bookmarks", pin["storeId"]]
    for current in (json.loads(reference), manifest):
        assert {cmd["name"]: cmd["mode"] for cmd in current["commands"]} == pin["ordinaryModes"]
        assert len(current["commands"]) == len(pin["ordinaryModes"])
    assert subprocess.check_output(["/usr/bin/lipo", "-archs", binary], text=True).strip() == "arm64"
    info = json.loads(subprocess.check_output([binary, "--protocol-info"], timeout=10))
    assert (info["id"], info["version"], info["protocol"], set(info["commands"])) == (
        manifest["id"], manifest["version"], 1, set(pin["ordinaryModes"]))
    with TemporaryDirectory(prefix="tezbar-obsidian-322-") as disposable:
        checks = verify(wire, Path(disposable), binary)
    receipt = {
        "status": "passed",
        "architecture": "arm64",
        "variant": "fixture",
        "row": 322,
        "binarySha256": sha256(binary.read_bytes()).hexdigest(),
        "cargoLockSha256": sha256((wire.ROOT / "Cargo.lock").read_bytes()).hexdigest(),
        "checks": ["Store and source pins, manifest commands and modes, icon and license", *checks],
    }
    args.receipt.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    print("Obsidian Bookmarks row 322 fixture passed")


if __name__ == "__main__":
    main()

