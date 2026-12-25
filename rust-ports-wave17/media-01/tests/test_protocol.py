"""Protocol tests for the media-01 lane. Run through tools/verify.py.

Saved files go to a temporary folder and yt-dlp is a small stand-in, so no test touches real files,
accounts or the network. `test_two_factor_with_accounts` needs working encryption for the current
Windows user.
"""
import base64
from contextlib import contextmanager
import datetime
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import struct
import sys
import time
from urllib.parse import parse_qs, unquote
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "Очень длинное название 🎬 " * 400
NOBODY = "http://127.0.0.1:9"
JPEG = b"\xff\xd8\xff\xe0" + b"0" * 64


def png(width, height, color):
    """A real PNG of one color."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + bytes(color) * width) * height
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def effects(more):
    names = ("shell.open", "shell.reveal", "settings.open", "clipboard.write", "clipboard.pasteText", "clipboard.writeFiles",
             "clipboard.writeImage", "window.launchCommand", "tray.set", "tray.remove")
    known = {f"host.{name}": True for name in names}
    known["host.dialog.confirm"] = {"response": 1}
    known["host.clipboard.read"] = {"text": ""}
    known["host.background.retain"] = lambda p: {"retained": True, "key": p["key"]}
    known["host.background.release"] = lambda p: {"retained": False, "key": p["key"]}
    return {**known, **more}


@contextmanager
def extension(slug, data, routes=None, extra=None):
    """A running port with a local server. `routes(host, path, query, headers)` is only asked
    while the returned `down` list is empty; otherwise `down[0]` is the answer."""
    down = []
    (data / "downloads").mkdir(parents=True, exist_ok=True)

    def answer(method, host, path, query, headers, body):
        if down:
            return down[0]
        query = {k: v[0] for k, v in parse_qs(query, keep_blank_values=True).items()}
        headers = {k.lower(): v for k, v in headers.items()}
        headers.update(method=method, raw=body)
        return routes(host, path, query, headers)

    with web(answer) as (origin, seen):
        env = {"TEZBAR_W17_DOWNLOADS": str(data / "downloads")}
        with Port(BINS, LANE, slug, data / "store", effects(extra or {}), origin if routes else NOBODY, env) as port:
            yield port, seen, down


def said(view):
    """Title and description of the message on an empty screen."""
    props = items(view, "List.EmptyView")[0]
    return props["title"] + " | " + props["description"]


def press(port, session, view, title, item=None, **values):
    return port.act(session, action(view, title, item), **values)


def names(view):
    return [a["title"] for a in view["actions"]]


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def choose(port, session, view, value):
    node = menu(view)
    assert value in [option["props"]["value"] for option in node["children"]]
    return port.act(session, node["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def markdown(view):
    return view["root"]["props"]["markdown"]


def facts(node):
    """Label texts of a detail page or of the panels beside the rows."""
    kinds = ("Detail", "List.Item.Detail")
    return {n["title"]: n["text"] for kind in kinds for n in items(node, f"{kind}.Metadata.Label")}


def tags(node):
    kinds = ("Detail", "List.Item.Detail")
    return [n["text"] for kind in kinds for n in items(node, f"{kind}.Metadata.TagList.Item")]


def fields(view):
    """The fields of a form by their ids."""
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if n["props"].get("id")}


def toast(reply):
    """All texts of the notices of a reply."""
    return " | ".join(" ".join(filter(None, [e.get("title"), e.get("message")])) for e in reply.get("effects") or [])


def sent(port, method):
    return [params for name, params in port.calls if name == f"host.{method}"]


def last(port):
    method, params = port.calls[-1]
    return params.get("text") or params.get("target") or method


def saved(data):
    return sorted(path.name for path in (data / "downloads").iterdir())


def failures_recover(port, session, down, text, expected):
    """Every kind of failure is a screen with Refresh, and Refresh works once the service does."""
    cases = [((500, "x"), "HTTP 500"), ((429, "x"), ""), ((200, "<html>"), ""), ((200, ""), "")]
    for number, (reply, reason) in enumerate(cases):
        down[:] = [reply]
        view = port.search(session, f"{text} {number}")
        assert reason in said(view) and "Refresh" in names(view), (reply, said(view))
    down.clear()
    view = press(port, session, view, "Refresh")
    assert expected in json.dumps(view, ensure_ascii=False), view
    return view


# ---- OpenAI Generator ----

KEY = {"apiKey": "sk-test-secret"}


def openai(calls):
    def answer(host, path, _query, headers):
        assert host == "api.openai.com" and headers["authorization"] == "Bearer sk-test-secret", (host, headers)
        body = headers["raw"]
        if path == "/v1/chat/completions":
            calls.append(json.loads(body))
            return 200, {"choices": [{"message": {"content": "Привет **мир** 🌍"}, "finish_reason": "length"}]}
        picture = {"b64_json": base64.b64encode(png(64, 64, (200, 30, 30, 255))).decode()}
        if path == "/v1/images/generations":
            calls.append(json.loads(body))
            return 200, {"data": [picture] * calls[-1]["n"]}
        assert path == "/v1/images/edits" and headers["content-type"].startswith("multipart/form-data")
        text = body.decode("latin-1")
        found = {m[1]: m[2] for m in re.finditer(r'name="(\w+)"[^\r\n]*(?:\r\n[^\r\n]+)*\r\n\r\n(.*?)\r\n--', text, re.S)}
        calls.append({name: value.encode("latin-1") for name, value in found.items()})
        return 200, {"data": [picture] * int(found["n"])}
    return answer


def test_openai_images(data):
    calls = []
    with extension("ai-gen", data, openai(calls)) as (port, seen, down):
        _, view = port.open("createImage", preferences={"apiKey": ""})
        assert "API key" in said(view) and "Open Settings" in names(view)
        session, view = port.open("createImage", preferences=KEY)
        assert set(fields(view)) == {"prompt", "size", "n"} and not seen
        port.act(session, action(view, "Create Image"), prompt="", n="1", size="1024x1024", error="Enter a prompt")
        port.act(session, action(view, "Create Image"), prompt="a", n="11", size="1024x1024", error="1 to 10")
        port.act(session, action(view, "Create Image"), prompt=LONG, n="1", size="1024x1024", error="At most 1000")
        assert not seen
        # An unfinished prompt is there the next time.
        port.act(session, fields(view)["prompt"]["actionId"], value="Кот в шляпе")
        _, again = port.open("createImage", preferences=KEY)
        assert fields(again)["prompt"]["defaultValue"] == "Кот в шляпе"

        for reply, reason in [((401, {"error": {"message": "wrong sk-test-secret"}}), "settings"), ((500, "x"), "HTTP 500"),
                              ((400, {"error": {"code": "moderation_blocked"}}), "content rules"), ((200, {"data": []}), "no picture"), ((200, "<html>"), "could not read")]:
            down[:] = [reply]
            port.act(session, action(view, "Create Image"), prompt="Кот 🐈", n="2", size="1536x1024", error=reason)
        down.clear()
        grid = port.act(session, action(view, "Create Image"), prompt="Кот 🐈", n="2", size="1536x1024")
        assert calls[-1] == {"model": "gpt-image-2.6-flare", "prompt": "Кот 🐈", "n": 2, "size": "1536x1024"}
        tiles = items(grid, "Grid.Item")
        assert titles(grid, "Grid.Item") == ["Image 1", "Image 2"] and tiles[0]["content"].startswith("data:image/jpeg;base64,")
        port.act(session, action(grid, "Copy Image", tiles[0]))
        copied = Path(sent(port, "clipboard.writeImage")[-1]["path"])
        assert copied.read_bytes() == png(64, 64, (200, 30, 30, 255))
        assert "Image saved" in toast(press(port, session, grid, "Save to Downloads", tiles[1])) and len(saved(data)) == 1
        press(port, session, grid, "Open Image", tiles[0])
        assert Path(last(port)).is_file()
        press(port, session, grid, "Show in Folder", tiles[0])
        view = press(port, session, grid, "View Details", tiles[0])
        shown = facts(view)
        assert (shown["Prompt"], shown["Size"], shown["Variation"]) == ("Кот 🐈", "1536x1024", "Original") and "data:image/jpeg" in markdown(view)
        view = press(port, session, view, "Create Variations")
        assert calls[-1]["image"] == png(64, 64, (200, 30, 30, 255)) and "Кот" in calls[-1]["prompt"].decode() and view["title"] == "Variation 1"
        for _ in range(3):
            view = back(port, session, view)
        # The form still has what was sent, and the draft is gone.
        assert fields(view)["prompt"]["defaultValue"] == "Кот 🐈" and fields(view)["size"]["defaultValue"] == "1536x1024"
        _, view = port.open("createImage", preferences=KEY)
        assert (fields(view)["prompt"]["defaultValue"], fields(view)["size"]["defaultValue"]) == ("", "1536x1024")


def test_openai_edits_and_variations(data):
    calls = []
    source, mask, odd = data / "фото.png", data / "mask.png", data / "odd.png"
    source.write_bytes(png(32, 32, (0, 0, 255, 255)))
    mask.write_bytes(png(32, 32, (0, 0, 0, 0)))
    odd.write_bytes(png(31, 32, (0, 0, 0, 0)))
    with extension("ai-gen", data, openai(calls)) as (port, seen, _):
        session, view = port.open("createImageEdit", preferences=KEY)
        send = action(view, "Create Image Edit")
        form = {"prompt": "Add a hat", "size": "1024x1024", "n": "1", "images": [str(source)]}
        port.act(session, send, **form, masks=[], error="Choose a mask")
        port.act(session, send, **form, masks=[str(odd)], error="same width")
        port.act(session, send, **{**form, "images": [str(data / "gone.png")]}, masks=[str(mask)], error="could not be read")
        assert not seen
        view = port.act(session, send, **form, masks=[str(mask)])
        assert (calls[-1]["prompt"], calls[-1]["mask"], calls[-1]["size"]) == (b"Add a hat", mask.read_bytes(), b"1024x1024")
        view = press(port, session, view, "View Details", items(view, "Grid.Item")[0])
        assert (facts(view)["Original Image"], facts(view)["Mask"]) == ("фото.png", "mask.png")
        press(port, session, view, "Create Variations")
        assert "mask" not in calls[-1] and b"hat" not in calls[-1]["prompt"]

        session, view = port.open("createImageVariation", preferences=KEY)
        assert set(fields(view)) == {"images", "size", "n"}
        view = port.act(session, action(view, "Create Image Variation"), images=[str(source)], size="1024x1536", n="3")
        assert calls[-1]["image"] == source.read_bytes() and calls[-1]["n"] == b"3" and len(items(view, "Grid.Item")) == 3


def test_openai_text(data):
    calls = []
    keep = {**KEY, "storeValue": True, "enableDrafts": False}
    with extension("ai-gen", data, openai(calls)) as (port, seen, down):
        session, view = port.open("completeText", preferences=keep)
        assert set(fields(view)) == {"prompt", "showAdvanced"} and "actionId" not in fields(view)["prompt"]
        port.act(session, action(view, "Complete Text"), prompt="", error="Enter a prompt")
        view = port.act(session, fields(view)["showAdvanced"]["actionId"], value=True)
        assert fields(view)["temperature"]["defaultValue"] == "0.7" and fields(view)["max_tokens"]["defaultValue"] == "256"
        form = {"prompt": "Скажи привет", "showAdvanced": True, "model": "gpt-6-luna", "temperature": "1", "max_tokens": "20", "top_p": "0.5",
                "frequency_penalty": "0", "presence_penalty": "1"}
        port.act(session, action(view, "Complete Text"), **{**form, "temperature": "9"}, error="temperature")
        assert not seen
        down[:] = [(429, {"error": {"code": "insufficient_quota"}})]
        port.act(session, action(view, "Complete Text"), **form, error="no credit")
        down.clear()
        result = port.act(session, action(view, "Complete Text"), **form)
        assert "Привет **мир** 🌍" in markdown(result) and "maximum length" in markdown(result)
        body = calls[-1]
        assert body["messages"] == [{"role": "user", "content": "Скажи привет"}] and body["max_completion_tokens"] == 20
        assert (body["temperature"], body["top_p"], body["presence_penalty"], "frequency_penalty" in body) == (1, 0.5, 1, False)
        press(port, session, result, "Copy Result")
        assert last(port) == "Привет **мир** 🌍"
        view = press(port, session, result, "Edit Request")
        assert fields(view)["prompt"]["defaultValue"] == "Скажи привет" and fields(view)["max_tokens"]["defaultValue"] == "20"
        port.act(session, action(view, "Complete Text"), **{**form, "model": "gpt-6.2-sol"})
        assert calls[-1]["reasoning_effort"] == "low" and "temperature" not in calls[-1]
        _, view = port.open("completeText", preferences=keep)
        assert fields(view)["prompt"]["defaultValue"] == "Скажи привет"


# ---- YouTube Thumbnail ----

VIDEO = "dQw4w9WgXcQ"


def youtube(host, path, query, headers):
    if host == "www.youtube.com":
        assert path == "/oembed" and VIDEO in query["url"]
        return 200, {"title": "Песня 🎵"}
    assert host in ("i.ytimg.com", "img.youtube.com"), host
    if VIDEO not in path or "maxres" in path:
        return 404, b"" if headers["method"] == "HEAD" else JPEG
    return 200, b"" if headers["method"] == "HEAD" else JPEG


def test_youtube_thumbnail(data):
    clipboard = {"text": f"https://youtu.be/{VIDEO}?si=x"}
    with extension("youtube-thumbnail", data, youtube, {"host.clipboard.read": lambda _: clipboard}) as (port, _, down):
        session, view = port.open("get-thumbnail")
        assert view["root"]["props"]["searchText"] == clipboard["text"]
        assert titles(view, "Grid.Item") == ["Standard Definition", "High Quality", "Medium Quality", "Default"]
        tile = items(view, "Grid.Item")[0]
        assert tile["content"] == f"https://i.ytimg.com/vi/{VIDEO}/sddefault.jpg"
        for _ in range(2):
            assert "Thumbnail saved" in toast(press(port, session, view, "Download Image", tile))
        assert saved(data) == [f"{VIDEO}-sd.jpg", f"{VIDEO}-sd_1.jpg"]
        press(port, session, view, "Copy Image URL", tile)
        assert last(port) == tile["content"]
        press(port, session, view, "Open Video", tile)
        assert last(port) == f"https://www.youtube.com/watch?v={VIDEO}"
        assert "no thumbnail" in said(port.search(session, "https://youtu.be/aaaaaaaaaaa"))
        view = port.search(session, LONG)
        assert "not the link" in said(view)
        clipboard["text"] = "привет"
        press(port, session, view, "Paste URL from Clipboard", error="no link")
        clipboard["text"] = f"https://www.youtube.com/shorts/{VIDEO}"
        view = press(port, session, view, "Paste URL from Clipboard")
        assert len(items(view, "Grid.Item")) == 4

        down[:] = [(500, b"")]
        view = port.search(session, "https://youtu.be/bbbbbbbbbbb")
        assert "HTTP 500" in said(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        assert "no thumbnail" in said(view)

        view = choose(port, session, view, "history")
        assert titles(view, "Grid.Item") == ["Песня 🎵"]
        assert "Nothing in the history" in said(port.search(session, "nothing"))
        view = port.search(session, "песня")
        view = press(port, session, view, "Show Thumbnails")
        assert len(items(view, "Grid.Item")) == 4 and menu(view)["props"]["value"] == "thumbnails"
        view = choose(port, session, view, "history")
        port.effects["host.dialog.confirm"] = {"response": 0}
        assert press(port, session, view, "Clear History")["mode"] == "unchanged"
        port.effects["host.dialog.confirm"] = {"response": 1}
        assert "look up appear" in said(press(port, session, view, "Clear History"))


# ---- Fetch YouTube Transcript ----

FAKE = r'''
import json, pathlib, sys
arguments = sys.argv[1:]
pathlib.Path(__file__).with_name("calls.json").write_text(json.dumps(arguments), encoding="utf-8")
mode = pathlib.Path(__file__).with_name("mode.txt").read_text(encoding="utf-8")
if mode == "fail":
    sys.exit(print("WARNING: x\nERROR: [youtube] Private video", file=sys.stderr) or 1)
sys.stdout.buffer.write('Песня: "Привет" / 1\n'.encode("utf-8"))
if mode == "ok":
    language = arguments[arguments.index("--sub-langs") + 1]
    text = "WEBVTT\n\n00:00.000 --> 00:01.000\nпривет <c>мир</c>\n\n00:01.000 --> 00:02.000\nпривет мир\nкак дела 🎵\n"
    pathlib.Path(arguments[arguments.index("--output") + 1] + f".{language}.vtt").write_text(text, encoding="utf-8")
'''


def test_transcript(data):
    folder = data / "tools dir"
    folder.mkdir(parents=True)
    script = folder / "fake.py"
    script.write_text(FAKE, encoding="utf-8")
    if os.name == "nt":
        program = folder / "yt-dlp.cmd"
        program.write_text(f'@"{sys.executable}" -I "%~dp0fake.py" %*\r\n', encoding="utf-8")
    else:
        program = folder / "yt-dlp"
        program.write_text(f'#!/bin/sh\nexec "{sys.executable}" -I "{script}" "$@"\n', encoding="utf-8")
        program.chmod(0o755)
    mode = folder / "mode.txt"
    mode.write_text("ok", encoding="utf-8")
    link, expected = {"videoUrl": f"https://youtu.be/{VIDEO}"}, "привет мир как дела 🎵"
    name = "fetch-youtube-transcript"
    with extension(name, data) as (port, _, _down):
        settings = {"ytDlpPath": str(program), "defaultLanguage": "ru"}
        for _ in range(2):
            _, reply = port.open(name, preferences=settings, arguments=link)
            assert "Transcript saved" in reply["message"], reply
        file = "Песня_ _Привет_ _ 1_transcript"
        assert saved(data) == [f"{file}.txt", f"{file}_1.txt"]
        assert (data / "downloads" / f"{file}.txt").read_text(encoding="utf-8") == expected
        arguments = json.loads((folder / "calls.json").read_text(encoding="utf-8"))
        assert arguments[-2:] == ["--", f"https://www.youtube.com/watch?v={VIDEO}"] and "--skip-download" in arguments and "ru" in arguments
        _, reply = port.open(name, preferences=settings, arguments={**link, "action": "copy"})
        assert last(port) == expected and reply["message"] == "Transcript copied"
        port.open(name, preferences={**settings, "defaultAction": "copy"}, arguments=link)
        assert len(sent(port, "clipboard.write")) == 2
        _, reply = port.open(name, preferences={**settings, "defaultDownloadFolder": str(data / "gone")}, arguments=link)
        assert "not available" in reply["message"] and not (data / "gone").exists() and len(saved(data)) == 3
        for bad, reason in [("fail", "Private video"), ("none", "no transcript")]:
            mode.write_text(bad, encoding="utf-8")
            port.open(name, preferences=settings, arguments=link, error=reason)
        mode.write_text("ok", encoding="utf-8")
        port.open(name, preferences={**settings, "defaultLanguage": "ru --exec x"}, arguments=link, error="language")
        port.open(name, preferences={**settings, "ytDlpPath": str(data / "none")}, arguments=link, error="extension settings")
        port.open(name, preferences=settings, arguments={"videoUrl": "https://example.com"}, error="not the link")
        assert "Transcript saved" in port.open(name, preferences=settings, arguments=link)[1]["message"]


# ---- Two-Factor Authentication Code Generator ----

TWO = "two-factor-authentication-code-generator"
SECRET = "JBSWY3DPEHPK3PXP"


def code(secret=SECRET, digits=6, period=30, algorithm="sha1", at=None):
    counter = struct.pack(">Q", int(time.time() if at is None else at) // period)
    mac = hmac.new(base64.b32decode(secret), counter, getattr(hashlib, algorithm)).digest()
    start = mac[-1] & 15
    return str((struct.unpack(">I", mac[start:start + 4])[0] & 0x7FFFFFFF) % 10**digits).zfill(digits)


def test_two_factor_without_accounts(data):
    """Everything that saves no secret."""
    with extension(TWO, data) as (port, _, _down):
        session, view = port.open("index")
        assert "No accounts yet" in said(view)
        assert "No accounts yet" in said(port.refresh(session))
        form = press(port, session, view, "Add Account")
        assert set(fields(form)) == {"name", "secret", "period", "digits", "algorithm"}
        assert port.refresh(session)["mode"] == "unchanged"  # the form keeps what is typed
        good = {"name": "GitHub", "secret": SECRET, "period": "30", "digits": "6", "algorithm": "SHA1"}
        for change, reason in [({"name": " "}, "name"), ({"secret": "1234!"}, "not valid"), ({"secret": ""}, "not valid"),
                               ({"period": "soon"}, "number"), ({"period": "0"}, "period"), ({"digits": "12"}, "digits"), ({"algorithm": "MD5"}, "algorithm")]:
            port.act(session, action(form, "Add Account"), **{**good, **change}, error=reason)
        view = back(port, session, form)
        form = press(port, session, view, "Add Account from URL")
        for url in ["", "https://example.com", "otpauth://hotp/a?secret=MFRGG", "otpauth://totp/a?secret=!!", LONG]:
            reply = port.act(session, action(form, "Add Account"), url=url)
            assert any(e.get("style") == "failure" for e in reply["effects"]), reply
        session, view = port.open("backup")
        assert "nothing to back up" in said(view)
        press(port, session, view, "Open 2FA Codes")
        assert sent(port, "window.launchCommand")[-1]["commandName"] == "index"
        session, view = port.open("restore")
        port.act(session, action(view, "Restore"), files=[], error="Choose the backup file")
        other = data / "other.txt"
        other.write_text("привет\nhttps://example.com\n", encoding="utf-8")
        port.act(session, action(view, "Restore"), files=[str(other)], error="no 2FA accounts")
        other.write_bytes(b"\xff\xfe\x00")
        port.act(session, action(view, "Restore"), files=[str(other)], error="not a backup")
        port.act(session, action(view, "Restore"), files=[str(data / "gone.txt")], error="could not be read")


def test_two_factor_with_accounts(data):
    """Needs encryption for the current user."""
    def shown(view, name):
        return next(row for row in items(view) if row["title"] == name)["subtitle"].replace(" ", "")

    with extension(TWO, data) as (port, _, _down):
        session, view = port.open("index")
        form = press(port, session, view, "Add Account")
        good = {"name": "GitHub", "secret": "jbsw y3dp-ehpk 3pxp", "period": "30", "digits": "6", "algorithm": "SHA1"}
        view = port.act(session, action(form, "Add Account"), **good)
        assert "Account added" in toast(view) and shown(view, "GitHub") in (code(), code(at=time.time() - 30))
        form = press(port, session, view, "Add Account")
        port.act(session, action(form, "Add Account"), **good, error="already an account")
        view = back(port, session, form)
        form = press(port, session, view, "Add Account from URL")
        view = port.act(session, action(form, "Add Account"), url=f"otpauth://totp/%D0%91%D0%B0%D0%BD%D0%BA%20%F0%9F%8F%A6?secret={SECRET}&digits=8&period=60&algorithm=SHA256&issuer=X")
        name = "X: Банк 🏦"
        assert titles(view) == ["GitHub", name]
        assert shown(view, name) in [code(SECRET, 8, 60, "sha256", time.time() - back_by) for back_by in (0, 60)]
        # The secret is in no view and in no file.
        assert SECRET not in json.dumps(view) and view["root"]["props"].get("filtering") is not False
        assert not any(SECRET.encode() in path.read_bytes() for path in (data / "store").rglob("*") if path.is_file())
        # The ids stay, so a key press between two drawings works.
        assert action(port.refresh(session), "Copy Code") == action(view, "Copy Code")
        row = items(view)[1]
        view = press(port, session, view, "Copy Code", row)
        assert len(last(port)) == 8 and "Code copied" in toast(view) and titles(view)[0] == name
        view = press(port, session, view, "Paste Code", items(view)[0])
        assert port.calls[-1][0] == "host.clipboard.pasteText"
        form = press(port, session, view, "Rename Account", items(view)[1])
        assert fields(form)["name"]["defaultValue"] == "GitHub"
        port.act(session, action(form, "Rename Account"), name=name, error="already an account")
        view = port.act(session, action(form, "Rename Account"), name="a+b & c")
        assert sorted(titles(view)) == [name, "a+b & c"]
        _, paste = port.open("index", preferences={"defaultAction": "paste"})
        assert items(paste)[0]["actionIds"][0] == action(paste, "Paste Code", items(paste)[0])

        backup, form = port.open("backup")
        assert SECRET not in json.dumps(form)
        port.act(backup, action(form, "Save Backup"), folder="backups", error="full path")
        port.effects["host.dialog.confirm"] = {"response": 0}
        assert port.act(backup, action(form, "Save Backup"), folder="~/Downloads")["mode"] == "unchanged" and not saved(data)
        port.effects["host.dialog.confirm"] = {"response": 1}
        done = port.act(backup, action(form, "Save Backup"), folder="~/Downloads")
        assert "2 accounts" in markdown(done)
        press(port, backup, done, "Show in Folder")
        file = data / "downloads" / saved(data)[0]
        lines = file.read_text(encoding="utf-8").splitlines()
        assert len(lines) == 2 and all(line.startswith("otpauth://totp/") and SECRET in line for line in lines)

        port.effects["host.dialog.confirm"] = {"response": 0}
        assert press(port, session, view, "Remove Account", items(view)[0])["mode"] == "unchanged"
        port.effects["host.dialog.confirm"] = {"response": 1}
        view = press(port, session, view, "Remove Account", items(view)[0])
        assert len(titles(view)) == 1
        file.write_text(file.read_text(encoding="utf-8") + "broken\n", encoding="utf-8")
        restore, form = port.open("restore")
        done = markdown(port.act(restore, action(form, "Restore"), files=[str(file)]))
        assert "1 account added" in done and "1 account already here" in done and "1 line skipped" in done
        assert sorted(titles(port.refresh(session))) == [name, "a+b & c"]
    with extension(TWO, data) as (port, _, _down):
        assert sorted(titles(port.open("index")[1])) == [name, "a+b & c"]


# ---- Obsidian Tasks ----

NOTE = """---
type: list
---
# Дела

