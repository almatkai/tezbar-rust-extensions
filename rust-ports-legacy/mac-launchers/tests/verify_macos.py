"""Build workers serially and retain production ZIPs that pass beta.24 import."""

import argparse
import fcntl
import importlib.util
import json
import os
from pathlib import Path
import platform
import subprocess
import sys

from test_protocol import ROOT, REPO, TESTS


BETA24_SHA256 = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("--target-dir", type=Path, default=Path("/tmp/tezbar-300-cargo"))
    parser.add_argument("--cargo", type=Path, required=True)
    parser.add_argument("--port", action="append", choices=tuple(TESTS))
    args = parser.parse_args()
    if (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        parser.error("Run verification on Apple Silicon")

    verifier = REPO / "rust-ports-wave1/parent-validation/verify-macos-wave2.py"
    spec = importlib.util.spec_from_file_location("beta24_import", verifier)
    checker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(checker)
    host = args.host.resolve()
    if checker.digest(host) != BETA24_SHA256:
        parser.error("Host binary does not match the published Apple Silicon beta.24")

    target = args.target_dir.resolve()
    cargo = args.cargo.resolve()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target),
               PATH=str(cargo.parent) + os.pathsep + os.environ["PATH"])
    ports = args.port or list(TESTS)
    failures = []
    with target.with_suffix(".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        subprocess.run([cargo, "test", "--locked", "-j1", "--lib"], cwd=ROOT, env=env, check=True)
        for slug in ports:
            source = ROOT / slug
            try:
                subprocess.run([cargo, "build", "--locked", "-j1", "--features", "fixture", "--bin", slug],
                               cwd=ROOT, env=env, check=True)
                subprocess.run([sys.executable, ROOT / "tests/test_protocol.py", target / "debug", slug],
                               cwd=ROOT, check=True)
                subprocess.run([cargo, "build", "--locked", "-j1", "--release", "--no-default-features", "--bin", slug],
                               cwd=ROOT, env=env, check=True)
                manifest = json.loads((source / "extension.json").read_bytes())
                proof = checker.verify_import(host, source, target / "release" / slug, manifest,
                                              archive_dir=source / "packages")
                proof.update(importStatus="passed", testStatus="passed", protocolSuite="tests/test_protocol.py")
                receipt = {
                    "hostRelease": "0.3.0-beta.24",
                    "hostSha256": BETA24_SHA256,
                    "platform": checker.TARGET,
                    "scope": "Feature-gated fixture worker and exact production ZIP import into a fresh beta.24 profile",
                    "results": {manifest["id"]: proof},
                }
                (source / "beta24-macos-import.json").write_text(
                    json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
                print(f"{slug} imported {proof['archive']} ({proof['sha256']})", flush=True)
            except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
                failures.append(slug)
                print(f"{slug} verification failed: {error}", file=sys.stderr, flush=True)
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
