"""Build fixture and default arm64 binaries, then import the default ZIPs into beta.24."""

import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys

from test_protocol import REPO, ROOT, TESTS


HOST = Path("/tmp/tezbar-wave1-google.88sjyz/Tezbar.app/Contents/MacOS/tezbar")
HOST_SHA256 = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"
TOOLCHAIN = Path("/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin")
TARGET = Path("/tmp/tezbar-300-cargo")


def digest(path):
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(block)
    return checksum.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, default=HOST)
    parser.add_argument("--toolchain", type=Path, default=TOOLCHAIN)
    parser.add_argument("--target-dir", type=Path, default=TARGET)
    parser.add_argument("--evidence", type=Path, default=ROOT / "verification")
    args = parser.parse_args()
    if (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        parser.error("Run verification on Apple Silicon")
    if digest(args.host) != HOST_SHA256:
        parser.error("Host binary differs from the pinned beta.24 release")

    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    target = args.target_dir.resolve()
    env = dict(os.environ, PATH=f"{args.toolchain}:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",
               CARGO_TARGET_DIR=str(target), CARGO_INCREMENTAL="0",
               CARGO_PROFILE_DEV_STRIP="none", CARGO_PROFILE_RELEASE_STRIP="none")
    cargo = str(args.toolchain / "cargo")
    suite = ROOT / "tests/test_protocol.py"
    verifier = REPO / "rust-ports-wave1/parent-validation/verify-port-binaries.py"
    results = {slug: {} for slug in TESTS}

    def run(log, argv):
        print(f"Running {log}", flush=True)
        with (evidence / log).open("w", encoding="utf-8") as stream:
            result = subprocess.run(argv, cwd=ROOT, env=env, stdout=stream, stderr=subprocess.STDOUT)
        if result.returncode:
            print((evidence / log).read_text(encoding="utf-8", errors="replace"), flush=True)
        return result.returncode == 0

    with target.with_suffix(".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        for name, profile, flags in (
            ("fixture", "debug", ["--features", "fixture"]),
            ("default", "release", ["--release", "--no-default-features"]),
        ):
            for slug in TESTS:
                built = run(f"{slug}-{name}-build.log", [cargo, "build", "--locked", "-j1", "--bin", slug, *flags])
                passed = built and run(f"{slug}-{name}-jsonl.log", [
                    sys.executable, suite, target / profile, slug, *(["--fixture"] if name == "fixture" else []),
                ])
                results[slug][name] = "passed" if passed else "test failed" if built else "build failed"
                if name == "default" and built:
                    results[slug]["executableSha256"] = digest(target / profile / slug)
        receipts = evidence / "beta24-macos-import.json"
        argv = [sys.executable, verifier, args.host, receipts, "--archive-dir", evidence / "packages"]
        for slug, result in results.items():
            if "executableSha256" in result:
                argv.extend(["--port", ROOT / slug, target / "release" / slug])
        if len(argv) > 6:
            run("beta24-import.log", argv)
        imports = json.loads(receipts.read_bytes())["results"] if receipts.is_file() else {}
        for slug, result in results.items():
            native_id = json.loads((ROOT / slug / "extension.json").read_bytes())["id"]
            proof = imports.get(native_id, {})
            result["import"] = proof.get("importStatus", "not run")
            if result["import"] == "passed":
                assert proof["executableSha256"] == result["executableSha256"]
    summary = {
        "hostRelease": "0.3.0-beta.24",
        "hostSha256": HOST_SHA256,
        "machine": "aarch64-apple-darwin",
        "fixtureSuite": "tests/test_protocol.py",
        "defaultSuite": "tests/test_protocol.py",
        "results": results,
    }
    (evidence / "verification.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    files = sorted(path for path in evidence.rglob("*") if path.is_file() and path.name != "SHA256SUMS")
    (evidence / "SHA256SUMS").write_text("".join(
        f"{digest(path)}  {path.relative_to(evidence).as_posix()}\n" for path in files
    ), encoding="utf-8")
    print(json.dumps(summary, indent=2), flush=True)
    return int(any(any(result[key] != "passed" for key in ("fixture", "default", "import"))
                   for result in results.values()))


if __name__ == "__main__":
    raise SystemExit(main())
