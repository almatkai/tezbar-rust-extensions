"""Verify locally built packages using the released Apple Silicon Tezbar importer."""

import importlib.util
import json
import platform
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VERIFY = ROOT.parents[1] / "rust-ports-wave1/parent-validation/verify-macos-wave2.py"
spec = importlib.util.spec_from_file_location("parent_macos_verify", VERIFY)
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

HOST_HASH = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"


def main():
    assert platform.system() == "Darwin" and platform.machine() == "arm64"
    host, bins, protocol = [Path(arg).resolve(strict=True) for arg in sys.argv[1:]]
    assert verify.digest(host) == HOST_HASH, "Expected the released beta.24 Mac host"
    pins = json.loads((ROOT / "source-pins.json").read_text())["sources"]
    coverage = json.loads(protocol.read_text())
    receipt = {"hostRelease":"0.3.0-beta.24","hostSha256":HOST_HASH,"platform":verify.TARGET,
               "rustToolchain": "1.98.1", "scope": "Locked local build, mock host actions and real importer with disposable homes",
               "results":{}}
    for slug, pin in pins.items():
        manifest = json.loads((ROOT / slug / "extension.json").read_text())
        results = verify.verify_import(host, ROOT / slug, bins / slug, manifest)
        receipt["results"][manifest["id"]] = {
            "slug":slug, "sourceCommit":pin["sourceCommit"], "testStatus":"passed",
            "protocolSuite":coverage[slug], "importStatus":"passed", **results,
        }
    print(json.dumps(receipt, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
