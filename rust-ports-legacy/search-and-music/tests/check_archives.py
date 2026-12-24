"""Verify receipt, manifest, code and license digests for the retained production ZIPs."""
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = ROOT / "packages"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def load(path):
    return json.loads(path.read_bytes())


def main():
    pins = load(ROOT / "source-pins.json")
    fixtures = load(ROOT / "fixture-evidence.json")
    imports = load(ROOT / "beta24-macos-import.json")
    sums = {name: sha for sha, name in (line.split() for line in (PACKAGES / "SHA256SUMS").read_text().splitlines())}
    assert imports["hostRelease"] == "0.3.0-beta.24"
    assert imports["platform"] == fixtures["target"] == "aarch64-apple-darwin"
    assert set(imports["results"]) == {pin["nativeId"] for pin in pins.values()}
    assert set(fixtures["results"]) == set(pins)
    assert set(sums) == {result["archive"] for result in imports["results"].values()}
    assert set(sums) == {path.name for path in PACKAGES.glob("*.zip")}
    for slug, pin in pins.items():
        production = imports["results"][pin["nativeId"]]
        fixture = fixtures["results"][slug]
        assert production["importStatus"] == fixture["status"] == "passed"
        assert fixture["commands"] == pin["ordinaryModes"]
        assert production["commands"] == list(pin["ordinaryModes"])
        archive = PACKAGES / production["archive"]
        assert digest(archive.read_bytes()) == sums[archive.name] == production["sha256"]
        with ZipFile(archive) as zipped:
            manifest = json.loads(zipped.read("extension.json"))
            source = load(ROOT / slug / "extension.json")
            assert set(zipped.namelist()) == set(manifest["files"]) | {"extension.json"}
            assert len(zipped.namelist()) == len(manifest["files"]) + 1
            assert {**manifest, "files": {}} == source
            for path, expected in manifest["files"].items():
                assert digest(zipped.read(path)) == expected, path
            executable = production["executable"]
            worker = zipped.read(executable)
            assert worker[:8] == bytes.fromhex("cffaedfe0c000001"), executable
            assert (zipped.getinfo(executable).external_attr >> 16) & 0o111, executable
            assert digest(worker) == production["executableSha256"]
            assert digest(worker) != fixture["fixtureExecutableSha256"]
            assert b"TEZBAR_SEARCH_MUSIC_FIXTURE_ORIGIN" not in worker
            assert zipped.read("NOTICE") == (ROOT / slug / "NOTICE").read_bytes()
            assert zipped.read("licenses/RAYCAST-LICENSE") == (ROOT / slug / "licenses/RAYCAST-LICENSE").read_bytes()
            licenses = json.loads(zipped.read("licenses/dependency-license-index.json"))
            assert licenses["targets"] == [imports["platform"]]
            for crate in licenses["dependencies"]:
                for path, expected in crate["documents"].items():
                    assert manifest["files"][path] == expected, path
        print(f"{archive.name}: verified")


if __name__ == "__main__":
    main()
