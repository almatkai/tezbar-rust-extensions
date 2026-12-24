"""Protocol tests for the file-tools lane. Run through tools/verify.py.

Nothing here touches real state: programs are fakes on a test PATH (except FFmpeg, which
converts clips made in the test folder), and every connection stays on 127.0.0.1.
"""
import hashlib
from http.client import HTTPConnection
import io
import json
import os
from pathlib import Path
import shutil
import socket
import socketserver
import struct
import subprocess
import sys
from threading import Thread
import time
import zipfile
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, Port, action, items, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}


# ---- Helpers ----

def fake(folder, name, code):
    """A program that runs `code` with this Python: on Windows a real .exe, built from the launcher pip ships."""
    folder.mkdir(parents=True, exist_ok=True)
    if MAC:
        (folder / name).write_text(f"#!{sys.executable} -I\n{code}", encoding="utf-8")
        (folder / name).chmod(0o755)
        return
    from pip._vendor import distlib
    launcher = (Path(distlib.__file__).parent / "t64.exe").read_bytes()
    script = io.BytesIO()
    with zipfile.ZipFile(script, "w") as archive:
        archive.writestr("__main__.py", code)
    (folder / f"{name}.exe").write_bytes(launcher + f"#!{sys.executable}\n".encode() + script.getvalue())


def only(data, *folders):
    """An environment in which programs can be found in `folders` and nowhere else."""
    nowhere = str(data / "nowhere")
    keys = ["LOCALAPPDATA", "PROGRAMDATA", "USERPROFILE", "ProgramFiles", "ProgramFiles(x86)"]
    return {**{key: nowhere for key in keys}, "FFMPEG_PATH": "", "FFPROBE_PATH": "",
            "PATH": os.pathsep.join(map(str, folders))}


def png(width, height, colour=(10, 120, 200)):
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    row = b"\0" + bytes(colour) * width
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(row * height)) + chunk(b"IEND", b""))


def png_size(path):
    return struct.unpack(">II", Path(path).read_bytes()[16:24])


def until(what, probe, seconds=25):
    deadline = time.time() + seconds
    while time.time() < deadline:
        found = probe()
        if found:
            return found
        time.sleep(0.1)
    raise AssertionError(f"Timed out: {what}")


def screen(port, session, test, what, seconds=25):
    """Refreshes a view until `test(view)` holds, as the app does after an invalidation."""
    def probe():
        view = port.refresh(session)
        return view if view.get("root") and test(view) else None
    return until(what, probe, seconds)


def row(view, title):
    return next(item for item in items(view) if item["title"] == title)


def section(view):
    return [item["title"] for item in items(view, "List.Section")]


def markdown(view):
    return view["root"]["props"]["markdown"]


def toast(reply):
    effect = reply["effects"][0]
    # The app shows one line, "title: message"; see common/src/reply.rs.
    title, _, message = effect["title"].partition(": ")
    return {**effect, "title": title, "message": message}


def empty(view):
    return items(view, "List.EmptyView")[0]


def calls(port, method):
    return [params for name, params in port.calls if name == method]


# ---- Get Favicon ----

def test_favicon_copy_and_copy_url(data):
    with web(lambda *_: (200, png(32, 32), {"Content-Type": "image/png"})) as (origin, seen):
        effects = {"host.clipboard.write": True, "host.clipboard.writeImage": True}
        with Port(BINS, LANE, "get-favicon", data, effects, origin) as port:
            _, reply = port.open("copy-url", arguments={"url": "https://raycast.com/store?q=1"},
                                 preferences={"defaultIconSize": "64"})
            assert reply["mode"] == "no-view", reply
            url = "https://www.google.com/s2/favicons?sz=64&domain=raycast.com"
            assert calls(port, "host.clipboard.write") == [{"text": url}], port.calls
            assert not seen, "Copying the address needs no request"
            port.open("copy", arguments={"url": "raycast.com"})
            path = Path(calls(port, "host.clipboard.writeImage")[0]["path"])
            assert png_size(path) == (32, 32) and path.parent == data, path
        assert seen[0][1:4] == ("www.google.com", "/s2/favicons", "sz=32&domain=raycast.com"), seen


def test_favicon_download_never_overwrites_and_recovers(data):
    answers = [(503, "down"), (404, png(16, 16)), (200, "<html>"), (200, png(32, 32)), (200, png(32, 32))]
    folder = data / "Загрузки 📥"
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "get-favicon", data, {"host.shell.reveal": True}, origin) as port:
            for message in ["problems", "No favicon", "did not return an image"]:
                port.open("download", arguments={"url": "raycast.com"},
                          preferences={"downloadDirectory": str(folder)}, error=message)
            assert not folder.exists(), "A failed download leaves nothing"
            for _ in range(2):
                port.open("download", arguments={"url": "raycast.com"}, preferences={"downloadDirectory": str(folder)})
            names = sorted(path.name for path in folder.iterdir())
            assert names == ["raycast.com-favicon.png", "raycast.com-favicon_1.png"], names
            assert calls(port, "host.shell.reveal")[1] == {"path": str(folder / names[1])}, port.calls


def test_favicon_refuses_private_hosts(data):
    with web(lambda *_: (200, png(16, 16))) as (origin, seen):
        with Port(BINS, LANE, "get-favicon", data, {}, origin) as port:
            port.open("copy", arguments={"url": "http://localhost:3000"}, error="public websites")
            port.open("copy-url", arguments={"url": "nonsense"}, error="website address")
        assert not seen


# ---- App Icon Generator ----

