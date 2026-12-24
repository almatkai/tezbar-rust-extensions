"""Exercise the default binaries over JSONL, with synthetic desktop replies."""
import argparse
import csv
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]


def check_pins():
    pins = json.loads((ROOT / "source-pins.json").read_bytes())
    with (REPO / "rust-ports-wave1/queue.csv").open(encoding="utf-8", newline="") as file:
        rows = {int(row["position"]): row for row in csv.DictReader(file)}
    for pin in pins:
        source = ROOT / pin["slug"]
        manifest = json.loads((source / "extension.json").read_bytes())
        upstream = json.loads((source / "upstream/package.json").read_bytes())
        for field in ("storeId", "storeUrl", "sourceCommit"):
            assert rows[pin["waveRow"]][field] == pin[field]
        assert manifest["repository"] == pin["sourceUrl"]
        assert manifest["replaces"] == ["raycast." + pin["slug"], pin["storeId"]]
        assert manifest["platforms"] == upstream.get("platforms", ["macOS"])
        assert manifest["preferences"] == upstream.get("preferences", [])
        assert (source / manifest["icon"]).is_file()
        assert (source / "licenses/RAYCAST-LICENSE").is_file()
        actual_modes = {entry["name"]: entry["mode"] for entry in manifest["commands"]}
        assert actual_modes == pin["ordinaryModes"] == {
            entry["name"]: entry["mode"] for entry in upstream["commands"]
        }
        assert sorted(actual_modes) == sorted(pin["ordinaryCommandIds"])
        for command in manifest["commands"]:
            assert command["launcher"]["id"] == f"extcmd:raycast.{pin['slug']}:{command['name']}"
            assert command["platforms"] == manifest["platforms"]


