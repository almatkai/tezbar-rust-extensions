"""Protocol tests for the fun-03 lane. Run through tools/verify.py.

Every web request goes to a local server, and every link, copy, question and menu to this file. The
home folder, SoX and the shell are stand-ins in the folder of the test. Nothing here reaches a real
account, the clipboard, the files of Claude Code or a program of the user.
"""
from contextlib import contextmanager, redirect_stdout
from datetime import datetime, timedelta
from io import BytesIO, StringIO
import json
import os
from pathlib import Path
import sys
import tarfile
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, text, a finished
    (status, body[, headers]), or a function of (query, sent, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key, headers = f"{method} {host}{unquote(path)}", {name.lower(): value for name, value in headers.items()}
        query, sent = dict(parse_qsl(query)), json.loads(body) if body else None
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say, store = {"response": 1}, data / "ext"
    host = {"host.shell.open": True, "host.shell.reveal": True, "host.shell.openWithApp": True, "host.clipboard.write": True,
            "host.clipboard.writeFiles": True, "host.clipboard.pasteText": {"ok": True}, "host.clipboard.read": {}, "host.selection.read": [],
            "host.window.visibility": True, "host.window.launchCommand": True, "host.settings.open": True, "host.notifications.show": True,
            "host.apps.list": [], "host.dialog.confirm": lambda _: dict(say), **TRAY, **(effects or {})}
    env = {"TEZBAR_W17_HOME": str(data / "home"), "TEZBAR_W17_TOOLS": str(data / "tools"), "TEZBAR_W17_PYTHON": sys.executable, "SOX_OPTS": "--bad"}
    (data / "home" / "Downloads").mkdir(parents=True, exist_ok=True)
    with web(site or Site()) as (origin, _), Port(BINS, LANE, slug, store, host, origin, env) as port:
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls, port.events], ensure_ascii=False)
    for secret in secrets:
        assert secret not in shown, f"{secret} was shown"
        for file in store.rglob("*"):
            assert not file.is_file() or secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def tool(data, name, source):
    """A stand-in program: Python source, with its arguments in `sys.argv`."""
    (data / "tools").mkdir(exist_ok=True)
    log = data / "tools" / f"{name}.log"
    head = f"import json, os, sys\nwith open({str(log)!r}, 'a', encoding='utf-8') as log:\n    log.write(json.dumps([os.getcwd(), os.environ.get('SOX_OPTS'), sys.argv[1:]]) + '\\n')\n"
    (data / "tools" / f"{name}.py").write_text(head + source, encoding="utf-8")
    return lambda: [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()] if log.exists() else []


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def says(view):
    return json.dumps(view, ensure_ascii=False)


def markdown(view, row=None):
    """The text of a page, or of the panel beside a row."""
    if row is None:
        return view["root"]["props"]["markdown"]
    node = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return node["children"][0]["props"]["markdown"]


def notice(reply):
    return " ".join(f"{e.get('title')} {e.get('message') or ''}".strip() for e in reply.get("effects") or [])


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id") == name)


def count(port, method):
    return len([call for call in port.calls if call[0] == method])


def last(port, method):
    return [params for name, params in port.calls if name == method][-1]


def quiet(work, *args, **values):
    """For steps that have to change nothing, which the harness would report."""
    with redirect_stdout(StringIO()):
        return work(*args, **values)


def launch(port, command, preferences=None, **context):
    """Opens a command the way another command does, with a launch context."""
    return port.request("session.open", sessionId="launched", commandName=command, argumentValues={}, preferences=preferences or {}, launchContext=context)


# --- chuck-norris-facts -----------------------------------------------------------------------

