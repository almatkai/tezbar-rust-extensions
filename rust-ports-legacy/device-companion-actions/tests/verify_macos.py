"""Build and verify the three device companion workers against released Tezbar beta.24."""
import argparse
import csv
import fcntl
import importlib.util
import json
import os
from pathlib import Path
import platform
import subprocess
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from protocol import ROOT, SLUGS, manifest, run

BETA24 = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"
TARGET = "aarch64-apple-darwin"
TARGET_DIR = Path("/tmp/tezbar-300-cargo")
LOCK = Path("/tmp/tezbar-300-cargo.lock")
VALIDATION = ROOT.parents[1] / "rust-ports-wave1"


def importer():
    spec = importlib.util.spec_from_file_location(
        "parent_import", VALIDATION / "parent-validation/verify-macos-wave2.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def verify_pins(digest):
    pins = json.loads((ROOT / "source-pins.json").read_bytes())
    with (VALIDATION / "queue.csv").open(encoding="utf-8", newline="") as queue:
        rows = {int(r["position"]): r for r in csv.DictReader(queue)}
    assert set(pins) == set(SLUGS)
    for slug, pin in pins.items():
        for key in ("storeId", "storeUrl", "sourceCommit"):
            assert rows[pin["waveRow"]][key] == pin[key]
        saved = ROOT / "upstream" / slug
        source_path = saved / "package.json"
        source, native = json.loads(source_path.read_bytes()), manifest(slug)
        assert native["author"] == source["author"]
        assert native["id"] == pin["nativeId"]
        assert native["replaces"] == [f"raycast.{slug}", pin["storeId"]]
        paths = pin["sourceFilesSha256"]
        for path, expected in paths.items():
            assert digest(saved / path) == expected, (slug, path)
        modes = {name: c["mode"] for name, c in pin["storeCommands"].items()}
        for metadata in (source, native):
            assert len(metadata["commands"]) == len(modes)
            assert {c["name"]: c["mode"] for c in metadata["commands"]} == modes
        assert all(c["launcher"]["id"] == f"extcmd:raycast.{slug}:{c['name']}" for c in native["commands"])
        for upstream, package in zip(source["commands"], native["commands"]):
            assert all(package[key] == value for key, value in upstream.items())
        assert native["repository"].endswith(f"/{pin['sourceCommit']}/{pin['sourcePath']}")
        assert digest(ROOT / slug / native["icon"]) == paths[native["icon"]]
        assert digest(ROOT / slug / "licenses/RAYCAST-LICENSE") == paths["RAYCAST-LICENSE"]
        assert all(author in (ROOT / slug / "NOTICE").read_text(encoding="utf-8")
                   for author in [source["author"], *source.get("contributors", []), *source.get("pastContributors", [])])


def run_installed(checker, host, archive, native, proof, trace):
    with TemporaryDirectory(prefix="tezbar-device-beta24-") as directory:
        profile = Path(directory)
        trusted = profile / "trusted.json"
        spec = ("sha256", "executableSha256", "executable")
        artifact = {key: proof[key] for key in spec}
        trusted.write_text(json.dumps(dict(native, artifacts={TARGET: artifact})), encoding="utf-8")
        env = {"PATH":"/usr/bin:/bin","HOME":directory,"TMPDIR":directory,
               "TEZBAR_CONFIG_DIR":str(profile/"config"),"TEZBAR_DATA_DIR":str(profile/"data")}
        result = checker.run_json([host,"--extensions-v3-import",trusted,archive], env)
        parent = profile / "data/extensions/packages" / native["id"]
        pointer = json.loads((parent / "active.json").read_bytes())
        directory = parent / "versions" / pointer["directory"]
        installed = directory / proof["executable"]
        installed_manifest = directory / "extension.json"
        metadata = json.loads(installed_manifest.read_bytes())
        assert metadata["author"] == native["author"]
        assert metadata["repository"] == native["repository"]
        assert metadata["replaces"] == native["replaces"]
        assert metadata["commands"] == native["commands"]
        with ZipFile(archive) as package:
            for name in (native["icon"], "NOTICE", "licenses/RAYCAST-LICENSE"):
                assert (directory / name).read_bytes() == package.read(name)
        assert checker.digest(installed) == proof["executableSha256"]
        run(installed, trace, fixture=False)
        return result, checker.digest(installed_manifest)


def main():
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument("host", type=Path)
    args.add_argument("--cargo", type=Path, required=True)
    args = args.parse_args()
    if (platform.system(), platform.machine()) != ("Darwin", "arm64"):
        raise SystemExit("Run on Apple Silicon")
    checker = importer()
    host, cargo = args.host.resolve(), args.cargo.resolve()
    if checker.digest(host) != BETA24:
        raise SystemExit("Host does not match published Apple Silicon beta.24")
    env = dict(os.environ, PATH=f"{cargo.parent}:{os.environ['PATH']}",
               CARGO_TARGET_DIR=str(TARGET_DIR), CARGO_INCREMENTAL="0",
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_RELEASE_DEBUG="0",
               CARGO_PROFILE_TEST_DEBUG="0", PYTHONDONTWRITEBYTECODE="1",
               DYLD_FALLBACK_LIBRARY_PATH=str(cargo.parent.parent / "lib"))
    rust = subprocess.check_output([cargo.parent / "rustc","-Vv"], env=env, text=True)
    assert "release: 1.98.1\n" in rust and f"host: {TARGET}\n" in rust, rust
    verify_pins(checker.digest)
    proof_dir = ROOT / "verification"
    packages = ROOT / "packages"
    proof_dir.mkdir(exist_ok=True)
    (proof_dir / "toolchain.log").write_text(rust)
    with TemporaryDirectory(prefix="tezbar-device-compile-") as folder, \
         (proof_dir / "automation-compile.log").open("w", encoding="utf-8") as log:
        for filename, language in (("quicktime.applescript", "AppleScript"), ("keyboard.js", "JavaScript")):
            subprocess.run(["/usr/bin/osacompile", "-l", language, "-o",
                            str(Path(folder) / (language + ".scpt")), ROOT / "src" / filename],
                           check=True, timeout=30, stdout=log, stderr=subprocess.STDOUT)
            print(f"{filename} compiled without running it.", file=log)

    def build(log, *flags):
        with (proof_dir / log).open("w", encoding="utf-8") as stream:
            cmd = [cargo, flags[0], "--locked", "--offline", "-j1", *flags[1:]]
            print(" ".join(map(str, cmd)), file=stream, flush=True)
            subprocess.run(cmd, cwd=ROOT, env=env, check=True, stdout=stream, stderr=subprocess.STDOUT)

    results = {}
    # Hold the wave build lock through executable verification and packaging.
    with LOCK.open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        build("cargo-test.log", "test", "--all-targets", "--features", "protocol-fixtures")
        build("cargo-fixture.log", "build", "--bins", "--features", "protocol-fixtures")
        for slug in SLUGS:
            run(TARGET_DIR / "debug" / slug, proof_dir / f"{slug}-fixture.jsonl", fixture=True)
            print(f"{slug} fixture passed", flush=True)
        build("cargo-production.log", "build", "--release", "--bins", "--no-default-features")
        for slug in SLUGS:
            worker = TARGET_DIR / "release" / slug
            native = manifest(slug)
            run(worker, proof_dir / f"{slug}-production.jsonl", fixture=False)
            proof = checker.verify_import(host, ROOT / slug, worker, native, archive_dir=packages)
            archive = packages / proof["archive"]
            assert checker.digest(archive) == proof["sha256"]
            assert checker.digest(worker) == proof["executableSha256"]
            with ZipFile(archive) as package:
                packaged = json.loads(package.read("extension.json"))
                member = next(info for info in package.infolist() if info.filename == proof["executable"])
                assert member.file_size == worker.stat().st_size
                assert packaged["files"][proof["executable"]] == proof["executableSha256"]
                assert packaged["commands"] == native["commands"]
            outcome, installed_digest = run_installed(
                checker, host, archive, native, proof, proof_dir / f"{slug}-installed.jsonl")
            proof["hostImport"] = outcome
            proof["installedManifestSha256"] = installed_digest
            proof.update(fixtureSha256=checker.digest(TARGET_DIR / "debug" / slug),
                         commandModes={c["name"]:c["mode"] for c in native["commands"]},
                         fixtureTrace=f"verification/{slug}-fixture.jsonl",
                         productionTrace=f"verification/{slug}-production.jsonl",
                         installedTrace=f"verification/{slug}-installed.jsonl")
            results[slug] = proof
            print(f"{slug} production and beta.24 import passed", flush=True)
    receipt = {"hostRelease":"0.3.0-beta.24","hostSha256":BETA24,"platform":TARGET,
               "toolchain":"1.98.1","cargoTargetDir":str(TARGET_DIR),"lock":str(LOCK),"results":results}
    (ROOT / "beta24-macos-import.json").write_text(json.dumps(receipt,indent=2)+"\n",encoding="utf-8")


if __name__ == "__main__":
    main()
