"""Run the Oh My Zsh worker against a synthetic beta.24 host."""
import csv
import hashlib
import importlib.util
import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]


def check_pin():
    pin = json.loads((ROOT / "source-pin.json").read_bytes())
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as file:
        row = next(row for row in csv.DictReader(file) if int(row["position"]) == pin["waveRow"])
    for field in ("storeId", "storeUrl", "sourceCommit"):
        assert row[field] == pin[field]
    upstream = (ROOT / "reference/package.json").read_bytes()
    assert hashlib.sha256(upstream).hexdigest() == pin["sourceManifestSha256"]
    assert hashlib.sha256((ROOT / "resources/plugins.json").read_bytes()).hexdigest() == pin["catalogSha256"]
    upstream = json.loads(upstream)
    manifest = json.loads((ROOT / "extension.json").read_bytes())
    assert manifest["id"] == pin["nativeId"]
    assert manifest["platforms"] == upstream["platforms"]
    assert len(manifest["commands"]) == len(upstream["commands"])
    for native, reference in zip(manifest["commands"], upstream["commands"]):
        for field in ("name", "mode", "title", "subtitle", "description"):
            assert native[field] == reference[field]
    return manifest, pin


def run(wire, pin, temp):
    write_ack = False

    def copy(payload):
        assert payload == {"text": "git"}
        return {"ok": write_ack}

    def open_docs(payload):
        target = f"https://github.com/ohmyzsh/ohmyzsh/tree/{pin['catalogCommit']}/plugins/git"
        assert payload == {"target": target}
        return {"ok": True}

    with wire.Process("ohmyzsh-plugins", temp, "", effects={
        "host.clipboard.write": copy, "host.shell.open": open_docs,
    }) as process:
        start = process.open("plugins", "index")
        start_titles = wire.titles(start)
        assert len(start_titles) == 21 and "Next page" in start_titles
        second = process.act("plugins", wire.action(start, "Next page", "Next page"))
        assert wire.titles(second)[0] != start_titles[0]
        first = process.act("plugins", wire.action(second, "Previous page", "Previous page"))
        assert wire.titles(first) == start_titles

        view = process.search("plugins", "GIT")
        git_row = next(child for child in view["root"]["children"] if child["props"]["title"] == "git")
        assert view["root"]["props"]["isShowingDetail"] is True
        detail, = git_row["children"]
        assert detail["type"] == "List.Item.Detail"
        assert "plugins=(... git)" in detail["props"]["markdown"]

        process.act("plugins", "copy:git", error="could not complete")
        write_ack = True
        copied = process.act("plugins", "copy:git")
        assert copied["effects"][0]["title"] == "Copied plugin name"
        process.act("plugins", "open:git")
        assert [method for method, _ in process.calls] == [
            "host.clipboard.write", "host.clipboard.write", "host.shell.open",
        ]
        missing = process.search("plugins", "nonexistent-test-plugin")
        assert missing["root"]["children"][0]["type"] == "List.EmptyView"
        process.act("plugins", "open:git", error="Plugin action expired")
        process.act("plugins", "open:../../install", error="Plugin action expired")
        assert len(process.calls) == 3


def main():
    manifest, pin = check_pin()
    path = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"
    spec = importlib.util.spec_from_file_location("beta24_wire", path)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = Path(sys.argv[1]).resolve()
    wire.manifest = lambda slug: manifest
    with TemporaryDirectory(prefix="tezbar-ohmyzsh-") as work:
        run(wire, pin, Path(work))
    print("Oh My Zsh offline JSONL fixtures passed")


if __name__ == "__main__":
    main()
