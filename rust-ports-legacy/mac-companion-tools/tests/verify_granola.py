"""Build and import only Granola on Apple Silicon against published beta.24."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import platform
import subprocess
from zipfile import ZipFile

from granola_http import exercise
from protocol import ROOT, manifest, run
from verify_macos import BETA24, LOCK, TARGET, TARGET_DIR, importer, run_installed, verify_pins


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("--cargo", required=True, type=Path)
    options = parser.parse_args()
    assert (platform.system(), platform.machine()) == ("Darwin", "arm64")
    checker = importer()
    host, cargo = options.host.resolve(), options.cargo.resolve()
    assert checker.digest(host) == BETA24, "Host does not match published Apple Silicon beta.24"
    verify_pins(checker.digest)
    env = dict(os.environ, PATH=f"{cargo.parent}:{os.environ['PATH']}",
               CARGO_TARGET_DIR=str(TARGET_DIR), CARGO_INCREMENTAL="0",
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_RELEASE_DEBUG="0",
               CARGO_PROFILE_TEST_DEBUG="0", CARGO_PROFILE_DEV_STRIP="none",
               CARGO_PROFILE_TEST_STRIP="none",
               DYLD_FALLBACK_LIBRARY_PATH=str(cargo.parent.parent / "lib"))
    rust = subprocess.check_output([cargo.parent / "rustc", "-Vv"], env=env, text=True)
    assert "release: 1.98.1\n" in rust and f"host: {TARGET}\n" in rust, rust
    proof_dir = ROOT / "granola/verification"
    proof_dir.mkdir(exist_ok=True)
    (proof_dir / "toolchain.log").write_text(rust, encoding="utf-8")

    def build(log_name, command, *flags):
        with (proof_dir / log_name).open("w", encoding="utf-8") as log:
            args = [cargo, command, "--locked", "--offline", "-j1", "--bin", "granola", *flags]
            print(" ".join(map(str, args)), file=log, flush=True)
            subprocess.run(args, cwd=ROOT, env=env, check=True, stdout=log, stderr=subprocess.STDOUT)

    with LOCK.open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        build("cargo-test.log", "test", "--no-default-features", "--lib")
        build("cargo-fixture.log", "build", "--features", "protocol-fixtures")
        fixture = TARGET_DIR / "debug/granola"
        run(fixture, proof_dir / "local-fixture.jsonl", fixture=True)
        exercise(fixture, proof_dir / "authenticated-fixture.jsonl")
        print("Granola synthetic HTTP and protocol suites passed", flush=True)
        build("cargo-production.log", "build", "--release", "--no-default-features")
        worker = TARGET_DIR / "release/granola"
        assert b"TEZBAR_GRANOLA_FIXTURE_PORT" not in worker.read_bytes()
        assert b"https://public-api.granola.ai" in worker.read_bytes()
        run(worker, proof_dir / "production.jsonl", fixture=False)
        native = manifest("granola")
        proof = checker.verify_import(host, ROOT / "granola", worker, native, archive_dir=proof_dir)
        archive = proof_dir / proof["archive"]
        assert checker.digest(archive) == proof["sha256"]
        assert checker.digest(worker) == proof["executableSha256"]
        with ZipFile(archive) as package:
            packaged = json.loads(package.read("extension.json"))
            assert packaged["commands"] == native["commands"]
            assert packaged["preferences"] == native["preferences"]
            assert packaged["files"][proof["executable"]] == proof["executableSha256"]
            assert "verification" not in {item.split("/")[0] for item in package.namelist()}
        installed = run_installed(checker, host, archive, native, proof, proof_dir / "installed.jsonl")
        assert installed["ok"] is True
        item = installed["result"]
        assert item["id"] == native["id"]
        artifact = {k: proof[k] for k in ("sha256", "executableSha256", "executable")}
        trusted = proof_dir / "trusted-manifest.json"
        trusted.write_text(json.dumps(dict(native, artifacts={TARGET: artifact}), indent=2) + "\n",
                           encoding="utf-8")
        proof.update(
            hostRelease="0.3.0-beta.24", hostSha256=BETA24, platform=TARGET,
            sourcePin=json.loads((ROOT / "source-pins.json").read_bytes())["granola"],
            commandModes={c["name"]: c["mode"] for c in native["commands"]},
            fixtureSha256=checker.digest(fixture),
            trustedManifest=trusted.name,
            trustedManifestSha256=checker.digest(trusted),
            proofFiles={p.name: checker.digest(p) for p in sorted(proof_dir.iterdir())
                        if p.suffix in {".jsonl", ".log"}},
            importResult={"ok": True, "id": item["id"], "installedExecutableVerified": True},
        )
        (proof_dir / "beta24-import.json").write_text(json.dumps(proof, indent=2) + "\n", encoding="utf-8")
    print("Granola production package and isolated beta.24 import passed", flush=True)


if __name__ == "__main__":
    main()
