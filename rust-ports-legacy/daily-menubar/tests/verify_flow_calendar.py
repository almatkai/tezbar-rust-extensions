"""Verify Flow Timer and Menubar Calendar on Apple Silicon."""

import argparse
import importlib.util
import json
import platform
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from import_packages import PUBLISHED_HOST, PUBLISHED_HOST_SHA256, TARGET
from protocol import ROOT, load, pins, test_calendar, test_flow


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("fixtures", type=Path)
    parser.add_argument("production", type=Path)
    parser.add_argument("queue", type=Path)
    parser.add_argument("helper", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--calendar-only", action="store_true")
    args = parser.parse_args()
    assert (platform.system(), platform.machine()) == ("Darwin", "arm64")
    pins(args.queue)
    spec = importlib.util.spec_from_file_location("published_import", args.helper)
    helper = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helper)
    assert helper.digest(PUBLISHED_HOST) == PUBLISHED_HOST_SHA256

    args.output.mkdir(parents=True, exist_ok=True)
    packages = args.output / "packages"
    summary_path = args.output / "protocol-summary.json"
    receipt_path = args.output / "beta24-macos-import.json"
    checks = [("menubar-calendar", test_calendar)] if args.calendar_only else [
        ("flow", test_flow), ("menubar-calendar", test_calendar)
    ]
    summary = load(summary_path) if args.calendar_only else {}
    receipt = load(receipt_path) if args.calendar_only else {
        "hostRelease": "0.3.0-beta.24",
        "hostSha256": PUBLISHED_HOST_SHA256,
        "target": TARGET,
        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "scope": "Production archives imported into the released host using separate disposable profiles. Confirmation workflows ran in separate synthetic protocol fixtures.",
        "results": {},
    }
    assert receipt["hostSha256"] == PUBLISHED_HOST_SHA256 and receipt["target"] == TARGET
    with TemporaryDirectory(prefix="tezbar-flow-calendar-fixtures-") as folder:
        for slug, verify in checks:
            with (args.output / f"{slug}-protocol.jsonl").open("w", encoding="utf-8") as trace:
                summary[slug] = {"status": "passed", **verify(args.fixtures, Path(folder), trace)}
            summary[slug]["fixtureExecutableSha256"] = helper.digest(args.fixtures / slug)

            binary = args.production / slug
            architecture = subprocess.check_output(["/usr/bin/file", "-b", binary], text=True).strip()
            assert "Mach-O 64-bit executable arm64" in architecture, architecture
            data = binary.read_bytes()
            assert b"TEZBAR_FLOW_FIXTURE" not in data and b"TEZBAR_CALENDAR_FIXTURE" not in data
            manifest = load(ROOT / slug / "extension.json")
            result = helper.verify_import(PUBLISHED_HOST, ROOT / slug, binary, manifest, TARGET, packages)
            archive = packages / result["archive"]
            assert helper.digest(archive) == result["sha256"]
            with ZipFile(archive) as file:
                packaged_manifest = json.loads(file.read("extension.json"))
            artifact = {key: result[key] for key in ("sha256", "executable", "executableSha256")}
            trusted = dict(packaged_manifest, artifacts={TARGET: artifact})
            (packages / f"{slug}-trusted.json").write_text(json.dumps(trusted, indent=2) + "\n", encoding="utf-8")
            receipt["results"][manifest["id"]] = {"importStatus": "passed", "architecture": architecture, **result}
            print(f"{slug} protocol and released beta.24 import passed", flush=True)

    hashes = []
    for result in receipt["results"].values():
        assert helper.digest(packages / result["archive"]) == result["sha256"]
        hashes.append(f"{result['sha256']}  {result['archive']}")
    summary_path.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    receipt_path.write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
    (packages / "SHA256SUMS").write_text("\n".join(hashes) + "\n", encoding="ascii")


if __name__ == "__main__":
    main()
