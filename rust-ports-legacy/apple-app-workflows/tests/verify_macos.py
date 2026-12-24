"""Retain Apple Silicon JSONL traces and exact disposable beta.24 imports."""

import argparse
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from test_protocol import ROOT, SUITES, manifest, run, verify_pins

BETA24 = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"


def verifier():
    path = ROOT.parents[1] / "rust-ports-wave1/parent-validation/verify-macos-wave2.py"
    spec = importlib.util.spec_from_file_location("parent_import", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def check_applescript(log, xcode_only):
    """Compile the production scripts and exercise argv using a side-effect-free handler."""
    sources = [ROOT/"src/xcode.rs", ROOT/"src/xcode/cache.rs"]
    expected = {"TRASH", "ADD_PACKAGE"}
    if not xcode_only:
        sources.insert(0, ROOT/"src/facetime.rs")
        expected.add("CONTACTS")
    with TemporaryDirectory(prefix="tezbar-applescript-compile-") as folder, log.open("w", encoding="utf-8") as stream:
        names = set()
        for source in sources:
            for name, script in re.findall(r'const (CONTACTS|TRASH|ADD_PACKAGE): &str = r#"(.*?)"#;', source.read_text(encoding="utf-8"), re.S):
                subprocess.run(["/usr/bin/osacompile", "-o", str(Path(folder)/f"{name}.scpt"), "-e", script],
                               check=True, timeout=30, stdout=stream, stderr=subprocess.STDOUT)
                print(f"{name}: compiled", file=stream)
                names.add(name)
        assert names == expected
        arg = 'text with "quotes" and $(never)'
        result = subprocess.run(["/usr/bin/osascript", "-e", "on run argv\nreturn item 1 of argv\nend run", "--", arg],
                                check=True, timeout=10, capture_output=True, text=True)
        assert result.stdout.rstrip("\n") == arg, result
        print("osascript argument round-trip: passed", file=stream)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("--cargo", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, default=Path("/tmp/tezbar-300-cargo"))
    parser.add_argument("--xcode-only", action="store_true")
    args = parser.parse_args()
    if (platform.system(), platform.machine()) != ("Darwin","arm64"):
        parser.error("Run on Apple Silicon")
    checker = verifier()
    host, cargo, target = args.host.resolve(), args.cargo.resolve(), args.target_dir.resolve()
    if checker.digest(host) != BETA24:
        parser.error("Host does not match published Apple Silicon beta.24")
    verify_pins()
    evidence = ROOT / ("xcode/verification" if args.xcode_only else "verification")
    evidence.mkdir(exist_ok=True)
    check_applescript(evidence/"applescript-compile.log", args.xcode_only)
    packages = evidence if args.xcode_only else ROOT / "packages"
    slugs = ("xcode",) if args.xcode_only else SUITES
    bins = ["--bin", "xcode"] if args.xcode_only else ["--bins"]
    offline = ["--offline"] if args.xcode_only else []
    env = dict(os.environ, PATH=f"{cargo.parent}:{os.environ['PATH']}", CARGO_TARGET_DIR=str(target),
               CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_RELEASE_DEBUG="0",
               CARGO_PROFILE_TEST_DEBUG="0", PYTHONDONTWRITEBYTECODE="1",
               DYLD_FALLBACK_LIBRARY_PATH=str(cargo.parent.parent/"lib"))
    results = {}

    def cargo_run(log, *args):
        with (evidence / log).open("w", encoding="utf-8") as stream:
            cmd = [cargo, args[0], "--locked", *offline, "-j1", *args[1:]]
            subprocess.run(cmd, cwd=ROOT, env=env, check=True, stdout=stream, stderr=subprocess.STDOUT)

    with target.with_suffix(".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        cargo_run("cargo-test.log", "test", "--lib", "--features", "protocol-fixtures")
        cargo_run("cargo-fixture.log", "build", *bins, "--features", "protocol-fixtures")
        for slug in slugs:
            run(target/"debug"/slug, evidence/f"{slug}-fixture.jsonl", False)
            print(f"{slug}: executable fixture passed", flush=True)
        cargo_run("cargo-production.log", "build", "--release", *bins, "--no-default-features")
        for slug in slugs:
            native = manifest(slug)
            worker = target/"release"/slug
            run(worker, evidence/f"{slug}-production.jsonl", True)
            proof = checker.verify_import(host, ROOT/slug, worker, native, archive_dir=packages)
            archive = packages/proof["archive"]
            assert checker.digest(archive) == proof["sha256"]
            assert checker.digest(worker) == proof["executableSha256"]
            with ZipFile(archive) as zipped:
                embedded = json.loads(zipped.read("extension.json"))
                assert embedded["files"][proof["executable"]] == proof["executableSha256"]
                assert hashlib.sha256(zipped.read(proof["executable"])).hexdigest() == proof["executableSha256"]
            proof.update(importStatus="passed", testStatus="passed",
                         fixtureTrace=(evidence/f"{slug}-fixture.jsonl").relative_to(ROOT).as_posix(),
                         productionTrace=(evidence/f"{slug}-production.jsonl").relative_to(ROOT).as_posix(),
                         fixtureWorkerSha256=checker.digest(target/"debug"/slug))
            results[native["id"]] = proof
            print(f"{slug}: published beta.24 imported {proof['archive']} ({proof['sha256']})", flush=True)
    receipt = {"hostRelease":"0.3.0-beta.24","hostSha256":BETA24,"platform":checker.TARGET,
               "scope":"Fixture and production JSONL, exact locally built ZIPs in separate disposable profiles",
               "results":results}
    receipt_dir = evidence if args.xcode_only else ROOT
    (receipt_dir/"beta24-macos-import.json").write_text(json.dumps(receipt, indent=2)+"\n",encoding="utf-8")
    if args.xcode_only:
        sources = ("Cargo.toml", "Cargo.lock", "src/lib.rs", "src/bin/xcode.rs", "src/xcode.rs",
                   "src/xcode/cache.rs", "src/xcode/data.rs", "src/xcode/forms.rs",
                   "tests/test_protocol.py", "tests/verify_macos.py", "xcode/extension.json")
        (evidence/"source-inputs.sha256").write_text(
            "".join(f"{checker.digest(ROOT/path)}  {path}\n" for path in sources), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
