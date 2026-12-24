#!/usr/bin/env python3
"""Exercise the production protocol with private fake providers and loopback media."""
import argparse
from contextlib import contextmanager
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Thread
import time


CAPS = [
    "clipboard.read", "clipboard.write", "clipboard.writeFiles",
    "selection.read", "shell.open", "shell.reveal", "settings.open",
]
TITLE = "../Synthetic %(id)s $HOME " + "界" * 200
FAKE = r"""
from pathlib import Path
import json, os, subprocess, sys, time

args = sys.argv[1:]
url = args[-1]
if "--dump-json" in args:
    if "metadata-error" in url:
        print("ERROR: unknown response from https://fixture.invalid/?query=fixture-secret#fragment", file=sys.stderr)
        sys.exit(1)
    print(json.dumps({
        "title": TITLE, "duration": 1,
        "formats": [
            {"format_id": "18", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a"},
            {"format_id": "140-1", "ext": "m4a", "vcodec": "none", "acodec": "mp4a", "language": "en", "format_note": "original"},
            {"format_id": "140-2", "ext": "m4a", "vcodec": "none", "acodec": "mp4a", "language": "es"},
            {"format_id": "bad", "ext": "mp4>mp3", "vcodec": "avc1", "acodec": "mp4a"}
        ],
    }))
    sys.exit(0)

assert "--ignore-config" in args and "--no-plugin-dirs" in args
assert args[args.index("-o") + 1] == "media-%(id).64S.%(ext)s"
assert Path.cwd().name.startswith(".tezbar-download-")
assert "--" == args[-2]
print("[download] 37.4% of 1024 B", flush=True)
if "slow" in url:
    ffmpeg = args[args.index("--ffmpeg-location") + 1]
    child = subprocess.Popen([ffmpeg, "-v", "error", "-re", "-f", "lavfi",
                              "-i", "sine=frequency=440", "-t", "30", "-f", "null", "-"],
                             stdin=subprocess.DEVNULL)
    Path(os.environ["TEST_PIDS"]).write_text(json.dumps([os.getpid(), child.pid]))
    time.sleep(2)
    print("[ExtractAudio] Finalizing test audio", flush=True)
    time.sleep(20)
    Path(os.environ["TEST_SENTINEL"]).touch()
    sys.exit(1)
if "error" in url:
    print("ERROR: fake https://fixture.invalid/?query=fixture-secret#fragment", file=sys.stderr)
    sys.exit(3)

def report(name):
    print("tezbar-output: " + json.dumps(str(name)), flush=True)

if "outside" in url:
    report(Path(os.environ["TEST_OUTSIDE"]))
elif "missing" in url:
    report("media-missing.mp4")
elif "symlink" in url:
    Path("media-symlink.mp4").symlink_to(os.environ["TEST_OUTSIDE"])
    report("media-symlink.mp4")
else:
    ext = "mp3" if "--extract-audio" in args else "mp4"
    if "dub" in url:
        assert args[args.index("--format") + 1] == "ba[language=es]"
    names = ["media-fixture.%s" % ext]
    if "list=" in url:
        assert "--yes-playlist" in args
        names.append("media-second.%s" % ext)
    else:
        assert "--no-playlist" in args
    for name in names:
        Path(name).write_bytes(b"private mock data")
        report(name)
"""