def test_chuck_norris_facts(data):
    fact = {"value": "He counted to *infinity*.\nTwice. 🥋", "icon_url": "https://api.chucknorris.io/img/a.png", "url": "https://api.chucknorris.io/jokes/x",
            "created_at": "2020-01-05 13:42:19", "updated_at": "2020-01-06 13:42:19"}
    site = Site({"GET api.chucknorris.io/jokes/random": lambda query, *_: (404, {}) if query.get("category") == "gone" else fact})
    with drive(data, "chuck-norris-facts", site) as port:
        site.down = (503, {})
        session, view = port.open("chuck-norris-facts", preferences={"category": "dev"})
        assert "having problems" in markdown(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert "> He counted to \\*infinity\\*\\.\n> Twice\\. 🥋" in markdown(view) and "img/a.png" in markdown(view), markdown(view)
        assert "2020-01-05 13:42:19" in says(view) and site.calls[-1][1] == {"category": "dev"}
        fact["value"] = "Next"
        assert "Next" in markdown(press(port, session, view, "Refresh"))
        for broken in ({"value": ""}, [], (200, "<html>")):
            site.table["GET api.chucknorris.io/jokes/random"] = lambda *_, answer=broken: answer
            assert "could not be loaded" in says(port.open("chuck-norris-facts")[1]).lower()
        site.table.clear()
        session, view = port.open("chuck-norris-facts", preferences={"category": "random"})
        assert site.calls[-1][1] == {} and "category" in markdown(view)
        press(port, session, view, "Open Settings")
        assert count(port, "host.settings.open") == 1


# --- designer-excuses -------------------------------------------------------------------------

def test_designer_excuses(data):
    place = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/designer-excuses/src/excuses.ts"
    source = 'const excuses = [\n  "The \\"grid\\" moved.",\n  "Шрифт обиделся 🎨",\n];\nexport default excuses;\n'
    site = Site({place: (200, source)})
    with drive(data, "designer-excuses", site) as port:
        site.down = (500, "")
        port.open("designer-excuses", error="having problems")
        site.down = (200, "<html></html>")
        port.open("designer-excuses", error="could not be read")
        site.down = None
        seen = set()
        for _ in range(40):
            _, reply = port.open("designer-excuses")
            seen.add(last(port, "host.clipboard.pasteText")["text"])
        assert seen == {'The "grid" moved.', "Шрифт обиделся 🎨"}, seen
        assert reply["mode"] == "no-view" and len(site.calls) == 3, "the list is loaded once"
        port.effects["host.clipboard.pasteText"] = False
        port.open("designer-excuses", error="could not paste")


# --- learning-snacks --------------------------------------------------------------------------

SNACK = "Title: **{0}**\nQuestion: What about {0}?\nOption 1: Red.\nOption 2: Green.\nOption 3: Blue.\nCorrect Option: 2\nDetailed Answer: It is **green** 🌿 ![x](https://example.com/x.png)"


def test_learning_snacks(data):
    answers, asked = [], []

    def ask(params):
        asked.append(params["prompt"])
        return answers.pop(0)
    with drive(data, "learning-snacks", effects={"host.ai.ask": ask}) as port:
        session, view = port.open("learning-snacks")
        assert "Choose a Topic" in says(view) and not asked
        press(port, session, view, "Open Settings")
        answers += [Exception("No AI provider is set up"), "I cannot do that."]
        session, view = port.open("learning-snacks", preferences={"topic": "colours"})
        assert "did not answer with a question" in markdown(view, "New Snack") and titles(view) == ["New Snack", "Statistics"]
        answers.append(SNACK.format("Leaves"))
        view = press(port, session, view, "Try Again", "New Snack")
        assert "about this topic: Colours" in asked[-1] and "asked before" not in asked[-1]
        quiz = "New Snack: Leaves"
        assert "What about Leaves?" in markdown(view, quiz) and "**" not in markdown(view, quiz)
        press(port, session, view, "Submit Guess", quiz, error="Please Enter 1, 2, or 3")
        view = port.search(session, "Three")
        assert "**Blue.**" in markdown(view, quiz) and "**Green" not in markdown(view, quiz)
        view = port.act(session, action(view, "Submit Guess"), error="Incorrect!")
        done = "Snacked: Leaves"
        assert "*Blue?*" in markdown(view, done) and "**green** 🌿 [x](" in markdown(view, done), markdown(view, done)
        assert titles(view) == [done, "Statistics", done] and view["root"]["props"]["searchText"] == ""
        assert "**Accuracy**: 0.0%" in markdown(view, "Statistics") and "**Total Snacks**: 1" in markdown(view, "Statistics")
        answers.append(SNACK.format("Grass"))
        view = press(port, session, view, "Next Snack", done)
        assert "- Leaves: What about Leaves?" in asked[-1]
        view = port.search(session, "2")
        view = press(port, session, view, "Submit Guess", "New Snack: Grass")
        assert notice(view).startswith("Correct!") and "**Accuracy**: 50.0%" in markdown(view, "Statistics")
        press(port, session, view, "Share", "Statistics")
        assert "#" not in last(port, "host.clipboard.write")["text"] and "Accuracy" in last(port, "host.clipboard.write")["text"]
        press(port, session, view, "Change Topic", "Statistics")
    # Everything is still there after a restart.
    with drive(data, "learning-snacks", effects={"host.ai.ask": SNACK.format("New")}) as port:
        _, view = port.open("learning-snacks", preferences={"topic": "colours"})
        assert titles(view) == ["New Snack: New", "Statistics", "Snacked: Grass", "Snacked: Leaves"]
        assert "**Days Played**: 1" in markdown(view, "Statistics")


# --- slowed-reverb ----------------------------------------------------------------------------

SOX = """
args = sys.argv[1:]
content = open(args[3], 'rb').read()
if b'broken' in content:
    sys.exit('sox FAIL formats: bad header')
open(next(a for a in args if a.startswith('render.')), 'wb').write(b'made of ' + content)
"""
SPEEDS = {"defaultSlowedSpeed": "0.8", "defaultNightcoreSpeed": "1.2", "defaultOutputFormat": "flac"}


def test_slowed_reverb_selected_files(data):
    calls = tool(data, "sox", SOX)
    music = data / "my music; $(x)"
    music.mkdir()
    song, other = music / "Песня 🎵.wav", music / "song.mp3"
    song.write_bytes(b"one")
    other.write_bytes(b"two")
    (music / "notes.txt").write_text("no")
    chosen = [str(song), str(music / "notes.txt"), str(other)]
    effects = {"generate-slowed": ["speed", "0.8"], "generate-nightcore": ["speed", "1.2"], "generate-reverb": ["reverb", "50", "50", "100", "100", "20", "0"],
               "generate-slowed-reverb": ["speed", "0.8", "reverb", "50", "50", "100", "100", "20", "0"]}
    with drive(data, "slowed-reverb", effects={"host.selection.read": lambda _: chosen}) as port:
        for command, wanted in effects.items():
            mark = command.removeprefix("generate-")
            _, reply = port.open(command, preferences=SPEEDS)
            assert "2 audio files" in says(reply), reply
            assert (music / f"Песня 🎵-{mark}.flac").read_bytes() == b"made of one" and (music / f"song-{mark}.flac").read_bytes() == b"made of two"
            folder, options, sent = calls()[-1]
            assert sent == ["-V1", "-G", "--no-glob", str(other), "-b", "24", "render.flac", *wanted], sent
            assert options is None and not Path(folder).exists(), "the working folder is gone"
        assert calls()[0][2][3] == ("input.wav" if WINDOWS else str(song))
        chosen[:] = [str(other)]
        _, reply = port.open("generate-slowed", preferences=SPEEDS)
        assert "song-slowed-2.flac" in says(reply) and (music / "song-slowed-2.flac").exists()
        assert (song.read_bytes(), other.read_bytes()) == (b"one", b"two"), "the originals are untouched"
        # One bad file does not stop the others.
        song.write_bytes(b"broken")
        chosen[:] = [str(song), str(other)]
        port.open("generate-slowed", preferences=SPEEDS, error="bad header")
        assert (music / "song-slowed-3.flac").exists() and not [f for f in music.iterdir() if f.name.startswith(".")]


def test_slowed_reverb_without_files_or_sox(data):
    with drive(data, "slowed-reverb", effects={"host.selection.read": Exception("Nothing is selected")}) as port:
        for command in ("generate-slowed", "generate-reverb", "generate-slowed-reverb", "generate-nightcore"):
            port.open(command, preferences=SPEEDS)
            assert last(port, "host.window.launchCommand") == {"commandName": "process-audio", "launchContext": {"preset": command.removeprefix("generate-")}}
        song = data / "song.wav"
        song.write_bytes(b"one")
        port.effects["host.selection.read"] = [str(song)]
        port.open("generate-slowed", preferences=SPEEDS, error="SoX Was Not Found")
        tool(data, "sox", SOX)
        port.open("generate-slowed", preferences={})
        assert (data / f"song-slowed.{'wav' if WINDOWS else 'mp3'}").exists(), "each system has its own format"


def test_slowed_reverb_process_audio(data):
    calls = tool(data, "sox", SOX)
    own = data / "own.py"
    own.write_text((data / "tools" / "sox.py").read_text(encoding="utf-8"), encoding="utf-8")
    out = data / "out"
    out.mkdir()
    good, bad, text = data / "a.wav", data / "b.wav", data / "c.txt"
    good.write_bytes(b"one")
    bad.write_bytes(b"broken")
    text.write_bytes(b"x")
    preferences = {**SPEEDS, "customSoxPath": str(own)}
    with drive(data, "slowed-reverb") as port:
        view = launch(port, "process-audio", preferences, preset="nightcore")
        assert (field(view, "preset")["value"], field(view, "speed")["defaultValue"], field(view, "format")["defaultValue"]) == ("nightcore", "1.2", "flac")
        assert '"id": "reverb"' not in says(view)
        session, view = port.open("process-audio", preferences=preferences)
        assert field(view, "preset")["value"] == "slowed-reverb"
        values = {"files": [str(good)], "speed": "0.7", "reverb": "30", "format": "mp3", "outputDirectory": str(out)}
        view = port.act(session, field(view, "preset")["actionId"], value="reverb", **values)
        assert '"id": "speed"' not in says(view) and field(view, "reverb")["defaultValue"] == "30" and field(view, "files")["defaultValue"] == [str(good)]
        view = port.act(session, field(view, "preset")["actionId"], value="tempo", **values)
        assert field(view, "speed")["defaultValue"] == "0.8"
        submit = lambda view, **change: port.act(session, action(view, "Process Audio"), **{**values, "preset": "tempo", **change})  # noqa: E731
        for change in ({"speed": "9"}, {"outputDirectory": str(data / "none")}, {"outputDirectory": "music"}, {"files": []}):
            view = submit(view, error="Check the Form", **change)
            assert field(view, next(iter(change))).get("error"), change
        assert not calls()
        view = submit(view, files=[str(good), str(bad), str(text), str(data / "gone.wav"), str(good)])
        assert titles(view) == ["a-tempo.mp3", "b.wav", "c.txt", "gone.wav"]
        assert item(view, "b.wav")["subtitle"].endswith("bad header") and "not supported" in item(view, "c.txt")["subtitle"]
        assert calls()[0][2][4:] == ["-C", "320", "-r", "44100", "-c", "2", "render.mp3", "tempo", "0.7"]
        made = str(out / "a-tempo.mp3")
        press(port, session, view, "Open Audio File", "a-tempo.mp3")
        press(port, session, view, "Show in File Explorer" if WINDOWS else "Show in Finder", "a-tempo.mp3")
        assert last(port, "host.shell.reveal") == {"path": made} and made.replace("\\", "\\\\") in json.dumps(last(port, "host.shell.open"), ensure_ascii=False)
        press(port, session, view, "Copy Output Path", "a-tempo.mp3")
        assert last(port, "host.clipboard.write")["text"] == made
        press(port, session, view, "Copy Error", "b.wav")
        view = back(port, session, view)
        assert field(view, "outputDirectory")["defaultValue"] == str(out)
        own.unlink()
        (data / "tools" / "sox.py").unlink()
        submit(view, error="SoX Was Not Found")


# --- tails ------------------------------------------------------------------------------------

KEY = "tails-secret-key-1"
LINK = "https://video.example/watch?v=1"
MINE = {"apiToken": KEY}


def variant(name, quality, **more):
    return {"variant_id": f"var_{name}", "quality": quality, "container": "mp4", "estimated_bytes": 1536, "fps": 30, "has_video": True, "has_audio": True, **more}


class Tails(Site):
    """A small Tails server. `files` holds what a choice brings: (item id, file name, content)."""

    def __init__(self):
        self.media = [{"id": "v1", "type": "video", "role": "media", "duration_seconds": 65, "has_audio": False,
                       "thumbnail": {"url": "https://tails.surf/v1/thumbnails/a"}, "variants": [variant("hd1", "1080p"), variant("sd1", "480p")]}]
        self.files = {"var_hd1": [("v1", "Клип: 1.mp4", b"hd video")], "var_sd1": [("v1", "small.mp4", b"sd")]}
        self.jobs, self.orders, self.polls, self.short = {}, [], 1, False
        super().__init__({"POST tails.surf/v1/extract": self.extract, "POST tails.surf/v1/downloads": self.order,
                          "GET tails.surf/v1/account": {"credits": {"settled": 130, "reserved": 10, "available": 120}, "tier": "pro"}})

    def extract(self, _, sent, headers):
        if headers.get("authorization") != f"Bearer {KEY}":
            return 401, {"error": {"code": "unauthorized", "message": "no"}}
        assert sent == {"url": LINK}, sent
        return {"kind": "post", "extract_id": "ext_1", "platform": "video", "id": "p1", "url": LINK, "author": {"name": "Анна", "username": "anna"},
                "posted_at": "2026-07-25T12:00:00Z", "thumbnail": None, "content": {"headline": "My: Post", "text": None}, "media": self.media, "credits_charged": 1}

    def order(self, _, sent, headers):
        assert headers["authorization"] == f"Bearer {KEY}" and len(headers["idempotency-key"]) == 32
        self.orders.append(sent)
        names = [sent.get("variant_id")] if "variant_id" in sent else sent.get("item_ids") or [sent.get("item_id")]
        job = f"job-{len(self.jobs)}"
        outputs = []
        for index, (owner, name, content) in enumerate(file for wanted in names for file in self.files[wanted]):
            self.table[f"GET files.example/{job}/{index}"] = (200, content)
            outputs.append({"index": index, "item_id": owner, "filename": name, "size_bytes": len(content) + self.short, "available": True, "download_url": f"https://files.example/{job}/{index}?sig=x"})
        self.jobs[job] = {"id": job, "status": "succeeded", "outputs": outputs, "error": None}
        left = [self.polls]

        def ask(*_):
            left[0] -= 1
            return self.jobs[job] if left[0] <= 0 else {"id": job, "status": "running", "outputs": []}
        self.table[f"GET tails.surf/v1/downloads/{job}"] = ask
        return (202, {"id": job, "status": "queued", "outputs": []}) if self.polls else (200, self.jobs[job])


def test_tails_download_media(data):
    site, folder = Tails(), data / "home" / "Downloads"
    with drive(data, "tails", site, secrets=[KEY]) as port:
        session, view = port.open("download-media", arguments={"url": LINK})
        assert "API Key Needed" in says(view) and not site.calls
        press(port, session, view, "Open Tails Dashboard")
        press(port, session, view, "Open Settings")
        _, view = port.open("download-media", arguments={"url": LINK}, preferences={"apiToken": "wrong"})
        assert "Authentication Failed" in says(view)
        site.down = (402, {"error": {"code": "insufficient_credits", "message": "No credits left"}})
        session, view = port.open("download-media", arguments={"url": LINK}, preferences=MINE)
        assert "Out of Credits" in says(view) and "No credits left" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["1080p", "480p"] and item(view, "1080p")["subtitle"] == "MP4 · 1.5 KB"
        panel = says(next(n for n in nodes(view["root"]) if n["type"] == "List.Item"))
        for part in ("My: Post", "Анна", "1:05", "30 fps", "None", "1 credit", "2026-07-2", "thumbnails/a"):
            assert part in panel, part
        view = press(port, session, view, "Download", "1080p")
        saved = folder / "Клип_ 1.mp4"
        assert saved.read_bytes() == b"hd video" and notice(view).startswith("Downloaded Клип_ 1.mp4")
        assert site.orders[-1] == {"extract_id": "ext_1", "variant_id": "var_hd1", "wait_seconds": 20}
        assert "authorization" not in site.sent("files.example")[0][3], "the key stays with Tails"
        press(port, session, view, "Show File", "480p")
        view = press(port, session, view, "Copy File", "480p")
        assert last(port, "host.shell.reveal") == {"path": str(saved)} and last(port, "host.clipboard.writeFiles") == {"paths": [str(saved)]}
        site.polls = 0
        view = press(port, session, view, "Download", "1080p")
        assert (folder / "Клип_ 1_1.mp4").exists() and saved.read_bytes() == b"hd video", "nothing is replaced"
        view = press(port, session, view, "Copy Download URL", "480p")
        assert last(port, "host.clipboard.write")["text"].startswith("https://files.example/")
        site.short = True
        press(port, session, view, "Download", "480p", error="Download Failed")
        assert sorted(f.name for f in folder.iterdir()) == ["Клип_ 1.mp4", "Клип_ 1_1.mp4"], "no partial file stays"
        site.short, site.files["var_sd1"] = False, []
        session, view = port.open("download-media", arguments={"url": LINK}, preferences=MINE)
        press(port, session, view, "Download", "480p", error="Nothing to Download")
        _, view = port.open("download-history", preferences=MINE)
        assert titles(view) == ["Клип_ 1_1.mp4", "Клип_ 1.mp4"]


def test_tails_several_files_and_tracks(data):
    site, folder = Tails(), data / "own folder"
    site.polls = 0
    site.media += [{"id": "i1", "type": "image", "role": "media", "width": 40, "height": 30, "variants": []}, {"id": "s1", "type": "audio", "variants": [variant("a1", "128 kbps", container="mp3")]}]
    site.files.update({"v1": [("v1", "x.mp4", b"1")], "i1": [("i1", "x.jpg", b"22"), ("i1", "x.jpg", b"333")], "s1": [("s1", "CON.mp3", b"4")]})
    preferences = {**MINE, "downloadDirectory": str(folder)}
    copied = {"host.selection.read": LINK, "host.clipboard.read": {"text": "not a link"}}
    with drive(data, "tails", site, secrets=[KEY], effects=copied) as port:
        session, view = port.open("download-media", preferences=preferences)
        sections = [n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "List.Section"]
        assert sections == ["1. Video", "2. Image", "3. Audio"] and item(view, "Original")["subtitle"] == "40×30"
        view = press(port, session, view, "Download", "Original")
        assert site.orders[-1]["item_id"] == "i1" and sorted(f.name for f in folder.iterdir()) == ["x.jpg", "x_1.jpg"]
        view = press(port, session, view, "Download All", "Original")
        assert site.orders[-1] == {"extract_id": "ext_1", "item_ids": ["v1", "i1", "s1"], "quality": "best", "wait_seconds": 20}
        assert sorted(f.name for f in (folder / "My_ Post").iterdir()) == ["_CON.mp3", "x.jpg", "x.mp4", "x_1.jpg"] and "4 files" in notice(view)
        press(port, session, view, "Copy All Links", "Original")
        assert last(port, "host.clipboard.write")["text"].count("https://files.example/") == 4
        # A music track, found through the clipboard this time.
        port.effects.update({"host.selection.read": Exception("Nothing is selected"), "host.clipboard.read": {"text": f" {LINK}\n"}})
        track = {"kind": "track", "extract_id": "ext_2", "platform": "music", "url": LINK, "title": "Song", "artist": "Band", "album": "Best", "duration_seconds": 200, "credits_charged": 0,
                 "variants": [{"variant_id": "var_t1", "quality": "lossless", "container": "flac", "availability": "likely", "expected_content": "preview", "bitrate": None},
                              {"variant_id": "var_t2", "quality": "320", "container": "mp3", "availability": "unavailable", "expected_content": None, "bitrate": None}]}
        site.table["POST tails.surf/v1/extract"] = track
        _, view = port.open("download-media", preferences=preferences)
        assert titles(view) == ["lossless"] and item(view, "lossless")["subtitle"] == "FLAC · Preview only" and "Best" in says(view)
        port.effects["host.clipboard.read"] = {}
        before = len(site.calls)
        assert "Nothing to Download" in says(port.open("download-media", preferences=preferences)[1]) and len(site.calls) == before


def test_tails_quick_download_and_history(data):
    site, folder = Tails(), data / "home" / "Downloads"
    site.files["v1"] = [("v1", "best.mp4", b"best")]
    with drive(data, "tails", site, secrets=[KEY]) as port:
        assert "No Downloads Yet" in says(port.open("download-history")[1])
        assert "Copy a link first" in says(port.open("quick-download", preferences=MINE)[1]) and not site.calls
        port.open("quick-download", arguments={"url": LINK}, error="API Key Needed")
        site.down = (503, {"error": {"code": "service_unavailable", "message": "Back soon"}})
        port.open("quick-download", arguments={"url": LINK}, preferences=MINE, error="Back soon")
        site.down = (429, {"error": {"code": "rate_limited", "message": "x", "retry_after_seconds": 30}})
        port.open("quick-download", arguments={"url": LINK}, preferences=MINE, error="Try again in 30 seconds")
        site.down = None
        port.effects["host.clipboard.read"] = {"text": LINK}
        for name in ("best.mp4", "best_1.mp4"):
            assert name in says(port.open("quick-download", preferences=MINE)[1])
        site.files["v1"] = [("v1", "run.exe", b"best")]
        port.open("quick-download", preferences=MINE)
        media, site.media = site.media, []
        port.open("quick-download", preferences=MINE, error="Nothing to Download")
        site.media = media
        (folder / "best_1.mp4").unlink()
        session, view = port.open("download-history", preferences=MINE)
        assert titles(view) == ["run.exe", "best_1.mp4", "best.mp4"] and "Today" in says(view)
        offers = {row["title"]: [a["title"] for a in view["actions"] if a["id"] in row["actionIds"]] for row in items(view)}
        assert "Open File" not in offers["run.exe"] and "Show File" in offers["run.exe"] and "Show File" not in offers["best_1.mp4"], offers
        press(port, session, view, "Open File", "best.mp4")
        press(port, session, view, "Show File", "best.mp4")
        press(port, session, view, "Copy URL", "best.mp4")
        press(port, session, view, "Open Original", "best.mp4")
        assert last(port, "host.clipboard.write")["text"] == LINK
        view = press(port, session, view, "Remove from History", "best_1.mp4")
        assert titles(view) == ["run.exe", "best.mp4"]
        port.say["response"] = 0
        quiet(press, port, session, view, "Clear All History", "run.exe")
        assert len(titles(port.open("download-history")[1])) == 2
        port.say["response"] = 1
        view = press(port, session, view, "Clear All History", "run.exe")
        assert titles(view) == [] and (folder / "best.mp4").exists(), "only the list is emptied"


def test_tails_menu_bar(data):
    site, folder = Tails(), data / "home" / "Downloads"
    site.files["v1"], site.polls = [("v1", "best.mp4", b"best")], 0

    def click(port, title):
        entry = next(entry for entry in last(port, "host.tray.set")["items"] if entry["title"] == title)
        return port.request("background.event", resourceId="menu-bar", actionId=entry["id"])

    def until(port, ready):
        """Lets the extension work in the background; its calls are answered during a request."""
        for _ in range(60):
            if ready():
                return
            time.sleep(0.1)
            port.refresh(idle)
        raise AssertionError(f"It did not happen: {port.calls[-3:]}")
    with drive(data, "tails", site, secrets=[KEY]) as port:
        idle, _ = port.open("download-history", preferences=MINE)
        _, reply = port.open("menu-bar", preferences=MINE)
        assert "Tails is now in the" in says(reply)
        menu = last(port, "host.tray.set")
        assert "120 credits available" in menu["tooltip"] and {"commandName": "download-history"}.items() <= next(e for e in menu["items"] if e["title"] == "Download History").items()
        click(port, "Open Tails Dashboard")
        assert "https://tails.surf" in says(last(port, "host.shell.open"))
        click(port, "Download from Clipboard")
        assert last(port, "host.notifications.show")["title"] == "Nothing to Download"
        port.effects["host.clipboard.read"] = {"text": LINK}
        click(port, "Download from Clipboard")
        until(port, lambda: count(port, "host.notifications.show") == 2)
        assert last(port, "host.notifications.show")["body"] == "Downloaded best.mp4" and (folder / "best.mp4").exists()
        site.down = (500, {})
        click(port, "Refresh Now")
        assert "Tails Reported a Problem" in last(port, "host.tray.set")["tooltip"]
        site.down = None
        click(port, "Refresh Now")
        assert "120 credits" in last(port, "host.tray.set")["tooltip"]
    with drive(data, "tails", site, secrets=[KEY]) as port:
        idle, _ = port.open("download-history", preferences=MINE)
        port.request("background.activate", key="menu-bar", data={})
        until(port, lambda: count(port, "host.tray.set") == 1)
        assert "120 credits" in last(port, "host.tray.set")["tooltip"], "the key was kept"
        click(port, "Remove This Item")
        assert count(port, "host.tray.remove") == 1 and not list((data / "ext").rglob("*.protected"))


# --- ai-agency --------------------------------------------------------------------------------

AGENTS = {
    "README.md": "### 🎨 Design Division\n\nx\n\n### 💻 Engineering Division\nBuild *well*.\n| Agent | Specialty | When |\n|---|---|---|\n| 🖥️ [Frontend Developer](engineering/engineering-frontend-developer.md) | UI | Often |\n",
    "LICENSE": "no",
    "engineering/engineering-frontend-developer.md": "---\nname: Frontend Developer\ndescription: Builds <things>\nvibe: \"Fast\"\n---\n\n# Role\nПиши код 🚀 ![x](https://example.com/x.png)\n",
    "design/design-ui-designer.md": "Draw",
    "game-development/game-designer.md": "Play",
    "game-development/unity/unity-architect.md": "Build",
    "scripts/tool.md": "no",
}


def archive(files):
    out = BytesIO()
    with tarfile.open(fileobj=out, mode="w:gz") as tar:
        for name, text in files.items():
            info = tarfile.TarInfo(f"owner-agency-agents-abc123/{name}")
            info.size = len(text.encode())
            tar.addfile(info, BytesIO(text.encode()))
    return out.getvalue()


def test_ai_agency(data):
    link = "GET api.github.com/repos/msitarzewski/agency-agents/tarball/main"
    site = Site({link: (302, "", {"Location": "/codeload.github.com/main.tgz"}), "GET codeload.github.com/main.tgz": (200, archive(AGENTS))})
    apps = [{"name": "Zed", "path": "/srv/apps/zed"}, {"name": "Atom", "path": "/srv/apps/atom"}, {"name": "No path"}]
    with drive(data, "ai-agency", site, effects={"host.apps.list": apps}) as port:
        site.down = (403, {}, {"x-ratelimit-remaining": "0", "x-ratelimit-reset": "1790000000"})
        session, view = port.open("ai-agency")
        assert "GitHub Limit Reached" in says(view)
        site.down = (200, b"no archive")
        view = press(port, session, view, "Refresh")
        assert "damaged" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Design", "Engineering", "Game Development"] and "1 agent" in says(item(view, "Design")) and "2 agents" in says(item(view, "Game Development"))
        page = press(port, session, view, "Browse Agents", "Engineering")
        assert item(page, "Frontend Developer")["icon"] == "🖥️" and "*Build \\*well\\*\\.*" in markdown(page, "Frontend Developer")
        assert "Builds \\<things\\>" in markdown(page, "Frontend Developer") and "## Vibe\n\nFast" in markdown(page, "Frontend Developer")
        page = press(port, session, page, "Copy Agent", "Frontend Developer")
        prompt = "# Role\nПиши код 🚀 ![x](https://example.com/x.png)"
        assert last(port, "host.clipboard.write")["text"] == prompt and last(port, "host.window.visibility") == {"visible": False}
        prompt_page = press(port, session, page, "View Agent", "Frontend Developer")
        assert markdown(prompt_page) == prompt.replace("![", "[")
        choice = press(port, session, prompt_page, "Open With")
        assert titles(choice) == ["Atom", "Zed"]
        quiet(press, port, session, choice, "Open With This App", "Zed")
        sent = last(port, "host.shell.openWithApp")
        assert sent["appPath"] == "/srv/apps/zed" and Path(sent["path"]).read_text(encoding="utf-8") == AGENTS["engineering/engineering-frontend-developer.md"]
        view = choice
        for _ in range(3):
            view = back(port, session, view)
        games = press(port, session, view, "Browse Agents", "Game Development")
        assert titles(games) == ["Game Designer", "Unity"]
        unity = press(port, session, games, "Browse Agents", "Unity")
        assert titles(unity) == ["Architect"] and item(unity, "Architect")["icon"] == "🎮"
        # The saved agents are used until an update succeeds.
        calls, site.down = len(site.calls), (500, {})
        port.open("refresh-agents", error="Update Failed")
        session, view = port.open("ai-agency")
        assert len(titles(view)) == 3 and len(site.calls) == calls + 1
        view = press(port, session, view, "Update Agents", "Design", error="Update Failed")
        site.down = None
        site.table["GET codeload.github.com/main.tgz"] = (200, archive({"README.md": "", "support/support-ai-helper.md": "Help"}))
        view = press(port, session, view, "Update Agents", "Design")
        assert titles(view) == ["Support"] and "2 files" in notice(view)
        assert titles(press(port, session, view, "Browse Agents", "Support")) == ["AI Helper"]
        assert "2 files" in says(port.open("refresh-agents")[1])
        assert [f.name for f in (data / "ext").iterdir() if "agen" in f.name] == ["agency-agents"], "nothing else is left"


# --- claude-artifacts -------------------------------------------------------------------------

DAY = datetime.now()
GOOD, NEW = "GoodGoodGoodGoodGood", "NewNewNewNewNewNewNew"
# Acts like a shell for the few lines the extension runs. The script says how it behaves.
SHELL = """
line, _, name = sys.argv[2:5]
if line.startswith('command -v'):
    sys.exit(0 if os.path.exists(os.path.join(os.path.dirname(__file__), name + '.there')) else 1)
script = open(name, encoding='utf-8').read()
payload = json.load(sys.stdin)
url = payload['tool_response']['url']
if 'WORKS' in script or 'FAILS' in script:
    with open(os.path.join(os.environ['HOME'], '.claude', 'artifacts.json'), 'w') as index:
        json.dump({'version': 1, 'artifacts': [{'id': url.split('/')[-1], 'url': url}]}, index)
sys.exit(3 if 'FAILS' in script else 0)
"""


def claude(data, script=None, index=None, settings=None):
    """The folder of Claude Code with what a test needs."""
    home = data / "home" / ".claude"
    (home / "hooks").mkdir(parents=True, exist_ok=True)
    if script is not None:
        path = home / "hooks" / "record-artifact.sh"
        path.write_text(f'#!/bin/bash\nINDEX="${{HOME}}/.claude/artifacts.json" # {script}\n', encoding="utf-8")
        path.chmod(0o755)
    if index is not None:
        (home / "artifacts.json").write_text(index if isinstance(index, str) else json.dumps(index), encoding="utf-8")
    if settings is not None:
        (home / "settings.json").write_text(json.dumps(settings), encoding="utf-8")
    return home


HOOK = {"hooks": {"PostToolUse": [{"matcher": "Artifact", "hooks": [{"type": "command", "command": "$HOME/.claude/hooks/record-artifact.sh"}]}]}}


def test_claude_artifacts_search(data):
    day = lambda ago: (DAY - timedelta(days=ago)).strftime("%Y-%m-%d")  # noqa: E731
    with drive(data, "claude-artifacts") as port:
        session, view = port.open("search-artifacts")
        assert "Artifact Index Not Found" in says(view)
        press(port, session, view, "Copy Setup Prompt")
        assert "hooks.PostToolUse" in last(port, "host.clipboard.write")["text"]
        page = press(port, session, view, "Set Up Artifact Tracking")
        assert '"matcher": "Artifact"' in markdown(page)
        press(port, session, page, "Copy Hook Configuration")
        press(port, session, page, "View Setup Instructions")
        press(port, session, page, "Show Settings File", error="does not exist")
        view = back(port, session, page)
        home = claude(data, index="", settings=HOOK)
        view = press(port, session, view, "Refresh")
        assert "Artifact Index Unreadable" in says(view)
        press(port, session, view, "Copy Error")
        assert "is empty" in last(port, "host.clipboard.write")["text"]
        (home / "artifacts.json").unlink()
        view = press(port, session, view, "Refresh")
        assert "No Artifacts Recorded Yet" in says(view), "a hook is there, so the first artifact creates the index"
        folder = data / "Проект"
        folder.mkdir()
        claude(data, index=[
            {"id": "a", "title": "Old", "updated": day(40), "project": "site"}, {"id": GOOD, "title": "Доска 🎨", "updated": day(0), "cwd": str(folder)}, 5, {"title": "no id"},
            {"id": "s", "title": "Theirs", "owner": "shared", "url": "https://claude.ai/code/artifact/s"}, {"id": "a", "title": "Newer", "updated": day(1), "project": "site"}])
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Доска 🎨", "Newer", "Theirs"]
        row = item(view, "Доска 🎨")
        assert row["subtitle"] == "Проект" and row["keywords"] == ["Проект"] and row["accessories"] == [{"text": "Today"}]
        assert item(view, "Theirs")["accessories"] == [{"text": "Shared with you"}, {"text": "No date"}]
        press(port, session, view, "Open", "Доска 🎨")
        assert f"https://claude.ai/artifact/{GOOD}" in says(last(port, "host.shell.open"))
        press(port, session, view, "Copy Link", "Theirs")
        press(port, session, view, "Copy Title", "Theirs")
        press(port, session, view, "Open Folder", "Доска 🎨")
        assert last(port, "host.shell.reveal") == {"path": str(folder)}
        press(port, session, view, "Show Index File", "Newer")
        press(port, session, view, "View Claude Artifacts", "Newer")
        view = press(port, session, view, "Pin Artifact", "Newer")
        assert titles(view) == ["Newer", "Доска 🎨", "Theirs"] and '"Pinned"' in says(view)
        menu = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = port.act(session, menu, value="Проект")
        assert titles(view) == ["Доска 🎨"]
        session, view = port.open("search-artifacts")
        assert titles(view) == ["Доска 🎨"], "the choice is kept"
        view = port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="__all__")
        view = press(port, session, view, "Unpin Artifact", "Newer")
        assert titles(view) == ["Доска 🎨", "Newer", "Theirs"]
        claude(data, settings={**HOOK, "disableAllHooks": True})
        view = press(port, session, view, "Refresh")
        off = item(view, "Artifact Tracking Is Off")
        assert "switched off" in off["subtitle"] and action(view, "Show Settings File", off) == off["actionIds"][0]
        press(port, session, view, "Show Settings File", "Artifact Tracking Is Off")
        claude(data, settings={"hooks": {}})
        assert "not recorded" in item(press(port, session, view, "Refresh"), "Artifact Tracking Is Off")["subtitle"]