def test_icons_are_generated_beside_the_image(data):
    source = data / "Logo.png"
    source.write_bytes(png(200, 100))
    with Port(BINS, LANE, "app-icon-generator", data, {"host.shell.open": True}) as port:
        session, view = port.open("index", preferences={"chrome": True})
        assert items(view, "Form.TagPicker")[0]["defaultValue"] == ["chrome"], view
        generate = action(view, "Generate Icons")
        assert "image first" in toast(port.act(session, generate, platforms=["ico"]))["message"]
        assert "platform" in toast(port.act(session, generate, imagePath=[str(source)], platforms=[]))["message"]
        broken = data / "broken.png"
        broken.write_text("no image")
        reply = port.act(session, generate, imagePath=[str(broken)], platforms=["ico"])
        assert "not a readable" in toast(reply)["message"], reply
        view = port.act(session, generate, imagePath=[str(source)], platforms=["ico", "chrome"])
        folder = data / "Logo_icons"
        assert "5 icon files" in markdown(view) and "not square" in markdown(view), markdown(view)
        assert png_size(folder / "chrome/icon_48x48.png") == (48, 48)
        assert (folder / "ico/icon.ico").read_bytes()[:6] == b"\0\0\1\0\7\0"
        assert calls(port, "host.shell.open") == [{"target": str(folder)}], port.calls
        port.act(session, action(view, "Open Folder"))
        assert len(calls(port, "host.shell.open")) == 2
        view = port.act(session, action(view, "Generate More Icons"))
        port.act(session, action(view, "Generate Icons"), imagePath=[str(source)], platforms=["steam"])
        assert (data / "Logo_icons_1/steam/icon_184x184.png").is_file()
        assert not [path for path in data.iterdir() if path.name.startswith(".tezbar")]


# ---- Everything ----

ES = """
import json, os, sys, csv
from pathlib import Path
here = Path(os.environ["FAKE_ES"])
with (here / "es.log").open("a", encoding="utf-8") as log: log.write(json.dumps(sys.argv[1:]) + "\\n")
plan = json.loads((here / "es.json").read_text(encoding="utf-8"))
if plan.get("code"):
    print(plan.get("error", ""), file=sys.stderr)
    sys.exit(plan["code"])
with open(sys.argv[sys.argv.index("-export-csv") + 1], "w", encoding="utf-8", newline="") as out:
    csv.writer(out, quoting=csv.QUOTE_ALL).writerows([["Filename"], *[[p] for p in plan["paths"]]])
"""


def everything(data, effects=None, *extra):
    fake(data / "bin", "es", ES)
    env = {**only(data, data / "bin", *extra), "FAKE_ES": str(data)}
    return Port(BINS, LANE, "everything-search", data, effects or {}, env=env)


def plan(data, **values):
    (data / "es.json").write_text(json.dumps(values), encoding="utf-8")


def es_log(data):
    return [json.loads(line) for line in (data / "es.log").read_text(encoding="utf-8").splitlines()]


@windows_only
def test_everything_explains_a_missing_program(data):
    effects = {"host.clipboard.write": True, "host.shell.open": True, "host.settings.open": True}
    with Port(BINS, LANE, "everything-search", data, effects, env=only(data, data / "bin")) as port:
        session, view = port.open("search-everything")
        assert "es.exe" in markdown(view) and "was not found" in markdown(view), view
        port.act(session, action(view, "Copy Install Command"))
        port.act(session, action(view, "Open Download Page"))
        port.act(session, action(view, "Open Settings"))
        assert "winget install" in port.calls[0][1]["text"] and "voidtools.com" in port.calls[1][1]["target"]
        fake(data / "bin", "es", ES)
        view = port.act(session, action(view, "Check Again"))
        assert "at least 3 characters" in empty(view)["description"], view


@windows_only
def test_everything_search_rows_and_actions(data):
    folder = data / "Папка, 📁"
    folder.mkdir()
    (folder / "отчёт.txt").write_text("hello")
    (folder / "sub").mkdir()
    (folder / "sub/inner.txt").write_text("x")
    file = str(folder / "отчёт.txt")
    plan(data, paths=[file, str(folder / "sub"), "C:\\gone\\a \"b\".txt"])
    effects = {name: True for name in ["host.shell.open", "host.shell.reveal", "host.clipboard.write", "host.clipboard.writeFiles"]}
    with everything(data, effects) as port:
        session, view = port.open("search-everything", preferences={"customCliArgs": "-instance 1.5a", "maxResults": "7"})
        assert "at least 3" in empty(port.search(session, "от"))["description"]
        assert not (data / "es.log").exists(), "Too short a text must not search"
        view = port.search(session, "отчёт -delete")
        arguments = es_log(data)[0]
        joined = " ".join(arguments)
        assert "-n 7" in joined and "-instance 1.5a" in joined and "-sort name-ascending" in joined, arguments
        assert "отчёт" in arguments and "-r" not in arguments, arguments
        assert titles(view)[:2] == ["отчёт.txt", "sub"] and len(titles(view)) == 3, titles(view)
        found = row(view, "отчёт.txt")
        assert found["actionIds"][0] == action(view, "Open", found) and found["subtitle"] == str(folder), found
        for title in ["Open", "Show in Explorer", "Copy File", "Copy Name", "Copy Path"]:
            port.act(session, action(view, title, found))
        assert [params for _, params in port.calls] == [
            {"target": file}, {"path": file}, {"paths": [file]}, {"text": "отчёт.txt"}, {"text": file}], port.calls
        view = port.act(session, action(view, "Show Details", found))
        labels = {n["title"]: n["text"] for n in items(view, "List.Item.Detail.Metadata.Label")}
        assert view["root"]["props"]["isShowingDetail"] and labels["Folder"], labels
        view = port.act(session, action(view, "Browse Folder", row(view, "sub")))
        assert titles(view) == ["inner.txt"], view
        view = port.act(session, action(view, "Go to Parent Folder", row(view, "inner.txt")))
        assert titles(view) == ["sub", "отчёт.txt"], titles(view)
        assert titles(port.search(session, "ОТЧ")) == ["отчёт.txt"]
        view = port.refresh(session)
        view = port.act(session, view["root"]["props"]["backActionId"])
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert len(titles(view)) == 3 and "backActionId" not in view["root"]["props"], view
        assert not list(data.glob("everything-*.csv")), "Temporary files are removed"


