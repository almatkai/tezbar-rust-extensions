"""Import the retained production archives into the published Apple Silicon beta.24."""

import argparse
import hashlib
import importlib.util
import json
import platform
import subprocess
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
SLUGS = ("flow", "menubar-weather", "menubar-calendar")
TARGET = "aarch64-apple-darwin"
PUBLISHED_HOST = Path("/tmp/tezbar-wave1-google.88sjyz/Tezbar.app/Contents/MacOS/tezbar")
PUBLISHED_HOST_SHA256 = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("bins", type=Path)
    parser.add_argument("helper", type=Path)
    parser.add_argument("--host", type=Path, default=PUBLISHED_HOST)
    args = parser.parse_args()
    assert platform.system() == "Darwin" and platform.machine() == "arm64"
    helper_spec = importlib.util.spec_from_file_location("published_import", args.helper)
    helper = importlib.util.module_from_spec(helper_spec)
    helper_spec.loader.exec_module(helper)
    assert helper.digest(args.host) == PUBLISHED_HOST_SHA256, "Unexpected published beta.24 host"
    packages = ROOT / "packages"
    evidence = ROOT / "evidence"
    evidence.mkdir(exist_ok=True)
    receipt = {
        "hostRelease": "0.3.0-beta.24",
        "hostSha256": helper.digest(args.host),
        "target": TARGET,
        "scope": "Exact production package archives imported by the published host in separate disposable profiles. Installed executable integrity and protocol metadata verified.",
        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "results": {},
    }
    hashes = []
    for slug in SLUGS:
        source = ROOT / slug
        manifest = json.loads((source / "extension.json").read_text(encoding="utf-8"))
        binary = args.bins / slug
        artifact_type = subprocess.check_output(["/usr/bin/file", "-b", binary], text=True).strip()
        assert "Mach-O 64-bit executable arm64" in artifact_type, artifact_type
        with binary.open("rb") as stream:
            data = stream.read()
        for fixture_hook in (b"TEZBAR_FLOW_FIXTURE", b"TEZBAR_CALENDAR_FIXTURE",
                             b"TEZBAR_WEATHER_FIXTURE_ORIGIN"):
            assert fixture_hook not in data, slug
        result = helper.verify_import(args.host, source, binary, manifest, TARGET, packages)
        archive_path = packages / result["archive"]
        assert helper.digest(archive_path) == result["sha256"]
        with ZipFile(archive_path) as archive:
            packaged_manifest = json.loads(archive.read("extension.json"))
            members = set(archive.namelist()) - {"extension.json"}
            assert members == packaged_manifest["files"].keys()
            assert {"NOTICE", "licenses/RAYCAST-LICENSE", manifest["icon"]} <= members
            for name in members:
                assert hashlib.sha256(archive.read(name)).hexdigest() == packaged_manifest["files"][name]
        artifact = {key: result[key] for key in ("sha256", "executable", "executableSha256")}
        trusted = dict(packaged_manifest, artifacts={TARGET: artifact})
        (packages / f"{slug}-trusted.json").write_text(json.dumps(trusted, indent=2) + "\n", encoding="utf-8")
        receipt["results"][manifest["id"]] = {"importStatus": "passed", "architecture": artifact_type, **result}
        hashes.append(f"{result['sha256']}  {archive_path.name}")
        print(slug, "published beta.24 import passed", flush=True)
    (packages / "SHA256SUMS").write_text("\n".join(hashes) + "\n", encoding="ascii")
    (evidence / "beta24-macos-import.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
