"""Exercise the local catalogs over beta.24 JSONL with simulated clipboards."""

import argparse
import importlib.util
from pathlib import Path
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
HARNESS = ROOT.parents[1] / "rust-ports-wave4/search-reference/tests/test_protocol.py"


def git_fixture(wire, data, effects):
    with wire.Process("git-commands", data, "", effects=effects) as worker:
        view = worker.open("main", "search-commands")
        assert view["root"]["props"]["__hasServerSearch"] is True
        assert len(wire.rows(view)) == 234
        assert all(row["icon"]["source"] == "●" for row in wire.rows(view))
        view = worker.search("main", "status")
        assert wire.rows(view)[0]["subtitle"] == "git status"
        alias = wire.rows(view)[0]["title"]
        stale = wire.action(view, "Copy Command", alias)
        view = worker.act("main", stale)
        assert worker.calls[-1] == ("host.clipboard.write", {"text": "git status"})
        with_recent = [node["props"]["title"] for node in view["root"]["children"]]
        assert "Recent" in with_recent
        worker.call("main", "invoke-action", actionId=stale, error="no longer available")
        view = worker.act("main", wire.action(view, "Pin", alias))
        assert view["root"]["children"][0]["props"]["title"] == "Pinned"
        view = worker.act("main", wire.action(view, "Paste Alias", alias))
        assert worker.calls[-1] == ("host.clipboard.pasteText", {"text": alias})
        view = worker.act("main", wire.action(view, "Toggle Details", alias))
        assert view["root"]["props"]["isShowingDetail"] is True

    with wire.Process("git-commands", data, "", effects=effects) as worker:
        view = worker.open("reopen", "search-commands", preferences={
            "MaxPins": "0", "MaxRecent": "0", "ShowTypeIcon": False, "IconPinColored": False,
        })
        assert view["root"]["props"]["isShowingDetail"] is True
        assert len(view["root"]["children"]) == 1
        pins = [row for row in wire.rows(view) if "icon" in row]
        assert len(pins) == 1
        assert pins[0]["icon"] == {"source": "◆", "tintColor": "secondaryText"}
        assert pins[0]["accessories"] == [{"text": "Pinned"}]
        view = worker.search("reopen", "status")
        assert wire.action(view, "Unpin", alias)
        view = worker.act("reopen", wire.action(view, "Unpin", alias))
        assert wire.action(view, "Pin", alias)


def claude_fixture(wire, data, effects):
    with wire.Process("claude-code-cheatsheet", data, "", effects=effects) as worker:
        view = worker.open("main", "index")
        assert view["root"]["props"]["__hasServerSearch"] is True
        assert len(view["root"]["children"]) == 6
        category = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = worker.act("main", category, value="environment")
        assert len(view["root"]["children"]) == 1
        view = worker.search("main", "ANTHROPIC_API_KEY")
        assert wire.titles(view) == ["ANTHROPIC_API_KEY"]
        worker.act("main", wire.action(view, "Copy to Clipboard", "ANTHROPIC_API_KEY"))
        assert worker.calls[-1] == (
            "host.clipboard.write", {"text": 'export ANTHROPIC_API_KEY="your_key_here"'}
        )
        view = worker.act("main", wire.action(view, "Show Details", "ANTHROPIC_API_KEY"))
        assert view["root"]["type"] == "Detail"
        assert view["actions"][0]["title"] == "Copy Usage"
        assert "ANTHROPIC_API_KEY" in view["root"]["props"]["markdown"]
        back = view["root"]["props"]["backActionId"]
        view = worker.act("main", back)
        assert view["root"]["type"] == "List"
        assert wire.titles(view) == ["ANTHROPIC_API_KEY"]
        view = worker.search("main", "")
        category = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = worker.act("main", category, value="thinking")
        keyword = wire.titles(view)[0]
        view = worker.act("main", wire.action(view, "Show Details", keyword))
        assert view["actions"][0]["title"] == "Copy Keyword"
        worker.act("main", wire.action(view, "Paste Keyword"))
        assert worker.calls[-1] == ("host.clipboard.pasteText", {"text": keyword})
        worker.act("main", wire.action(view, "Copy Example"))
        assert worker.calls[-1][0] == "host.clipboard.write"
        assert worker.calls[-1][1]["text"].startswith("Design a scalable microservices")
        worker.act("main", wire.action(view, "Paste Example"))
        assert worker.calls[-1][0] == "host.clipboard.pasteText"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = args.bins.resolve(strict=True)
    effects = {"host.clipboard.write": lambda _: {"ok": True},
               "host.clipboard.pasteText": lambda _: {"ok": True}}
    with TemporaryDirectory(prefix="tezbar-reference-catalogs-qa-") as directory:
        git_fixture(wire, Path(directory) / "git", effects)
        claude_fixture(wire, Path(directory) / "claude", effects)
    print("Git Commands and Claude Code Cheatsheet executable protocol fixtures passed")


if __name__ == "__main__":
    main()
