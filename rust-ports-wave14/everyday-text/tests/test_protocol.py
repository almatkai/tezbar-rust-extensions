"""Protocol tests for the everyday-text lane. Run through tools/verify.py."""
import base64
import io
import json
import os
from pathlib import Path
import sys
import time
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, run, titles  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"


# ---- Helpers ----

def port(slug, data, effects=None, env=None):
    return Port(BINS, LANE, slug, data, effects, env=env)


def said(reply):
    """Everything the notices of a reply say."""
    parts = [reply.get("message"), *(e.get(key) for e in reply.get("effects") or [] for key in ("title", "message"))]
    return " ".join(filter(None, parts))


def called(p, method):
    return [params for name, params in p.calls if name == method]


def field(view, name):
    return next(n["props"] for n in view["root"]["children"] if n["props"].get("id") == name)


def saved(data, store):
    return json.loads((data / store / "storage.json").read_text(encoding="utf-8"))


COPY = {"host.clipboard.write": True}


def fails(reason):
    return lambda _: RuntimeError(reason)


# ---- Comma Separator ----

def test_comma_separator(data):
    with port("comma-separator", data, COPY) as p:
        session, view = p.open("comma-separator")
        values = {"inputText": "один two\nthree 👋", "separator": ",", "quoteType": "none"}
        done = p.act(session, action(view, "Convert Text"), **values)
        assert called(p, "host.clipboard.write")[-1]["text"] == "один,two,three,👋"
        assert "4 items" in said(done)
        # The field for a custom separator shows up only when it is needed.
        view = p.act(session, field(done, "separator")["actionId"], value="custom")
        assert field(view, "customSeparator")
        view = p.act(session, action(view, "Convert Text"), **{**values, "separator": "custom", "customSeparator": "->", "quoteType": "single"})
        assert called(p, "host.clipboard.write")[-1]["text"] == "'один'->'two'->'three'->'👋'"
        p.act(session, action(view, "Convert Text"), **{**values, "separator": "custom"}, error="custom separator")
        p.act(session, action(view, "Convert Text"), inputText=" ", error="Enter some text")
        long = "слово " * 100_000
        p.act(session, action(view, "Convert Text"), **{**values, "inputText": long})
        assert called(p, "host.clipboard.write")[-1]["text"].count(",") == 99_999


# ---- Wrap Text ----

def wrapping(selected, content, **more):
    return {"host.window.visibility": True, "host.selection.read": selected, "host.clipboard.pasteText": True,
            "host.clipboard.read": lambda q: content.get(q["format"]), **COPY, **more}


def test_wrap_every_command(data):
    effects = wrapping("при👋вет", {"content": {"text": "old", "hasFiles": False}})
    with port("wrap-text", data, effects) as p:
        for command, expected, arguments in [
            ("wrap_brackets", "[при👋вет]", None),
            ("wrap_single_quotes", "'при👋вет'", None),
            ("wrap_double_quotes", '"при👋вет"', None),
            ("wrap_curly", "{при👋вет}", None),
            ("wrap_parentheses", "(при👋вет)", None),
            ("wrap_custom", "<при👋вет>", {"wrapper": "<>"}),
            ("wrap_custom", "👨‍👩‍👧при👋вет👨‍👩‍👧", {"wrapper": "👨‍👩‍👧"}),
        ]:
            _, reply = p.open(command, arguments=arguments)
            assert called(p, "host.clipboard.pasteText")[-1]["text"] == expected
            assert called(p, "host.clipboard.write")[-1]["text"] == "old", "The clipboard comes back"
            assert "Text wrapped" in said(reply)
        pasted = len(called(p, "host.clipboard.pasteText"))
        p.open("wrap_custom", arguments={"wrapper": "  "}, error="at least one character")
        p.effects["host.selection.read"] = ""
        p.open("wrap_brackets", error="No text is selected")
        assert called(p, "host.window.visibility")[-1] == {"visible": True}
        assert len(called(p, "host.clipboard.pasteText")) == pasted


def test_wrap_keeps_a_copied_picture(data):
    picture = b"\x89PNG not really"
    seen = []

    def write(params):
        seen.append(Path(params["path"]).read_bytes())
        return True

    content = {"content": {"text": "", "hasFiles": False}, "image": {"data": base64.b64encode(picture).decode(), "mimeType": "image/png"}}
    with port("wrap-text", data, wrapping("x", content, **{"host.clipboard.writeImage": write})) as p:
        p.open("wrap_brackets")
        assert seen == [picture]
        assert not list(data.glob("*.png")), "The temporary picture is deleted"
        content["content"] = {"text": None, "hasFiles": True}
        _, reply = p.open("wrap_brackets")
        assert "copied files are no longer" in said(reply)


