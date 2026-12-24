"""Use the pinned beta.24 headless ZIP importer with disposable profiles."""
import argparse
import hashlib
import importlib.util
import json
import platform
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

ROOT = Path(__file__).resolve().parents[1]
CHECKER = ROOT.parents[1] / "scripts/check-rust-port-packages.py"
HOSTS = {
    "Windows": ("x86_64-pc-windows-msvc", ".exe",
                "3a5a6d8beb43d77ba86a7ca40935b45ff1f580cf5c0d1f549fe6869970f8033a"),
    "Darwin": ("aarch64-apple-darwin", "",
               "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"),
}


def sha(payload):
    return hashlib.sha256(payload).hexdigest()


def check(host, bins):
    spec = importlib.util.spec_from_file_location("package_check", CHECKER)
    package_check = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(package_check)
    system = platform.system()
    target, suffix, expected_host = HOSTS[system]
    host_hash = sha(host.read_bytes())
    assert host_hash == expected_host, "Expected the released beta.24 host"
    pins = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    results = []
    with TemporaryDirectory(prefix="desktop-tool-import-") as temp:
        for slug, pin in pins["sources"].items():
            manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
            assert {c["name"]: c["mode"] for c in manifest["commands"]} == pin["commands"]
            assert all(c["launcher"]["id"] == f"extcmd:raycast.{slug}:{c['name']}"
                       for c in manifest["commands"])
            upstream = ROOT / "upstream" / slug / "package.json"
            assert sha(upstream.read_bytes()) == pin["sourceManifestSha256"]
            if ("macOS" if system == "Darwin" else system) not in manifest["platforms"]:
                continue
            binary = bins / f"{slug}{suffix}"
            payload = binary.read_bytes()
            name = f"bin/{binary.name}"
            manifest["files"] = {name: sha(payload)}
            archive = Path(temp) / f"{slug}.zip"
            with ZipFile(archive, "w", compression=ZIP_DEFLATED) as package:
                package.writestr("extension.json", json.dumps(manifest))
                entry = ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
                entry.create_system = 3
                entry.external_attr = 0o100755 << 16
                package.writestr(entry, payload)
            result = package_check.verify(archive, host, target)
            del result["archive"]
            result["executableSha256"] = manifest["files"][name]
            results.append(result)
    return {"hostRelease": pins["hostRelease"], "hostSha256": host_hash,
            "target": target, "results": results}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    data = json.dumps(check(args.host.resolve(strict=True), args.bins.resolve(strict=True)), indent=2)
    if args.report:
        args.report.write_text(data + "\n", encoding="utf-8")
    print(data)
