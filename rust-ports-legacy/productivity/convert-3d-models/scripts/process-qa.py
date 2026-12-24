#!/usr/bin/env python3
"""Exercise the production executable with file-manager and FreeCAD API fixtures."""
import argparse
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
import uuid

ROOT = Path(__file__).resolve().parents[1]
IDENTITY = "com.tezbar.native.convert-3d-models"
COMMANDS = ("convert", "quickConvertSTL", "quickConvertOBJ", "quickConvertSTP")
CAPABILITIES = ("selection.read", "clipboard.write", "settings.open", "shell.open")
FORMATS = ("3MF", "AMF", "BRP", "DAE", "IGS", "IV", "OBJ", "OFF", "PLY", "SMF", "STL", "STEP", "X3D", "X3DZ")

MOCK_FREECAD = """
from types import SimpleNamespace

documents = {}


def listDocuments():
    return documents.copy()


def add_objects(objects):
    documents["Model"] = SimpleNamespace(Objects=objects)
"""

MOCK_MESH = """
import FreeCAD
from pathlib import Path
from types import SimpleNamespace


def open(filename):
    source = Path(filename)
    if source.read_text() == "fail":
        raise ValueError("invalid fixture model")
    FreeCAD.add_objects([SimpleNamespace(Mesh=SimpleNamespace(Topology=source.read_text()), kind="mesh")])


def export(objects, filename):
    assert isinstance(objects, list)
    if not objects:
        raise ValueError("no mesh objects")
    if any(obj.kind == "mesh" and obj.Mesh.Topology == "no output" for obj in objects):
        return
    destination = Path(filename)
    destination.write_text("mesh:" + objects[0].kind + ":" + destination.suffix)
"""

MOCK_PART = """
import FreeCAD
from pathlib import Path
from types import SimpleNamespace


def open(filename):
    assert Path(filename).read_text() == "parametric"
    FreeCAD.add_objects([SimpleNamespace(Shape=Shape(), kind="parametric")])


class Shape:
    source = None

    def read(self, filename):
        self.source = Path(filename).read_text()

    def makeShapeFromMesh(self, topology, tolerance):
        assert tolerance == 0.08
        self.source = topology

    def isNull(self):
        return self.source is None

    def exportBrep(self, filename):
        Path(filename).write_text("brp:" + self.source)

    def exportIges(self, filename):
        Path(filename).write_text("igs:" + self.source)

    def exportStep(self, filename):
        Path(filename).write_text("step:" + self.source)
"""

MOCK_DAE = """
from pathlib import Path


def export(objects, filename):
    assert isinstance(objects, list)
    Path(filename).write_text("dae:" + objects[0].kind)
"""


def create_engine_fixture(root):
    subprocess.run([sys.executable, "-m", "venv", "--without-pip", "--copies", str(root)], check=True)
    if os.name == "nt":
        (root / "Scripts").rename(root / "bin")
    (root / "lib").mkdir(exist_ok=True)
    for module, text in (("FreeCAD", MOCK_FREECAD), ("Mesh", MOCK_MESH), ("Part", MOCK_PART), ("collada", "")):
        (root / "lib" / f"{module}.py").write_text(text, encoding="utf-8")
    (root / "Mod" / "BIM" / "importers").mkdir(parents=True)
    (root / "Mod" / "BIM" / "importers" / "__init__.py").touch()
    (root / "Mod" / "BIM" / "importers" / "importDAE.py").write_text(MOCK_DAE, encoding="utf-8")