# ---- Reading Time ----

def test_reading_time(data):
    clip = {"text": "слово " * 300}
    effects = {"host.clipboard.read": lambda _: clip["text"], **COPY}
    with port("reading-time", data, effects) as p:
        session, view = p.open("clipboard-reading-time")
        assert "1 min 30 sec read" in view["root"]["props"]["markdown"]
        p.act(session, action(view, "Copy Reading Time"))
        assert called(p, "host.clipboard.write")[-1]["text"] == "1 min 30 sec read"
        clip["text"] = "# *one* two 👋"
        view = p.act(session, action(view, "Refresh"))
        assert "2 sec read" in view["root"]["props"]["markdown"] and "\\*one\\*" in view["root"]["props"]["markdown"]
        p.act(session, action(view, "Copy Word Count"))
        assert called(p, "host.clipboard.write")[-1]["text"] == "4"
        clip["text"] = " \n "
        assert "Nothing to read" in p.act(session, action(view, "Refresh"))["root"]["props"]["markdown"]
        clip["text"] = "я" * 1_000_000
        _, view = p.open("clipboard-reading-time", preferences={"readingSpeed": "many"})
        assert "1 sec read" in view["root"]["props"]["markdown"]


# ---- Link Transformer ----

LINKS = {"host.shell.open": True, "host.dialog.confirm": {"response": 1}}


def test_links_are_saved_and_opened(data):
    home = data / "home"
    home.mkdir()
    with port("link-transformer", data, dict(LINKS), env={"TEZBAR_W14_HOME": str(home)}) as p:
        session, view = p.open("add-link")
        submit = action(view, "Add Link")
        p.act(session, submit, url="example.com", aliases="", error="full link")
        view = p.act(session, submit, url="https://example.com/a?b=1", aliases="работа, docs")
        assert "Link added" in said(view)
        row = items(view)[0]
        assert (row["title"], row["subtitle"]) == ("https://example.com/a?b=1", "работа, docs")

        session, view = p.open("list-links")
        assert titles(p.search(session, "РАБОТА")) == ["https://example.com/a?b=1"]
        assert titles(p.search(session, "nothing 👋")) == []
        view = p.search(session, "")
        p.act(session, action(view, "Open in Browser"))
        assert called(p, "host.shell.open")[-1]["target"] == "https://example.com/a?b=1"
        view = p.act(session, action(view, "Edit Link"))
        assert field(view, "aliases")["defaultValue"] == "работа, docs"
        view = p.act(session, action(view, "Save Changes"), url="https://example.org/", aliases="new")
        assert titles(view) == ["https://example.org/"]
        p.effects["host.dialog.confirm"] = {"response": 0}
        p.act(session, action(view, "Delete Link"))
        assert len(saved(data, "links")["links"]) == 1
        p.effects["host.dialog.confirm"] = {"response": 1}
        view = p.act(session, action(view, "Delete Link"))
        assert titles(view, "List.EmptyView") == ["No links yet"]