def transcript(home, *published):
    folder = home / "projects" / "-srv-app"
    folder.mkdir(parents=True, exist_ok=True)
    lines = [{"timestamp": time_, "cwd": "/srv/app", "toolUseResult": {"url": f"https://claude.ai/artifact/{id_}", "title": title, "version": "1", "audience": "owner"}} for id_, title, time_ in published]
    (folder / "1.jsonl").write_text("\n".join(json.dumps(line, separators=(",", ":")) for line in [{"text": "see https://claude.ai/artifact/MentionMentionMention"}, *lines]), encoding="utf-8")


def states(view):
    """The mark of each check: "checkmark", "warning", "xmark" or "circle"."""
    return {i["title"]: i["icon"]["source"].removeprefix("raycast-") for i in items(view) if i["icon"]["source"] != "raycast-plus"}


def test_claude_artifacts_doctor(data):
    with drive(data, "claude-artifacts") as port:
        # Nothing is installed at all.
        session, view = port.open("doctor")
        assert states(view)["Recorder Script"] == "xmark" and states(view)["Hook Registration"] == "circle" and states(view)["Index Coverage"] == "circle"
        press(port, session, view, "Copy Setup Prompt", "Recorder Script")
        calls = tool(data, "sh", SHELL)
        (data / "tools" / "perl.there").touch()
        old = {"extra": {"b": 1}, "artifacts": [{"id": GOOD, "title": "Known", "updated": "2026-01-01", "mine": True}, "odd row"]}
        home = claude(data, script="LOOKS FOR OLD ADDRESSES", index=old, settings=HOOK)
        transcript(home, (GOOD, "Known too", "2026-02-01T10:00:00Z"), (NEW, "Отчёт 📈", "2026-02-02T10:00:00Z"))
        (home / "artifacts-hook.log").write_text("x recorded a\nx no artifact URL found in payload\nx no artifact URL found in payload\n")
        view = press(port, session, view, "Run Checks Again", "Recorder Script")
        assert states(view) == {"Hook Dependencies": "xmark", "Recorder Script": "checkmark", "Hook Registration": "checkmark", "Records Current Artifact URLs": "xmark",
                                "Artifact Index": "checkmark", "Index Coverage": "warning"}, says(view)
        assert "jq" in markdown(view, "Hook Dependencies") and "perl" not in markdown(view, "Hook Dependencies").split("**What to do")[0]
        assert "wrote nothing" in markdown(view, "Records Current Artifact URLs") and "2 artifacts" in markdown(view, "Records Current Artifact URLs")
        press(port, session, view, "Copy Hook Update Prompt", "Records Current Artifact URLs")
        assert "record-artifact.sh'" in last(port, "host.clipboard.write")["text"]
        assert all(Path(folder) != data / "home" for folder, _, _ in calls()) and json.loads((home / "artifacts.json").read_text(encoding="utf-8")) == old
        press(port, session, view, "Show Hook Log", "Artifact Index")
        press(port, session, view, "Open Artifact", "Отчёт 📈")
        assert NEW in says(last(port, "host.shell.open"))
        press(port, session, view, "Copy Diagnostics Report", "Artifact Index")
        assert "Not indexed (1):" in last(port, "host.clipboard.write")["text"]
        port.say["response"] = 0
        quiet(press, port, session, view, "Backfill 1 Missing Artifact", "Index Coverage")
        assert not list(home.glob("*.backup-*"))
        port.say["response"] = 1
        # Everything is repaired, and the missing artifact is added.
        (data / "tools" / "jq.there").touch()
        claude(data, script="WORKS")
        view = press(port, session, view, "Backfill 1 Missing Artifact", "Index Coverage")
        assert notice(view).startswith("Added 1 Artifact") and set(states(view).values()) == {"checkmark"}, says(view)
        now = json.loads((home / "artifacts.json").read_text(encoding="utf-8"))
        assert now["extra"] == {"b": 1} and now["artifacts"][:2] == old["artifacts"], "nothing old is changed"
        added = now["artifacts"][2]
        assert (added["id"], added["title"], added["project"], added["owner"], added["updated"][:7]) == (NEW, "Отчёт 📈", "app", "mine", "2026-02")
        copies = list(home.glob("*.backup-*"))
        assert len(copies) == 1 and json.loads(copies[0].read_text(encoding="utf-8")) == old
        press(port, session, view, "Search Artifacts", "Artifact Index")
        assert last(port, "host.window.launchCommand") == {"commandName": "search-artifacts"}


