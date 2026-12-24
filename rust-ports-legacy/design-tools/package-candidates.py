"""Assemble standalone schema-3 ZIPs and checksum references for local import."""
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import zipfile

ROOT = Path(__file__).resolve().parent
SLUGS = ("ray-so", "svgl", "tailwindcss", "ruler")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def add_file(archive, member, content, mode=0o644):
    info = zipfile.ZipInfo(member)
    info.create_system = 3
    info.external_attr = (0o100000 | mode) << 16
    archive.writestr(info, content, compress_type=zipfile.ZIP_DEFLATED)


def package(binaries, output):
    if os.name == "nt" and platform.machine().lower() in ("amd64", "x86_64"):
        target, suffix = "x86_64-pc-windows-msvc", ".exe"
    elif sys.platform == "darwin" and platform.machine() == "arm64":
        target, suffix = "aarch64-apple-darwin", ""
    else:
        raise SystemExit("Run packaging on Windows x64 or Apple Silicon macOS")
    output.mkdir(parents=True, exist_ok=True)
    if sys.platform == "darwin":
        helper = binaries / "ruler-overlay"
        subprocess.run(["xcrun", "swiftc", str(ROOT / "src/ruler/RulerOverlay.swift"),
                        "-o", str(helper)], check=True)
    summaries = []
    for slug in SLUGS:
        pkg = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
        executable = f"bin/{slug}{suffix}"
        files = {executable: ((binaries / f"{slug}{suffix}").read_bytes(), 0o755)}
        if slug == "ruler" and sys.platform == "darwin":
            files["bin/ruler-overlay"] = (helper.read_bytes(), 0o755)
        for license_name in ["raycast-MIT.txt", *(["tailwindcss-MIT.txt", "culori-MIT.txt"] if slug == "tailwindcss" else [])]:
            files[f"resources/licenses/{license_name}"] = ((ROOT / "licenses" / license_name).read_bytes(), 0o644)
        pkg["files"] = {name: sha(content) for name, (content, _) in files.items()}
        filename = f"{slug}-{target}.zip"
        path = output / filename
        with zipfile.ZipFile(path, "w", compresslevel=6) as archive:
            add_file(archive, "extension.json", json.dumps(pkg, ensure_ascii=False).encode("utf-8"))
            for name, (content, mode) in files.items():
                add_file(archive, name, content, mode)
        pkg["artifacts"][target] = {
            "url": f"https://example.invalid/{filename}",
            "sha256": sha(path.read_bytes()),
            "executable": executable,
            "executableSha256": pkg["files"][executable],
        }
        write_json(output / f"{slug}-{target}.json", pkg)
        summaries.append({"slug": slug, "target": target, "archive": filename, **pkg["artifacts"][target]})
    write_json(output / "inventory.json", summaries)


if __name__ == "__main__":
    package(Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "target/debug",
            ROOT / "target/packages")