def test_link_actions_run_javascript(data):
    home = data / "home"
    home.mkdir()
    old = {"links": [{"id": "1", "url": "https://a.dev/x?y=1", "aliases": ["a"]}],
           "actions": [{"id": "2", "name": "Tag", "code": "url + '#я'", "shortcut": {"modifiers": ["opt", "shift"], "key": "t"}}]}
    source = home / "raycast-link-transformer-data.json"
    source.write_text(json.dumps(old), encoding="utf-8")
    before = source.read_bytes()
    with port("link-transformer", data, dict(LINKS), env={"TEZBAR_W14_HOME": str(home)}) as p:
        session, view = p.open("list-actions")
        assert items(view)[0]["accessories"][0]["text"].endswith("+Shift+T")
        view = p.act(session, action(view, "Add Action"))
        view = p.act(session, field(view, "hasShortcut")["actionId"], value=True)
        values = {"name": "Break", "code": "url.nope()", "hasShortcut": True, "modifiers": [], "key": "b"}
        p.act(session, action(view, "Add Action"), **values, error="at least one modifier")
        view = p.act(session, action(view, "Add Action"), **{**values, "modifiers": ["ctrl"]})
        view = p.act(session, action(view, "Add Action"))
        code = "(() => { const u = new URL(url); u.searchParams.set('q', 'a b'); return u })()"
        view = p.act(session, action(view, "Add Action"), name="Search", code=code, hasShortcut=False)
        view = p.act(session, action(view, "Add Action"))
        view = p.act(session, action(view, "Add Action"), name="File", code="'file:///etc/hosts'", hasShortcut=False)
        assert titles(view) == ["Tag", "Break", "Search", "File"]

        session, view = p.open("list-links")
        assert next(a for a in view["actions"] if a["title"] == "Tag")["shortcut"] == {"modifiers": ["opt", "shift"], "key": "t"}
        p.act(session, action(view, "Tag"))
        assert called(p, "host.shell.open")[-1]["target"] == "https://a.dev/x?y=1#%D1%8F"
        p.act(session, action(view, "Search"))
        assert called(p, "host.shell.open")[-1]["target"] == "https://a.dev/x?y=1&q=a+b"
        count = len(called(p, "host.shell.open"))
        p.act(session, action(view, "Break"), error="Break:")
        p.act(session, action(view, "File"), error="did not make a web link")
        assert len(called(p, "host.shell.open")) == count, "Nothing opens after a mistake"
        p.act(session, action(view, "Open Config File"))
        assert Path(called(p, "host.shell.open")[-1]["target"]) == data / "links" / "storage.json"
    assert source.read_bytes() == before, "The Raycast file stays as it was"


def test_links_survive_a_damaged_file(data):
    (data / "links").mkdir()
    (data / "links" / "storage.json").write_text("{broken", encoding="utf-8")
    with port("link-transformer", data, dict(LINKS), env={"TEZBAR_W14_HOME": str(data)}) as p:
        session, view = p.open("list-links")
        assert titles(view, "List.EmptyView") == ["The saved links cannot be read"]
        (data / "links" / "storage.json").write_text('{"links": [], "actions": []}', encoding="utf-8")
        assert titles(p.act(session, action(view, "Try Again")), "List.EmptyView") == ["No links yet"]


# ---- Chinese Character Converter ----

def test_chinese(data):
    clip = {"text": "汉字转换 👋"}
    with port("chinese-character-converter", data, {"host.clipboard.read": lambda _: clip["text"], **COPY}) as p:
        _, reply = p.open("chconvert")
        assert called(p, "host.clipboard.write")[-1]["text"] == "漢字轉換 👋" and "Traditional" in said(reply)
        clip["text"] = "漢字轉換"
        _, reply = p.open("chconvert")
        assert called(p, "host.clipboard.write")[-1]["text"] == "汉字转换" and "Simplified" in said(reply)
        clip["text"] = "только текст"
        _, reply = p.open("chconvert")
        assert len(called(p, "host.clipboard.write")) == 2 and "not changed" in said(reply)
        clip["text"] = ""
        p.open("chconvert", error="no text")


# ---- Rule of Three ----

def test_rule_of_three(data):
    with port("rule-of-three", data, COPY) as p:
        session, view = p.open("index")
        for name, text in [("a", "1920"), ("b", "1080"), ("c", "960")]:
            view = p.act(session, field(view, name)["actionId"], value=text)
        values = {"a": "1920", "b": "1080", "c": "960"}
        p.act(session, action(view, "Copy X"), **values)
        assert called(p, "host.clipboard.write")[-1]["text"] == "540"
        swapped = p.act(session, action(view, "Swap A and B"), **values)
        assert (field(swapped, "a")["value"], field(swapped, "a")["replacementBase"]) == ("1080", "1920")
        view = p.act(session, action(swapped, "Use X as C"), a="1080", b="1920", c="960")
        assert field(view, "c")["value"].startswith("1706.6")
        steps = p.act(session, action(view, "Show Explanation"), a="2", b="3", c="6")
        assert "**X = 9**" in steps["root"]["props"]["markdown"]
        view = p.act(session, action(steps, "Back to Calculator"))
        view = p.act(session, field(view, "a")["actionId"], value="ноль 👋")
        assert field(view, "a")["error"] == "Enter a number"
        assert "Copy X" not in [a["title"] for a in view["actions"]]


# ---- Math Functions ----

