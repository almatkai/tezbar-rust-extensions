"""Use the configured FreeCAD installation to convert a single model file."""
from importlib import import_module
import os
from pathlib import Path
import sys

MESH = {".3mf", ".amf", ".iv", ".obj", ".off", ".ply", ".smf", ".stl", ".x3d", ".x3dz"}


def configure_installation(root):
    bases = (
        root / "Contents" / "Resources",
        root / "Contents",
        root,
    )
    dll_directories = []
    for base in bases:
        for location in (base / "bin", base / "lib", base):
            if location.is_dir():
                sys.path.append(str(location))
                if os.name == "nt" and hasattr(os, "add_dll_directory"):
                    dll_directories.append(os.add_dll_directory(str(location)))
        for module_root in (base / "Mod", base / "share" / "FreeCAD" / "Mod"):
            for module in ("Arch", "BIM", "Draft", "Import", "Mesh"):
                location = module_root / module
                if location.is_dir():
                    sys.path.append(str(location))
    return dll_directories


def collada_exporter():
    try:
        import_module("collada")
    except ModuleNotFoundError as error:
        raise RuntimeError("DAE export requires FreeCAD's pyCollada package.") from error
    try:
        return import_module("importers.importDAE")
    except ModuleNotFoundError as error:
        if error.name not in {"importers", "importers.importDAE"}:
            raise
    return import_module("importDAE")


def convert(source, destination):
    import FreeCAD
    import Mesh
    import Part

    source_ext = source.suffix.lower()
    output_ext = destination.suffix.lower()
    input_is_mesh = source_ext in MESH

    if output_ext in MESH or output_ext == ".dae" or input_is_mesh:
        old_documents = set(FreeCAD.listDocuments())
        importer = Mesh if input_is_mesh else Part
        # This API accepts file paths and does not invoke the GUI.
        importer.open(str(source))
        documents = FreeCAD.listDocuments()
        opened = [doc for name, doc in documents.items() if name not in old_documents]
        property_name = "Mesh" if input_is_mesh else "Shape"
        objects = [
            obj for doc in opened for obj in doc.Objects
            if hasattr(obj, property_name)
        ]
        if not objects:
            raise ValueError("FreeCAD did not load any model objects from the selected file.")
        if output_ext in MESH:
            Mesh.export(objects, str(destination))
            return
        if output_ext == ".dae":
            collada_exporter().export(objects, str(destination))
            return
        shapes = []
        for obj in objects:
            shape = Part.Shape()
            shape.makeShapeFromMesh(obj.Mesh.Topology, 0.08)
            shapes.append(shape)
        shape = shapes[0] if len(shapes) == 1 else Part.makeCompound(shapes)
    else:
        shape = Part.Shape()
        shape.read(str(source))

    if shape.isNull():
        raise ValueError("FreeCAD produced an empty parametric shape.")
    if output_ext == ".brp":
        shape.exportBrep(str(destination))
    elif output_ext == ".igs":
        shape.exportIges(str(destination))
    elif output_ext in {".step", ".stp"}:
        shape.exportStep(str(destination))
    else:
        raise ValueError(f"Unknown export format {output_ext!r}.")


def main():
    root, source, destination = map(Path, sys.argv[1:])
    dll_directories = configure_installation(root)
    try:
        convert(source, destination)
    finally:
        for directory in dll_directories:
            directory.close()


if __name__ == "__main__":
    main()