def test_claude_artifacts_doctor_finds_trouble(data):
    tool(data, "sh", SHELL)
    for name in ("jq", "perl"):
        (data / "tools" / f"{name}.there").touch()
    home = claude(data, script="FAILS", index="{broken", settings={**HOOK, "allowManagedHooksOnly": True})
    transcript(home, (NEW, "New", "2026-02-02T10:00:00Z"))
    with drive(data, "claude-artifacts") as port:
        session, view = port.open("doctor")
        assert "error code 3" in markdown(view, "Records Current Artifact URLs") and states(view)["Hook Registration"] == "xmark" and states(view)["Artifact Index"] == "xmark"
        press(port, session, view, "Copy Settings Path", "Hook Registration")
        press(port, session, view, "Show Index File", "Artifact Index")
        assert "Backfill" not in json.dumps([a["title"] for a in view["actions"]]), "a damaged file is not touched"
        # Without an index the backfill makes one.
        (home / "artifacts.json").unlink()
        (home / "hooks" / "record-artifact.sh").write_text("#!/bin/bash\nINDEX=/srv/fixed.json\n", encoding="utf-8")
        view = press(port, session, view, "Run Checks Again", "Artifact Index")
        assert "Not tested" in markdown(view, "Records Current Artifact URLs") and states(view)["Artifact Index"] == "warning"
        press(port, session, view, "Backfill 1 Missing Artifact", "Artifact Index")
        assert [row["id"] for row in json.loads((home / "artifacts.json").read_text(encoding="utf-8"))["artifacts"]] == [NEW] and not list(home.glob("*.backup-*"))


if __name__ == "__main__":
    run(globals())