class Peer:
    def __init__(self, binary, package, scratch):
        self.selection = []
        self.host_requests = []
        self.frames = queue.Queue()
        env = {key: os.environ[key] for key in ("PATH", "WINDIR", "SYSTEMROOT") if key in os.environ}
        env["USERPROFILE" if os.name == "nt" else "HOME"] = str(scratch)
        self.child = subprocess.Popen(
            [str(binary)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            cwd=scratch, env=env,
        )

        def read():
            for line in self.child.stdout:
                self.frames.put(json.loads(line))
            self.frames.put(None)

        threading.Thread(target=read, daemon=True).start()
        assert self.get()["id"] == IDENTITY
        assert self.request(
            "initialize", protocol=1, extensionId=IDENTITY,
            platform="Windows" if os.name == "nt" else "macOS",
            packageDir=str(package), dataDir=str(scratch), tempDir=str(scratch),
            grantedCapabilities=CAPABILITIES,
        )["ready"]

    def get(self):
        frame = self.frames.get(timeout=30)
        assert frame is not None, self.child.stderr.read().decode(errors="replace")
        return frame

    def send(self, frame):
        self.child.stdin.write(json.dumps(frame).encode() + b"\n")
        self.child.stdin.flush()

    def request(self, method, **params):
        ident = "h:" + str(uuid.uuid4())
        self.send(dict(type="request", id=ident, method=method, params=params))
        while True:
            frame = self.get()
            if frame["type"] == "request":
                assert frame["method"] in ["host." + cap for cap in CAPABILITIES], frame
                self.host_requests.append(frame)
                if frame["method"] == "host.selection.read":
                    assert frame["params"] == {"kind": "files"}
                    result = [str(file) for file in self.selection]
                else:
                    result = {"ok": True}
                self.send(dict(type="response", id=frame["id"], result=result))
            elif frame["type"] == "response":
                assert frame["id"] == ident and "result" in frame, frame
                return frame["result"]

    def open(self, sid, command, preferences=None):
        return self.request(
            "session.open", sessionId=sid, commandName=command,
            preferences=preferences or {}, argumentValues={},
        )

    def action(self, sid, action):
        return self.request(
            "session.call", sessionId=sid,
            operation="extension:invoke-action", payload={"actionId": action},
        )

    def close(self):
        try:
            self.request("shutdown")
            self.child.stdin.close()
            assert self.child.wait(timeout=5) == 0
        finally:
            if self.child.poll() is None:
                self.child.kill()
                self.child.wait(5)


def assert_notice(view, style, title, mode):
    assert view["mode"] == mode, view
    notice = view["effects"][0]
    assert notice["style"] == style and notice["title"] == title, view
    return notice


def run_checks(peer, models, settings, scratch):
    setup = peer.open("setup", "convert")
    assert [child["props"]["title"] for child in setup["root"]["children"]] == ["Configure FreeCAD"]
    assert setup["root"]["children"][0]["props"]["actionIds"] == ["settings", "download"]
    peer.action("setup", "settings")
    assert peer.host_requests[-1]["params"] == {"surface": "settings-extensions"}
    peer.action("setup", "download")
    assert peer.host_requests[-1]["params"] == {"target": "https://www.freecad.org/downloads.php"}
    for command in COMMANDS[1:]:
        assert_notice(peer.open("empty-" + command, command, settings), "failure", "No models selected", "no-view")

    peer.selection = [models / "panel caf\u00e9 & v2.STL", models / "unrelated.txt"]
    defaults = peer.open("default", "convert", settings)
    assert [row["props"]["title"] for row in defaults["root"]["children"]] == [
        name for name in FORMATS if name not in {"3MF", "PLY", "X3D", "X3DZ"}
    ]
    enabled = {**settings, **{"show" + name: True for name in FORMATS}}
    full = peer.open("formats", "convert", enabled)
    assert [row["props"]["title"] for row in full["root"]["children"]] == list(FORMATS)
    assert not [request for request in peer.host_requests if request["method"] == "host.selection.read"][3:]
    for name in FORMATS:
        assert_notice(peer.action("formats", name), "success", f"Converted 1 model to {name}", "view")
        result = models / f"panel caf\u00e9 & v2.{name.lower()}"
        if name == "STL":
            result = models / "panel caf\u00e9 & v2 (2).stl"
        if name in ("BRP", "IGS"):
            expected = name.lower() + ":mesh"
        elif name == "STEP":
            expected = "step:mesh"
        elif name == "DAE":
            expected = "dae:mesh"
        else:
            expected = "mesh:mesh:" + result.suffix
        assert result.read_text() == expected, result
    assert peer.selection[0].read_text() == "mesh"

    peer.selection = [models / "solid.step"]
    assert_notice(peer.open("quick-stl", "quickConvertSTL", settings), "success", "Converted 1 model to STL", "no-view")
    assert (models / "solid.stl").read_text() == "mesh:parametric:.stl"
    downloads = {"modelResultHandling": "saveToDownloads"}
    assert_notice(peer.open("quick-obj", "quickConvertOBJ", {**settings, **downloads}), "success", "Converted 1 model to OBJ", "no-view")
    assert (scratch / "Downloads" / "solid.obj").read_text() == "mesh:parametric:.obj"
    desktop = {"modelResultHandling": "saveToDesktop"}
    assert_notice(peer.open("quick-stp", "quickConvertSTP", {**settings, **desktop}), "success", "Converted 1 model to STP", "no-view")
    assert (scratch / "Desktop" / "solid.stp").read_text() == "step:parametric"

    off = {**settings, **{"show" + name: False for name in FORMATS}}
    no_formats = peer.open("no-formats", "convert", off)
    assert no_formats["root"]["children"][0]["props"]["title"] == "No Formats Enabled"
    assert peer.action("no-formats", "OBJ")["mode"] == "unchanged"

    peer.selection = [models / "solid.step", models / "broken.stl"]
    failure = peer.action("formats", "OBJ")
    error = assert_notice(failure, "failure", "Converted 1 of 2 models to OBJ", "view")
    assert "invalid fixture model" in error["message"]
    assert (models / "solid.obj").read_text() == "mesh:parametric:.obj"
    assert not (models / "broken.obj").exists()
    peer.action("formats", "copy-error")
    assert peer.host_requests[-1]["params"] == {"text": error["message"]}
    peer.selection = [models / "missing-output.stl"]
    missing = peer.action("formats", "OBJ")
    assert "did not create" in assert_notice(missing, "failure", "Converted 0 of 1 models to OBJ", "view")["message"]
    assert not (models / "missing-output.obj").exists()
    assert not list(models.glob(".tezbar-convert-*"))
    assert not list((scratch / "Desktop").glob(".tezbar-convert-*"))
    assert not list((scratch / "Downloads").glob(".tezbar-convert-*"))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--package", type=Path, default=ROOT)
    args = parser.parse_args()
    info = json.loads(subprocess.check_output([str(args.binary.resolve()), "--protocol-info"], timeout=10))
    assert info["id"] == IDENTITY and tuple(info["commands"]) == COMMANDS
    with tempfile.TemporaryDirectory(prefix="tezbar-convert3d-qa-") as temporary:
        scratch = Path(temporary)
        engine = scratch / "Mock FreeCAD"
        create_engine_fixture(engine)
        models = scratch / "Selected models"
        for directory in (models, scratch / "Desktop", scratch / "Downloads"):
            directory.mkdir()
        for filename, data in (
            ("panel caf\u00e9 & v2.STL", "mesh"), ("solid.step", "parametric"),
            ("broken.stl", "fail"), ("missing-output.stl", "no output"), ("unrelated.txt", "ignore"),
        ):
            (models / filename).write_text(data, encoding="utf-8")
        peer = Peer(args.binary.resolve(), args.package.resolve(), scratch)
        try:
            run_checks(peer, models, {"freeCADPath": str(engine)}, scratch)
        finally:
            peer.close()
    print("Passed 4 commands, 14 export rows, 3 destinations, setup, missing output, collision and partial failure.")


if __name__ == "__main__":
    main()