def test_math(data):
    with port("math-functions", data, {**COPY, "host.window.launchCommand": True}) as p:
        session, view = p.open("math-functions")
        assert "sum" in titles(view)
        view = p.search(session, "sum(5+4, 7, 6*3")
        assert titles(view) == ["34"] and items(view)[0]["subtitle"] == "sum(5+4, 7, 6*3)"
        p.act(session, action(view, "Copy Result"))
        p.act(session, action(view, "Copy Whole Calculation"))
        assert [c["text"] for c in called(p, "host.clipboard.write")] == ["34", "sum(5+4, 7, 6*3) = 34"]
        view = p.search(session, "2 * fac")
        assert titles(view) == ["factorial"]
        p.act(session, action(view, "Use This Function"))
        launched = called(p, "host.window.launchCommand")[-1]
        assert launched == {"commandName": "math-functions", "launchContext": {"searchText": "2 * factorial("}}
        assert titles(p.search(session, "1/0"), "List.EmptyView") == ["No result yet"]
        for odd in ["привет 👋", "(" * 5000, "9" * 5000, "^" * 5000]:
            p.search(session, odd)


def test_angle_mode(data):
    with port("math-functions", data, COPY) as p:
        session, _ = p.open("math-functions")
        view = p.search(session, "round(sin(90), 3)")
        assert titles(view) == ["0.894"]
        view = p.act(session, action(view, "Use Degrees"))
        assert titles(view) == ["1"] and "degrees" in said(view)
        _, reply = p.open("toggle-degree-radian-mode")
        assert "radians" in said(reply)
        p.open("toggle-degree-radian-mode")
        session, _ = p.open("math-functions")
        assert titles(p.search(session, "asin(1)")) == ["90"]
        # A new preference replaces the older choice.
        session, _ = p.open("math-functions", preferences={"angleMode": "degrees"})
        assert titles(p.search(session, "asin(1)")) == ["90"]
        _, reply = p.open("toggle-degree-radian-mode", preferences={"angleMode": "degrees"})
        assert "radians" in said(reply)


# ---- Convt ----

CONVT = '''
import json, os, sys, time
from pathlib import Path
sys.stdout.reconfigure(encoding="utf-8")
args, here = sys.argv[1:], Path(os.environ["FAKE_CONVT"])
def say(**event):
    print(json.dumps(event), flush=True)
def kind(id, name, category, *more):
    return {"id": id, "name": name, "category": category, "extensions": [id, *more]}
if args[0] == "formats":
    print(json.dumps([kind("webp", "WebP", "image"), kind("png", "PNG", "image"), kind("pdf", "PDF", "document"),
                      kind("mp4", "MP4", "video"), kind("txt", "Text", "document")]))
elif args[0] == "targets":
    if (here / "broken").exists():
        sys.exit("engine is missing")
    ids = ["webp"] if "--menu" in args else ["webp", "txt", "mp4"] + (["png"] if args[1].lower().endswith(".pdf") else [])
    print("\\n".join(ids))
else:
    (here / "args.json").write_text(json.dumps(args), encoding="utf-8")
    target, files = args[args.index("--to") + 1], args[args.index("--") + 1:]
    for index, file in enumerate(files):
        say(event="started", index=index)
        say(event="progress", index=index, fraction=0.5)
        while target == "mp4":
            (here / "alive").write_text(str(time.time()))
            time.sleep(0.05)
        if "плохой" in file:
            say(event="failed", index=index, message="cannot *read* it")
        elif "тихий" not in file:
            made = Path(file).with_suffix("." + target)
            made.write_text("made", encoding="utf-8")
            say(event="done", index=index, outputs=[str(made)])
    say(event="summary")
    sys.exit("the engine crashed" if any("тихий" in f for f in files) else 0)
'''


def fake(folder, name, code):
    """A real program that runs `code` with this Python."""
    folder.mkdir(parents=True, exist_ok=True)
    if not WINDOWS:
        program = folder / name
        program.write_text(f"#!{sys.executable}\n{code}", encoding="utf-8")
        program.chmod(0o755)
        return program
    from pip._vendor import distlib
    script = io.BytesIO()
    with zipfile.ZipFile(script, "w") as archive:
        archive.writestr("__main__.py", code)
    launcher = (Path(distlib.__file__).parent / "t64.exe").read_bytes()
    program = folder / f"{name}.exe"
    program.write_bytes(launcher + f"#!{sys.executable}\n".encode() + script.getvalue())
    return program


