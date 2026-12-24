"""Regenerate the package manifests and notices from the pinned inputs."""
import csv
import hashlib
import json
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
SLUGS = ("system-information", "mute-microphone")


def main():
    queue = ROOT.parents[1] / "rust-ports-wave1/queue.csv"
    with queue.open(encoding="utf-8", newline="") as file:
        rows = {row["storeUrl"].rsplit("/", 1)[-1]: row for row in csv.DictReader(file)
                if row["storeUrl"].rsplit("/", 1)[-1] in SLUGS}
    pins = []
    for slug in SLUGS:
        folder = ROOT / slug
        upstream = folder / "upstream"
        source = json.loads((upstream / "package.json").read_bytes())
        row = rows[slug]
        commit = row["sourceCommit"]
        source_path = f"extensions/{slug}/"
        source_url = f"https://github.com/raycast/extensions/tree/{commit}/{source_path}"
        resource_dir = folder / "resources"
        resource_dir.mkdir(exist_ok=True)
        shutil.copyfile(upstream / "assets" / source["icon"], resource_dir / source["icon"])
        license_dir = folder / "licenses"
        license_dir.mkdir(exist_ok=True)
        shutil.copyfile(upstream / "LICENSE-RAYCAST", license_dir / "RAYCAST-LICENSE")
        commands = []
        preferences = []
        for cmd in source["commands"]:
            command = {key: cmd[key] for key in ("name", "title", "description", "mode")}
            command.update(runtime="rust",
                           platforms=["macOS"] if cmd["mode"] == "menu-bar" else source["platforms"],
                           concurrency="serialize", timeoutMs=120000 if slug == "mute-microphone" else 60000,
                           launcher={"id": f"extcmd:raycast.{slug}:{cmd['name']}", "recommendation": 0})
            if cmd["mode"] == "menu-bar":
                command["refreshMs"] = 300000
            if "arguments" in cmd:
                command["arguments"] = [dict(arg, required=False) for arg in cmd["arguments"]]
            preferences.extend(cmd.get("preferences", []))
            commands.append(command)
        capabilities = ["dialog.confirm"]
        if slug == "system-information":
            capabilities += ["clipboard.write", "shell.open"]
        else:
            capabilities += ["tray.set", "tray.remove", "background.retain", "settings.open"]
        manifest = dict(schemaVersion=3, id=f"com.tezbar.native.{slug}", slug=slug,
                        name=source["title"], description=source["description"], author=source["author"],
                        version="0.1.0", icon=f"resources/{source['icon']}", runtime="rust",
                        execution="process", protocolVersion=1, repository=source_url,
                        platforms=source["platforms"], replaces=[f"raycast.{slug}", row["storeId"]],
                        commands=commands, preferences=preferences,
                        capabilities=capabilities, artifacts={}, files={})
        (folder / "extension.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
        (folder / "NOTICE").write_text(
            f"{source['title']} is based on the Raycast extension by {source['author']} and contributors.\n"
            f"Pinned upstream source and assets: {source_url}\n"
            "See licenses/RAYCAST-LICENSE and licenses/RUST-DEPENDENCIES.txt.\n", encoding="utf-8")
        modes = {cmd["name"]: cmd["mode"] for cmd in source["commands"]}
        pins.append(dict(waveRow=int(row["position"]), slug=slug, storeId=row["storeId"],
                         storeUrl=row["storeUrl"], sourceCommit=commit, sourcePath=source_path,
                         sourceUrl=source_url, upstreamPlatforms=source["platforms"],
                         ordinaryCommandIds=sorted(modes), ordinaryModes=modes,
                         upstreamFiles={p.relative_to(upstream).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                                        for p in sorted(upstream.rglob("*")) if p.is_file()}))
    (ROOT / "source-pins.json").write_text(json.dumps(pins, indent=2) + "\n", encoding="utf-8")

    dependencies = {}
    for target in ("aarch64-apple-darwin", "x86_64-pc-windows-msvc"):
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
             "--filter-platform", target], cwd=ROOT))
        dependencies.update({(p["name"], p["version"]): p for p in metadata["packages"] if p["source"]})
    notices = ["License texts and notices from the locked Rust dependency sources."]
    for (name, version), entry in sorted(dependencies.items()):
        directory = Path(entry["manifest_path"]).parent
        license_name = entry["license"]
        notices.append(f"\n===== {name} {version} ({license_name or 'see license text'}) =====")
        license_files = [p for p in sorted(directory.iterdir())
                         if p.is_file() and p.name.upper().startswith(("LICENSE", "COPYING", "NOTICE"))]
        if not license_files:
            raise RuntimeError(f"No dependency licenses under {directory}")
        for path in license_files:
            notices.extend([f"\n{path.name}", path.read_text(encoding="utf-8").rstrip()])
    for slug in SLUGS:
        (ROOT / slug / "licenses/RUST-DEPENDENCIES.txt").write_text("\n".join(notices) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