- [ ] Buy milk #home 🔽
- [ ] Оплатить счёт 🏦 ⏫ 📅 2020-01-02
- [x] Old ✅ 2020-01-01
\t* [ ] Later 🔁 every week 🛫 2099-01-01 ^id-1
Some text"""


def today(days=0):
    return (datetime.date.today() + datetime.timedelta(days=days)).isoformat()


def note(data, text=NOTE):
    path = data / "Мои дела.md"
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(text.encode("utf-8"))
    return path, {"filePath": str(path)}, lambda: path.read_bytes().decode("utf-8")


def test_obsidian_lists(data):
    path, settings, text = note(data)
    with extension("obsidian-tasks", data) as (port, _, _down):
        session, view = port.open("list-tasks", preferences={**settings, "showDescriptionInDetails": True})
        assert titles(view) == ["Buy milk #home", "Оплатить счёт 🏦", "Later"]
        assert tags(view) == ["home"] and "Recurrence" in facts(view) and items(view, "List.Item.Detail")[0]["markdown"] == "Buy milk \\#home"
        assert titles(port.search(session, "СЧЁТ")) == ["Оплатить счёт 🏦"]
        assert "No tasks found" in said(port.search(session, LONG))
        view = port.search(session, "")
        press(port, session, view, "Open in Obsidian")
        assert last(port).startswith("obsidian://open?path=") and unquote(last(port).split("path=")[1]) == str(path)
        press(port, session, view, "Copy Task Description", items(view)[1])
        assert last(port) == "Оплатить счёт 🏦"
        view = press(port, session, view, "Mark as Done", items(view)[2])
        assert f"\t* [x] Later 🔁 every week 🛫 2099-01-01 ✅ {today()} ^id-1\nSome text" in text()
        port.effects["host.dialog.confirm"] = {"response": 0}
        assert press(port, session, view, "Delete Task", items(view)[0])["mode"] == "unchanged" and "Buy milk" in text()
        port.effects["host.dialog.confirm"] = {"response": 1}
        # Someone else changes the file in between: the task is found again, or nothing happens.
        path.write_bytes(text().replace("# Дела\n", "# Дела\nnew line\n").encode())
        view = press(port, session, view, "Delete Task", items(view)[0])
        assert "Buy milk" not in text() and "new line\n\n- [ ] Оплатить" in text()
        path.write_bytes(text().replace("счёт", "штраф").encode())
        before = text()
        press(port, session, view, "Mark as Done", items(view)[0], error="has changed")
        assert text() == before
        session, view = port.open("mark-done", preferences=settings)
        assert "Edit Task" not in names(view)
        view = press(port, session, view, "Mark as Done")
        assert "No open tasks" in said(view)

        _, view = port.open("list-tasks", preferences={"filePath": ""})
        assert "Open Settings" in names(view)
        _, view = port.open("list-tasks", preferences={"filePath": str(data / "none.md")})
        assert "does not exist yet" in said(view) and not (data / "none.md").exists()
        path.write_bytes(b"\xff\xfe- [ ] x")
        session, view = port.open("list-tasks", preferences=settings)
        assert "UTF-8" in said(view)
        path.write_bytes(NOTE.encode())
        assert len(titles(press(port, session, view, "Refresh"))) == 3
        path.write_bytes("".join(f"- [ ] task {n}\n" for n in range(250)).encode())
        session, view = port.open("list-tasks", preferences=settings)
        assert len(titles(view)) == 100 and len(titles(more(port, session))) == 200


def test_obsidian_forms(data):
    path, settings, text = note(data, "# T\r\n- [ ] one #a #b ⏫ 📅 2026-01-02")
    with extension("obsidian-tasks", data) as (port, _, _down):
        session, view = port.open("add-task", preferences=settings)
        form = {"description": "Позвонить 📞", "priority": "highest", "dueDate": "tomorrow", "scheduledDate": "2030-05-06", "startDate": "",
                "recurrence": "every day", "tags": "work, my list"}
        port.act(session, action(view, "Add Task"), **{**form, "description": ""}, error="description")
        port.act(session, action(view, "Add Task"), **{**form, "dueDate": "someday"}, error="due date")
        assert "Позвонить" not in text()
        cleared = port.act(session, action(view, "Clear Dates"), **form)
        kept = fields(cleared)
        assert kept["description-1"]["defaultValue"] == form["description"] and kept["dueDate-1"]["defaultValue"] == "" and kept["priority-1"]["defaultValue"] == "highest"
        view = port.act(session, action(cleared, "Add Task"), **{f"{name}-1": value for name, value in form.items()})
        assert "Task added" in toast(view) and fields(view)["description-2"]["defaultValue"] == ""
        assert text() == f"# T\r\n- [ ] one #a #b ⏫ 📅 2026-01-02\r\n- [ ] Позвонить 📞 #work #my-list 🔺 🔁 every day ⏳ 2030-05-06 📅 {today(1)}\r\n"

        session, view = port.open("edit-task", preferences=settings)
        view = press(port, session, view, "Edit Task", items(view)[0])
        shown = fields(view)
        assert (shown["description"]["defaultValue"], shown["tags"]["defaultValue"], shown["dueDate"]["defaultValue"], shown["priority"]["defaultValue"]) == ("one #a #b", "a, b", "2026-01-02", "high")
        view = port.act(session, action(view, "Update Task"), description="one #a #b", tags="b, c", dueDate="", scheduledDate="", startDate="", recurrence="", priority="none", completed=True)
        assert "Task updated" in toast(view) and f"\r\n- [x] one #b #c ✅ {today()}\r\n" in text()

        for arguments, line in [({"description": "Quick 🚀"}, "- [ ] Quick 🚀"), ({"description": "Q", "date": "2030-01-02", "tags": "#x, y z"}, "- [ ] Q #x #y-z 📅 2030-01-02"),
                                ({"description": "R", "date": "in 2 days"}, f"- [ ] R 📅 {today(2)}")]:
            _, reply = port.open("quick-add-task", preferences=settings, arguments=arguments)
            assert reply["message"] == "Task added" and text().endswith(line + "\r\n"), text()
        before = text()
        port.open("quick-add-task", preferences=settings, arguments={"description": "S", "date": "когда-нибудь"}, error="not understood")
        port.open("quick-add-task", preferences=settings, arguments={"description": " "}, error="reminded")
        port.open("quick-add-task", preferences={"filePath": str(data / "no" / "x.md")}, arguments={"description": "S"}, error="folder")
        assert text() == before
        port.open("quick-add-task", preferences={"filePath": str(data / "New.md")}, arguments={"description": "S"})
        assert (data / "New.md").read_text(encoding="utf-8") == "# New\n\n- [ ] S\n"


def test_obsidian_menu(data):
    path, settings, text = note(data)
    settings = {**settings, "showDueDate": True, "maxMenubarDescriptionLength": "8"}

    def last_menu():
        return sent(port, "tray.set")[-1]

    def entry(entries, title):
        return next(i for i in entries if i["title"].startswith(title) and i.get("kind") != "separator")

    def click(chosen):
        return port.request("background.event", resourceId=last_menu()["resourceId"], actionId=chosen["id"])

    with extension("obsidian-tasks", data) as (port, _, _down):
        _, reply = port.open("menubar-item", preferences=settings)
        assert reply["mode"] == "no-view" and last_menu()["title"] == "Оплатить… • Jan 2, 2020" and last_menu()["resourceId"] == "menubar-item"
        assert (port.package / last_menu()["icon"]).is_file()
        lease = sent(port, "background.retain")[-1]
        shown = last_menu()["items"]
        assert entry(shown, "Create Task")["commandName"] == "add-task"
        milk = entry(shown, "🔽 Buy milk")["items"]
        click(entry(entry(milk, "Set Priority")["items"], "🔺 Highest"))
        assert "- [ ] Buy milk #home 🔺\n" in text() and last_menu()["title"] == "Buy milk…"
        click(entry(entry(last_menu()["items"], "🔺 Buy milk")["items"], "Edit Task"))
        call = sent(port, "window.launchCommand")[-1]
        assert call["commandName"] == "edit-task"
        reply = port.request("session.open", sessionId="edit", commandName="edit-task", argumentValues={}, preferences=settings, launchContext=call["launchContext"])
        assert fields(reply)["description"]["defaultValue"] == "Buy milk #home"
        click(entry(last_menu()["items"], "Mark as Done"))
        assert f"- [x] Buy milk #home 🔺 ✅ {today()}\n" in text()
        click(entry(entry(last_menu()["items"], "⏫")["items"], "Delete Task"))
        assert "Оплатить" not in text() and last_menu()["title"] == "Later"
        click(entry(last_menu()["items"], "Open File"))
        assert last(port).startswith("obsidian://")
        click(entry(last_menu()["items"], "Extension Settings"))
        # Adding a task from a command redraws the menu at once.
        port.open("quick-add-task", preferences=settings, arguments={"description": "First", "date": "today"})
        assert last_menu()["title"].startswith("First • ")
    with extension("obsidian-tasks", data) as (port, _, _down):
        assert port.request("background.activate", key=lease["key"], data=lease["data"]) is True
        assert last_menu()["title"].startswith("First • ")
        click(entry(last_menu()["items"], "Remove This Item"))
        assert sent(port, "tray.remove") == [{"resourceId": "menubar-item"}]
        path.unlink()
        _, reply = port.open("menubar-item", preferences=settings)
        assert "does not exist yet" in last_menu()["items"][0]["title"]


# ---- Memorable Password Generator and Passphrase Generator ----

def word(number):
    return "".join(chr(97 + number // 26**place % 26) for place in range(4))


def word_lists(host, path, _query, _headers):
    if host == "www.eff.org":
        return 200, "".join(f"{n}\t{word(n)}\n" for n in range(7776))
    assert host == "raw.githubusercontent.com"
    if "THUOCL" in path:
        return 200, "".join(f"{chr(0x4e00 + n // 80)}{chr(0x4e00 + n % 80)}\t{n}\n" for n in range(6000))
    return 200, {"description": "ignored", "names": [word(zlib.crc32(path.encode()) % 400 * 1000 + n) for n in range(200)]}


def test_memorable_passwords(data):
    name, plain = "memorable-generate-password", {"useLeetSpeak": False, "defaultPasswordCount": "4"}
    with extension(name, data, word_lists) as (port, seen, down):
        down[:] = [(500, "x")]
        session, view = port.open("index", preferences=plain)
        assert "HTTP 500" in said(view)
        down[:] = [(200, "1\tonly\n")]
        assert "cannot be used" in said(press(port, session, view, "Refresh"))
        down.clear()
        view = press(port, session, view, "Refresh")
        assert len(set(titles(view))) == 4 and all(re.fullmatch(r"[a-z]{4}-[a-z]{4}-[a-z]{4}", t) for t in titles(view)), titles(view)
        press(port, session, view, "Copy Password")
        assert last(port) == titles(view)[0]
        press(port, session, view, "Copy Words")
        assert last(port) == titles(view)[0].replace("-", " ")
        used, view = titles(view), press(port, session, view, "Generate Again")
        assert titles(view) != used
        view = choose(port, session, view, "idioms")
        assert re.fullmatch(r"[a-zA-Z]+-[a-zA-Z]+-[a-zA-Z]+", titles(view)[0]) and "(" in items(view, "List.Item.Detail")[0]["markdown"]
        for value in ("poetry", "tech", "nature"):
            view = choose(port, session, view, value)
            assert len(titles(view)) == 4, value
        assert "Open Settings" in names(choose(port, session, view, "custom"))
        own = data / "слова.txt"
        own.write_text("\ufeffёлка\nокно 🪟\n\nёлка\n", encoding="utf-8")
        custom = {**plain, "wordList": "custom", "customWordListPath": str(own), "casing": "uppercase", "prefix": "<", "suffix": ">"}
        _, view = port.open("index", preferences=custom, arguments={"wordCount": "1", "passwordCount": "20", "separator": "+"})
        assert set(titles(view)) == {"<ЁЛКА>", "<ОКНО 🪟>"}
        own.write_text("one\n", encoding="utf-8")
        assert "two different words" in said(port.open("index", preferences=custom)[1])
    with extension(name, data) as (port, seen, _down):
        # The lists are kept, so the second start needs no network.
        _, view = port.open("index", preferences={"defaultPasswordCount": "2"})
        assert len(titles(view)) == 2 and not seen


def test_passphrases(data):
    with extension("passphrase-generator", data, word_lists) as (port, _, down):
        down[:] = [(500, "x")]
        session, view = port.open("length")
        assert "not available" in titles(view)[0] and len(titles(view)) == 6
        down.clear()
        view = press(port, session, view, "Refresh")
        assert len(titles(view)) == 6 and re.fullmatch(r"([A-Z][a-z]{3}[1-9]-)*[A-Z][a-z]{3}[1-9]", titles(view)[0]), titles(view)
        view = port.search(session, "33")
        assert [len(t) for t in titles(view)[2:]] == [33] * 4 and titles(view)[4].isdigit()
        assert port.search(session, "много")["mode"] == "unchanged"
        assert len(titles(port.search(session, "9" * 500))[4]) == 512
        view = port.search(session, "")
        assert len(titles(view)[4]) == 20
        used = titles(view)[4]
        view = press(port, session, view, "Copy Password", items(view)[4])
        assert last(port) == used and used not in titles(view)
        view = press(port, session, view, "Paste Password", items(view)[1])
        assert port.calls[-1][0] == "host.clipboard.pasteText"
        _, view = port.open("strength", preferences={"specialCharacters": "", "delimiter": ".", "strength": "2"})
        assert "at least 64 bits" in titles(view, "List.Section")[0] and titles(view)[2].isalnum() and "." in titles(view)[0]
        _, view = port.open("strength", preferences={"maxWordLength": "1"})
        assert "maximum word length" in items(view)[0]["subtitle"]


# ---- Slackmojis ----

def slackmojis(host, path, query, _headers):
    if host == "emojis.slackmojis.com":
        return 200, b"GIF89a" + b"0" * 20
    assert host == "slackmojis.com", host

    def emoji(number, name):
        return {"id": number, "name": name, "credit": None, "category": {"name": "Party"}, "image_url": f"https://emojis.slackmojis.com/emojis/images/{number}/{name}.gif?1"}
    page = int(query["page"])
    if path == "/emojis.json":
        return 200, [emoji(n, f"all{page * 500 + n}") for n in range(500 if page == 0 else 3)]
    assert path == "/emojis/search.json"
    if "nothing" in query["query"]:
        return 200, []
    return 200, [emoji(n, f"parrot{page}-{n}") for n in range(24 if page == 0 else 2)] + [{"name": None}]


def test_slackmojis(data):
    with extension("slackmojis", data, slackmojis) as (port, seen, down):
        session, view = port.open("slackmojis-search")
        assert titles(view, "Grid.Item")[0] == "all0" and len(titles(view, "Grid.Item")) == 100
        for _ in range(5):
            view = more(port, session)
        assert titles(view, "Grid.Item")[-1] == "all502" and not view["root"]["props"]["pagination"]["hasMore"] and len(seen) == 2
        view = port.search(session, "попугай 🦜")
        assert len(titles(view, "Grid.Item")) == 24
        view = more(port, session)
        assert titles(view, "Grid.Item")[-1] == "parrot1-1"
        tile = items(view, "Grid.Item")[0]
        press(port, session, view, "Copy Emoji", tile)
        assert Path(sent(port, "clipboard.writeFiles")[-1]["paths"][0]).name == "parrot0-0.gif"
        press(port, session, view, "Download Emoji", tile)
        assert saved(data) == ["parrot0-0.gif"] and Path(sent(port, "shell.reveal")[-1]["path"]).name == "parrot0-0.gif"
        press(port, session, view, "Copy Image URL", tile)
        assert last(port) == tile["content"]
        assert "No emojis found" in said(port.search(session, "nothing"))
        view = failures_recover(port, session, down, "сбой", "parrot0-0")
        down[:] = [(200, "<html>")]
        press(port, session, view, "Copy Emoji", error="did not return a picture")
        down.clear()
        port.search(session, LONG)


# ---- Icons8 ----

def icons8(host, path, query, _headers):
    if host == "img.icons8.com":
        return 200, png(32, 32, (0, 0, 0, 128))
    if query.get("token") != "key":
        return (401, {}) if host == "api-icons.icons8.com" else (200, {"icons": []})
    if path == "/publicApi/platforms":
        return 200, {"docs": [{"title": "iOS 16", "apiCode": "ios", "iconsCount": 5}, {"title": "Color", "apiCode": "color", "iconsCount": 9}, {"title": "Empty", "apiCode": "e", "iconsCount": 0}]}
    if path == "/publicApi/icons/icon":
        svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 50 50"><path d="M0 0"/></svg>'
        return 200, {"icon": {"svg": base64.b64encode(svg.encode()).decode() if query["id"] == "i1" else svg, "platformName": "iOS 16", "categoryName": "Животные",
                              "tags": ["cat", "кот"], "isFree": True, "isAnimated": False, "publishedAt": "2023-04-05T10:00:00Z"}}
    assert (host, path) == ("search.icons8.com", "/api/iconsets/v5/search") and query["amount"] == "512"
    if "nothing" in query["term"]:
        return 200, {"icons": []}
    platform = query.get("platform", "color")
    return 200, {"icons": [{"id": f"i{n}", "name": f"Кот {n}", "commonName": f"cat-{n}", "platform": platform, "isColor": platform == "color"} for n in range(150)]}


def test_icons8(data):
    key = {"apiKey": "key"}
    with extension("icons8", data, icons8) as (port, seen, down):
        assert "Add your Icons8 API key" in said(port.open("search-icons")[1]) and not seen
        assert "did not accept" in said(port.open("search-icons", preferences={"apiKey": "wrong"})[1])
        session, view = port.open("search-icons", preferences=key)
        assert "Search Icons8" in said(view) and [o["props"]["title"] for o in menu(view)["children"]] == ["All Styles", "Color", "iOS 16"]
        view = port.search(session, "кот")
        assert len(items(view, "Grid.Item")) == 100 and items(view, "Grid.Item")[0]["content"] == "https://img.icons8.com/color/128/cat-0.png"
        view = more(port, session)
        assert len(items(view, "Grid.Item")) == 150
        view = choose(port, session, view, "ios")
        first = items(view, "Grid.Item")[0]
        assert first["content"] == "https://img.icons8.com/ios/128/808080/cat-0.png"
        view = press(port, session, view, "Copy Image URL", first)
        assert last(port) == "https://img.icons8.com/ios/256/000000/cat-0.png"
        view = press(port, session, view, "Copy SVG Code", items(view, "Grid.Item")[1])
        assert last(port).startswith('<svg fill="#000000" xmlns=')

        form = press(port, session, view, "Configure Icon", items(view, "Grid.Item")[0])
        folder = data / "иконки"
        folder.mkdir()
        good = {"downloadName": "Мой кот", "downloadPath": str(folder), "imageSize": "64", "imageFormat": "jpg", "iconColor": "1e90ff", "backgroundColor": "white", "padding": "20"}
        for change, reason in [({"downloadPath": str(data / "gone")}, "no folder"), ({"iconColor": "nice"}, "color like"), ({"padding": "80"}, "-50 to 50")]:
            port.act(session, action(form, "Save Options"), **{**good, **change}, error=reason)
        view = port.act(session, action(form, "Save Options"), **good)
        first = items(view, "Grid.Item")[0]
        assert "Options saved" in toast(view) and "/1e90ff/" in first["content"]
        view = press(port, session, view, "Download JPG Icon", first)
        view = press(port, session, view, "Download SVG Icon", items(view, "Grid.Item")[0])
        assert sorted(p.name for p in folder.iterdir()) == ["Мой кот.jpg", "Мой кот.svg"]
        assert (folder / "Мой кот.jpg").read_bytes()[:3] == b"\xff\xd8\xff"
        svg = (folder / "Мой кот.svg").read_text(encoding="utf-8")
        assert 'fill="#1e90ff"' in svg and '<rect x="-6.25" y="-6.25" width="62.5" height="62.5" fill="#ffffff"/>' in svg

        shown = press(port, session, view, "View Icon", items(view, "Grid.Item")[1])
        assert facts(shown)["Category"] == "Животные" and facts(shown)["Published"] == "2023-04-05" and tags(shown) == ["cat", "кот"]
        shown = press(port, session, shown, "Open in Browser")
        assert last(port) == "https://icons8.com/icon/i1/cat-1"
        view = back(port, session, shown)
        view = press(port, session, view, "Pin Icon", items(view, "Grid.Item")[2])
        assert "Icon pinned" in toast(view) and action(view, "Unpin Icon", items(view, "Grid.Item")[2])
        view = press(port, session, view, "Pin Icon", items(view, "Grid.Item")[3])
        view = port.search(session, "")
        assert titles(view, "Grid.Section") == ["Pinned Icons", "Recent Icons"]
        assert titles(view, "Grid.Item") == ["Кот 3", "Кот 2", "Кот 1", "Кот 0"]
        view = press(port, session, view, "Move Forward", items(view, "Grid.Item")[0])
        assert titles(view, "Grid.Item")[:2] == ["Кот 2", "Кот 3"]
        view = press(port, session, view, "Remove from Recent", items(view, "Grid.Item")[2])
        view = press(port, session, view, "Unpin Icon", items(view, "Grid.Item")[0])
        assert titles(view, "Grid.Item") == ["Кот 3", "Кот 0"]
        view = choose(port, session, view, "color")
        assert "Search Icons8" in said(view)
        view = choose(port, session, view, "")
        port.effects["host.dialog.confirm"] = {"response": 0}
        assert press(port, session, view, "Clear Pinned Icons")["mode"] == "unchanged"
        port.effects["host.dialog.confirm"] = {"response": 1}
        view = press(port, session, press(port, session, view, "Clear Pinned Icons"), "Clear Recent Icons")
        assert "Search Icons8" in said(view)
        assert "No icons found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "сбой", "Кот 0")
        port.search(session, LONG)
        _, view = port.open("search-icons", preferences={**key, "gridSize": "medium"})


# ---- Pixabay ----

def pixabay(host, path, query, _headers):
    if host == "cdn.pixabay.com":
        return 200, b"0" * 5000 if path.endswith(".mp4") else JPEG
    assert host == "pixabay.com" and path in ("/api/", "/api/videos/"), (host, path)
    if query["key"] != "key":
        return 400, "[ERROR 400] Invalid or missing API key (https://pixabay.com/api/docs/)."
    assert len(query["q"]) <= 100
    if query["q"] == "nothing":
        return 200, {"total": 0, "totalHits": 0, "hits": []}
    page = int(query["page"])
    hit = {"id": page, "pageURL": f"https://pixabay.com/x-{page}/", "tags": "закат, море", "likes": 1290, "downloads": 12, "views": 4560000, "comments": 3, "user": "Автор"}
    if path == "/api/":
        hit.update(previewURL="https://cdn.pixabay.com/p.jpg", largeImageURL="https://cdn.pixabay.com/large.jpg", imageWidth=4000, imageHeight=3000, type=query["image_type"])
    else:
        hit.update(duration=12, videos={size: {"url": f"https://cdn.pixabay.com/{size}.mp4", "width": 1920, "height": 1080, "size": 5000, "thumbnail": f"https://cdn.pixabay.com/{size}.jpg"}
                                        for size in ("large", "medium", "small", "tiny")})
        hit["videos"]["large"]["url"] = ""
    return 200, {"total": 900, "totalHits": 100, "hits": [hit, {"id": None}]}


def test_pixabay_images(data):
    key = {"apikey": "key"}
    with extension("pixabay", data, pixabay) as (port, seen, down):
        assert "Add your Pixabay API key" in said(port.open("searchimages")[1]) and not seen
        session, view = port.open("searchimages", preferences={"apikey": "wrong"})
        view = port.search(session, "закат")
        assert "did not accept the API key" in said(view) and "Open Settings" in names(view) and "wrong" not in json.dumps(view)
        session, view = port.open("searchimages", preferences={**key, "safeSearch": True})
        assert "Search Pixabay" in said(view)
        view = port.search(session, "закат 🌅")
        assert titles(view, "Grid.Item") == ["♥ 1.2K  ⬇ 12  👁 4.5M"] and "safesearch=true" in seen[-1][3] and "per_page=50" in seen[-1][3]
        view = more(port, session)
        assert len(titles(view, "Grid.Item")) == 2 and not view["root"]["props"]["pagination"]["hasMore"]
        view = choose(port, session, view, "vector")
        assert "image_type=vector" in seen[-1][3]
        press(port, session, view, "Copy Image")
        assert sent(port, "clipboard.writeImage")
        view = press(port, session, view, "Show Image")
        shown = facts(view)
        assert (shown["Author"], shown["Size"], shown["Views"]) == ("Автор", "4000 × 3000", "4,560,000") and tags(view) == ["закат", "море"]
        press(port, session, view, "Download Image")
        assert saved(data) == ["закат - 1.jpg"] and len(sent(port, "shell.reveal")) == 1
        press(port, session, view, "Open in Browser")
        assert last(port) == "https://pixabay.com/x-1/"
        view = back(port, session, view)
        assert "Nothing found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "сбой", "1.2K")
        port.search(session, LONG)


def test_pixabay_videos(data):
    with extension("pixabay", data, pixabay) as (port, seen, down):
        session, view = port.open("searchvideos", preferences={"apikey": "key", "showinfinder": False, "resultsPerPage": "1"})
        view = choose(port, session, port.search(session, "sea"), "film")
        assert "video_type=film" in seen[-1][3] and "per_page=3" in seen[-1][3]
        assert items(view, "Grid.Item")[0]["content"] == "https://cdn.pixabay.com/small.jpg"
        view = press(port, session, view, "Show Video")
        assert facts(view)["Duration"] == "12 s" and not any("Large" in name for name in names(view))
        down[:] = [(500, "x")]
        press(port, session, view, "Download Medium (1920 × 1080)", error="HTTP 500")
        assert saved(data) == []
        down.clear()
        press(port, session, view, "Download Medium (1920 × 1080)")
        assert saved(data) == ["закат - 1 - medium.mp4"] and (data / "downloads" / saved(data)[0]).stat().st_size == 5000 and not sent(port, "shell.reveal")
        view = back(port, session, view)
        failures_recover(port, session, down, "сбой", "1.2K")


# ---- Jira Search (Self-Hosted) ----

JIRA = {"domain": "https://jira.example.com/base/", "token": "tok"}


def jira(host, path, query, headers):
    assert host == "jira.example.com", host
    if headers.get("authorization") != "Bearer tok":
        return 401, {}
    if path == "/base/rest/api/2/project":
        return 200, [{"key": f"P{n}", "name": f"Проект {n}"} for n in range(60)]
    if path == "/base/rest/agile/1.0/board":
        if query.get("name") == "nothing":
            return 200, {"values": [], "isLast": True}
        start = int(query["startAt"])
        return 200, {"isLast": start > 0, "values": [{"id": start + 7, "name": "Доска [A]", "type": "scrum", "location": {"projectName": "Проект"}}]}
    assert path == "/base/rest/api/2/search" and query["maxResults"] == "50"
    if "nothing" in query["jql"]:
        return 200, {"issues": [], "total": 0}
    if "BAD" in query["jql"]:
        return 400, {"errorMessages": ["The value 'BAD' does not exist for the field 'project'."]}
    start = int(query["startAt"])
    fields = {"summary": "Сбой <входа> 🔥", "issuetype": {"name": "Bug"}, "status": {"name": "In Progress", "statusCategory": {"key": "indeterminate"}}}
    return 200, {"total": 51, "issues": [{"key": f"DEV-{start + n}", "fields": fields} for n in range(50 if start == 0 else 1)]}


def test_jira_issues(data):
    def asked():
        return parse_qs(seen[-1][3])["jql"][0]

    with extension("jira-search-self-hosted", data, jira) as (port, seen, down):
        assert "Connect your Jira server" in said(port.open("issue")[1])
        assert "over https" in said(port.open("issue", preferences={**JIRA, "domain": "http://jira.example.com"})[1]) and not seen
        assert "access token" in said(port.open("issue", preferences={**JIRA, "token": "old"})[1])
        session, view = port.open("issue", preferences={**JIRA, "defaultIncludeProjects": "DEV"})
        assert asked() == 'project IN ("DEV") ORDER BY lastViewed DESC' and len(titles(view)) == 50
        row = items(view)[0]
        assert (row["title"], row["subtitle"], row["accessories"]) == ("Сбой <входа> 🔥", "DEV-0 · Bug", [{"text": "🔵 In Progress"}])
        assert len(titles(more(port, session))) == 51
        view = port.search(session, '@"My Project" !Open %bob вход')
        assert asked() == 'project IN ("My Project") AND status IN ("Open") AND assignee IN ("bob") AND text ~ "вход*" ORDER BY lastViewed DESC'
        port.search(session, "42")
        assert asked() == 'key IN ("DEV-42")'
        view = port.search(session, "dev-1")
        press(port, session, view, "Open in Browser")
        assert last(port) == "https://jira.example.com/base/browse/DEV-0"
        press(port, session, view, "Copy HTML Link")
        assert last(port) == '<a href="https://jira.example.com/base/browse/DEV-0">DEV-0: Сбой &lt;входа&gt; 🔥</a>'
        assert "Nothing found" in said(port.search(session, "nothing"))
        assert "does not exist for the field" in said(port.search(session, "@BAD"))
        view = failures_recover(port, session, down, "сбой", "Сбой")
        for reply, reason in [((302, "", {"Location": "https://login.example.com/"}), "another address"), ((404, "x"), "no Jira"), ((403, "x"), "HTTP 403")]:
            down[:] = [reply]
            view = press(port, session, view, "Refresh")
            assert reason in said(view), said(view)
        down.clear()
        assert titles(press(port, session, view, "Refresh"))
        port.search(session, LONG)
        _, view = port.open("open-issues", preferences={**JIRA, "defaultExcludeStatuses": "On Hold", "defaultIncludeAssignees": "x", "unsafeHTTPS": True})
        assert asked() == 'status NOT IN ("On Hold") AND assignee = currentUser() AND statusCategory != Done ORDER BY lastViewed DESC' and titles(view)


def test_jira_boards_and_projects(data):
    with extension("jira-search-self-hosted", data, jira) as (port, seen, down):
        session, view = port.open("board", preferences=JIRA)
        assert titles(view) == ["Доска [A]"] and items(view)[0]["subtitle"] == "Проект"
        view = more(port, session)
        assert len(titles(view)) == 2
        press(port, session, view, "Copy Markdown Link")
        assert last(port) == "[Доска \\[A\\]](https://jira.example.com/base/secure/RapidBoard.jspa?rapidView=7)"
        assert "Nothing found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "сбой", "Доска")
        session, view = port.open("project", preferences=JIRA)
        assert len(titles(view)) == 50 and len(titles(more(port, session))) == 60
        view = port.search(session, "проект 59")
        assert titles(view) == ["Проект 59"]
        press(port, session, view, "Copy URL")
        assert last(port) == "https://jira.example.com/base/browse/P59"
        assert len(seen) - len([s for s in seen if "board" in s[2]]) == 1  # one answer serves every search
        down[:] = [(500, "x")]
        view = press(port, session, view, "Refresh")
        assert "HTTP 500" in said(view)
        down.clear()
        assert titles(press(port, session, view, "Refresh")) == ["Проект 59"]


# ---- Random Email ----

def test_random_email(data):
    with extension("random-email", data) as (port, _, _down):
        _, reply = port.open("generate-copy")
        assert re.fullmatch(r"\d{13}@mailinator\.com", last(port)) and last(port) in reply["message"]
        port.open("generate-paste", preferences={"prefix": "me+", "domain": "@почта.рф"})
        assert port.calls[-1][0] == "host.clipboard.pasteText" and re.fullmatch(r"me\+\d{13}@почта\.рф", last(port))
        port.open("generate-copy", preferences={"domain": "a b"}, error="settings")
        port.effects["host.clipboard.write"] = {"ok": False}
        port.open("generate-copy", error="clipboard")
        port.effects["host.clipboard.write"] = True
        port.open("generate-copy")


if __name__ == "__main__":
    run(globals())