def convt_port(data, picked=(), installed=True):
    folder = data / "bin"
    folder.mkdir()
    if installed:
        fake(folder, "convt", CONVT)
    nowhere = str(data / "nowhere")
    env = {"PATH": str(folder), "LOCALAPPDATA": nowhere, "ProgramFiles": nowhere, "HOME": nowhere, "FAKE_CONVT": str(data)}
    names = ["shell.open", "shell.reveal", "clipboard.write", "clipboard.writeFiles", "settings.open"]
    effects = {**{f"host.{name}": True for name in names}, "host.selection.read": [str(path) for path in picked]}
    return port("convt", data / "store", effects, env=env)


def until(p, session, check):
    """Refreshes a session, as the app does after each change, until `check` holds."""
    end = time.time() + 30
    while time.time() < end:
        view = p.refresh(session)
        if check(view):
            return view
        time.sleep(0.05)
    raise AssertionError(f"Timed out with {titles(view)}")


def finished(view):
    return not view["root"]["props"].get("isLoading")


def test_convt_converts(data):
    files = [data / "Отчёт 👋.pdf", data / "плохой.pdf"]
    for path in files:
        path.write_text("x", encoding="utf-8")
    with convt_port(data, files) as p:
        session, view = p.open("convt")
        assert field(view, "files")["value"] == [str(path) for path in files]
        assert (field(view, "target")["value"], titles(view, "Form.Dropdown.Section")) == ("webp", ["Suggested", "Document", "Image", "Video"])
        view = p.act(session, field(view, "target")["actionId"], value="png")
        assert field(view, "pages") and field(view, "dpi") and field(view, "quality")
        p.act(session, action(view, "Convert Files"), pages="3-1", error="PDF pages")
        p.act(session, action(view, "Convert Files"), folder="pictures", pages="", error="output folder")
        p.act(session, action(view, "Convert Files"), folder="", pages="1-3", quality="80", maxSize="", dpi="")
        view = until(p, session, finished)
        made = files[0].with_suffix(".png")
        assert json.loads((data / "args.json").read_text(encoding="utf-8")) == [
            "--json", "--jobs", "1", "--to", "png", "--quality", "80", "--pages", "1-3", "--", *map(str, files)]
        assert titles(view) == [made.name, "плохой.pdf"] and made.exists()
        p.act(session, action(view, "Show in Folder"))
        p.act(session, action(view, "Copy File"))
        p.act(session, action(view, "Copy Path"))
        assert called(p, "host.shell.reveal")[-1]["path"] == called(p, "host.clipboard.write")[-1]["text"] == str(made)
        assert called(p, "host.clipboard.writeFiles")[-1]["paths"] == [str(made)]
        problem = p.act(session, action(view, "Show Error"))
        assert "cannot \\*read\\* it" in problem["root"]["props"]["markdown"]
        view = p.act(session, action(problem, "Back to Results"))
        view = p.act(session, action(view, "Convert More"))
        assert field(view, "files")["value"] == [] and titles(view, "Form.Dropdown.Item") == ["Choose files first"]


def test_convt_explains_failures_and_recovers(data):
    (data / "тихий.pdf").write_text("x", encoding="utf-8")
    (data / "a.xyz").write_text("x", encoding="utf-8")
    with convt_port(data) as p:
        session, view = p.open("convt")
        p.act(session, action(view, "Convert Files"), error="at least one file")
        choose = field(view, "files")["actionId"]
        view = p.act(session, choose, value=[str(data / "a.xyz")])
        assert "does not know" in field(view, "files")["error"]
        view = p.act(session, field(view, "files")["actionId"], value=[str(data / "gone.pdf")])
        assert "no longer be found" in field(view, "files")["error"]
        (data / "broken").touch()
        view = p.act(session, field(view, "files")["actionId"], value=[str(data / "тихий.pdf")])
        assert "engine is missing" in field(view, "files")["error"]
        (data / "broken").unlink()
        view = p.act(session, field(view, "files")["actionId"], value=[str(data / "тихий.pdf")])
        assert "error" not in field(view, "files")
        p.act(session, action(view, "Convert Files"))
        view = until(p, session, finished)
        assert items(view)[0]["subtitle"] == "the engine crashed"


def still(path):
    """Whether a program has stopped writing to `path`."""
    before = path.read_text()
    time.sleep(0.6)
    return path.read_text() == before


