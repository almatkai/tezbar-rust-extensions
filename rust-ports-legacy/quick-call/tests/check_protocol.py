"""Exercise the compiled Phone Call worker without opening the phone app."""

import argparse
import importlib.util
from pathlib import Path
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
HARNESS = ROOT.parents[1] / "rust-ports-wave4/search-reference/tests/test_protocol.py"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT.parent
    wire.BINS = args.bins.resolve(strict=True)

    state = {"selection": "(202) 555-0110", "clipboard": "+1-202-555-0120"}
    opened = {"ok": True}
    effects = {
        "host.window.visibility": lambda _: None,
        "host.selection.read": lambda _: state["selection"],
        "host.clipboard.read": lambda _: state["clipboard"],
        "host.shell.open": lambda _: opened,
    }
    with TemporaryDirectory(prefix="tezbar-quick-call-qa-") as directory:
        with wire.Process("quick-call", Path(directory), "", effects=effects) as worker:
            typed = worker.open("typed", "quick-call", arguments={"number": "+1 (202) 555-0100"})
            assert typed["mode"] == "no-view"
            assert worker.calls == [("host.shell.open", {"target": "tel://+12025550100"})]

            worker.open("selection", "quick-call")
            assert worker.calls[-3:] == [
                ("host.window.visibility", {"visible": False}),
                ("host.selection.read", {"kind": "text"}),
                ("host.shell.open", {"target": "tel://2025550110"}),
            ]

            state["selection"] = ""
            worker.open("clipboard", "quick-call")
            assert worker.calls[-2:] == [
                ("host.clipboard.read", {"format": "text"}),
                ("host.shell.open", {"target": "tel://+12025550120"}),
            ]

            count = len(worker.calls)
            invalid = worker.open("invalid", "quick-call", arguments={"number": "https://example.invalid/55501"})
            assert "phone number" in invalid["message"] and len(worker.calls) == count
            worker.call("typed", "refresh-session")
            assert len(worker.calls) == count

            opened["ok"] = False
            worker.open("denied", "quick-call", arguments={"number": "2025550130"}, error="could not open")
    print("Quick Phone Call passed typed, selection and clipboard inputs and safe host error handling")


if __name__ == "__main__":
    main()
