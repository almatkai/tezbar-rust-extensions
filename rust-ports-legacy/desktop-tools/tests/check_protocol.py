"""Drive real process binaries with synthetic beta.24 host replies and disposable files."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
HARNESS = ROOT.parents[1] / "rust-ports-wave4/search-reference/tests/test_protocol.py"


def load_wire(bins):
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = bins
    return wire


def files(wire, temp):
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
    (root / "replacement.txt").write_text("old", encoding="utf-8")
    replace = False
    response = 0

    def confirm(params):
        nonlocal replace
        assert params["buttons"][0] == "Cancel"
        if replace:
            replace = False
            (root / "replacement.txt").rename(root / "original.txt")
            (root / "replacement.txt").write_text("new", encoding="utf-8")
        return {"response": response}

    fixture_app = {"name": "Fixture App", "path": str(root / "Fixture.app")}
    with wire.Process("file-manager", temp / "file-data", "", effects={
        "host.dialog.confirm": confirm,
        "host.shell.open": lambda _: {"ok": True},
        "host.shell.reveal": lambda _: {"ok": True},
        "host.shell.openWithApp": lambda _: {"ok": True},
        "host.clipboard.write": lambda _: {"ok": True},
        "host.apps.list": lambda _: [fixture_app],
        "host.quicklinks.create": lambda _: {"status": "created"},
    }) as proc:
        prefs = {"startDirectory": str(root), "directoriesFirst": True, "respectGitignore": True}
        view = proc.open("files", "manage-files", preferences=prefs)
        assert wire.titles(view)[1:4] == ["folder", "file2.txt", "file10.txt"], view
        assert ".ignored" not in wire.titles(view) and "hidden-by-rule.txt" not in wire.titles(view)
        assert not any(a["title"] == "Permanently Delete" for a in view["actions"])
        first_action = wire.action(view, "Open Directory", "folder")
        inside = proc.act("files", first_action)
        assert "inside.txt" in wire.titles(inside)
        view = proc.act("files", wire.action(inside, "Go to Parent"))
        proc.act("files", first_action, error="no longer available")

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
        proc.act("files", wire.action(view, "Create Quicklink to Directory", "folder"))
        assert proc.calls[-1][1]["link"] == nested.as_uri() + "/"

        form = proc.act("files", wire.action(view, "Rename", "file2.txt"))
        action = wire.action(form, "Rename")
        proc.act("files", action, name="../escape", error="single file or folder name")
        proc.act("files", action, name="file10.txt", error="Could not rename")
        assert (root / "file10.txt").read_text(encoding="utf-8") == "preserve me"
        view = proc.act("files", action, name="renamed.txt")
        assert not (root / "file2.txt").exists()
        assert (root / "renamed.txt").read_text(encoding="utf-8") == "rename me"

        form = proc.act("files", wire.action(view, "Create Directory"))
        view = proc.act("files", wire.action(form, "Create Directory"), name="new folder")
        assert (root / "new folder").is_dir()
        form = proc.act("files", wire.action(view, "Create File"))
        create = wire.action(form, "Create File")
        proc.act("files", create, name="file10.txt", error="Could not create file")
        if os.name == "nt":
            proc.act("files", create, name="NUL.txt", error="reserved or invalid")
            proc.act("files", create, name="file10.txt:stream", error="reserved or invalid")
        view = proc.act("files", create, name="trash me.txt")
        target = root / "trash me.txt"
        assert target.is_file()
        trash = wire.action(view, "Move to Trash", target.name)
        assert proc.act("files", trash)["mode"] == "unchanged" and target.exists()
        assert proc.calls[-1][0] == "host.dialog.confirm"
        response = 1
        view = proc.act("files", trash)
        assert not target.exists() and view["message"] == "Moved to Trash"

        replace = True
        proc.act("files", wire.action(view, "Move to Trash", "replacement.txt"), error="changed during confirmation")
        assert (root / "replacement.txt").read_text(encoding="utf-8") == "new"
        assert (root / "original.txt").read_text(encoding="utf-8") == "old"
        prefs.update(showDeleteActions=True, standardShortcuts=True)
        view = proc.open("delete", "manage-files", preferences=prefs, launch={"path": str(root)})
        destructive = wire.action(view, "Permanently Delete", "folder")
        assert next(a for a in view["actions"] if a["id"] == destructive)["shortcut"] == {
            "key": "x", "modifiers": ["ctrl", "shift"]
        }
        response = 0
        assert proc.act("delete", destructive)["mode"] == "unchanged" and nested.exists()
        response = 1
        assert proc.act("delete", destructive)["message"] == "Deleted"
        assert not nested.exists()
        assert not (temp / "escape").exists() and (root / "file10.txt").is_file()

        if os.name != "nt":
            (root / "link").symlink_to("renamed.txt")
            (root / "broken").symlink_to("missing")
            view = proc.call("files", "refresh-session")
            proc.act("files", wire.action(view, "Copy Original Path", "link"))
            assert proc.calls[-1][1] == {"text": str(root / "renamed.txt")}
            assert "Broken" in next(item for item in wire.rows(view) if item["title"] == "broken")["subtitle"]
            view = proc.act("files", wire.action(view, "Move to Trash", "link"))
            assert not (root / "link").is_symlink() and (root / "renamed.txt").exists()
    return "browse, filter, navigate, open/reveal/open-with/copy, quicklink, create, rename, cancel, Trash, revalidation, delete"


def devutils(wire, temp):
    if os.name == "nt":
        text = '{"value":42}'
        cases = [
            ("jsonformatter", '{"value":42}', '{\n  "value": 42\n}'),
            ("json2yaml", '{"value":42}', "value: 42\n"),
            ("yaml2json", "value: 42", '{\n  "value": 42\n}'),
            ("base64encode", "aGVsbG8=", "hello"),
            ("urlencode", "two words", "two%20words"),
            ("querystringparser", "x=a&x=b", None),
            ("stringinspect", "fixture", "Unicode scalar values: 7\nUTF-8 bytes: 7\nLines: 1"),
            ("hashing", "abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
        ]
        with wire.Process("devutils", temp / "dev", "", effects={
            "host.clipboard.read": lambda _: text,
            "host.clipboard.write": lambda _: {"ok": True},
        }) as proc:
            for index, (command, text, output) in enumerate(cases):
                assert proc.open(str(index), command)["mode"] == "no-view"
                method, arguments = proc.calls[-1]
                assert method == "host.clipboard.write"
                if output is None:
                    assert json.loads(arguments["text"]) == [["x", "a"], ["x", "b"]]
                else:
                    assert arguments["text"] == output, arguments
            text = "{"
            proc.open("invalid", "jsonformatter", error="Invalid JSON")
            assert proc.calls[-1][0] == "host.clipboard.read"
            proc.open("app-only", "auto", error="Unknown command")
        return "all eight local clipboard transformations and invalid input without clipboard write"
    apps = [{"name": "Fixture", "bundleId": "tonyapp.devutils"}]
    with wire.Process("devutils", temp / "dev", "", effects={
        "host.apps.list": lambda _: apps,
        "host.shell.open": lambda _: True,
    }) as proc:
        names = [c["name"] for c in proc.manifest["commands"]]
        for name in names:
            assert proc.open(name, name)["mode"] == "no-view"
            assert proc.calls[-1] == ("host.shell.open", {"target": f"devutils://{name}?clipboard"})
        apps[:] = [{"name": "DevUtils"}]
        proc.open("fallback", "auto")
        apps.clear()
        proc.open("missing", "auto", error="Install DevUtils")
        assert proc.calls[-1][0] == "host.apps.list"
    return "all 41 URL handoffs, fallback app name, missing app"


def shottr(wire, temp):
    apps = [{"bundleId": "cc.ffitch.shottr"}]
    routes = {
        "ssfs": "grab/fullscreen", "ssa": "grab/area", "ssw": "grab/repeat", "sstr": "show",
        "ssst": "settings", "ssrg": "grab/window", "sss": "grab/scrolling", "sssr": "grab/delayed",
        "ssds": "grab/delayed?t=3", "ssap": "grab/append", "sso": "ocr", "ssc": "load/clipboard",
        "ssf": "load/file", "ssu": "uploads",
    }
    proc = wire.Process("shottr", temp / "shottr", "", effects={
        "host.apps.list": lambda _: apps,
        "host.window.visibility": lambda _: True,
        "host.shell.open": lambda _: True,
    })
    proc.manifest["capabilities"].append("shell.open")  # Fixture transport only.
    with proc:
        assert set(routes) == {c["name"] for c in proc.manifest["commands"]}
        for name, path in routes.items():
            assert proc.open(name, name)["mode"] == "no-view"
            assert proc.calls[-2:] == [
                ("host.window.visibility", {"visible": False}),
                ("host.shell.open", {"target": f"shottr://{path}"}),
            ]
        proc.open("custom", "ssds", preferences={"closeMainWindow": False}, arguments={"delay": "16"})
        assert proc.calls[-1][1]["target"] == "shottr://grab/delayed?t=16"
        assert proc.calls[-2][0] == "host.apps.list"
        calls = len(proc.calls)
        proc.open("invalid", "ssds", arguments={"delay": "3 ; open"}, error="Enter a delay")
        assert len(proc.calls) == calls
        apps.clear()
        proc.open("missing", "ssa", error="Install Shottr")
        assert proc.calls[-1][0] == "host.apps.list"
    return "all 14 synthetic routes, configurable window hiding, delay validation, missing app"


def menu_bar(wire, temp):
    data = temp / "menu"
    data.mkdir()
    mode = data / "menu-bar-mode.fixture"
    mode.write_text("3", encoding="utf-8")
    with wire.Process("toggle-menu-bar", data, "", effects={
        "host.window.visibility": lambda _: True,
    }) as proc:
        view = proc.open("picker", "select-menu-bar-mode")
        assert len(wire.rows(view)) == 4
        current = next(item["title"] for item in wire.rows(view) if item["subtitle"].startswith("Current"))
        assert current == "Never"
        for index, label in enumerate(["Always", "On Desktop Only", "In Full Screen Only", "Never"]):
            view = proc.act("picker", wire.action(view, f"Set {label}", label))
            assert mode.read_text(encoding="utf-8") == str(index)
        view = proc.search("picker", "fullscreen-only")
        assert wire.titles(view) == ["In Full Screen Only"]
        toggle = proc.open("toggle", "toggle", preferences={"optionOne": "ondesk", "optionTwo": "infull", "closeWindow": True})
        assert toggle["message"] == "Current: On Desktop Only"
        assert mode.read_text(encoding="utf-8") == "1"
        assert proc.calls[-1] == ("host.window.visibility", {"visible": False})
        assert proc.open("toggle-again", "toggle", preferences={"optionOne": "ondesk", "optionTwo": "infull"})["message"] == "Current: In Full Screen Only"
        assert proc.call("toggle-again", "refresh-session")["message"] == "Current: In Full Screen Only"
        assert mode.read_text(encoding="utf-8") == "2"
        proc.open("invalid", "toggle", preferences={"optionOne": "unsupported"}, error="Choose valid")
    return "all four settings, active state, filtering, alternate modes, read-only refresh, invalid preferences"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--fixture-desktop", action="store_true",
                        help="Only use Shottr and Toggle Menu Bar binaries compiled with fixture-desktop")
    args = parser.parse_args()
    wire = load_wire(args.bins.resolve(strict=True))
    with TemporaryDirectory(prefix="desktop-tools-fixtures-", ignore_cleanup_errors=True) as temporary:
        temp = Path(temporary).resolve()
        result = {"file-manager": files(wire, temp), "devutils": devutils(wire, temp)}
        if args.fixture_desktop and os.name != "nt":
            for slug in ("shottr", "toggle-menu-bar"):
                binary = wire.BINS / slug
                marker = subprocess.check_output([binary, "--desktop-fixture-info"], text=True, timeout=5)
                assert marker.strip() == "fixture-desktop", f"Expected an inert {slug} fixture build"
            result.update(shottr=shottr(wire, temp))
            result["toggle-menu-bar"] = menu_bar(wire, temp)
    print(json.dumps(result, indent=2))