@windows_only
def test_everything_recovers_when_it_was_not_running(data):
    plan(data, code=8, error="Error 8: Everything IPC not found.")
    with everything(data) as port:
        session, _ = port.open("search-everything", preferences={"openFolderAsDefault": True, "useRegex": True})
        view = port.search(session, "report")
        assert "not running" in empty(view)["title"] and len(es_log(data)) == 2, view
        plan(data, code=6, error="Error 6: Unknown switch")
        view = port.act(session, action(view, "Refresh"))
        assert "Unknown switch" in empty(view)["description"], view
        plan(data, paths=[])
        view = port.act(session, action(view, "Refresh"))
        assert empty(view)["title"] == "No results", view
        plan(data, paths=[str(data / "es.json")])
        view = port.act(session, action(view, "Refresh"))
        found = row(view, "es.json")
        assert found["actionIds"][0] == action(view, "Show in Explorer", found), found
        assert "-r" in es_log(data)[-1], es_log(data)[-1]


@windows_only
def test_everything_admin_and_custom_explorer(data):
    tools = data / "tools"
    log = "import json, os, sys\nfrom pathlib import Path\nPath(os.environ['FAKE_ES'], {0!r}).write_text(json.dumps([sys.argv[1:], os.environ.get('TEZBAR_RUN_TARGET')]))"
    fake(tools, "powershell", log.format("admin.json"))
    fake(tools, "explorer2", log.format("explorer.json"))
    program = data / "a'; calc '.exe"
    program.write_bytes(b"MZ")
    plan(data, paths=[str(program)])
    answers = [NO, YES]
    with everything(data, {"host.dialog.confirm": lambda _: answers.pop(0)}, tools) as port:
        session, _ = port.open("search-everything", preferences={"fileExplorerCommand": f'"{tools / "explorer2.exe"}" -open %s'})
        view = port.search(session, "calc")
        run_it = action(view, "Run as Administrator", row(view, program.name))
        port.act(session, run_it)
        assert not (data / "admin.json").exists(), "Declining must not start anything"
        port.act(session, run_it)
        arguments, target = json.loads((data / "admin.json").read_text())
        assert target == str(program) and "calc" not in " ".join(arguments), arguments
        port.act(session, action(view, "Show in Explorer", row(view, program.name)))
        opened = until("the custom explorer", lambda: (data / "explorer.json").exists() and (data / "explorer.json").read_text())
        assert json.loads(opened)[0] == ["-open", str(data)], opened


class Etp(socketserver.StreamRequestHandler):
    """An ETP server that knows 25 pictures and one account."""

    def handle(self):
        log, offset = self.server.log, 0
        say = lambda text: self.wfile.write((text + "\r\n").encode())  # noqa: E731
        say("220 Welcome")
        for line in self.rfile:
            line = line.decode().strip()
            log.append(line)
            if line.startswith("USER"):
                say("331 Password")
            elif line.startswith("PASS"):
                say("230 Hello" if line == "PASS hunter2" else "530 No")
            elif line.startswith("EVERYTHING OFFSET"):
                offset = int(line.split()[-1])
                say("200 OK")
            elif line == "EVERYTHING QUERY":
                say("200-Query results")
                say(" RESULT_COUNT 25")
                for number in range(offset, min(25, offset + 20)):
                    say(" PATH D:\\Фото")
                    say(f" SIZE {1000 + number}")
                    say(f" FILE кот {number}.jpg")
                say("200 End.")
            elif line == "QUIT":
                return
            else:
                say("200 OK")


@windows_only
def test_evy_searches_servers_and_recovers(data):
    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), Etp) as server:
        server.log, server.daemon_threads = [], True
        Thread(target=server.serve_forever, daemon=True).start()
        with socket.socket() as closed:
            closed.bind(("127.0.0.1", 0))
            dead = closed.getsockname()[1]
        good = {"name": "Дом", "host": "127.0.0.1", "port": server.server_address[1], "user": "me", "pass": "hunter2"}
        servers = json.dumps([good, {**good, "name": "Office", "port": dead}])
        effects = {"host.clipboard.write": True, "host.settings.open": True}
        with Port(BINS, LANE, "everything-search", data, effects) as port:
            _, view = port.open("evy", preferences={"serversJSON": "hunter2"})
            assert "not valid JSON" in markdown(view).replace("\\", "") and "hunter2" not in json.dumps(view), view
            _, view = port.open("evy", preferences={"serversJSON": json.dumps([{**good, "pass": "wrong"}])})
            assert "rejected the user name" in items(view)[0]["subtitle"], view
            session, view = port.open("evy", arguments={"mask": "кот*"}, preferences={"serversJSON": servers})
            assert "EVERYTHING SEARCH кот*" in server.log and "EVERYTHING COUNT 20" in server.log, server.log
            assert row(view, "Office")["subtitle"].startswith("Could not connect"), view
            assert len(titles(view)) == 21 and view["root"]["props"]["__hasMore"], titles(view)
            port.act(session, action(view, "Copy Full Path", row(view, "кот 3.jpg")))
            assert calls(port, "host.clipboard.write") == [{"text": "D:\\Фото\\кот 3.jpg"}], port.calls
            view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
            assert len(titles(view)) == 26 and not view["root"]["props"]["__hasMore"], titles(view)
            with socketserver.ThreadingTCPServer(("127.0.0.1", dead), Etp) as second:
                second.log, second.daemon_threads = [], True
                Thread(target=second.serve_forever, daemon=True).start()
                view = port.act(session, action(view, "Refresh"))
                assert "Office" not in titles(view) and len(titles(view)) == 40, titles(view)
                second.shutdown()
            assert "hunter2" not in json.dumps(view) and "EVERYTHING SEARCH *.jpg" not in server.log
            port.search(session, "")
            assert "EVERYTHING SEARCH *.jpg" in server.log
        server.shutdown()


