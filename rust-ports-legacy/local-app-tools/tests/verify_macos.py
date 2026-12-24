"""Build, exercise, and import the same Apple Silicon worker artifacts."""

import argparse
import hashlib
import json
from pathlib import Path
import platform
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
REPO = ROOT.parents[1]
HOST = Path("/tmp/tezbar-wave1-google.88sjyz/Tezbar.app/Contents/MacOS/tezbar")
HOST_SHA256 = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"
PORTS = ("snippetslab", "logseq", "anybox", "screen-studio")


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def run(output, argv):
    with output.open("w", encoding="utf-8") as log:
        result = subprocess.run(argv, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT)
    print(output.read_text(encoding="utf-8"), end="", flush=True)
    result.check_returncode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("evidence", type=Path, help="New directory for verified packages and receipts")
    parser.add_argument("--host", type=Path, default=HOST)
    parser.add_argument("--queue", type=Path, default=REPO / "rust-ports-wave1/queue.csv")
    parser.add_argument("--wire", type=Path, default=REPO / "rust-ports-wave4/search-reference/tests/test_protocol.py")
    parser.add_argument("--verifier", type=Path, default=REPO / "rust-ports-wave1/parent-validation/verify-port-binaries.py")
    parser.add_argument("--port", action="append", choices=PORTS)
    parser.add_argument("--trace", action="store_true")
    args = parser.parse_args()
    if (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        parser.error("Run verification on Apple Silicon")
    if digest(args.host) != HOST_SHA256:
        parser.error("The host does not match the pinned beta.24 release")
    evidence = args.evidence.resolve()
    evidence.mkdir()
    ports = args.port or PORTS
    assert len(ports) == len(set(ports)), "Choose each port only once"
    run(evidence / "macos-build.log", ["/bin/sh", ROOT / "tests/build-macos.sh", *ports])
    binaries = ROOT / "binaries"
    hashes = {slug: digest(binaries / slug) for slug in ports}
    wire_args = [
        sys.executable, "-B", ROOT / "tests/test_protocol.py", binaries,
        "--queue", args.queue.resolve(), "--wire", args.wire.resolve(),
    ]
    for slug in ports:
        wire_args.extend(["--port", slug])
    if args.trace:
        wire_args += ["--trace", evidence / "wire.jsonl"]
    run(evidence / "macos-jsonl.log", wire_args)
    receipt = evidence / "beta24-macos-import.json"
    packages = evidence / "packages"
    argv = [
        sys.executable, "-B", args.verifier.resolve(), args.host.resolve(), receipt,
        "--archive-dir", packages,
    ]
    for slug in ports:
        argv.extend(["--port", ROOT / slug, binaries / slug])
    run(evidence / "beta24-import.log", argv)
    proof = json.loads(receipt.read_bytes())
    assert proof["hostSha256"] == HOST_SHA256
    results = {}
    for slug in ports:
        result = proof["results"][f"com.tezbar.native.{slug}"]
        assert result["importStatus"] == "passed"
        assert result["executableSha256"] == hashes[slug]
        assert digest(packages / result["archive"]) == result["sha256"]
        results[slug] = {"jsonl":"passed", **result}
    assert len(list(packages.iterdir())) == len(ports)
    (evidence / "verification.json").write_text(json.dumps({
        "platform":"aarch64-apple-darwin", "hostRelease":proof["hostRelease"],
        "hostSha256":HOST_SHA256, "sourcePinsSha256":digest(ROOT / "source-pins.json"),
        "cargoLockSha256":digest(ROOT / "Cargo.lock"), "results":results,
    }, indent=2) + "\n", encoding="utf-8")
    contents = sorted(path for path in evidence.rglob("*") if path.is_file())
    (evidence / "SHA256SUMS").write_text("".join(
        f"{digest(path)}  {path.relative_to(evidence).as_posix()}\n" for path in contents
    ), encoding="utf-8")


if __name__ == "__main__":
    main()