def check_encoding(wire, work):
    clipboard = {"hasFiles": False}
    write_ok = True

    def read(params):
        assert params == {"format": "content"}
        return clipboard

    def write(params):
        assert set(params) == {"text"}
        return {"ok": write_ok}

    with wire.Process("encoding-tools", work, "", effects={
        "host.clipboard.read": read,
        "host.clipboard.write": write,
    }) as process:
        text = "café 🚁\n"
        clipboard["text"] = text
        for name in ("md5", "sha1", "sha256", "sha512"):
            result = process.open(name, name)
            assert result["mode"] == "no-view"
            assert result["effects"][0]["style"] == "success"
            expected = hashlib.new(name, text.encode()).hexdigest()
            assert process.calls[-1] == ("host.clipboard.write", {"text": expected})
        result = process.open("encode", "base64-encode")
        assert result["effects"][0]["title"] == "Encoded to Base64"
        encoded = process.calls[-1][1]["text"]
        assert encoded == "Y2Fmw6kg8J+agQo="
        clipboard["text"] = encoded[:5] + "\n" + encoded[5:]
        process.open("decode", "base64-decode")
        assert process.calls[-1] == ("host.clipboard.write", {"text": text})

        for invalid in ("not encoded!", "Zg", "/w==", "Zg==\r\n", "Zh=="):
            clipboard["text"] = invalid
            result = process.open("invalid", "base64-decode")
            assert result["effects"][0]["style"] == "failure"
            assert process.calls[-1][0] == "host.clipboard.read"
            process.dispose("invalid")

        clipboard["text"] = "synthetic password"
        hashes = []
        for index in range(2):
            process.open(f"bcrypt-{index}", "bcrypt")
            method, result = process.calls[-1]
            assert method == "host.clipboard.write"
            assert re.fullmatch(r"\$2a\$10\$[./A-Za-z0-9]{53}", result["text"])
            hashes.append(result["text"])
        assert hashes[0] != hashes[1]

        clipboard["text"] = "a" * (1024 * 1024 // 4 * 3 + 1)
        result = process.open("large-output", "base64-encode")
        assert result["effects"][0]["style"] == "failure"
        assert "1 MiB" in result["message"]
        assert process.calls[-1][0] == "host.clipboard.read"
        clipboard["text"] = text
        write_ok = False
        result = process.open("write-failure", "base64-encode")
        assert result["effects"][0]["style"] == "failure"
        assert "Could not copy" in result["message"]
        clipboard["text"] = None
        result = process.open("no-text", "sha256")
        assert result["effects"][0]["style"] == "failure"
        assert process.calls[-1][0] == "host.clipboard.read"
        # Only the Windows fixture can exercise this gate without reading Finder.
        if os.name == "nt":
            clipboard.update(hasFiles=True, text="text alongside copied file")
            result = process.open("mac-only", "sha256")
            assert result["effects"][0]["style"] == "failure"
            assert "require macOS" in result["message"]
            assert process.calls[-1][0] == "host.clipboard.read"


def check_type_snob(wire, work):
    foreground = True
    selection = {"text": "—"}
    write_ok = True

    def visibility(params):
        nonlocal foreground
        foreground = params["visible"]

    def read_selection(params):
        assert not foreground and params == {"kind": "text"}
        return selection

    def launch(params):
        nonlocal foreground
        assert not foreground and params["commandName"] == "index"
        foreground = True
        return {"status": "accepted"}

    with wire.Process("type-snob", work, "", effects={
        "host.clipboard.write": lambda _: {"ok": write_ok},
        "host.clipboard.pasteText": lambda _: True,
        "host.window.visibility": visibility,
        "host.selection.read": read_selection,
        "host.window.launchCommand": launch,
    }) as process:
        catalog_file = ROOT / "type-snob/resources/characters.json"
        assert catalog_file.read_bytes() == (ROOT / "type-snob/upstream/src/characters.json").read_bytes()
        groups = json.loads(catalog_file.read_bytes())["sections"]
        catalog = [c for group in groups for c in group["characters"]]
        assert len(catalog) == 96
        initial = process.open("types", "index")
        props = initial["root"]["props"]
        assert props["__hasServerSearch"] is True and props["filtering"] is False
        assert props["isShowingDetail"] is True
        assert props["searchText"] == "" and not process.calls
        assert [item["props"]["title"] for item in initial["root"]["children"]] == [
            group["title"] for group in groups
        ]
        first_quote = wire.rows(initial)[0]
        assert first_quote["title"] == "Opening Double Quote"
        for path in first_quote["icon"]["source"].values():
            assert (ROOT / "type-snob/assets" / path).is_file()

        view = process.search("types", "&mdash;")
        assert wire.titles(view) == ["—"]
        row = view["root"]["children"][0]["children"][0]
        detail = row["children"][0]
        assert detail["type"] == "List.Item.Detail"
        assert "Em Dash" in detail["props"]["markdown"] and "Example:" in detail["props"]["markdown"]
        assert detail["children"][0]["children"][0]["props"]["text"] == "&mdash;"
        assert wire.titles(process.search("types", "left double")) == [
            "Opening Double Quote", "«"
        ]
        view = process.search("types", "em dash")
        assert wire.titles(view) == ["—"]

        def invoke(title, expected):
            act = wire.action(view, title, "—")
            process.act("types", act, text="attacker", html="<img>", value="other")
            assert process.calls[-1] == expected
            return act

        invoke("Copy to Clipboard", ("host.clipboard.write", {"text": "—"}))
        invoke("Paste in Active App", ("host.clipboard.pasteText", {"text": "—"}))
        entity_id = invoke("Copy HTML Entity", ("host.clipboard.write", {"text": "&mdash;"}))
        shortcut = next(a["shortcut"] for a in view["actions"] if a["id"] == entity_id)
        assert shortcut["key"] == "c"
        assert shortcut["modifiers"] == (["ctrl", "alt"] if os.name == "nt" else ["cmd", "opt"])
        old = invoke("Copy as Rich Text", ("host.clipboard.write", {
            "text": "—", "html": "<span>&mdash;</span>"
        }))
        write_ok = False
        process.act("types", old, error="Could not complete")
        write_ok = True

        quote_view = process.act("types", wire.dropdown(view), value="Quotes")
        assert not wire.rows(quote_view)
        before = len(process.calls)
        process.act("types", old, error="no longer available")
        process.act("types", wire.dropdown(quote_view), value="Forged section", error="Unknown section")
        process.call("types", "search-text-changed", searchText="é" * 513, error="oversized")
        assert len(process.calls) == before
        quote_view = process.search("types", "")
        assert len(wire.rows(quote_view)) == 10
        view = process.act("types", wire.dropdown(quote_view), value="Show All")
        assert len(wire.rows(view)) == len(catalog)

        selection_action = wire.action(view, "Search Selected Text")
        process.act("types", selection_action, text="forged")
        assert [method for method, _ in process.calls[-3:]] == [
            "host.window.visibility", "host.selection.read", "host.window.launchCommand"
        ]
        launch_context = process.calls[-1][1]["launchContext"]
        assert launch_context == {"searchText": "—", "section": "Show All", "selectionUnavailable": False}
        resulting_view = process.open("relaunch", "index", launch=launch_context)
        assert wire.titles(resulting_view) == ["—"]
        selection["text"] = "é" * 513
        process.act("types", selection_action)
        launch_context = process.calls[-1][1]["launchContext"]
        assert launch_context == {"searchText": "", "section": "Show All", "selectionUnavailable": True}
        resulting_view = process.open("oversized", "index", launch=launch_context)
        assert resulting_view["effects"][0]["title"] == "Selection unavailable"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    args = parser.parse_args()
    common = REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py"
    spec = importlib.util.spec_from_file_location("port_wire", common)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = args.bins.resolve(strict=True)
    check_pins()
    with TemporaryDirectory(prefix="tezbar-text-conversion-fixtures-") as directory:
        check_encoding(wire, Path(directory) / "encoding")
        check_type_snob(wire, Path(directory) / "type-snob")
    print("Encoding Tools and Type Snob JSONL fixtures passed")


if __name__ == "__main__":
    main()