# ---- Video Converter ----

FFMPEG = """
import json, os, sys, time
from pathlib import Path
if "ffprobe" in Path(sys.argv[0]).name:
    print(json.dumps({"format": {"duration": "10"}, "streams": [{"codec_type": "video", "width": 64, "avg_frame_rate": "25/1"}]}))
    sys.exit()
Path(os.environ["FAKE_LOG"]).write_text(json.dumps(sys.argv[1:]), encoding="utf-8")
if "broken" in sys.argv[sys.argv.index("-i") + 1]:
    print("moov atom not found", file=sys.stderr)
    sys.exit(1)
with open(sys.argv[-1], "wb") as out:
    out.write(b"part")
    out.flush()
    print("out_time_us=4200000", flush=True)
    time.sleep(60 if "slow" in sys.argv[sys.argv.index("-i") + 1] else 0)
"""


def converter(data, effects=None):
    for name in ["ffmpeg", "ffprobe"]:
        fake(data / "bin", name, FFMPEG)
    effects = {"host.selection.read": [], **(effects or {})}
    env = {**only(data, data / "bin"), "FAKE_LOG": str(data / "ffmpeg.json")}
    return Port(BINS, LANE, "video-converter", data, effects, env=env)


def clip(data, name):
    path = data / name
    path.write_bytes(b"video")
    return str(path)


def test_video_explains_missing_ffmpeg(data):
    effects = {"host.selection.read": Exception("nothing selected"), "host.clipboard.write": True}
    with Port(BINS, LANE, "video-converter", data, effects, env=only(data, data / "bin")) as port:
        for command in ["convert-video", "quick-convert"]:
            session, view = port.open(command)
            assert "FFmpeg is needed" in markdown(view), view
        port.act(session, action(view, "Copy Install Command"))
        assert "ffmpeg" in calls(port, "host.clipboard.write")[0]["text"].lower()
        for name in ["ffmpeg", "ffprobe"]:
            fake(data / "bin", name, FFMPEG)
        view = port.act(session, action(view, "Check Again"))
        assert items(view, "Form.FilePicker"), view


def test_video_form_checks_and_defaults(data):
    chosen = clip(data, "a.mov")
    with converter(data, {"host.selection.read": [chosen, str(data / "note.txt")]}) as port:
        session, view = port.open("convert-video")
        assert items(view, "Form.FilePicker")[0]["defaultValue"] == [chosen], view
        dropdowns = {field["id"]: field for field in items(view, "Form.Dropdown")}
        view = port.act(session, dropdowns["videoFormat"]["actionId"], value="webm")
        codec = next(f for f in items(view, "Form.Dropdown") if f["id"] == "videoCodec")
        assert codec["value"] == "vp8", codec
        view = port.act(session, next(f for f in items(view, "Form.Dropdown") if f["id"] == "compressionMode")["actionId"], value="filesize")
        assert "maxSize" in [f["id"] for f in items(view, "Form.TextField")], view
        for values, message in [({"videoFiles": []}, "at least one"), ({"maxSize": "big"}, "maximum size"),
                                ({"videoFiles": [str(data / "note.txt")]}, "not a supported"),
                                ({"outputFolder": "relative"}, "full path")]:
            values = {"videoFiles": [chosen], "outputFolder": str(data), "maxSize": "5", **values}
            reply = port.act(session, action(view, "Convert"), **values)
            assert message in toast(reply)["message"], (values, reply)
        assert not (data / "ffmpeg.json").exists()
        reply = port.act(session, action(view, "Estimate Size"), videoFiles=[chosen], maxSize="5", outputFolder=str(data))
        assert "About 4.9 MB" in toast(reply)["message"], reply
        port.act(session, action(view, "Save as Default Settings"), maxSize="7", outputFolder=str(data))
        _, again = port.open("convert-video")
        fields = {f["id"]: f for f in items(again, "Form.TextField")}
        assert fields["maxSize"]["defaultValue"] == "7", fields
        assert "a.mov" not in (data / "video-converter/storage.json").read_text(), "Files are not a default"
        view = port.act(session, action(view, "Reset Default Settings"))
        assert items(view, "Form.Dropdown")[0]["value"] == "mp4", view


def test_video_cancel_removes_the_partial_file(data):
    out = data / "out"
    files = [clip(data, "slow.mp4"), clip(data, "next.mp4")]
    with converter(data) as port:
        session, view = port.open("quick-convert")
        view = port.act(session, action(view, "Convert"), videoFiles=files, videoFormat="mkv", outputFolder=str(out))
        view = screen(port, session, lambda v: "42%" in json.dumps(v), "progress")
        assert len(list(out.iterdir())) == 1, "The unfinished file is there while it runs"
        port.act(session, action(view, "Cancel Conversion"))
        view = screen(port, session, lambda v: row(v, "slow.mp4")["subtitle"] == "Cancelled", "cancelled")
        assert row(view, "next.mp4")["subtitle"] == "Cancelled" and not list(out.iterdir()), list(out.iterdir())
        assert all(Path(file).read_bytes() == b"video" for file in files)
        view = port.act(session, action(view, "Convert More"))
        assert items(view, "Form.FilePicker")[0]["defaultValue"] == []
        # Closing the window has to clean up as well.
        port.act(session, action(view, "Convert"), videoFiles=files[:1], videoFormat="mkv", outputFolder=str(out))
        screen(port, session, lambda v: "42%" in json.dumps(v), "progress")
        port.dispose(session)
        until("cleanup after closing", lambda: not list(out.iterdir()))


