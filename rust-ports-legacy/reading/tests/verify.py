"""Verify exact beta.24 ZIP import and synthetic JSONL behavior on macOS."""
import argparse
import csv
import hashlib
import importlib.util
import json
from pathlib import Path
import platform
import subprocess
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
HOST_SHA = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"
TARGET = "aarch64-apple-darwin"


def load(path):
    spec = importlib.util.spec_from_file_location(path.stem, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def verify_pin(source, queue):
    pin = json.loads((source / "source-pin.json").read_bytes())
    manifest = json.loads((source / "extension.json").read_bytes())
    original = (source / "reference/package.json").read_bytes()
    with queue.open(encoding="utf-8", newline="") as stream:
        queued = next(row for row in csv.DictReader(stream) if int(row["position"]) == pin["waveRow"])
    for field in ("storeId", "storeUrl", "sourceCommit"):
        assert queued[field] == pin[field]
    assert hashlib.sha256(original).hexdigest() == pin["sourceManifestSha256"]
    upstream = json.loads(original)
    assert manifest["id"] == pin["nativeId"]
    assert [f"raycast.{source.name}", pin["storeId"]] == manifest["replaces"]
    assert (manifest["runtime"], manifest["execution"], manifest["protocolVersion"]) == ("rust", "process", 1)
    assert manifest["platforms"] == upstream["platforms"]
    assert {item["name"]: item["mode"] for item in manifest["commands"]} == pin["ordinaryModes"]
    assert {item["name"]: item["mode"] for item in upstream["commands"]} == pin["ordinaryModes"]
    for preference in upstream["preferences"]:
        if preference["type"] == "password":
            copy = next(item for item in manifest["preferences"] if item["name"] == preference["name"])
            assert copy["type"] == "password" and "default" not in copy
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("slug")
    parser.add_argument("proof_files", type=Path, help="Directory with queue.csv and the existing Tezbar verification helpers")
    parser.add_argument("--fixture", type=Path)
    parser.add_argument("--host", type=Path)
    parser.add_argument("--binary", type=Path)
    args = parser.parse_args()
    source = ROOT / args.slug
    manifest = verify_pin(source, args.proof_files / "queue.csv")
    if args.fixture:
        protocol = load(args.proof_files / "test_protocol.py")
        protocol.ROOT, protocol.BINS = ROOT, args.fixture.parent
        protocol.manifest = lambda slug: manifest
        suite = load(ROOT / "tests" / (args.slug.replace("-", "_") + ".py"))
        with TemporaryDirectory(prefix=f"tezbar-{args.slug}-fixtures-") as path:
            result = suite.verify(protocol, Path(path))
        evidence = dict(extensionId=manifest["id"], fixtureSha256=hashlib.sha256(args.fixture.read_bytes()).hexdigest(),
                        scope="Synthetic JSONL host and disposable fixtures", checks=result)
        (source / "fixture-evidence.json").write_text(json.dumps(evidence, indent=2) + "\n")
        print(json.dumps(evidence, indent=2))
    if args.host and args.binary:
        package = load(args.proof_files / "verify-macos-wave2.py")
        assert package.digest(args.host) == HOST_SHA and platform.machine() == "arm64"
        version = subprocess.check_output(["/usr/libexec/PlistBuddy", "-c", "Print CFBundleShortVersionString",
                                           args.host.parents[1] / "Info.plist"], text=True).strip()
        assert version == "0.3.0-beta.24", version
        architecture = subprocess.check_output(["/usr/bin/lipo", "-archs", args.binary], text=True).strip()
        assert architecture == "arm64", architecture
        result = package.verify_import(args.host, source, args.binary, manifest, TARGET, source / "packages")
        proof = dict(hostRelease=version, hostSha256=HOST_SHA, target=TARGET,
                     extensionId=manifest["id"], importStatus="passed",
                     scope="Default-feature ZIP import in a disposable profile, installed SHA and --protocol-info checked",
                     **result)
        (source / "beta24-macos-import.json").write_text(json.dumps(proof, indent=2) + "\n")

        # Keep the exact trusted manifest needed to reproduce the default ZIP import.
        from zipfile import ZipFile
        archive = source / "packages" / result["archive"]
        with ZipFile(archive) as zip_file:
            sealed_manifest = json.loads(zip_file.read("extension.json"))
        sealed_manifest["artifacts"] = {TARGET: {key: result[key] for key in ("sha256", "executable", "executableSha256")}}
        (source / "packages" / "trusted-manifest.json").write_text(json.dumps(sealed_manifest, indent=2) + "\n")
        print(json.dumps(proof, indent=2))


if __name__ == "__main__":
    main()
