"""Exercise the production workers over beta.24 JSONL using disposable fixtures."""

import argparse
import csv
import hashlib
import importlib.util
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from uuid import uuid4
from zipfile import ZipFile


LANE = Path(__file__).resolve().parents[1]
REPO = LANE.parents[1]
ROWS = {"renaming": 319, "compress-pdf": 333, "shell-history": 357}
TARGET = "aarch64-apple-darwin"


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def manifest(slug):
    return json.loads((LANE / slug / "extension.json").read_bytes())


def pins():
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as stream:
        queue = {int(item["position"]): item for item in csv.DictReader(stream)}
    for slug, number in ROWS.items():
        folder = LANE / slug
        pin = json.loads((folder / "source-pin.json").read_bytes())
        assert pin["waveRow"] == number
        for field in ("storeId", "storeUrl", "sourceCommit"):
            assert pin[field] == queue[number][field]
        for path, digest in pin["sourceFiles"].items():
            assert sha(folder / path) == digest, path
        native = manifest(slug)
        reference = json.loads((folder / "reference/package.json").read_bytes())
        assert native["id"] == pin["nativeId"]
        assert native["replaces"] == [f"raycast.{slug}", pin["storeId"]]
        assert native["icon"] == "resources/" + reference["icon"]
        assert native["author"] == reference["author"]
        assert len(native["commands"]) == len(reference["commands"])
        for expected, actual in zip(reference["commands"], native["commands"]):
            for field in ("name", "title", "description", "mode"):
                assert actual[field] == expected[field], (slug, field)
            assert actual["launcher"]["id"] == f"extcmd:raycast.{slug}:{expected['name']}"


def cancel_at_dialog(process, session, action_id, **fields):
    request_id = f"h:{uuid4()}"
    process.send(dict(type="request", id=request_id, method="session.call",
                      params=dict(sessionId=session, operation="extension:invoke-action",
                                  payload=dict(actionId=action_id, formValues=fields))))
    dialog = process.frame()
    assert dialog["type"] == "request" and dialog["method"] == "host.dialog.confirm", dialog
    process.send(dict(type="cancel", requestId=request_id, reason="fixture cancelled"))
    reverse_cancel = False
    operation_cancel = False
    for _ in range(2):
        frame = process.frame()
        if frame["type"] == "response":
            assert frame["id"] == request_id and "cancel" in frame["error"]["message"].lower(), frame
            operation_cancel = True
        elif frame["type"] == "cancel":
            assert frame["requestId"] == dialog["id"], frame
            reverse_cancel = True
    assert reverse_cancel and operation_cancel