def test_video_failure_keeps_everything_and_continues(data):
    out = data / "out"
    out.mkdir()
    (out / "good.mp4").write_text("mine")
    files = [clip(data, "broken.mov"), clip(data, "good.mov")]
    answers = [NO, YES]
    effects = {"host.dialog.confirm": lambda _: answers.pop(0), "host.shell.open": True, "host.shell.reveal": True}
    with converter(data, effects) as port:
        session, view = port.open("convert-video")
        values = {"videoFiles": files, "outputFolder": str(out), "deleteOriginalFiles": True}
        port.act(session, action(view, "Convert"), **values)
        assert not (data / "ffmpeg.json").exists(), "Declining must not convert"
        port.act(session, action(view, "Convert"), **values)
        view = screen(port, session, lambda v: "Convert More" in [a["title"] for a in v["actions"]], "finish")
        assert "moov atom not found" in row(view, "broken.mov")["subtitle"], view
        done = row(view, "good.mov")
        assert "good_1.mp4" in done["subtitle"] and "original deleted" in done["subtitle"], done
        assert (out / "good.mp4").read_text() == "mine" and (out / "good_1.mp4").read_bytes() == b"part"
        assert Path(files[0]).exists() and not Path(files[1]).exists(), "Only a converted original is deleted"
        assert sorted(p.name for p in out.iterdir()) == ["good.mp4", "good_1.mp4"], list(out.iterdir())
        port.act(session, action(view, "Open File", done))
        assert calls(port, "host.shell.open") == [{"target": str(out / "good_1.mp4")}]


def test_video_real_ffmpeg_accepts_every_format(data):
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg or not shutil.which("ffprobe"):
        print("     skipped: FFmpeg is not installed")
        return
    source, sound, out = data / "Клип 🎬.mov", data / "sound.wav", data / "out"
    make = [ffmpeg, "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=s=97x73:d=1:r=25"]
    subprocess.run([*make, "-f", "lavfi", "-i", "sine=d=1", "-c:v", "mpeg4", "-c:a", "aac", str(source)], check=True)
    subprocess.run([ffmpeg, "-loglevel", "error", "-f", "lavfi", "-i", "sine=d=3", str(sound)], check=True)
    formats = {"mp4": ["h264", "h265"], "mov": ["h264", "h265"], "avi": ["mpeg4", "h264"], "mkv": ["h264", "vp9"],
               "webm": ["vp8", "vp9"], "mpeg": ["mpeg1", "mpeg2"], "gif": [""]}
    with Port(BINS, LANE, "video-converter", data, {"host.selection.read": []}) as port:
        for kind, codecs in formats.items():
            for codec in codecs:
                session, view = port.open("convert-video")
                view = port.act(session, items(view, "Form.Dropdown")[0]["actionId"], value=kind)
                values = {"videoFiles": [str(source)], "outputFolder": str(out), "rename": "{name}-{codec}-{len}"}
                if codec:
                    values |= {"videoCodec": codec, "bitrate": "300", "preset": "ultrafast"}
                if codec == "h265":
                    values["audioFiles"] = [str(sound)]
                port.act(session, action(view, "Convert"), **values)
                view = screen(port, session, lambda v: not v["root"]["props"].get("isLoading"), f"{kind} {codec}", 180)
                made = out / f"Клип 🎬-{codec or 'gif'}-1s.{kind}"
                assert made.is_file(), (kind, codec, items(view))
                probe = subprocess.run(["ffprobe", "-v", "error", "-of", "json", "-show_streams", "-show_format", str(made)],
                                       capture_output=True, check=True)
                streams = {s["codec_type"]: s for s in json.loads(probe.stdout)["streams"]}
                expected = {"h265": "hevc", "mpeg1": "mpeg1video", "mpeg2": "mpeg2video", "": "gif"}.get(codec, codec)
                assert streams["video"]["codec_name"] == expected and ("audio" in streams) == (kind != "gif"), streams
                duration = float(json.loads(probe.stdout)["format"]["duration"])
                assert duration < 1.6, f"{kind} {codec} lasts {duration}s"
        session, view = port.open("quick-convert")
        view = port.act(session, items(view, "Form.Dropdown")[0]["actionId"], value="gif")
        reply = port.act(session, action(view, "Estimate Size"), videoFiles=[str(source)], outputFolder=str(out))
        assert "About" in toast(reply)["message"], reply
        assert not [p for p in [*data.iterdir(), *out.iterdir()] if p.name.startswith(".tezbar")]


# ---- LocalSend ----

SEND = "/api/localsend/v2/"


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def localsend(data, effects=None, udp=None):
    effects = {"host.dialog.confirm": YES, "host.selection.read": [], **(effects or {})}
    return Port(BINS, LANE, "localsend", data, effects, env={"TEZBAR_PORT_FIXTURE_UDP": str(udp or free_port())})


def ask(number, path, body=b""):
    """One request to the receive server, as another device would send it."""
    connection = HTTPConnection("127.0.0.1", number, timeout=20)
    if not isinstance(body, bytes):
        body = json.dumps(body).encode()
    connection.request("GET" if path == "info" else "POST", SEND + path, body)
    reply = connection.getresponse()
    text = reply.read()
    connection.close()
    return reply.status, json.loads(text) if text else None


def offer(files, alias="Телефон", fingerprint="AA"):
    return {"info": {"alias": alias, "fingerprint": fingerprint, "port": 1, "protocol": "http"},
            "files": {key: {"id": key, "fileType": "text/plain", **file} for key, file in files.items()}}


def in_background(work):
    answer = []
    Thread(target=lambda: answer.append(work()), daemon=True).start()
    return answer


