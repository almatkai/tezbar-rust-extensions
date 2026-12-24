"""Exercise both Color Casket commands with disposable storage and a synthetic host."""
import argparse
import csv
import hashlib
import importlib.util
import json
from pathlib import Path
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
MANIFEST = json.loads((ROOT / "extension.json").read_bytes())


def verify_pin():
    pin = json.loads((ROOT / "source-pin.json").read_bytes())
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as file:
        row = next(row for row in csv.DictReader(file) if int(row["position"]) == pin["waveRow"])
    for field in ("storeId", "storeUrl", "sourceCommit"):
        assert row[field] == pin[field]
    upstream = (ROOT / "reference/package.json").read_bytes()
    assert hashlib.sha256(upstream).hexdigest() == pin["sourceManifestSha256"]
    upstream = json.loads(upstream)
    assert MANIFEST["id"] == pin["nativeId"]
    assert MANIFEST["platforms"] == upstream["platforms"]
    assert MANIFEST["preferences"] == upstream["preferences"]
    assert {command["name"]: command["mode"] for command in MANIFEST["commands"]} == pin["ordinaryModes"]
    assert pin["ordinaryModes"] == {command["name"]: command["mode"] for command in upstream["commands"]}


def run(wire, directory, picker_fixture):
    write_ack = True
    visible = True
    handoff = None

    def write(params):
        assert set(params) == {"text"}
        return {"ok": write_ack}

    selected = {"text": "  #ff0000  "}

    def visibility(params):
        nonlocal visible
        visible = params["visible"]

    def selection(params):
        assert not visible and params == {"kind": "text"}
        return selected

    def launch(params):
        nonlocal handoff, visible
        assert not visible and params["commandName"] == "index"
        visible = True
        handoff = params["launchContext"]
        return {"status": "accepted"}

    effects = {
        "host.selection.read": selection,
        "host.clipboard.write": write,
        "host.window.visibility": visibility,
        "host.window.launchCommand": launch,
    }
    with wire.Process("color-casket", directory, "", effects=effects,
                      TEZBAR_COLOR_CASKET_TEST_SAMPLE="65535, 0, 0") as process:
        start = process.open("initial", "index")
        assert not process.calls
        process.act("initial", wire.action(start, "Use Selected Color"))
        assert handoff == {"searchText":"#ff0000", "filter":"All", "selectionUnavailable":False}
        assert [method for method, _ in process.calls] == [
            "host.window.visibility", "host.selection.read", "host.window.launchCommand",
        ]
        first = process.open("view", "index", launch=handoff)
        assert wire.titles(first)[0] == "#ff0000" and "red" in wire.titles(first)
        concurrent = process.open("concurrent", "index", launch=handoff)
        view = process.act("view", wire.action(first, "Add to Favorites", "#ff0000"))
        assert wire.action(view, "Remove from Favorites", "#ff0000")
        other = process.act("concurrent", wire.action(concurrent, "Add to Favorites", "#ff0000"))
        assert wire.action(other, "Remove from Favorites", "#ff0000")
        view = process.search("view", "hsl(240, 100%, 50%)")
        assert "#0000ff" in wire.titles(view)
        copy = wire.action(view, "Copy Color", "#0000ff")
        write_ack = False
        process.act("view", copy, error="Could not copy color")
        write_ack = True
        view = process.act("view", copy)
        assert process.calls[-1] == ("host.clipboard.write", {"text": "#0000ff"})
        assert view["effects"][0]["title"] == "Copied to Clipboard"
        process.act("view", copy, error="Color action expired")
        view = process.act("view", wire.dropdown(view), value="Keyword")
        assert wire.titles(view) == ["blue", "Use Selected Color"]
        view = process.act("view", wire.dropdown(view), value="All")
        view = process.search("view", "")
        assert {"#ff0000", "#0000ff"}.issubset(wire.titles(view))
        if picker_fixture:
            view = process.act("view", wire.action(view, "Pick Color", "Pick Color as Keyword"))
            assert process.calls[-3:] == [
                ("host.window.visibility", {"visible": False}),
                ("host.clipboard.write", {"text": "red"}),
                ("host.window.visibility", {"visible": True}),
            ]
            standalone = process.open("picker", "picker", preferences={"format": "HEX"})
            assert standalone["mode"] == "no-view"
            assert process.calls[-2:] == [
                ("host.window.visibility", {"visible": False}),
                ("host.clipboard.write", {"text": "#ff0000"}),
            ]

    selected["text"] = None
    with wire.Process("color-casket", directory, "", effects=effects,
                      TEZBAR_COLOR_CASKET_TEST_SAMPLE="cancel") as process:
        view = process.open("restart", "index")
        groups = {group["props"]["title"]: group["children"] for group in view["root"]["children"]}
        assert groups["Favorites"][0]["props"]["title"] == "#ff0000"
        assert any(child["props"]["title"] == "#0000ff" for child in groups["History"])
        process.act("restart", wire.action(view, "Use Selected Color"))
        assert handoff["selectionUnavailable"] and handoff["searchText"] == ""
        missing = process.open("missing", "index", launch=handoff)
        assert missing["effects"][0]["title"] == "Selection contains no CSS color"
        if picker_fixture:
            cancelled = process.open("cancel", "picker")
            assert cancelled["effects"][0]["title"] == "Color selection cancelled"
            assert all(method != "host.clipboard.write" for method, _ in process.calls)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--fixture-picker", action="store_true")
    args = parser.parse_args()
    verify_pin()
    path = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"
    spec = importlib.util.spec_from_file_location("beta24_wire", path)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT, wire.BINS = ROOT, args.bins.resolve()
    wire.manifest = lambda slug: MANIFEST
    with TemporaryDirectory(prefix="tezbar-color-casket-") as work:
        run(wire, Path(work), args.fixture_picker)
    print("Color Casket beta.24 JSONL fixtures passed")


if __name__ == "__main__":
    main()
