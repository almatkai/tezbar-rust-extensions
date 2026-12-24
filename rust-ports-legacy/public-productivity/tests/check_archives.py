"""Check retained ZIPs, arm64 binary identity, import receipts and fixture separation."""
import hashlib
import json
from pathlib import Path
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = ROOT / "packages"
EVIDENCE = ROOT / "evidence"
FIXTURE_MARKER = b"TEZBAR_PUBLIC_PRODUCTIVITY_FIXTURE_ORIGIN"
HOST_SHA = "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    fixture = json.loads((EVIDENCE / "fixture.json").read_bytes())
    expected = {}
    for line in (PACKAGES / "SHA256SUMS").read_text().splitlines():
        sha, relative = line.split(maxsplit=1)
        expected[relative] = sha
    assert len(expected) == 6
    for variant in ("fixture", "production"):
        imports = json.loads((EVIDENCE / f"beta24-{variant}-import.json").read_bytes())
        assert imports["hostRelease"] == "0.3.0-beta.24"
        assert imports["hostSha256"] == HOST_SHA and imports["platform"] == "aarch64-apple-darwin"
        assert len(imports["results"]) == 3
        for slug, commands in fixture["passed"].items():
            pin = json.loads((ROOT / slug / "source-pin.json").read_bytes())
            proof = imports["results"][pin["nativeId"]]
            assert proof["commands"] == commands and proof["importStatus"] == "passed"
            relative = f"{variant}/{proof['archive']}"
            path = PACKAGES / relative
            assert digest(path.read_bytes()) == proof["sha256"] == expected.pop(relative)
            with ZipFile(path) as package:
                manifest = json.loads(package.read("extension.json"))
                assert manifest["id"] == pin["nativeId"]
                assert {cmd["name"]: cmd["mode"] for cmd in manifest["commands"]} == pin["ordinaryModes"]
                assert set(package.namelist()) == {*manifest["files"], "extension.json"}
                assert all(digest(package.read(member)) == sha for member, sha in manifest["files"].items())
                assert digest(package.read(manifest["icon"])) == pin["iconSha256"]
                assert digest(package.read("licenses/RAYCAST-LICENSE")) == pin["licenseSha256"]
                license_index = json.loads(package.read("licenses/dependency-license-index.json"))
                for entry in license_index["dependencies"]:
                    assert all(digest(package.read(member)) == sha for member, sha in entry["documents"].items())
                executable = package.read(proof["executable"])
                assert executable[:8] == b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01", "Expected arm64 Mach-O"
                assert digest(executable) == proof["executableSha256"]
                assert (FIXTURE_MARKER in executable) == (variant == "fixture")
                if variant == "fixture":
                    assert digest(executable) == fixture["binaries"][slug]
    assert not expected
    print("Verified all six Apple Silicon ZIPs against fixture and released-host import receipts.")


if __name__ == "__main__":
    main()
