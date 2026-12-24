"""Drive real file-manager binary with synthetic beta.24 host replies and disposable fixtures."""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
HARNESS = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"


def load_wire(bins):
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT.parent
    wire.BINS = bins
    return wire


def verify_pins():
    pin = json.loads((ROOT / "source-pin.json").read_text(encoding="utf-8"))
    manifest = json.loads((ROOT / "extension.json").read_text(encoding="utf-8"))
    assert pin["queueRow"] == 145
    assert pin["storeId"] == "e2462187-1c59-4ad9-aa03-e6a9ebb1ab30"
    assert pin["sourceCommit"] == "18750b5bc7fe87eb76991e86f0cda47200daa48f"
    assert pin["nativeId"] == manifest["id"] == "com.tezbar.native.file-manager"
    assert manifest["slug"] == "file-manager"
    assert manifest["schemaVersion"] == 3 and manifest["protocolVersion"] == 1
    assert pin["storeId"] in manifest["replaces"]
    assert [(c["name"], c["mode"]) for c in manifest["commands"]] == [("manage-files", "view")]
    assert manifest["commands"][0]["launcher"]["id"] == "extcmd:raycast.file-manager:manage-files"
    assert (ROOT / "licenses/RAYCAST-LICENSE").is_file()
    assert (ROOT / "licenses/UPSTREAM-LICENSE").is_file()
    assert (ROOT / "NOTICE").is_file()

    upstream_dir = REPO / "rust-ports-wave7/desktop-tools/upstream/file-manager"
    if upstream_dir.is_dir():
        pkg_bytes = (upstream_dir / "package.json").read_bytes()
        assert hashlib.sha256(pkg_bytes).hexdigest() == pin["sourceManifestSha256"]
        for rel, expected_sha in pin["inspectedFiles"].items():
            assert hashlib.sha256((upstream_dir / rel).read_bytes()).hexdigest() == expected_sha
    return pin