def receiver(port, folder, **preferences):
    number = free_port()
    session, view = port.open("receive", preferences={
        "httpPort": str(number), "downloadPath": str(folder), "deviceName": "Компьютер", **preferences})
    assert row(view, "Receive Server")["accessories"][0]["text"] == "On", view
    return number, session, view


def test_receive_asks_then_saves_safely(data):
    folder = data / "Полученное"
    with localsend(data) as port:
        number, session, view = receiver(port, folder)
        status, info = ask(number, "info")
        assert status == 200 and info["alias"] == "Компьютер" and info["version"] == "2.1", info
        content = "привет".encode()
        files = {"a": {"fileName": "..\\..\\evil/отчёт.txt", "size": len(content), "sha256": hashlib.sha256(content).hexdigest()},
                 "b": {"fileName": "CON", "size": 3}}
        answer = in_background(lambda: ask(number, "prepare-upload", offer(files)))
        view = screen(port, session, lambda v: "Waiting for your answer" in section(v), "the question")
        assert not answer and not folder.exists(), "Nothing happens before the user accepts"
        waiting = row(view, "Телефон wants to send")
        assert "отчёт.txt" in waiting["subtitle"] and "2 files" in waiting["accessories"][0]["text"], waiting
        port.act(session, action(view, "Accept", waiting))
        status, accepted = until("the answer", lambda: answer and answer[0])
        assert status == 200, accepted
        target = lambda key, token=None: f"upload?sessionId={accepted['sessionId']}&fileId={key}&token={token or accepted['files'][key]}"  # noqa: E731
        assert ask(number, target("a", "guess"), content)[0] == 403
        assert ask(number, target("a"), content + b"more")[0] == 413
        assert ask(number, target("a"), content[:-1])[0] == 400
        assert ask(number, target("a"), bytes(len(content)))[0] == 400, "The checksum must match"
        assert not list(folder.iterdir()), "Refused data leaves nothing"
        assert ask(number, target("a"), content)[0] == 200
        assert ask(number, target("a"), content)[0] == 409
        assert ask(number, target("b"), b"abc")[0] == 200
        assert ask(number, target("b"), b"abc")[0] == 404, "A finished transfer is closed"
        assert sorted(p.name for p in folder.iterdir()) == ["_CON", "отчёт.txt"], list(folder.iterdir())
        view = screen(port, session, lambda v: "отчёт.txt" in titles(v), "the history")
        assert (folder / "отчёт.txt").read_bytes() == content
        for path in ["upload", "nothing", "prepare-upload"]:
            assert ask(number, path)[0] in (400, 404)
        assert ask(number, "prepare-upload", offer({"a": {"fileName": "x", "size": 10**15}}))[0] == 413
        port.dispose(session)
        until("the closed port", lambda: not listening(number))


def listening(number):
    with socket.socket() as probe:
        probe.settimeout(0.5)
        return probe.connect_ex(("127.0.0.1", number)) == 0


def test_receive_reject_hang_up_and_quick_save(data):
    folder = data / "in"
    answers = [NO, YES]
    with localsend(data, {"host.dialog.confirm": lambda _: answers.pop(0)}) as port:
        number, session, view = receiver(port, folder)
        one = offer({"a": {"fileName": "a.txt", "size": 1}})
        answer = in_background(lambda: ask(number, "prepare-upload", one))
        view = screen(port, session, lambda v: "Waiting for your answer" in section(v), "the question")
        port.act(session, action(view, "Reject"))
        assert not answer, "Changing your mind keeps the question"
        port.act(session, action(view, "Reject"))
        assert until("the answer", lambda: answer and answer[0])[0] == 403
        # A sender that gives up takes its question along.
        connection = HTTPConnection("127.0.0.1", number)
        connection.request("POST", SEND + "prepare-upload", json.dumps(one))
        screen(port, session, lambda v: "Waiting for your answer" in section(v), "the question")
        connection.sock.close()
        connection.close()
        screen(port, session, lambda v: "Waiting for your answer" not in section(v), "the question to go")
        port.act(session, action(port.refresh(session), "Stop Server"))
        assert not listening(number)
        port.dispose(session)
        number, session, view = receiver(port, folder, quickSave="favorites")
        assert ask(number, "prepare-upload", one)[0] == 403
        port.dispose(session)
        number, session, view = receiver(port, folder, quickSave="on")
        for name in ["a.txt", "a_1.txt"]:
            _, accepted = ask(number, "prepare-upload", one)
            assert ask(number, f"upload?sessionId={accepted['sessionId']}&fileId=a&token={accepted['files']['a']}", b"x")[0] == 200
            assert (folder / name).read_text() == "x"
        _, accepted = ask(number, "prepare-upload", one)
        ask(number, f"cancel?sessionId={accepted['sessionId']}")
        assert ask(number, f"upload?sessionId={accepted['sessionId']}&fileId=a&token={accepted['files']['a']}", b"x")[0] == 404


def test_receive_explains_a_busy_port_and_recovers(data):
    with socket.socket() as other:
        other.bind(("127.0.0.1", 0))
        other.listen()
        number = other.getsockname()[1]
        with localsend(data, {"host.settings.open": True}) as port:
            session, view = port.open("receive", preferences={"httpPort": str(number), "downloadPath": str(data)})
            assert "used by another program" in row(view, "Receive Server")["subtitle"], view
            other.close()
            view = port.act(session, action(view, "Start Server"))
            assert "Ready on port" in row(view, "Receive Server")["subtitle"], view
            _, view = port.open("receive", preferences={"httpPort": "80"})
            assert "1024" in markdown(view), view
            port.act(_, action(view, "Open Settings"))