def renaming(wire, run, home, data):
    root = run / "rename-files"
    root.mkdir()
    first, second = root / "old.txt", root / "other.md"
    first.write_text("first")
    second.write_text("second")
    folder = root / "old.folder"
    folder.mkdir()
    (folder / "keep").write_text("keep")
    selected = [str(first), str(second), str(folder)]
    decision = False

    def choose(params):
        assert params["kind"] == "files" and "fallbackToCurrentDirectory" not in params
        return selected

    def confirm(params):
        assert params["buttons"][0] == "Cancel"
        return {"response": int(decision)}

    effects = {"host.selection.read": choose, "host.dialog.confirm": confirm}
    with wire.Process("renaming", data, "", effects=effects, HOME=str(home)) as app:
        app.open("simple", "index")
        preview = app.act("simple", "preview", base="fixture")
        assert wire.titles(preview) == ["old.txt → fixture-1.txt", "other.md → fixture-2.md"]
        apply = wire.action(preview, "Apply Rename")
        assert first.is_file() and second.is_file() and folder.is_dir()
        assert wire.titles(app.act("simple", apply)) == wire.titles(preview)
        cancel_at_dialog(app, "simple", apply)
        assert first.is_file() and not (data / "rename-journal").exists()

        occupied = root / "fixture-2.md"
        occupied.write_text("untouched")
        decision = True
        app.act("simple", apply, error="Destination already exists")
        assert occupied.read_text() == "untouched" and first.is_file() and second.is_file()
        occupied.unlink()
        result = app.act("simple", apply)
        assert wire.titles(result)[0] == "Renamed 2 items"
        renamed = root / "fixture-1.txt"
        assert not first.exists() and renamed.read_text() == "first" and occupied.read_text() == "second"
        first.write_text("conflict")
        assert wire.titles(app.act("simple", wire.action(result, "Undo Batch")))[0] == "Restored 1 of 2 items"
        assert first.read_text() == "conflict" and second.read_text() == "second" and renamed.read_text() == "first"
        first.unlink()

        for session, command, original, target, fields in [
            ("replaceFiles", "replace", second, root / "another.md", dict(find="other", replacement="another")),
            ("folders", "rename-folders", folder, root / "renamed", dict(base="renamed")),
            ("replaceFolders", "replace-folders", root / "renamed", root / "newd", dict(find="rename", replacement="new")),
        ]:
            app.open(session, command)
            planned = app.act(session, "preview", items=[str(original)], **fields)
            app.act(session, wire.action(planned, "Apply Rename"))
            assert target.exists() and not original.exists()

        app.open("advanced", "advanced-rename")
        items = [str(root / "another.md"), str(root / "newd")]
        planned = app.act("advanced", "preview", items=items, scope="both", find="^a", regex=True,
                          replacement="the-", case="upper", prefix="P", numbered=True)
        assert wire.titles(planned) == ["another.md → P-THE-NOTHER-1.md", "newd → P-NEWD-2"]
        app.act("advanced", wire.action(planned, "Apply Rename"))
        assert (root / "P-NEWD-2/keep").read_text() == "keep"

        link = root / "symbolic.txt"
        link.symlink_to(renamed)
        app.open("unsafe", "index")
        app.act("unsafe", "preview", items=[str(link)], base="new", error="Symbolic links")
        app.act("unsafe", "preview", items=[str(renamed)], base="../outside", error="separators")

    # Reproduce the prewritten format left by a legacy worker interrupted
    # before persisting the completed rename. A fresh worker must find it.
    journal = next(path for path in (data / "rename-journal").glob("journal-*.json")
                   if json.loads(path.read_bytes())[0]["target"] == "fixture-1.txt")
    records = json.loads(journal.read_bytes())
    for record in records:
        record["applied"] = False
    stale_plan = json.dumps(records).encode()
    journal.write_bytes(stale_plan)

    with wire.Process("renaming", data, "", effects=effects, HOME=str(home)) as app:
        history = app.open("history", "history")
        viewed = app.act("history", wire.action(history, "Inspect Rename", "old.txt → fixture-1.txt"))
        undo = wire.action(viewed, "Undo This Rename", "old.txt → fixture-1.txt")
        wrong = root / "swapped.txt"
        renamed.rename(wrong)
        renamed.write_text("replacement")
        blocked = app.act("history", undo)
        assert renamed.read_text() == "replacement" and not first.exists()
        assert all(action["title"] not in ("Undo This Rename", "Undo Batch")
                   for action in blocked["actions"])
        renamed.unlink()
        wrong.rename(renamed)
        app.act("history", undo)
        assert first.read_text() == "first" and not renamed.exists()
        assert journal.read_bytes() == stale_plan

    with wire.Process("renaming", data, "", effects=effects, HOME=str(home)) as app:
        history = app.open("history", "history")
        viewed = app.act("history", wire.action(history, "Inspect Rename", "old.txt → fixture-1.txt"))
        assert all(action["title"] not in ("Undo This Rename", "Undo Batch")
                   for action in viewed["actions"])


def make_pdf():
    stream = b"q 1 0 0 1 0 0 cm Q\n" * 4000
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << >> /Contents 4 0 R >>",
        b"<< /Length %d >>\nstream\n" % len(stream) + stream + b"endstream",
    ]
    data = bytearray(b"%PDF-1.4\n")
    offsets = []
    for index, obj in enumerate(objects, 1):
        offsets.append(len(data))
        data.extend(b"%d 0 obj\n" % index + obj + b"\nendobj\n")
    xref = len(data)
    data.extend(b"xref\n0 5\n0000000000 65535 f \n")
    for offset in offsets:
        data.extend(b"%010d 00000 n \n" % offset)
    data.extend(b"trailer\n<< /Root 1 0 R /Size 5 >>\nstartxref\n%d\n%%%%EOF\n" % xref)
    return bytes(data)


