"""Run serial Apple Silicon builds and import the exact default ZIPs into beta.24."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from test_protocol import ROOT, REPO, SLUGS, pins, sha

PUBLISHED = Path("/tmp/tezbar-wave1-google.88sjyz/Tezbar.app/Contents/MacOS/tezbar")
HOST_SHA256 = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"
HOST_COMMIT = "03cc54055b87eba19073d6d3412e3f5a5aa18cae"
TOOLCHAIN = Path("/Users/me/.rustup/toolchains/1.98.1-aarch64-apple-darwin/bin")
TARGET = Path("/tmp/tezbar-300-cargo")
LOCK = Path("/tmp/tezbar-300-cargo.lock")
TRIPLE = "aarch64-apple-darwin"
VALIDATOR = REPO / "rust-ports-wave1/parent-validation/verify-port-binaries.py"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, default=PUBLISHED)
    parser.add_argument("--toolchain", type=Path, default=TOOLCHAIN)
    parser.add_argument("--port", choices=SLUGS, help="Build and verify a single port")
    parser.add_argument("--evidence", type=Path)
    args = parser.parse_args()
    assert (platform.system(), platform.machine()) == ("Darwin", "arm64")
    assert sha(args.host) == HOST_SHA256, "Unexpected published beta.24 host hash"
    pins()
    slugs = (args.port,) if args.port else SLUGS
    build_targets = ["--bin", args.port] if args.port else ["--bins"]
    default_evidence = (ROOT / args.port if args.port else ROOT) / "verification"
    evidence = (args.evidence or default_evidence).resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, PATH=f"{args.toolchain}:/opt/homebrew/bin:/usr/bin:/bin",
               CARGO_TARGET_DIR=str(TARGET), CARGO_INCREMENTAL="0", PYTHONDONTWRITEBYTECODE="1")
    cargo = str(args.toolchain / "cargo")
    checks = {}
    results = {}

    def run(log, command, child_env=env):
        print(f"Running {log}", flush=True)
        with (evidence / log).open("w", encoding="utf-8") as output:
            result = subprocess.run(command, env=child_env, cwd=ROOT, stdout=output, stderr=subprocess.STDOUT)
        if result.returncode:
            print((evidence / log).read_text(), flush=True)
        checks[log] = result.returncode == 0
        return checks[log]

    with TemporaryDirectory(prefix="tezbar-wave12-staged-") as staged:
        staged = Path(staged)
        if not run("beta24-host-version.log", [args.host, "--version"]):
            return 1
        version = json.loads((evidence / "beta24-host-version.log").read_bytes())
        assert version["version"] == "0.3.0-beta.24" and version["source"] == HOST_COMMIT
        with LOCK.open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            for mode, profile, flags in (
                ("fixture", "debug", ["--features", "fixture"]),
                ("production", "release", ["--release", "--no-default-features"]),
            ):
                if not run(f"{mode}-build.log", [cargo, "build", "--locked", "--offline", "-j1", *build_targets, *flags]):
                    return 1
                directory = staged / mode
                directory.mkdir()
                for slug in slugs:
                    shutil.copy2(TARGET / profile / slug, directory / slug)
        fixture_suite = ROOT / "tests/test_protocol.py"
        for slug in slugs:
            run(f"{slug}-fixture.log", [sys.executable, fixture_suite, staged / "fixture", "--fixture", "--port", slug])
        receipts = evidence / "beta24-macos-import.json"
        import_command = [sys.executable, VALIDATOR, args.host, receipts, "--archive-dir", evidence / "packages"]
        for slug in slugs:
            import_command.extend(["--port", ROOT / slug, staged / "production" / slug])
        run("beta24-import.log", import_command)
        proofs = json.loads(receipts.read_bytes())["results"]
        for slug in slugs:
            proof = proofs[f"com.tezbar.native.{slug}"]
            if proof["importStatus"] != "passed":
                continue
            archive = evidence / "packages" / proof["archive"]
            assert sha(archive) == proof["sha256"]
            assert sha(staged / "production" / slug) == proof["executableSha256"]
            with TemporaryDirectory(prefix=f"tezbar-wave12-installed-{slug}-") as profile:
                profile = Path(profile)
                host_env = {"PATH": "/usr/bin:/bin", "HOME": str(profile), "TMPDIR": str(profile),
                            "TEZBAR_CONFIG_DIR": str(profile / "config"), "TEZBAR_DATA_DIR": str(profile / "data")}
                with ZipFile(archive) as package:
                    manifest = json.loads(package.read("extension.json"))
                manifest["artifacts"] = {TRIPLE: {k: proof[k] for k in ("sha256", "executable", "executableSha256")}}
                trusted = profile / "trusted.json"
                trusted.write_text(json.dumps(manifest))
                if not run(f"{slug}-installed-import.log", [args.host, "--extensions-v3-import", trusted, archive], host_env):
                    continue
                installed_root = profile / "data/extensions/packages" / manifest["id"]
                pointer = json.loads((installed_root / "active.json").read_bytes())
                binary = installed_root / "versions" / pointer["directory"] / proof["executable"]
                assert sha(binary) == proof["executableSha256"]
                run(f"{slug}-installed-jsonl.log", [sys.executable, fixture_suite, binary.parent, "--port", slug])
                results[slug] = {
                    "zip": proof["archive"], "zipSha256": proof["sha256"], "executableSha256": proof["executableSha256"],
                    "fixture": checks[f"{slug}-fixture.log"], "installed": checks[f"{slug}-installed-jsonl.log"],
                }
    summary = {"hostRelease": "0.3.0-beta.24", "hostCommit": HOST_COMMIT,
               "hostSha256": HOST_SHA256, "machine": TRIPLE,
               "checks": checks, "results": results}
    (evidence / "verification.json").write_text(json.dumps(summary, indent=2) + "\n")
    paths = sorted(path for path in evidence.rglob("*") if path.is_file() and path.name != "SHA256SUMS")
    (evidence / "SHA256SUMS").write_text("".join(
        f"{sha(path)}  {path.relative_to(evidence).as_posix()}\n" for path in paths))
    return int(not all(checks.values()) or len(results) != len(slugs))


if __name__ == "__main__":
    raise SystemExit(main())
