"""Run the native text utilities with synthetic providers and host replies."""

import argparse
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from urllib.parse import urlsplit


ROOT = Path(__file__).resolve().parents[1]
HARNESS = ROOT.parents[1] / "rust-ports-wave4/search-reference/tests/test_protocol.py"
IMAGE = b"synthetic image bytes"


@contextmanager
def provider():
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            path = urlsplit(self.path).path
            if path == "/":
                state["jokes"] += 1
                body = json.dumps({"id": "fixture", "joke": f"Fixture joke {state['jokes']}"}).encode()
            elif path == "/v2/list":
                item = {"id": "51", "author": 'Fixture "Author"', "width": 300, "height": 200,
                        "url": "https://unsplash.com/photos/fixture", "download_url": origin + "/photo.jpg"}
                bad = {**item, "id": "52", "author": "Rejected", "download_url": "https://example.invalid/image.jpg"}
                body = json.dumps([item, bad]).encode()
            elif path == "/photo.jpg" and state["invalid_redirect"]:
                self.send_response(302)
                self.send_header("Location", "https://example.invalid/image.jpg")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            elif path == "/photo.jpg":
                body = IMAGE
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    state = {"jokes": 0, "invalid_redirect": False}
    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        origin = f"http://127.0.0.1:{server.server_port}"
        worker = Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield origin, state
        finally:
            server.shutdown()
            worker.join()


def dad_jokes(wire, work, origin):
    with wire.Process("dad-jokes", work, "", effects={"host.clipboard.write": lambda _: {"ok": True}},
                      TEZBAR_DAD_JOKES_FIXTURE_ORIGIN=origin) as port:
        view = port.open("joke", "index")
        assert "Fixture joke 1" in view["root"]["props"]["markdown"]
        old_copy = wire.action(view, "Copy Joke")
        view = port.act("joke", wire.action(view, "New Joke"))
        assert "Fixture joke 2" in view["root"]["props"]["markdown"]
        port.act("joke", old_copy, error="Action is no longer available")
        port.act("joke", wire.action(view, "Copy Joke"))
        assert port.calls[-1] == ("host.clipboard.write", {"text": "Fixture joke 2"})


def fancy_text(wire, work):
    selection = {"text": "A" * 4096}
    pasted = {"ok": False}
    effects = {"host.selection.read": lambda _: selection,
               "host.clipboard.write": lambda _: {"ok": True},
               "host.clipboard.pasteText": lambda _: pasted}
    with wire.Process("fancy-text", work, "", effects=effects) as port:
        view = port.open("fancy", "generate-fancy-text")
        assert "A" * 4096 not in json.dumps(view)
        old = wire.action(view, "Copy Fancy Text")
        view = port.search("fancy", "Hello 42!")
        port.act("fancy", old, error="Action is no longer available")
        text = next(row["title"] for row in wire.rows(view) if {"text": "Monospace"} in row["accessories"])
        assert text == "𝙷𝚎𝚕𝚕𝚘 42!", text
        port.act("fancy", wire.action(view, "Paste Fancy Text", text), error="could not paste")
        pasted["ok"] = True
        view = port.act("fancy", wire.action(view, "Paste Fancy Text", text))
        assert port.calls[-1] == ("host.clipboard.pasteText", {"text": text})
        view = port.act("fancy", wire.action(view, "Copy Fancy Text", text))
        assert port.calls[-1] == ("host.clipboard.write", {"text": text})
        port.act("fancy", wire.action(view, "Pin Font", text))
    with wire.Process("fancy-text", work, "", effects=effects) as port:
        view = port.open("fancy-reopen", "generate-fancy-text", preferences={"autoGetSelectedText": False})
        assert any(wire.action(view, "Unpin Font", row["title"])
                   for row in wire.rows(view) if {"text": "Monospace"} in row["accessories"])


def placeholder(wire, work, origin, state):
    work.mkdir()
    downloads = work / "Downloads"
    downloads.mkdir()
    original = downloads / "placeholder-300x200.jpg"
    original.write_bytes(b"original")
    image_paths = []

    def copy_image(params):
        path = Path(params["file"])
        assert path.read_bytes() == IMAGE
        image_paths.append(path)
        return {"ok": True}

    effects = {"host.clipboard.write": lambda _: {"ok": True}, "host.clipboard.writeImage": copy_image}
    with wire.Process("placeholder", work, "", effects=effects,
                      TEZBAR_PLACEHOLDER_FIXTURE_ORIGIN=origin,
                      TEZBAR_PLACEHOLDER_DOWNLOADS_DIR=str(downloads)) as port:
        result = port.open("random", "random-placeholder-image", arguments={"width": "320", "height": "240"})
        assert result["mode"] == "no-view" and "/320/240" in port.calls[-1][1]["text"]
        view = port.open("images", "search-placeholder-images")
        assert len(wire.rows(view)) == 1 and "Rejected" not in json.dumps(view)
        view = port.act("images", wire.action(view, "Copy Image File"))
        view = port.act("images", wire.action(view, "Copy Image File"))
        assert len(set(image_paths)) == 2 and all(not path.exists() for path in image_paths)
        view = port.act("images", wire.action(view, "Download Image"))
        view = port.act("images", wire.action(view, "Download Image"))
        assert original.read_bytes() == b"original"
        assert all((downloads / f"placeholder-300x200-{n}.jpg").read_bytes() == IMAGE for n in (2, 3))
        state["invalid_redirect"] = True
        port.act("images", wire.action(view, "Copy Image File"))
        assert len(image_paths) == 2


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    args = parser.parse_args()
    spec = importlib.util.spec_from_file_location("wire", HARNESS)
    wire = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(wire)
    wire.ROOT = ROOT
    wire.BINS = args.bins.resolve(strict=True)
    with provider() as (origin, state), TemporaryDirectory(prefix="tezbar-doc-text-") as directory:
        work = Path(directory)
        dad_jokes(wire, work / "dad-jokes", origin)
        fancy_text(wire, work / "fancy-text")
        placeholder(wire, work / "placeholder", origin, state)
    print("Dad Jokes, Fancy Text, and Placeholder JSONL fixtures passed")


if __name__ == "__main__":
    main()