def test_convt_cancel_and_close_end_the_program(data):
    (data / "a.pdf").write_text("x", encoding="utf-8")
    beat = data / "alive"
    with convt_port(data, [data / "a.pdf"]) as p:
        for closing in [False, True]:
            session, view = p.open("convt")
            view = p.act(session, field(view, "target")["actionId"], value="mp4")
            view = p.act(session, action(view, "Convert Files"))
            view = until(p, session, lambda v: "50%" in json.dumps(v) and beat.exists())
            if closing:
                p.dispose(session)
                time.sleep(1)
            else:
                p.act(session, action(view, "Cancel Conversion"))
                view = until(p, session, finished)
                assert items(view)[0]["subtitle"] == "Cancelled"
            assert still(beat), "The program and its children have ended"
            beat.unlink()


def test_convt_missing(data):
    if not WINDOWS and Path("/Applications/convt.app").exists():
        return
    with convt_port(data, installed=False) as p:
        session, view = p.open("convt")
        assert "Convt is needed" in view["root"]["props"]["markdown"]
        p.act(session, action(view, "Open Settings"))
        p.act(session, action(view, "Download Convt"))
        assert called(p, "host.shell.open")[-1]["target"] == "https://convt.app/download"
        fake(data / "bin", "convt", CONVT)
        view = p.act(session, action(view, "Check Again"))
        assert view["root"]["type"] == "Form"
        _, view = p.open("convt", preferences={"binaryPath": "convt"})
        assert "full path" in view["root"]["props"]["markdown"]
        program = next((data / "bin").iterdir())
        _, view = p.open("convt", preferences={"binaryPath": str(program)})
        assert view["root"]["type"] == "Form"


# ---- Paste Safely ----

BROWSER = "chrome.exe" if WINDOWS else "com.google.chrome"
EDITOR = "notes.exe" if WINDOWS else "com.apple.notes"


def pasting(data, front, clip="secret 👋\n  text", answer=1):
    effects = {f"host.{name}": True for name in ["window.visibility", "clipboard.pasteText", "shell.open", "shell.reveal"]}
    effects |= {"host.clipboard.read": clip, "host.dialog.confirm": {"response": answer}}
    return port("paste-safely", data, effects, env={"TEZBAR_W14_FRONT": json.dumps(front)})


def test_paste_asks_until_the_app_is_trusted(data):
    editor = {"app": EDITOR, "running": [EDITOR, BROWSER]}
    with pasting(data, editor, answer=0) as p:
        _, reply = p.open("paste")
        question = called(p, "host.dialog.confirm")[-1]
        assert EDITOR in question["title"] and question["message"] == "secret 👋 text"
        assert "Nothing was pasted" in said(reply) and not called(p, "host.clipboard.pasteText")
        p.effects["host.dialog.confirm"] = {"response": 1}
        p.open("paste")
        assert called(p, "host.clipboard.pasteText")[-1]["text"] == "secret 👋\n  text"

        session, view = p.open("configure")
        assert sorted(titles(view, "Form.TagPicker.Item")) == sorted([EDITOR, BROWSER])
        view = p.act(session, action(view, "Add Current App"))
        assert field(view, "apps")["value"] == [EDITOR] and "Save to keep it" in said(view)
        assert not (data / "policy").exists(), "Nothing is saved before Save"
        view = p.act(session, action(view, "Save"), otherApps="", otherWebsites="")
        asked = len(called(p, "host.dialog.confirm"))
        _, reply = p.open("paste")
        assert len(called(p, "host.dialog.confirm")) == asked and "Pasted" in said(reply)


def test_paste_checks_the_website(data):
    with pasting(data, {"app": BROWSER, "site": "https://www.bank.dev/login?x=1"}) as p:
        session, view = p.open("configure")
        view = p.act(session, field(view, "mode")["actionId"], value="block")
        view = p.act(session, action(view, "Add Current Website"))
        assert field(view, "websites")["value"] == ["bank.dev"]
        p.act(session, action(view, "Save"), otherApps="", otherWebsites="два слова", error="not a website")
        typed = "https://Mail.dev/inbox, пример.рф"
        view = p.act(session, action(view, "Save"), otherApps="", otherWebsites=typed)
        assert (field(view, "otherWebsites")["value"], field(view, "otherWebsites")["replacementBase"]) == ("", typed)
        assert saved(data, "policy")["block"]["websites"] == ["bank.dev", "mail.dev", "xn--e1afmkfd.xn--p1ai"]
        # The other mode keeps its own lists.
        view = p.act(session, field(view, "mode")["actionId"], value="allow")
        assert field(view, "websites")["value"] == []
        p.open("paste")
        assert "bank.dev" in called(p, "host.dialog.confirm")[-1]["title"]
    for site, asks in [("https://safe.dev/", 0), ("chrome://settings", 0), ("unknown", 1)]:
        with pasting(data, {"app": BROWSER, "site": site}) as p:
            p.open("paste")
            assert len(called(p, "host.dialog.confirm")) == asks, site


