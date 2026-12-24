#!/usr/bin/env python3
"""Freeze Video Downloader source or package a locally built, verified production executable."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import stat
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SDK_PIN = "d9ec24f4e6cc5a0246bbb1342455b4f053b29f16"
TARGETS = ("x86_64-pc-windows-msvc", "aarch64-apple-darwin")
UPSTREAM = json.loads((ROOT / "UPSTREAM.json").read_bytes())


def sha(data):
    return hashlib.sha256(data).hexdigest()


def git_hash(kind, data):
    return hashlib.sha1(f"{kind} {len(data)}\0".encode() + data).hexdigest()


def tree_hash(entries):
    tree = {}
    for entry in entries:
        parts = PurePosixPath(entry["path"]).parts
        current = tree
        for part in parts[:-1]:
            current = current.setdefault(part, {})
        current[parts[-1]] = entry

    def serialize(node):
        content = bytearray()
        for name, item in sorted(node.items()):
            if "gitBlob" in item:
                mode = item["mode"].lstrip("0")
                oid = bytes.fromhex(item["gitBlob"])
            else:
                mode = "40000"
                oid = bytes.fromhex(serialize(item))
            content.extend(f"{mode} {name}\0".encode() + oid)
        return git_hash("tree", bytes(content))

    return serialize(tree)


def files_under(directory):
    base = ROOT / directory
    if not base.exists():
        return []
    return sorted(path.relative_to(ROOT).as_posix() for path in base.rglob("*") if path.is_file())


def validate(manifest):
    assert manifest["id"] == "com.tezbar.native.video-downloader"
    assert manifest["slug"] == "video-downloader"
    assert manifest["schemaVersion"] == 3
    assert manifest["protocolVersion"] == 1
    assert manifest["runtime"] == "rust"
    assert manifest["execution"] == "process"
    assert manifest["minHostVersion"] == "0.3.0-beta.24"
    assert set(manifest["platforms"]) == {"macOS", "Windows"}
    upstream_manifest = json.loads((ROOT / "upstream/package.json").read_bytes())
    assert [c["name"] for c in manifest["commands"]] == [c["name"] for c in upstream_manifest["commands"]]
    assert all(c["runtime"] == "rust" for c in manifest["commands"])
    assert len(manifest["preferences"]) == 13

    inventory = UPSTREAM["files"]
    assert len(inventory) == 22
    for record in inventory:
        data = (ROOT / "upstream" / record["path"]).read_bytes()
        assert record["mode"] in ("100644", "100755")
        assert sha(data) == record["sha256"]
        assert git_hash("blob", data) == record["gitBlob"]
    assert tree_hash(inventory) == UPSTREAM["gitTree"]

    root_license = (ROOT / "LICENSE").read_bytes()
    assert sha(root_license) == UPSTREAM["rootLicense"]["sha256"]
    assert git_hash("blob", root_license) == UPSTREAM["rootLicense"]["gitBlob"]

    raster = json.loads((ROOT / "resources/raster-provenance.json").read_bytes())
    for icon in raster["icons"]:
        data = (ROOT / icon["path"]).read_bytes()
        assert sha(data) == icon["sha256"]
        assert sha((ROOT / icon["source"]).read_bytes()) == icon["sha256"]

    assert f'#{SDK_PIN}"' in (ROOT / "Cargo.lock").read_text(encoding="utf-8")
    subprocess.run([sys.executable, ROOT / "scripts/dependency-licenses.py", "--check"], cwd=ROOT, check=True)


def verify_binary(data, target):
    if target == TARGETS[0]:
        if data[:2] != b"MZ" or len(data) < 64:
            raise ValueError("Expected PE")
        offset = int.from_bytes(data[60:64], "little")
        if not 64 <= offset <= len(data) - 26:
            raise ValueError("Invalid PE header offset")
        if data[offset:offset + 6] != b"PE\0\0d\x86":
            raise ValueError("Expected x64 PE")
        if data[offset + 24:offset + 26] != b"\x0b\x02":
            raise ValueError("Expected PE32+")
    else:
        if len(data) < 32 or data[:4] != bytes.fromhex("cffaedfe"):
            raise ValueError("Expected 64-bit Mach-O")
        if int.from_bytes(data[4:8], "little") != 0x0100000C:
            raise ValueError("Expected ARM64 Mach-O")
        if int.from_bytes(data[12:16], "little") != 2:
            raise ValueError("Expected a Mach-O executable")


def write_zip(path, files, executables):
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        for name, data in sorted(files.items()):
            assert not PurePosixPath(name).is_absolute() and ".." not in PurePosixPath(name).parts and "\\" not in name
            entry = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = (stat.S_IFREG | (0o755 if name in executables else 0o644)) << 16
            entry.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(entry, data)
    with zipfile.ZipFile(path) as archive:
        assert sorted(archive.namelist()) == sorted(files)
        for name, data in files.items():
            assert archive.read(name) == data
            assert stat.S_IMODE(archive.getinfo(name).external_attr >> 16) == (0o755 if name in executables else 0o644)


def artifact_info(binary):
    return json.loads(subprocess.check_output([str(binary), "--protocol-info"], timeout=15))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--source", action="store_true")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--target", choices=TARGETS)
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    args = parser.parse_args()
    if args.source and (args.binary or args.target) or not args.source and not (args.binary and args.target):
        parser.error("Choose --source or supply both --binary and --target")
    canonical = (ROOT / "extension.json").read_bytes()
    manifest = json.loads(canonical)
    validate(manifest)
    names = ["LICENSE", "NOTICE", "UPSTREAM.json", "STORE-RECORD.json", *files_under("resources"), *files_under("licenses")]
    payload = {name: (ROOT / name).read_bytes() for name in names}
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    report = {"sdkCommit": SDK_PIN, "canonicalManifestSha256": sha(canonical)}
    if args.source:
        names = [".gitattributes", ".gitignore", "Cargo.toml", "Cargo.lock", "README.md", "PORT-REPORT.md",
                 *files_under("scripts"), *files_under("src"), *files_under("tests"), *files_under("upstream")]
        payload.update({name: (ROOT / name).read_bytes() for name in names if (ROOT / name).exists()})
        payload["extension.json"] = canonical
        executables = {"upstream/" + item["path"] for item in UPSTREAM["files"] if item["mode"] == "100755"}
        name = "video-downloader-portable-source.zip"
        report.update(source=True, memberCount=len(payload), files={name: sha(data) for name, data in sorted(payload.items())})
    else:
        binary = args.binary.resolve(strict=True)
        windows = args.target == TARGETS[0]
        if windows:
            if platform.system() != "Windows" or platform.machine().lower() not in ("x86_64", "amd64"):
                raise ValueError("Package Windows executables on native Windows x64")
        else:
            if platform.system() != "Darwin" or platform.machine().lower() not in ("arm64", "aarch64"):
                raise ValueError("Package Mac executables on native Apple Silicon macOS")
        executable = "bin/tezbar-video-downloader" + (".exe" if windows else "")
        payload[executable] = binary.read_bytes()
        verify_binary(payload[executable], args.target)
        info = artifact_info(binary)
        if info.get("fixtureSupport") is not False:
            raise ValueError("Packages require a fixture-free production executable")
        assert (info["id"], info["version"], info["protocol"]) == (manifest["id"], manifest["version"], 1)
        assert info["commands"] == [command["name"] for command in manifest["commands"]]
        manifest["files"] = {name: sha(data) for name, data in sorted(payload.items())}
        payload["extension.json"] = (json.dumps(manifest, ensure_ascii=False, indent=2) + "\n").encode()
        executables = {executable}
        name = f"video-downloader-{args.target}-development.zip"
        report.update(target=args.target, executable=executable, executableSha256=sha(payload[executable]),
                      files=manifest["files"], developmentOnly=True, platformSupported=True)
    with tempfile.TemporaryDirectory(prefix="video-downloader-package-", dir=output) as working:
        work = Path(working)
        archive = work / name
        write_zip(archive, payload, executables)
        report.update(archive=name, sha256=sha(archive.read_bytes()))
        assert (ROOT / "extension.json").read_bytes() == canonical
        os.replace(archive, output / name)
    (output / (name + ".sha256")).write_bytes(f"{report['sha256']}  {name}\n".encode())
    (output / (name + ".artifact.json")).write_bytes((json.dumps(report, indent=2) + "\n").encode())
    print(json.dumps({key: value for key, value in report.items() if key != "files"}, indent=2))


if __name__ == "__main__":
    main()