def device(answers, seen_files):
    """A LocalSend device made of canned answers; accepted uploads land in `seen_files`."""
    def routes(method, _host, path, query, _headers, body):
        if path.endswith("/info"):
            return 200, {"alias": "Планшет", "deviceModel": "Pad", "version": "2.1", "fingerprint": "FF00", "port": 1, "protocol": "http"}
        if path.endswith("/prepare-upload"):
            status = answers.pop(0) if answers else 200
            wanted = json.loads(body)["files"]
            seen_files.append((query, wanted))
            return status, {"sessionId": "s 1", "files": {key: f"t&{key}" for key in wanted}} if status == 200 else {}
        if path.endswith("/upload"):
            seen_files.append((query, body))
        return 200, b""
    return routes


def add_device(port, session, view, origin):
    view = port.act(session, action(view, "Add Device by IP Address"))
    return port.act(session, action(view, "Add Device"), address=origin.removeprefix("http://"))


def finish_sending(port, session):
    return markdown(screen(port, session, lambda v: "# Sending" not in v["root"]["props"].get("markdown", "# Sending"), "the end of sending"))


def test_send_files_fails_then_succeeds(data):
    file = data / "Фото 1.txt"
    file.write_bytes(b"0123456789" * 30_000)
    received = []
    answers = [NO] + [YES] * 9
    with web(device([401, 403, 409, 500], received)) as (origin, _):
        with localsend(data, {"host.selection.read": [str(file)], "host.dialog.confirm": lambda _: answers.pop(0)}) as port:
            session, view = port.open("send-files")
            assert items(view, "Form.FilePicker")[0]["defaultValue"] == [str(file)], view
            assert "at least one" in toast(port.act(session, action(view, "Choose Device"), files=[]))["message"]
            view = port.act(session, action(view, "Choose Device"), files=[str(file)], pin="12&4")
            view = add_device(port, session, view, origin)
            assert "Планшет" in titles(view) and "not encrypted" in json.dumps(view), view
            port.act(session, action(view, "Send", row(view, "Планшет")))
            assert not received, "Declining must not contact the device"
            for message in ["PIN", "declined", "busy", "HTTP 500"]:
                port.act(session, action(view, "Send", row(view, "Планшет")))
                text = finish_sending(port, session)
                assert "Not sent" in text and message in text, text
                view = port.act(session, action(port.refresh(session), "Back to Devices"))
            port.act(session, action(view, "Send", row(view, "Планшет")))
            assert "received everything" in finish_sending(port, session)
            assert received[0][0] == "pin=12%264", received[0]
            wanted = next(iter(received[4][1].values()))
            assert (wanted["fileName"], wanted["size"]) == ("Фото 1.txt", 300_000), wanted
            assert received[5][1] == file.read_bytes() and received[5][0].startswith("sessionId=s%201&fileId="), received[5][0]
            assert len(received) == 6
            _, view = port.open("discover-devices")
            assert "Планшет" in titles(view), "A device that received files is remembered"
            store = (data / "localsend/storage.json").read_text(encoding="utf-8")
            assert "12&4" not in store, "The PIN is not stored"


def test_send_menu_text_clipboard_folder_and_media(data):
    folder = data / "Альбом"
    (folder / "sub").mkdir(parents=True)
    (folder / "sub/кот.txt").write_text("мяу", encoding="utf-8")
    picture, note = data / "p.png", data / "note.txt"
    picture.write_bytes(png(2, 2))
    note.write_text("x")
    received = []
    with web(device([], received)) as (origin, _):
        with localsend(data, {"host.clipboard.read": "из буфера", "host.selection.read": [str(folder), str(picture), str(note)]}) as port:
            def deliver(session, view):
                received.clear()
                if "Планшет" not in titles(view):
                    view = add_device(port, session, view, origin)
                port.act(session, action(view, "Send", row(view, "Планшет")))
                assert "received everything" in finish_sending(port, session)
                return next(iter(received[0][1].values())), received[1][1]

            session, view = port.open("send")
            assert titles(view) == ["Send Files", "Send Media", "Send Text", "Send Clipboard", "Send Folder"], titles(view)
            view = port.act(session, action(view, "Send Text"))
            assert "some text" in toast(port.act(session, action(view, "Choose Device"), text=" "))["message"]
            wanted, body = deliver(session, port.act(session, action(view, "Choose Device"), text="Привет 👋"))
            assert body.decode() == "Привет 👋" == wanted["preview"] and wanted["fileType"] == "text/plain", wanted

            session, view = port.open("send-text")
            assert items(view, "Form.TextArea")
            session, view = port.open("send-clipboard")
            assert deliver(session, view)[1].decode() == "из буфера"
            port.effects["host.clipboard.read"] = ""
            session, view = port.open("send-clipboard")
            assert "no text" in markdown(view), view
            port.effects["host.clipboard.read"] = "снова"
            assert items(port.act(session, action(view, "Try Again")))

            session, view = port.open("send-folder")
            assert items(view, "Form.TextField")[0]["defaultValue"] == str(folder), view
            wanted, body = deliver(session, port.act(session, action(view, "Choose Device"), folder=str(folder)))
            with zipfile.ZipFile(io.BytesIO(body)) as archive:
                assert wanted["fileName"] == "Альбом.zip" and archive.read("Альбом/sub/кот.txt").decode() == "мяу"

            session, view = port.open("send-media")
            assert items(view, "Form.FilePicker")[0]["defaultValue"] == [str(picture)], view
            assert "not a picture" in toast(port.act(session, action(view, "Choose Device"), files=[str(note)]))["message"]
            wanted, _ = deliver(session, port.act(session, action(view, "Choose Device"), files=[str(picture)]))
            assert wanted["fileType"] == "image/png", wanted
            assert not list(data.glob("localsend-*.*")), "Temporary files are removed"