class Peer:
    def __init__(self, binary, working, env, evidence, test):
        self.test = test
        self.evidence = evidence
        self.process = subprocess.Popen(
            [binary], cwd=working, env=env, text=True, stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        self.frames = Queue()
        self.calls = []
        self.sequence = 0
        Thread(target=self.read, daemon=True).start()
        hello = self.frames.get(timeout=10)
        self.record("extension", hello)
        assert (hello["id"], hello["protocol"]) == ("com.tezbar.native.video-downloader", 1)
        paths = {}
        for key in ("packageDir", "dataDir", "tempDir"):
            path = working / key
            path.mkdir()
            paths[key] = str(path)
        assert self.request("initialize", {**paths, "protocol": 1, "extensionId": hello["id"],
                                           "platform": "aarch64-apple-darwin", "grantedCapabilities": CAPS})["ready"]

    def read(self):
        for line in self.process.stdout:
            self.frames.put(json.loads(line))

    def record(self, direction, frame):
        self.evidence.write(json.dumps({"case": self.test, "direction": direction, "frame": frame}) + "\n")
        self.evidence.flush()

    def send(self, frame):
        self.record("host", frame)
        self.process.stdin.write(json.dumps(frame) + "\n")
        self.process.stdin.flush()

    def request(self, method, params, *, error=None):
        self.sequence += 1
        request_id = f"h:00000000-0000-4000-8000-{self.sequence:012x}"
        self.send({"type": "request", "id": request_id, "method": method, "params": params})
        while True:
            frame = self.frames.get(timeout=10)
            self.record("extension", frame)
            if frame["type"] == "request":
                self.calls.append((frame["method"], frame["params"]))
                self.send({"type": "response", "id": frame["id"], "result": {}})
            elif frame["type"] == "response":
                assert frame["id"] == request_id, frame
                if error is not None:
                    assert error in frame["error"]["message"], frame
                    return
                assert "error" not in frame, frame
                return frame["result"]

    def call(self, session, operation, payload, **kwargs):
        return self.request("session.call", {"sessionId": session, "operation": operation,
                                              "payload": payload}, **kwargs)

    def invoke(self, session, action, values=None, **kwargs):
        payload = {"actionId": action}
        if values is not None:
            payload["formValues"] = values
        return self.call(session, "extension:invoke-action", payload, **kwargs)

    def open(self, session, preferences, url=None):
        form = self.request("session.open", {"sessionId": session, "commandName": "index",
                                              "preferences": preferences})
        if url:
            field = next(node["props"] for node in form["root"]["children"] if node["props"].get("id") == "url")
            form = self.invoke(session, field["actionId"], {"value": url})
        return form

    def submit(self, session, form, values=None):
        response = self.invoke(session, action(form, "submit"), values)
        assert response["title"] == "Preparing Download", response
        return response

    def refresh_until(self, session, title):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            view = self.call(session, "extension:refresh-session", {})
            if view.get("title") == title:
                return view
            if view.get("title") in {"Download Failed", "Download Complete", "Download Cancelled"}:
                raise AssertionError(view)
            time.sleep(0.075)
        raise AssertionError(f"Timed out waiting for {title}: {view}")

    def dispose(self, session):
        self.request("session.dispose", {"sessionId": session})

    def close(self):
        if self.process.poll() is None:
            self.process.stdin.close()
            try:
                self.process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        if self.process.returncode:
            raise RuntimeError(self.process.stderr.read())


def action(view, verb):
    return next(a["id"] for a in view["actions"] if a["id"].endswith(f":{verb}"))


def assert_reaped(pid_file):
    pids = json.loads(pid_file.read_text())
    deadline = time.monotonic() + 3
    while True:
        alive = subprocess.run(["/bin/ps", "-o", "pid=", "-p", ",".join(map(str, pids))],
                               capture_output=True, text=True, check=False).stdout.strip()
        if not alive:
            return
        assert time.monotonic() < deadline, f"yt-dlp or FFmpeg survived: {alive}"
        time.sleep(0.05)


@contextmanager
def peer(binary, working, env, evidence, test):
    working.mkdir()
    client = Peer(binary, working, env, evidence, test)
    try:
        yield client
    finally:
        client.close()


def fake_tests(args, root, env, evidence):
    downloads = root / "download $(HOME) 100%"
    downloads.mkdir()
    fake = root / "fixture-yt-dlp"
    fake.write_text(f"#!{sys.executable}\nTITLE = {TITLE!r}\n" + FAKE)
    fake.chmod(0o755)
    outside = root / "outside.mp4"
    outside.write_bytes(b"owned outside file")
    pids = root / "pids.json"
    sentinel = root / "sentinel"
    env = dict(env, TEST_OUTSIDE=str(outside), TEST_PIDS=str(pids), TEST_SENTINEL=str(sentinel))
    prefs = {
        "downloadPath": str(downloads), "ytdlPath": str(fake),
        "ffmpegPath": str(args.ffmpeg), "ffprobePath": str(args.ffprobe), "strictRedaction": True,
    }
    base = "https://fixture.invalid/"
    with peer(args.binary, root / "mock", env, evidence, "mock") as client:
        form = client.open("main", prefs, base + "one")
        submit = action(form, "submit")
        client.invoke("main", "video:999:submit", error="no longer available")
        client.invoke("main", submit, {"format": "bad#mp4>mp3"}, error="supported format")
        client.invoke("main", submit, {"url": base + "two"}, error="still loading")
        client.submit("main", form)
        client.invoke("main", submit, error="no longer available")
        result = client.refresh_until("main", "Download Complete")
        media, = downloads.glob("*.mp4")
        assert "%(id)s $HOME" in media.name and len(media.name.encode()) < 255
        assert media.read_bytes() == b"private mock data"
        for verb, method, params in [
            ("reveal", "host.shell.reveal", {"path": str(media)}),
            ("copy-path", "host.clipboard.write", {"text": str(media)}),
            ("copy-file", "host.clipboard.writeFiles", {"paths": [str(media)]}),
        ]:
            client.invoke("main", action(result, verb))
            assert client.calls[-1] == (method, params)
        media.write_bytes(b"existing file")
        form = client.open("repeat", prefs, base + "one")
        client.submit("repeat", form)
        client.refresh_until("repeat", "Media Already Downloaded")
        assert media.read_bytes() == b"existing file"
        form = client.open("playlist", prefs, base + "one?list=test")
        client.submit("playlist", form, {"downloadPlaylist": True})
        result_playlist = client.refresh_until("playlist", "Download Complete")
        assert "1 downloaded, 1 already present" in result_playlist["root"]["props"]["markdown"]
        assert media.read_bytes() == b"existing file"
        media.unlink()
        media.symlink_to(outside)
        before = len(client.calls)
        for verb in ("reveal", "copy-path", "copy-file"):
            client.invoke("main", action(result, verb), error="no longer in the download folder")
        assert len(client.calls) == before
        for case in ("one", "outside", "missing", "symlink", "error"):
            form = client.open("failure-" + case, prefs, base + case)
            client.submit("failure-" + case, form)
            failure = client.refresh_until("failure-" + case, "Download Failed")
            assert "fixture-secret" not in json.dumps(failure)
            assert all(not a["id"].endswith(":reveal") for a in failure["actions"])
            client.invoke("failure-" + case, action(failure, "copy-logs"))
            assert "fixture-secret" not in json.dumps(client.calls[-1])
        assert outside.read_bytes() == b"owned outside file"
        fail = client.open("metadata-error", prefs, base + "metadata-error")
        assert "fixture-secret" not in json.dumps(fail) and "fixture.invalid" in json.dumps(fail)

        form = client.open("dub", prefs, base + "dub")
        client.submit("dub", form, {"format": "bestaudio#mp3", "audioLanguage": "es"})
        client.refresh_until("dub", "Download Complete")
        assert any("[Spanish]" in name.name for name in downloads.glob("*.mp3"))

        installer = client.open("settings", dict(prefs, ytdlPath=str(root / "missing-tool")))
        client.invoke("settings", action(installer, "open-preferences"))
        assert client.calls[-1] == ("host.settings.open", {"section": "extensions"})

        for operation in ("cancel", "dispose", "shutdown"):
            pids.unlink(missing_ok=True)
            form = client.open("slow-" + operation, prefs, base + "slow")
            start = time.monotonic()
            running = client.submit("slow-" + operation, form)
            assert time.monotonic() - start < 1.0
            progress = client.refresh_until("slow-" + operation, "Downloading Video")
            assert "37%" in progress["root"]["props"]["markdown"]
            packaging = client.refresh_until("slow-" + operation, "Packaging Video")
            assert action(packaging, "cancel") == action(running, "cancel")
            start = time.monotonic()
            if operation == "cancel":
                client.invoke("slow-cancel", action(running, "cancel"))
                client.invoke("slow-cancel", action(running, "cancel"))
                client.refresh_until("slow-cancel", "Download Cancelled")
            elif operation == "dispose":
                client.dispose("slow-dispose")
            else:
                client.request("shutdown", {})
                client.process.wait(timeout=5)
            assert time.monotonic() - start < 1.5
            assert_reaped(pids)
            assert not sentinel.exists()
            assert not list(downloads.glob(".tezbar-download-*"))
        client.record("assertion", {"status": "passed", "processTree": ["yt-dlp fixture", "FFmpeg"],
                                    "stop": ["cancel", "dispose", "shutdown"]})


class LocalMedia(SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def real_media(args, root, env, evidence):
    media = root / "media"
    media.mkdir()
    subprocess.run([args.ffmpeg, "-v", "error", "-f", "lavfi", "-i", "color=size=32x32:rate=10",
                    "-f", "lavfi", "-i", "sine=frequency=440", "-t", "0.5", "-c:v", "libx264",
                    "-c:a", "aac", media / "synthetic.mp4"], check=True)
    downloads = root / "loopback output"
    downloads.mkdir()
    prefs = {"downloadPath": str(downloads), "ytdlPath": str(args.ytdlp),
             "ffmpegPath": str(args.ffmpeg), "ffprobePath": str(args.ffprobe)}
    with ThreadingHTTPServer(("127.0.0.1", 0), partial(LocalMedia, directory=media)) as server:
        Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/synthetic.mp4"
        try:
            with peer(args.binary, root / "real", env, evidence, "real-loopback") as client:
                for session, format_, extension, stream in (
                    ("video", None, "mp4", "video"), ("audio", "bestaudio#mp3", "mp3", "audio")
                ):
                    form = client.open(session, prefs, url)
                    client.submit(session, form, {"format": format_} if format_ else None)
                    client.refresh_until(session, "Download Complete")
                    file, = downloads.glob(f"*.{extension}")
                    info = json.loads(subprocess.check_output(
                        [args.ffprobe, "-v", "error", "-show_streams", "-of", "json", file]))
                    assert stream in [entry["codec_type"] for entry in info["streams"]]
                    client.record("assertion", {"status": "passed", "file": file.name, "stream": stream})
                client.request("shutdown", {})
                client.process.wait(timeout=5)
        finally:
            server.shutdown()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("evidence", type=Path)
    parser.add_argument("--ffmpeg", type=Path, required=True)
    parser.add_argument("--ffprobe", type=Path, required=True)
    parser.add_argument("--ytdlp", type=Path, help="Real yt-dlp for an additional loopback-only test")
    args = parser.parse_args()
    args.binary = args.binary.resolve()
    with TemporaryDirectory(prefix="tezbar-video-smoke-") as directory, args.evidence.open("w") as evidence:
        root = Path(directory).resolve()
        env = {"HOME": str(root), "PATH": "/opt/homebrew/bin:/usr/bin:/bin", "TMPDIR": str(root)}
        fake_tests(args, root, env, evidence)
        if args.ytdlp:
            real_media(args, root, env, evidence)
    print("Video Downloader protocol smoke passed")


if __name__ == "__main__":
    main()
