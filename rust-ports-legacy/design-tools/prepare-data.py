"""Regenerate embedded Tailwind data and candidate manifests from the audited upstream inputs."""
import base64
import gzip
import hashlib
import io
import json
import pathlib
import subprocess
import tarfile
import tempfile
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent
PINS = json.loads((ROOT / "source-pins.json").read_text(encoding="utf-8"))
DATA = ROOT / "data"
DATA.mkdir(exist_ok=True)


def dump(path, data):
    path.write_text(json.dumps(data, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def raw(slug, path):
    pin = PINS[slug]["commit"]
    url = f"https://raw.githubusercontent.com/raycast/extensions/{pin}/extensions/{slug}/{path}"
    with urllib.request.urlopen(url, timeout=30) as response:
        return response.read()


CAPS = {
    "ray-so": ["selection.read", "shell.open", "window.visibility", "settings.open"],
    "svgl": ["clipboard.write", "clipboard.writeFiles", "shell.open", "host.navigation.popToRoot"],
    "tailwindcss": ["clipboard.write", "shell.open"],
    "ruler": ["clipboard.write", "window.visibility"],
}


def preferences(values):
    return [{("default" if k == "defaultValue" else k): v for k, v in p.items()} for p in values]


def manifest(slug, source):
    platforms = source["platforms"]
    commands = []
    for command in source["commands"]:
        native = {key: command[key] for key in ("name", "title", "description", "mode")}
        native.update(platforms=platforms, runtime="rust", refreshMs=None,
                      concurrency="reject-while-busy" if slug == "ruler" else "serialize",
                      timeoutMs=180000 if slug == "ruler" else 30000)
        if "preferences" in command:
            native["preferences"] = preferences(command["preferences"])
        commands.append(native)
    return dict(schemaVersion=3, id=f"com.tezbar.native.{slug}", slug=slug, name=source["title"],
                description=source["description"], version="0.1.0", runtime="rust",
                execution="process", protocolVersion=1, repository="https://github.com/raycast/extensions",
                platforms=platforms, replaces=[f"raycast.{slug}", f"com.tezbar.{slug}"],
                commands=commands, preferences=preferences(source.get("preferences", [])),
                capabilities=CAPS[slug], artifacts={}, files={})


def package_files(lock, package, names):
    pin = lock["packages"]["node_modules/" + package]
    with urllib.request.urlopen(pin["resolved"], timeout=30) as response:
        data = response.read()
    integrity = "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode()
    if integrity != pin["integrity"]:
        raise ValueError(f"{package} integrity mismatch")
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        return {name: archive.extractfile("package/" + name).read() for name in names}


def tailwind_data():
    lock = json.loads(raw("tailwindcss", "package-lock.json"))
    licenses = ROOT / "licenses"
    for package in ("tailwindcss", "culori"):
        (licenses / f"{package}-MIT.txt").write_bytes(package_files(lock, package, ["LICENSE"])["LICENSE"])
    (DATA / "tailwind-classes.json.gz").write_bytes(gzip.compress(raw("tailwindcss", "src/classes.json"), mtime=0))
    with tempfile.TemporaryDirectory(dir=DATA) as tmp:
        directory = pathlib.Path(tmp)
        for name in ["tailwind-ui", *(f"v{n}-tailwind-css" for n in range(5))]:
            (directory / f"{name}.mjs").write_bytes(raw("tailwindcss", f"src/documentation/{name}.ts"))
        for name, contents in package_files(lock, "tailwindcss", ["dist/colors.mjs", "dist/chunk-X4GG3EDV.mjs"]).items():
            (directory / pathlib.Path(name).name).write_bytes(contents)
        (directory / "culori.mjs").write_bytes(package_files(lock, "culori", ["bundled/culori.min.mjs"])["bundled/culori.min.mjs"])
        # Evaluate only the audited static upstream modules. No runtime JS is packaged.
        subprocess.run(["node", str(ROOT / "tailwind-data.mjs"), str(directory), str(DATA)], check=True)


if __name__ == "__main__":
    for slug in PINS:
        upstream = raw(slug, "package.json")
        reference = ROOT / "reference" / slug
        reference.mkdir(parents=True, exist_ok=True)
        (reference / "package.json").write_bytes(upstream)
        source = json.loads(upstream)
        package = ROOT / slug
        package.mkdir(exist_ok=True)
        dump(package / "extension.json", manifest(slug, source))
        if slug == "ray-so":
            themes = next(pref for pref in source["preferences"] if pref["name"] == "theme")
            dump(DATA / "ray-themes.json", [{"id": t["value"], "name": t["title"]} for t in themes["data"]])
    tailwind_data()