@mac_only
def test_paste_reads_the_desktop_of_a_mac(data):
    tools = FakeTools(data / "tools")
    apps = {"front": {"id": "com.google.Chrome", "name": "Google Chrome"}, "open": [{"id": "com.apple.Notes", "name": "Notes"}]}

    def answers(front, page):
        tools.put("osascript", f"print({json.dumps(front)!r} if 'runningApplications' in sys.argv[4] else {page!r})")

    effects = {f"host.{name}": True for name in ["window.visibility", "clipboard.pasteText"]}
    effects |= {"host.clipboard.read": "text", "host.dialog.confirm": {"response": 0}}
    with port("paste-safely", data / "store", effects, env={"TEZBAR_W14_FRONT": "live", **tools.env}) as p:
        answers(apps, "https://www.bank.dev/login")
        session, view = p.open("configure")
        assert titles(view, "Form.TagPicker.Item") == ["com.apple.notes"], view
        view = p.act(session, field(view, "mode")["actionId"], value="block")
        view = p.act(session, action(view, "Add Current Website"))
        assert field(view, "websites")["value"] == ["bank.dev"]
        assert tools.calls("osascript")[-1][5] == "com.google.Chrome"
        p.act(session, action(view, "Save"), otherApps="", otherWebsites="")
        p.open("paste")
        assert "bank.dev" in called(p, "host.dialog.confirm")[-1]["title"]
        answers(apps, "https://safe.dev/")
        p.open("paste")
        assert len(called(p, "host.dialog.confirm")) == 1 and called(p, "host.clipboard.pasteText")


def test_paste_fails_safely(data):
    with pasting(data, {}, clip=" \n") as p:
        p.open("paste", error="no text")
        assert called(p, "host.window.visibility")[-1] == {"visible": True}
        p.effects["host.clipboard.read"] = "я" * 1_000_000
        p.open("paste")
        assert "unknown app" in called(p, "host.dialog.confirm")[-1]["title"]
        assert len(called(p, "host.dialog.confirm")[-1]["message"]) < 200
        p.effects["host.clipboard.pasteText"] = fails("blocked by the system")
        p.open("paste", error="blocked")

        (data / "policy").mkdir()
        store = data / "policy" / "storage.json"
        store.write_text("{broken", encoding="utf-8")
        p.effects["host.clipboard.pasteText"] = True
        asked = len(called(p, "host.dialog.confirm"))
        p.open("paste")
        assert len(called(p, "host.dialog.confirm")) == asked + 1, "Damaged settings always ask"
        session, view = p.open("configure")
        p.act(session, action(view, "Open Config File"))
        assert Path(called(p, "host.shell.open")[-1]["target"]) == store
        store.unlink()
        view = p.act(session, action(view, "Try Again"))
        p.act(session, action(view, "Show Config File in Folder"))
        assert Path(called(p, "host.shell.reveal")[-1]["path"]) == store and store.exists()


# ---- Minecraft Color Codes ----

def test_minecraft(data):
    with port("minecraft-color-codes", data, COPY) as p:
        session, view = p.open("index")
        rows = {row["title"]: row for row in items(view)}
        assert len(rows) == 22 and rows["Gold"]["subtitle"] == "§6"
        for title, text in [("Copy Chat Code", "§6"), ("Copy Escaped Chat Code", "\\u00a76"), ("Copy Hex Code", "#FFAA00")]:
            p.act(session, action(view, title, rows["Gold"]))
            assert called(p, "host.clipboard.write")[-1]["text"] == text
        view = p.act(session, action(view, "Use Secondary Prefix"))
        assert items(view)[0]["subtitle"] == "&0" and "&" in said(view)
        _, view = p.open("index", preferences={"prefix2": "👋", "hexUpperCase": False})
        assert items(view)[0]["subtitle"] == "👋0" and items(view)[1]["accessories"][0]["text"] == "#0000aa"


if __name__ == "__main__":
    run(globals())
