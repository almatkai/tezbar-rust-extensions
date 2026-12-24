"""Exercise the released host importer in disposable profiles."""
import argparse
import hashlib
import importlib.util
import json
import platform
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "package_check", ROOT.parents[1] / "scripts/check-rust-port-packages.py"
)
package_check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package_check)


def check(host, bins):
    windows = platform.system() == "Windows"
    target = "x86_64-pc-windows-msvc" if windows else "aarch64-apple-darwin"
    suffix = ".exe" if windows else ""
    expected_host = (
        "3a5a6d8beb43d77ba86a7ca40935b45ff1f580cf5c0d1f549fe6869970f8033a" if windows
        else "f0e59726fe4f967a58201f34bbfc4d7b8cde168b383c900492e1d4b69ed00804"
    )
    assert hashlib.sha256(host.read_bytes()).hexdigest() == expected_host, "Expected the released beta.24 host"
    pins = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
    results = []
    with TemporaryDirectory(prefix="wave6-install-") as temp:
        for slug in pins["sources"]:
            manifest = json.loads((ROOT / slug / "extension.json").read_text(encoding="utf-8"))
            binary = bins / f"{slug}{suffix}"
            payload = binary.read_bytes()
            name = f"bin/{binary.name}"
            manifest["files"] = {name: hashlib.sha256(payload).hexdigest()}
            archive = Path(temp) / f"{slug}.zip"
            with ZipFile(archive, "w", compression=ZIP_DEFLATED) as package:
                package.writestr("extension.json", json.dumps(manifest))
                package.writestr(name, payload)
            results.append(package_check.verify(archive, host, target))
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=Path)
    parser.add_argument("bins", type=Path)
    args = parser.parse_args()
    print(json.dumps(check(args.host.resolve(strict=True), args.bins.resolve(strict=True)), indent=2))