def run_protocol_checks(wire, temp, fixture_desktop=False):
    root = temp / "files"
    root.mkdir()
    nested = root / "folder"
    nested.mkdir()
    (nested / "inside.txt").write_text("inner fixture", encoding="utf-8")
    (root / ".ignored").write_text("fixture", encoding="utf-8")
    (root / ".gitignore").write_text("hidden-by-rule.txt\n", encoding="utf-8")
    (root / "hidden-by-rule.txt").write_text("fixture", encoding="utf-8")
    (root / "file10.txt").write_text("preserve me", encoding="utf-8")
    (root / "file2.txt").write_text("rename me", encoding="utf-8")
    (root / "preclick.txt").write_text("before click original", encoding="utf-8")
    (root / "formswap.txt").write_text("before form submit", encoding="utf-8")
    (root / "pickerswap.txt").write_text("before picker select", encoding="utf-8")
    (root / "replacement.txt").write_text("old", encoding="utf-8")
    (root / "delconfirm.txt").write_text("old-del", encoding="utf-8")
    (root / "pic.png").write_bytes(b"PNG-FIXTURE")

    fixture_trash = temp / "fixture-trash"
    fixture_trash.mkdir()

    replace_hook = None
    response = 0

    def confirm(params):
        nonlocal replace_hook
        assert params["buttons"][0] == "Cancel"
        if replace_hook is not None:
            hook = replace_hook
            replace_hook = None
            hook()
        return {"response": response}

    fixture_app = {"name": "Fixture App", "path": str(root / "Fixture.app")}
    extra_env = {}
    if fixture_desktop:
        extra_env["TEZBAR_FILE_MANAGER_FIXTURE_TRASH"] = str(fixture_trash)

    with wire.Process("file-manager", temp / "file-data", "", effects={
        "host.dialog.confirm": confirm,
        "host.shell.open": lambda _: {"ok": True},
        "host.shell.reveal": lambda _: {"ok": True},
        "host.shell.openWithApp": lambda _: {"ok": True},
        "host.clipboard.write": lambda _: {"ok": True},
        "host.apps.list": lambda _: [fixture_app],
        "host.quicklinks.create": lambda _: {"status": "created"},
    }, **extra_env) as proc:
        prefs = {"startDirectory": str(root), "directoriesFirst": True, "respectGitignore": True}
        view = proc.open("files", "manage-files", preferences=prefs)
        assert wire.titles(view)[1:4] == ["folder", "delconfirm.txt", "file2.txt"], view
        assert "file10.txt" in wire.titles(view)
        assert wire.titles(view).index("file2.txt") < wire.titles(view).index("file10.txt")
        assert ".ignored" not in wire.titles(view) and "hidden-by-rule.txt" not in wire.titles(view)
        assert not any(a["title"] == "Permanently Delete" for a in view["actions"])

        # Directory navigation & stale action invalidation
        first_action = wire.action(view, "Open Directory", "folder")
        inside = proc.act("files", first_action)
        assert "inside.txt" in wire.titles(inside)
        view = proc.act("files", wire.action(inside, "Go to Parent"))
        proc.act("files", first_action, error="no longer available")

        # Search & read actions
        view = proc.search("files", "FILE2")
        assert wire.titles(view) == ["Directory Actions", "file2.txt"]
        for title, method, key in [
            ("Copy Path", "host.clipboard.write", "text"),
            ("Open File", "host.shell.open", "target"),
            ("Reveal in File Browser", "host.shell.reveal", "path"),
        ]:
            proc.act("files", wire.action(view, title, "file2.txt"))
            assert proc.calls[-1] == (method, {key: str(root / "file2.txt")}), proc.calls
        picker = proc.act("files", wire.action(view, "Open With", "file2.txt"))
        view = proc.act("files", wire.action(picker, "Open With", "Fixture App"))
        assert proc.calls[-1] == ("host.shell.openWithApp", {
            "path": str(root / "file2.txt"), "appPath": fixture_app["path"]
        })

        # Clear search & test quicklink
        view = proc.search("files", "")
        proc.act("files", wire.action(view, "Create Quicklink to Directory", "folder"))
        assert proc.calls[-1][1]["link"] == nested.as_uri() + "/"

        # Rename validation & execution
        form = proc.act("files", wire.action(view, "Rename", "file2.txt"))
        action = wire.action(form, "Rename")
        proc.act("files", action, name="../escape", error="single file or folder name")
        proc.act("files", action, name="file10.txt", error="Could not rename")
        assert (root / "file10.txt").read_text(encoding="utf-8") == "preserve me"
        view = proc.act("files", action, name="renamed.txt")
        assert not (root / "file2.txt").exists()
        assert (root / "renamed.txt").read_text(encoding="utf-8") == "rename me"

        # Replacement BEFORE click (read + write routes)
        pre_rename = wire.action(view, "Rename", "preclick.txt")
        pre_trash = wire.action(view, "Move to Trash", "preclick.txt")
        pre_open = wire.action(view, "Open File", "preclick.txt")
        pre_reveal = wire.action(view, "Reveal in File Browser", "preclick.txt")
        pre_copy = wire.action(view, "Copy Path", "preclick.txt")
        pre_pick = wire.action(view, "Open With", "preclick.txt")
        (root / "preclick.txt").unlink()
        (root / "preclick.txt").write_text("before click impostor", encoding="utf-8")
        calls_before = len(proc.calls)
        for stale_action in (pre_rename, pre_trash, pre_open, pre_reveal, pre_copy, pre_pick):
            proc.act("files", stale_action, error="changed")
        assert len(proc.calls) == calls_before
        assert (root / "preclick.txt").read_text(encoding="utf-8") == "before click impostor"

        # Replacement WHILE Rename form is open
        view = proc.call("files", "refresh-session")
        form = proc.act("files", wire.action(view, "Rename", "formswap.txt"))
        (root / "formswap.txt").unlink()
        (root / "formswap.txt").write_text("impostor while form open", encoding="utf-8")
        proc.act("files", wire.action(form, "Rename"), name="hijacked.txt", error="while the rename form was open")
        assert not (root / "hijacked.txt").exists()
        assert (root / "formswap.txt").read_text(encoding="utf-8") == "impostor while form open"
        view = proc.act("files", wire.action(form, "Cancel"))

        # Replacement WHILE Open With picker is open
        picker = proc.act("files", wire.action(view, "Open With", "pickerswap.txt"))
        (root / "pickerswap.txt").unlink()
        (root / "pickerswap.txt").write_text("impostor while picker open", encoding="utf-8")
        calls_before = len(proc.calls)
        proc.act("files", wire.action(picker, "Open With", "Fixture App"), error="while the application picker was open")
        assert len(proc.calls) == calls_before
        view = proc.act("files", wire.action(picker, "Back to Files"))

        # Create folder & create file (exclusive no-follow)
        form = proc.act("files", wire.action(view, "Create Directory"))
        view = proc.act("files", wire.action(form, "Create Directory"), name="new folder")
        assert (root / "new folder").is_dir()
        form = proc.act("files", wire.action(view, "Create File"))
        create = wire.action(form, "Create File")
        proc.act("files", create, name="file10.txt", error="Could not create file")
        view = proc.act("files", create, name="trash me.txt")
        target = root / "trash me.txt"
        assert target.is_file()

        # Move to Trash: cancel leaves untouched; replacement during confirm fails closed
        trash = wire.action(view, "Move to Trash", target.name)
        response = 0
        assert proc.act("files", trash)["mode"] == "unchanged" and target.exists()
        assert proc.calls[-1][0] == "host.dialog.confirm"
        assert proc.calls[-1][1]["message"] == str(target)

        def swap_replacement():
            (root / "replacement.txt").rename(root / "original.txt")
            (root / "replacement.txt").write_text("new", encoding="utf-8")

        response = 1
        replace_hook = swap_replacement
        proc.act("files", wire.action(view, "Move to Trash", "replacement.txt"), error="during confirmation")
        assert (root / "replacement.txt").read_text(encoding="utf-8") == "new"
        assert (root / "original.txt").read_text(encoding="utf-8") == "old"

        # Wallpaper confirmation replacement on macOS (fixture-desktop only so real wallpaper is untouched)
        if fixture_desktop and platform.system() == "Darwin":
            def swap_pic():
                (root / "pic.png").unlink()
                (root / "pic.png").write_bytes(b"IMPOSTOR-PNG")
            response = 1
            replace_hook = swap_pic
            proc.act("files", wire.action(view, "Set as Wallpaper", "pic.png"), error="during confirmation")

        # In fixture-desktop mode, verify confirmed Trash into disposable fixture-trash dir (never user ~/.Trash!)
        if fixture_desktop:
            response = 1
            fixture_trash.rmdir()
            original = target.stat()
            proc.act("files", trash, error="Fixture trash directory unavailable")
            restored = target.stat()
            assert (original.st_dev, original.st_ino) == (restored.st_dev, restored.st_ino)
            assert not list(root.glob(".tezbar-trash-*"))
            fixture_trash.mkdir()
            view = proc.act("files", wire.action(view, "Move to Trash", target.name))
            assert not target.exists() and view["message"] == "Moved to Trash"
            assert (fixture_trash / "trash me.txt").is_file()

        # showDeleteActions=True: directory must NOT expose Permanently Delete; single file DOES
        prefs.update(showDeleteActions=True, standardShortcuts=True)
        view = proc.open("delete", "manage-files", preferences=prefs, launch={"path": str(root)})
        folder_item = next(item for item in wire.rows(view) if item["title"] == "folder")
        assert not any(
            a["title"] == "Permanently Delete" and a["id"] in folder_item["actionIds"]
            for a in view["actions"]
        ), "Directory must not expose Permanently Delete"

        del_action = wire.action(view, "Permanently Delete", "delconfirm.txt")
        assert next(a for a in view["actions"] if a["id"] == del_action)["shortcut"] == {
            "key": "x", "modifiers": ["ctrl", "shift"]
        }

        def swap_delconfirm():
            (root / "delconfirm.txt").unlink()
            (root / "delconfirm.txt").write_text("new-del-impostor", encoding="utf-8")

        response = 1
        replace_hook = swap_delconfirm
        proc.act("delete", del_action, error="during confirmation")
        assert (root / "delconfirm.txt").read_text(encoding="utf-8") == "new-del-impostor"

        view = proc.call("delete", "refresh-session")
        del_action2 = wire.action(view, "Permanently Delete", "delconfirm.txt")
        response = 0
        assert proc.act("delete", del_action2)["mode"] == "unchanged"
        assert proc.calls[-1][0] == "host.dialog.confirm"
        assert proc.calls[-1][1]["message"].splitlines()[0] == str(root / "delconfirm.txt")
        assert (root / "delconfirm.txt").is_file()
        response = 1
        assert proc.act("delete", del_action2)["message"] == "Deleted"
        assert not (root / "delconfirm.txt").exists()

        # Symlink no-follow checks (Unix)
        if os.name != "nt":
            (root / "link").symlink_to("renamed.txt")
            (root / "broken").symlink_to("missing")
            view = proc.call("files", "refresh-session")
            proc.act("files", wire.action(view, "Copy Original Path", "link"))
            assert proc.calls[-1][1] == {"text": str(root / "renamed.txt")}
            assert "Broken" in next(item for item in wire.rows(view) if item["title"] == "broken")["subtitle"]
            if fixture_desktop:
                response = 1
                view = proc.act("files", wire.action(view, "Move to Trash", "link"))
                assert not (root / "link").is_symlink() and (root / "renamed.txt").exists()
                assert (fixture_trash / "link").is_symlink()

    return (
        "browse, filter, navigate, open/reveal/open-with/copy, quicklink, create, rename, "
        "replacement-before-click, replacement-in-form, replacement-in-picker, selection-scoped-confirmation, "
        "no-dir-recursive-delete, single-leaf-delete, symlink-no-follow"
        + (", fixture-trash, trash-failure-restores-item" if fixture_desktop else ", cancel-only-trash-smoke")
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--fixture-desktop", action="store_true",
                        help="Run full Trash/wallpaper tests against a fixture-desktop binary")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    bins = args.bins.resolve(strict=True)
    wire = load_wire(bins)
    pin = verify_pins()
    suffix = ".exe" if os.name == "nt" else ""
    binary = wire.BINS / f"file-manager{suffix}"
    if args.fixture_desktop:
        marker = subprocess.check_output([binary, "--desktop-fixture-info"], text=True, timeout=5)
        assert marker.strip() == "fixture-desktop", "Expected an inert fixture-desktop build"
    temp_options = {"ignore_cleanup_errors": True} if os.name == "nt" else {}
    with TemporaryDirectory(prefix="file-manager-fixtures-", **temp_options) as temporary:
        temp = Path(temporary).resolve()
        summary = run_protocol_checks(wire, temp, fixture_desktop=args.fixture_desktop)
    report = {
        "storeId": pin["storeId"],
        "queueRow": pin["queueRow"],
        "fixtureDesktop": args.fixture_desktop,
        "platform": platform.system(),
        "architecture": platform.machine(),
        "executableSha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "file-manager": summary,
    }
    output = json.dumps(report, indent=2)
    if args.report:
        args.report.write_text(output + "\n", encoding="utf-8")
    print(output)
