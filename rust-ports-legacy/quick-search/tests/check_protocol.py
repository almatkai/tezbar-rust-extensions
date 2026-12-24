"""Verify browser handoff requests without reading desktop data or opening URLs."""

import argparse
import importlib.util
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import parse_qs, unquote, urlsplit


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

    state = {"visible": True, "selection": "rust-lang/rust", "clipboard": "Bonjour / #café", "open": True}

    def visibility(params):
        state["visible"] = params["visible"]

    def selection(_):
        assert not state["visible"]
        return state["selection"]

    effects = {
        "host.window.visibility": visibility,
        "host.selection.read": selection,
        "host.clipboard.read": lambda _: state["clipboard"],
        "host.shell.open": lambda _: {"ok": state["open"]},
    }
    with TemporaryDirectory(prefix="tezbar-quick-search-qa-") as directory:
        with wire.Process("quick-search", Path(directory), "", effects=effects) as host:
            def last_url():
                method, params = host.calls[-1]
                assert method == "host.shell.open"
                return urlsplit(params["target"])

            google = host.open("google", "google-search", launch={"fallbackText": "  c++ & café  "})
            assert google["mode"] == "no-view"
            url = last_url()
            assert url.netloc == "google.com" and url.path == "/search"
            assert parse_qs(url.query) == {"q": ["c++ & café"]}
            assert len(host.calls) == 1

            host.open("github", "github-search", launch={"fallbackText": "Tezbar Rust"})
            url = last_url()
            assert url.netloc == "github.com" and parse_qs(url.query) == {"q": ["Tezbar Rust"]}
            host.open("url", "github-search", launch={"fallbackText": "https://example.invalid/page"})
            assert last_url().geturl() == "https://example.invalid/page"

            host.open("repo", "github-repo")
            assert last_url().geturl() == "https://github.com/rust-lang/rust"
            assert [name for name, _ in host.calls[-3:]] == [
                "host.window.visibility", "host.selection.read", "host.shell.open"
            ]
            state["selection"] = "  "
            host.open("translate", "deepl-trans")
            url = last_url()
            assert url.netloc == "deepl.com" and url.path == "/translator"
            assert unquote(url.fragment) == "auto/auto/Bonjour / #café"
            assert host.calls[-2][0] == "host.clipboard.read"

            count = len(host.calls)
            rejected = host.open("bad-repo", "github-repo", launch={"fallbackText": "https://example.invalid/rust"})
            assert "github.com" in rejected["message"] and len(host.calls) == count
            too_long = host.open("large", "google-search", launch={"fallbackText": "x" * 8193})
            assert "too long" in too_long["message"] and len(host.calls) == count
            host.call("google", "refresh-session")
            assert len(host.calls) == count

            state["clipboard"] = "   "
            missing = host.open("missing", "github-search")
            assert "Select or copy" in missing["message"]
            state["open"] = False
            host.open("denied", "google-search", launch={"fallbackText": "test"}, error="could not open")

    print("Quick Search passed all four commands with simulated selection, clipboard and browser effects")


if __name__ == "__main__":
    main()