def pdf(wire, run, home, data):
    root = run / "pdf-files"
    root.mkdir()
    source = root / "Example.PDF"
    output = root / "Example-compressed.pdf"
    raw = make_pdf()
    source.write_bytes(raw)
    decision = False
    race = False

    def ask(params):
        assert params["buttons"] == ["Cancel","Compress"] and not params["destructive"]
        if race:
            output.symlink_to(source)
        return {"response": int(decision)}

    def reveal(params):
        assert params == {"path": str(output)}
        return {"ok": True}

    with wire.Process("compress-pdf", data, "", effects={"host.dialog.confirm": ask,
                      "host.shell.reveal": reveal}, HOME=str(home)) as app:
        form = app.open("pdf", "index")
        assert form["root"]["children"][0]["props"]["allowMultipleSelection"] is False
        app.act("pdf", "compress", file=[str(source)], error="cancelled")
        cancel_at_dialog(app, "pdf", "compress", file=[str(source)])
        assert not output.exists() and source.read_bytes() == raw

        decision = True
        race = True
        app.act("pdf", "compress", file=[str(source)], error="already exists")
        assert output.is_symlink() and source.read_bytes() == raw
        output.unlink()
        race = False
        link = root / "alias.pdf"
        link.symlink_to(source)
        app.act("pdf", "compress", file=[str(link)], error="symbolic link")
        malformed = root / "broken.pdf"
        malformed.write_bytes(b"broken")
        app.act("pdf", "compress", file=[str(malformed)], error="valid PDF")
        result = app.act("pdf", "compress", file=[str(source)])
        assert wire.titles(result) == [output.name]
        assert source.read_bytes() == raw
        smaller = output.read_bytes()
        assert smaller.startswith(b"%PDF-") and len(smaller) < len(raw) // 3
        app.act("pdf", "reveal")
        app.act("pdf", "choose")
        app.act("pdf", "compress", file=[str(source)], error="already exists")
        assert output.read_bytes() == smaller
        assert "did not produce a smaller PDF" in app.act("pdf", "compress", file=[str(output)])["root"]["children"][1]["props"]["text"]
        assert not list(root.glob(".tezbar-pdf-*"))
    print(f"compress-pdf fixture: {len(raw)} → {len(smaller)} bytes")


def shell(wire, run, home, data):
    marker = run / "must-never-execute"
    command = f"printf should-not-run > {marker}"
    zsh = home / ".zsh_history"
    zsh.write_text("".join(f"old command {index}\n" for index in range(35)) +
                   f": 1700000000:2;echo old\n: 1700000001:0;{command}\n"
                   f": 1700000002:0;{command}\n")
    (home / ".bash_history").write_text("#1700000000\necho bash\necho continued\n")
    fish = home / ".local/share/fish/fish_history"
    fish.parent.mkdir(parents=True)
    fish.write_text("- cmd: echo fish\\necho later\n  when: 1700000003\n")
    before = {path: sha(path) for path in [zsh, home / ".bash_history", fish]}
    copies = []

    def copy(payload):
        copies.append(payload["text"])
        return {"ok": True}

    effects = {"host.clipboard.write": copy}
    environment = dict(HOME=str(home), HISTFILE="", XDG_DATA_HOME=str(home / ".local/share"))
    with wire.Process("shell-history", data, "", effects=effects, **environment) as app:
        start = app.open("shell", "index")
        assert wire.titles(start)[0] == command and wire.titles(start).count(command) == 1
        assert "Next Page" in wire.titles(start)
        assert wire.titles(app.act("shell", "next"))[0] != command
        result = app.search("shell", "SHOULD-NOT-RUN")
        assert wire.titles(result)[0] == command
        copy_id = wire.action(result, "Copy Command", command)
        app.act("shell", copy_id)
        assert copies == [command] and not marker.exists()
        app.search("shell", "no results")
        app.act("shell", copy_id, error="expired")
        app.search("shell", "")
        fish_view = app.act("shell", "shell", value="fish")
        assert wire.titles(fish_view)[0] == "echo fish echo later"
        app.act("shell", wire.action(fish_view, "Copy Command", "echo fish echo later"))
        assert copies[-1] == "echo fish\necho later"
        bash_view = app.act("shell", "shell", value="bash")
        assert wire.titles(bash_view)[0] == "echo bash echo continued"
        app.act("shell", "shell", value="all")
        app.act("shell", "options")
        saved = app.act("shell", "save", maxLines="100", displayOrder="oldest-first",
                        removeDuplicates=False, historyTimestamp=False, rememberShellTag=True)
        assert wire.titles(saved)[0] == "old command 0"
        result = app.search("shell", "should-not-run")
        assert wire.titles(result).count(command) == 2
        app.act("shell", "shell", value="fish")

    with wire.Process("shell-history", data, "", effects=effects, **environment) as app:
        reopened = app.open("shell", "index")
        assert wire.titles(reopened)[0] == "echo fish echo later"
    assert all(sha(path) == digest for path, digest in before.items())
    assert not marker.exists()


