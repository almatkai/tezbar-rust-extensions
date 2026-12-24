"""Verify pinned manifests, real subprocess workflows and retained binary hashes."""

import argparse
import csv
from hashlib import sha256
import json
from pathlib import Path
import platform
import subprocess
from tempfile import TemporaryDirectory

import obsidian_bookmarks
import services
import wire

LANE = wire.ROOT
PORTS = ("zotero", "obsidian-bookmarks", "anki")


def check_pins(queue):
    with queue.open(encoding="utf-8", newline="") as stream:
        rows = {int(row["position"]): row for row in csv.DictReader(stream)}
    for slug in PORTS:
        source = LANE / slug
        pin = json.loads((source / "source-pin.json").read_bytes())
        manifest = wire.manifest(slug)
        original = (source / "reference/package.json").read_bytes()
        assert sha256(original).hexdigest() == pin["sourceManifestSha256"], slug
        upstream = json.loads(original)
        for name in ("storeId", "storeUrl", "sourceCommit"):
            assert pin[name] == rows[pin["waveRow"]][name], (slug, name)
        assert manifest["id"] == pin["nativeId"]
        assert manifest["replaces"] == [f"raycast.{slug}", pin["storeId"]]
        for current in (upstream, manifest):
            commands = {entry["name"]: entry["mode"] for entry in current["commands"]}
            assert len(commands) == len(current["commands"]) and commands == pin["ordinaryModes"], slug
        icon = (source / manifest["icon"]).read_bytes()
        assert icon.startswith(b"\x89PNG\r\n\x1a\n") and Path(manifest["icon"]).name == upstream["icon"], slug
        assert sha256(icon).hexdigest() == pin["iconSha256"], slug
        assert b"MIT License" in (source / "licenses/RAYCAST-LICENSE").read_bytes(), slug


def obsidian_production(binary, directory):
    vault = directory / "vault"
    folder = vault / "Bookmarks"
    folder.mkdir(parents=True)
    source = folder / "Production fixture.md"
    source.write_text("---\ntitle: Production fixture\nsource: https://example.test/production\n"
                      "tags: [production]\nread: false\n---\nDisposable production fixture\n")
    before = source.read_bytes()
    with wire.Process(binary, directory / "runtime", effects={"host.clipboard.write":lambda _: True}) as worker:
        view = worker.open("read","search-bookmarks",preferences={"vaultPath": str(vault)})
        assert wire.titles(view) == ["Production fixture"]
        view = worker.search("read","#production")
        worker.act("read", wire.action(view,"Copy Link","Production fixture"))
        assert worker.calls[-1] == ("host.clipboard.write",{"text":"https://example.test/production"})
        result = worker.open("clear","clear-cache")
        assert result["mode"] == "no-view"
        assert source.read_bytes() == before
    return ["production vault search, tags, clipboard contract and Clear Cache"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("queue", type=Path)
    parser.add_argument("--variant", required=True, choices=("production", "fixture"))
    args = parser.parse_args()
    check_pins(args.queue)
    assert platform.machine() == "arm64"
    fixture = args.variant == "fixture"
    receipt = {"architecture":"arm64","variant":args.variant,"scope":"Real JSONL subprocesses, disposable vault and loopback fixtures",
               "results":{}}
    for slug in PORTS:
        binary = LANE / "binaries" / args.variant / slug
        info = json.loads(subprocess.check_output([binary, "--protocol-info"], timeout=10))
        manifest = wire.manifest(slug)
        assert (info["id"], info["version"], info["protocol"], set(info["commands"])) == (
            manifest["id"], manifest["version"], 1, {entry["name"] for entry in manifest["commands"]})
        assert subprocess.check_output(["/usr/bin/lipo", "-archs", binary], text=True).strip() == "arm64"
        with TemporaryDirectory(prefix=f"tezbar-wave11-{slug}-") as path:
            directory = Path(path)
            if slug == "obsidian-bookmarks":
                checks = obsidian_bookmarks.verify(wire,directory,binary) if fixture else obsidian_production(binary,directory)
            else:
                checks = getattr(services, slug)(binary,directory,fixture)
        receipt["results"][slug] = dict(status="passed", sha256=sha256(binary.read_bytes()).hexdigest(), checks=checks)
        (LANE / "proof" / f"{args.variant}.json").write_text(json.dumps(receipt,indent=2)+"\n")
        print(f"{slug} {args.variant} passed", flush=True)


if __name__ == "__main__":
    main()