def test_encrypted_transfer_between_two_devices(data):
    folder = data / "in"
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as air:
        air.bind(("127.0.0.1", 0))
        air.settimeout(10)
        with localsend(data / "one") as here, localsend(data / "two", {"host.clipboard.write": True}, air.getsockname()[1]) as there:
            number, session, _ = receiver(here, folder, enableEncryption=True, enableDiscovery=False)
            sender, view = there.open("send-text", preferences={"deviceName": "Ноутбук"})
            view = there.act(sender, action(view, "Choose Device"), text="секрет")
            hello, address = air.recvfrom(9999)
            hello = json.loads(hello)
            assert hello["alias"] == "Ноутбук" and hello["announce"] is True and len(hello["fingerprint"]) == 64, hello
            # A device that claims to be the receiver but has another certificate.
            impostor = {"alias": "Impostor", "version": "2.1", "fingerprint": "00" * 32, "port": number, "protocol": "https", "announce": False}
            air.sendto(b"not json", address)
            air.sendto(json.dumps(impostor).encode(), address)
            view = screen(there, sender, lambda v: "Impostor" in titles(v), "the announced device")
            there.act(sender, action(view, "Send", row(view, "Impostor")))
            text = finish_sending(there, sender)
            assert "Could not connect securely" in text, text
            view = there.act(sender, action(there.refresh(sender), "Back to Devices"))
            view = add_device(there, sender, view, f"127.0.0.1:{number}")
            assert "encrypted" in row(view, "Компьютер")["accessories"][0]["text"], view
            view = there.act(sender, action(view, "Add to Favorites", row(view, "Компьютер")))
            assert section(view)[0] == "Favorites", view
            there.act(sender, action(view, "Copy IP Address", row(view, "Компьютер")))
            assert calls(there, "host.clipboard.write") == [{"text": "127.0.0.1"}]
            there.act(sender, action(view, "Send", row(view, "Компьютер")))
            view = screen(here, session, lambda v: "Ноутбук wants to send" in titles(v), "the question")
            here.act(session, action(view, "Accept"))
            assert "received everything" in finish_sending(there, sender)
            assert [p.read_text(encoding="utf-8") for p in folder.iterdir()] == ["секрет"]


def test_discovery_finds_devices(data):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as air:
        air.bind(("127.0.0.1", 0))
        air.settimeout(10)
        with localsend(data, udp=air.getsockname()[1]) as port:
            session, view = port.open("discover-devices", preferences={"discoveryTimeout": "1"})
            assert view["root"]["props"]["isLoading"] and "Looking" in empty(view)["title"], view
            view = screen(port, session, lambda v: not v["root"]["props"]["isLoading"], "the end of discovery")
            assert "No devices" in empty(view)["title"], view
            air.recvfrom(9999)
            port.act(session, action(view, "Discover Again"))
            _, address = air.recvfrom(9999)
            air.sendto(json.dumps({"alias": "Phone", "fingerprint": "X", "port": 53317, "protocol": "http", "announce": True}).encode(), address)
            reply = json.loads(air.recvfrom(9999)[0])
            assert reply["announce"] is False, "An announcement is answered"
            view = screen(port, session, lambda v: "Phone" in titles(v), "the device")
            view = port.act(session, action(view, "Add Device by IP Address"))
            assert "IP address" in toast(port.act(session, action(view, "Add Device"), address="example.com"))["message"]
            assert "No LocalSend device" in toast(port.act(session, action(view, "Add Device"), address=f"127.0.0.1:{free_port()}"))["message"]


def test_status_menu(data):
    number, answers = free_port(), [NO, YES]
    effects = {name: True for name in ["host.tray.set", "host.tray.remove", "host.background.release", "host.notifications.show", "host.settings.open"]}
    effects |= {"host.background.retain": {"retained": True}, "host.dialog.confirm": lambda _: answers.pop(0)}
    preferences = {"httpPort": str(number), "downloadPath": str(data / "in"), "deviceName": "Компьютер"}
    with localsend(data, effects) as port:
        def click(key):
            return port.request("background.event", resourceId="localsend-status", actionId=key)

        def menu():
            return calls(port, "host.tray.set")[-1]["items"]

        port.open("localsend-status", preferences=preferences)
        kept = calls(port, "host.background.retain")[0]
        assert kept["key"] == "localsend-status" and kept["data"]["httpPort"] == str(number), kept
        by_id = {item["id"]: item for item in menu()}
        assert by_id["send-files"]["commandName"] == "send-files" and by_id["device-0"]["title"] == "Компьютер", by_id
        assert not listening(number), "Receiving in the background is off by default"
        click("background")
        assert listening(number)
        answer = in_background(lambda: ask(number, "prepare-upload", offer({"a": {"fileName": "a", "size": 1}})))
        # Host calls made in the background are served while another request runs.
        until("the notification", lambda: click("settings") and calls(port, "host.notifications.show"))
        until("the review item", lambda: click("settings") and menu()[0].get("commandName") == "receive")
        assert not answer
        click("quick-on")
        assert "quickSave" not in json.loads((data / "localsend/storage.json").read_text()), "Declined"
        click("quick-on")
        assert json.loads((data / "localsend/storage.json").read_text())["quickSave"] == "on"
        assert ask(number, "prepare-upload", offer({"a": {"fileName": "a", "size": 1}}))[0] == 200
        port.request("background.event", resourceId="other", actionId="hide", error="Unknown menu")
        click("hide")
        assert not listening(number) and calls(port, "host.background.release") == [{"key": "localsend-status"}]
    # After a restart of Tezbar the menu comes back, still receiving.
    with localsend(data, effects) as port:
        port.request("background.activate", key="localsend-status", data=preferences)
        until("the restored menu", lambda: port.request("background.event", resourceId="localsend-status", actionId="settings")
              and calls(port, "host.background.retain"))
        assert listening(number) and calls(port, "host.tray.set")


if __name__ == "__main__":
    run(globals())