def install(wire, args, root):
    checker = module("port_import", REPO / "rust-ports-wave1/parent-validation/verify-macos-wave2.py")
    receipt = json.loads(args.receipt.read_bytes())
    assert sha(args.host) == receipt["hostSha256"]
    installed = root / "installed"
    installed.mkdir()
    binaries = root / "bin"
    binaries.mkdir()
    for slug in ROWS:
        folder = root / f"import-{slug}"
        folder.mkdir()
        env = {"PATH":"/usr/bin:/bin","HOME":str(folder),"TMPDIR":str(folder),
               "TEZBAR_CONFIG_DIR":str(folder / "config"),"TEZBAR_DATA_DIR":str(folder / "data")}
        ext = manifest(slug)
        proof = receipt["results"][ext["id"]]
        archive = args.archives / proof["archive"]
        assert proof["importStatus"] == "passed" and sha(archive) == proof["sha256"]
        with ZipFile(archive) as package:
            packaged = json.loads(package.read("extension.json"))
            for item, digest in packaged["files"].items():
                assert hashlib.sha256(package.read(item)).hexdigest() == digest
        artifact = {k:proof[k] for k in ("sha256","executable","executableSha256")}
        packaged["artifacts"] = {TARGET: artifact}
        trusted = folder / "trusted.json"
        trusted.write_text(json.dumps(packaged))
        checker.run_json([args.host, "--extensions-v3-import", trusted, archive], env)
        parent = folder / "data/extensions/packages" / ext["id"]
        pointer = json.loads((parent / "active.json").read_bytes())
        package_dir = parent / "versions" / pointer["directory"]
        binary = package_dir / proof["executable"]
        assert sha(binary) == proof["executableSha256"]
        (binaries / slug).symlink_to(binary)
        (installed / slug).symlink_to(package_dir, target_is_directory=True)
        print(f"installed {slug} SHA-256 {sha(binary)}")
    wire.BINS = binaries
    wire.ROOT = installed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binaries", type=Path)
    parser.add_argument("--host", type=Path)
    parser.add_argument("--archives", type=Path)
    parser.add_argument("--receipt", type=Path)
    args = parser.parse_args()
    if not args.binaries and not (args.host and args.archives and args.receipt):
        parser.error("Supply --binaries or all of --host, --archives and --receipt")
    pins()
    wire = module("wire", REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py")
    wire.ROOT = LANE
    wire.manifest = manifest
    with TemporaryDirectory(prefix="tezbar-wave11-doc-") as folder:
        root = Path(folder).resolve()
        if args.binaries:
            wire.BINS = args.binaries.resolve()
        else:
            install(wire, args, root)
        for slug, suite in (("renaming",renaming),("compress-pdf",pdf),("shell-history",shell)):
            home = root / f"home-{slug}"
            home.mkdir()
            suite(wire, root, home, root / f"data-{slug}")
            print(f"{slug} JSONL workflow passed")


if __name__ == "__main__":
    main()
