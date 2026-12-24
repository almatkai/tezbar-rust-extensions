"""Assemble local schema-3 ZIPs from default-build executables."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

ROOT = Path(__file__).resolve().parent
PLATFORMS = {"x86_64-pc-windows-msvc":("Windows", ".exe", b"MZ"),
             "aarch64-apple-darwin":("macOS", "", b"\xcf\xfa\xed\xfe")}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def zip_entry(archive, name, contents, permissions=0o644):
    info = ZipInfo(name, (1980, 1, 1, 0, 0, 0))
    info.create_system = 3
    info.external_attr = permissions << 16
    info.compress_type = ZIP_DEFLATED
    archive.writestr(info, contents)


def package(target, bin_dir):
    platform, suffix, magic = PLATFORMS[target]
    dist = ROOT / "dist"
    dist.mkdir(exist_ok=True)
    results = {}
    for source in json.loads((ROOT / "source-pins.json").read_text(encoding="utf8")):
        slug = source["slug"]
        if platform not in source["platforms"]:
            continue
        path = ROOT / slug
        manifest = json.loads((path / "extension.json").read_text(encoding="utf8"))
        binary = bin_dir / (slug + suffix)
        executable = "bin/" + binary.name
        data = binary.read_bytes()
        assert data.startswith(magic), f"Unexpected executable format for {target}"
        if platform == "macOS":
            assert int.from_bytes(data[4:8], "little") == 0x0100000c, "Expected an arm64 Mach-O"
        assert b"TEZBAR_DESKTOP_FIXTURE_HTTP" not in data
        assert b"TEZBAR_RECENTS_FIXTURE" not in data
        assert b"TEZBAR_CHROME_FIXTURE" not in data
        if suffix:
            pe_offset = int.from_bytes(data[0x3c:0x40], "little")
            assert data[pe_offset:pe_offset+6] == b"PE\0\0\x64\x86", "Expected an x64 PE"
        info = json.loads(subprocess.check_output([str(binary), "--protocol-info"], timeout=15))
        assert (info["id"], info["version"], info["protocol"]) == (manifest["id"], manifest["version"], 1)
        assert info["commands"] == [command["name"] for command in source["commands"]]
        files = {executable:data,"notices/RAYCAST-MIT.txt":(ROOT/"LICENSE-RAYCAST").read_bytes()}
        for resource in (path / "resources").iterdir():
            files["resources/" + resource.name] = resource.read_bytes()
        if slug == "crypto-portfolio-tracker":
            files["notices/CRYPTO-PORT-MIT.txt"] = (ROOT / "LICENSE-CRYPTO-PORT").read_bytes()
        for notice in ("LICENSE", "NOTICE"):
            files[f"notices/tezbar-extension-sdk-{notice}.txt"] = (ROOT/"notices"/f"SDK-{notice}").read_bytes()
        manifest["files"] = {name:sha(data) for name,data in sorted(files.items())}
        output = dist / f"{slug}-{target}.zip"
        with ZipFile(output, "w") as archive:
            zip_entry(archive, "extension.json", json.dumps(manifest, ensure_ascii=False).encode())
            for name, data in sorted(files.items()):
                zip_entry(archive, name, data, 0o755 if name == executable else 0o644)
        with ZipFile(output) as archive:
            assert set(archive.namelist()) == set(files) | {"extension.json"}
            assert all(sha(archive.read(name)) == digest for name,digest in manifest["files"].items())
        results[slug] = {"archive":str(output.relative_to(ROOT)).replace("\\","/"),
                         "sha256":sha(output.read_bytes()),"files":manifest["files"],"commands":source["commands"]}
    return {"target":target,"packages":results}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=PLATFORMS)
    parser.add_argument("bin_dir", type=Path)
    args = parser.parse_args()
    print(json.dumps(package(args.target,args.bin_dir.resolve(strict=True)),indent=2))
