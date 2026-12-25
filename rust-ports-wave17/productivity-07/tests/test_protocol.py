"""Protocol tests for the productivity-07 lane. Run through tools/verify.py."""
import base64
from contextlib import contextmanager
from email import message_from_bytes, policy
import http.client
import io
import json
import os
from pathlib import Path
import socket
import ssl
import struct
import sys
from threading import Thread
import time
from urllib.parse import parse_qs, quote
from xml.etree import ElementTree
import zipfile
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
import harness  # noqa: E402
from harness import items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
WINDOWS = os.name == "nt"
SHOW = "Show in Explorer" if WINDOWS else "Show in Finder"


# ---------------------------------------------------------------- Helpers

def png(width=2, height=2, color=(200, 30, 30)):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + bytes(color) * width) * height
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


class Desk:
    """The app's side: remembers what was copied, opened and asked."""

    def __init__(self, **changes):
        self.pictures, self.confirm = [], True
        self.effects = {
            "host.shell.open": True, "host.shell.reveal": True, "host.shell.openWithApp": True, "host.clipboard.write": True,
            "host.clipboard.pasteText": True, "host.clipboard.writeImage": self.picture, "host.settings.open": True,
            "host.window.visibility": True, "host.window.launchCommand": True, "host.selection.read": [], "host.apps.list": [],
            "host.dialog.confirm": lambda _: {"response": 1 if self.confirm else 0},
        }
        self.effects.update({f"host.{name.replace('_', '.')}": value for name, value in changes.items()})

    def picture(self, params):
        self.pictures.append(Path(params["path"]).read_bytes())
        return True


def action(view, title, item=None):
    """An action as a person sees it: its title and the row it belongs to. It has to be in `view`."""
    harness.action(view, title, item)
    return title, item and item["id"]


class Screens(harness.Port):
    """Every new drawing brings new action ids, so an action is looked up on the screen that is open now."""

    def __init__(self, *args):
        super().__init__(*args)
        self.now = {}

    def request(self, method, *, error=None, **params):
        reply = super().request(method, error=error, **params)
        session = params.get("sessionId")
        if error and method == "session.call":
            # The harness keeps the screen of a failure to itself; an unknown action draws it again.
            self.now[session] = super().request(method, sessionId=session, operation="extension:invoke-action", payload={"actionId": "none"})
        elif isinstance(reply, dict):
            bad = [e for e in reply.get("effects") or [] if e.get("style") == "failure"]
            assert not bad, f"a failure that no test asked for: {bad}"
            if "root" in reply:
                self.now[session] = reply
        return reply

    def act(self, session, what, **values):
        if isinstance(what, tuple):
            title, row = what
            view = self.now[session]
            item = next(n["props"] for n in nodes(view["root"]) if n["props"].get("id") == row) if row else None
            what = harness.action(view, title, item)
        return super().act(session, what, **values)


def start(slug, folder, desk=None, origin=None, env=None):
    downloads = folder / "Downloads"
    downloads.mkdir(exist_ok=True)
    return Screens(BINS, LANE, slug, folder / "data", (desk or Desk()).effects, origin, {"TEZBAR_W17_DOWNLOADS": str(downloads), **(env or {})})


def called(port, method):
    return [params for name, params in port.calls if name == f"host.{method}"]


def opened(port):
    return [params["target"] for params in called(port, "shell.open")]


def copied(port):
    return called(port, "clipboard.write")[-1]["text"]


def said(reply):
    return " | ".join(f"{e.get('title') or ''}: {e.get('message') or ''}" for e in reply.get("effects") or [])


def markdown(view):
    return view["root"]["props"].get("markdown") or ""


def problem(view):
    """The title of a screen that says what is wrong."""
    for node in nodes(view["root"]):
        if node["type"].endswith("EmptyView"):
            return node["props"]["title"]
    first = markdown(view).split("\n", 1)[0]
    assert first.startswith("# "), view["root"]
    return first[2:].replace("\\", "")


def facts(view):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("Metadata.Label")}


def tags(view):
    return [n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("TagList.Item")]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")}


def typed(view, **changes):
    """What the app sends for a form in which only `changes` were typed."""
    return {**{name: props.get("value", props.get("defaultValue")) for name, props in fields(view).items()}, **changes}


def names(view):
    return [a["title"] for a in view["actions"]]


def back(port, session):
    return port.act(session, port.now[session]["root"]["props"]["backActionId"])


# ---------------------------------------------------------------- Remove Background

def test_remove_background(folder):
    source = folder / "Кот.png"
    source.write_bytes(png(4, 4))
    state, strangers = {"status": 401, "polls": 0}, []

    def routes(method, host, path, query, headers, body):
        if host == "replicate.delivery":
            strangers.append({name.lower() for name in headers})
            return 200, png(6, 6), {"Content-Type": "image/png"}
        assert host == "api.replicate.com" and headers["authorization"] == "Bearer r8-secret"
        if method == "POST":
            assert path == "/v1/models/bria/remove-background/predictions"
            image = json.loads(body)["input"]["image"]
            assert base64.b64decode(image.removeprefix("data:image/png;base64,")) == source.read_bytes()
            if state["status"] != 200:
                return state["status"], {"detail": "r8-secret is wrong"}
            return 201, {"status": "starting", "urls": {"get": "https://api.replicate.com/v1/predictions/p1"}}
        assert path == "/v1/predictions/p1"
        state["polls"] += 1
        done = state["polls"] > 1
        return 200, {"status": "succeeded" if done else "processing", "output": "https://replicate.delivery/x/out.png" if done else None, "urls": {"get": "https://api.replicate.com/v1/predictions/p1"}}

    desk = Desk()
    with web(routes) as (origin, seen), start("remove-background---replicate-api", folder, desk, origin) as port:
        _, view = port.open("remove-background")
        assert problem(view) == "API Token Needed" and "Open Settings" in names(view) and not seen
        session, view = port.open("remove-background", preferences={"replicateApiToken": "r8-secret"})
        form = action(view, "Process Image")
        port.act(session, form, error="Check the Form", file=[])
        view = port.act(session, form, error="Check the Form", file=[str(folder / "x.gif")])
        view = port.act(session, form, file=[str(source)])
        assert problem(view) == "Invalid API Token" and "r8-secret" not in json.dumps(view)
        assert len([call for call in seen if call[0] == "POST"]) == 1
        port.act(session, action(view, "Open Settings"))
        assert called(port, "settings.open")
        state["status"] = 500
        view = port.act(session, action(view, "Refresh"))
        assert problem(view) == "Service Trouble"
        assert len([call for call in seen if call[0] == "POST"]) == 2, "a paid call was repeated"
        state["status"] = 200
        view = port.act(session, action(view, "Refresh"))
        assert titles(view, "Grid.Item") == ["Processed", "Original"]
        assert all(p["content"]["source"].startswith("data:image/") for p in items(view, "Grid.Item"))
        assert "r8-secret" not in json.dumps(view)
        port.act(session, action(view, "Copy Processed Image"))
        assert desk.pictures[0].startswith(b"\x89PNG")
        port.act(session, action(view, "Copy Processed Image URL"))
        assert copied(port) == "https://replicate.delivery/x/out.png"
        port.act(session, action(view, "Paste Processed Image URL"))
        assert called(port, "clipboard.pasteText") == [{"text": "https://replicate.delivery/x/out.png"}]
        port.act(session, action(view, "Open Processed Image in Browser"))
        assert opened(port) == ["https://replicate.delivery/x/out.png"]
        assert len([call for call in seen if call[0] == "POST"]) == 3
        assert strangers and not any("authorization" in names for names in strangers), "the token went to another host"

        # A selected picture is processed at once.
        desk.effects["host.selection.read"] = [str(source)]
        _, view = port.open("remove-background", preferences={"replicateApiToken": "r8-secret"})
        assert titles(view, "Grid.Item") == ["Processed", "Original"]


# ---------------------------------------------------------------- Photoroom

def test_photoroom(folder):
    pictures = folder / "in"
    pictures.mkdir()
    for name in ("Фото.png", "two.png"):
        (pictures / name).write_bytes(png())
    (pictures / "notes.txt").write_text("x")
    state = {"bad": True}

    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("POST", "image-api.photoroom.com", "/v2/edit")
        assert headers["x-api-key"] == "pk-secret"
        if state["bad"]:
            return 403, {"error": {"message": "No credits left"}}
        assert b'name="outputSize"\r\n\r\n800x600' in body and b'name="background.color"\r\n\r\nffffff' in body and b'name="removeBackground"\r\n\r\ntrue' in body
        return 200, png(8, 6), {"Content-Type": "image/png"}

    with web(routes) as (origin, seen), start("photoroom-image-editing", folder, origin=origin) as port:
        _, view = port.open("index")
        assert problem(view) == "API Key Needed" and "Open Settings" in names(view)
        session, view = port.open("index", preferences={"photoroomApiKey": "pk-secret"})
        edit = action(view, "Edit Images")
        view = port.act(session, edit, error="Check the Form", **typed(view, imagePaths=[], widthxHeight="big"))
        assert not seen
        _, view = session, port.act(session, "none")
        assert {"imagePaths", "widthxHeight"} == {name for name, props in fields(view).items() if props.get("error")}
        form = typed(view, imagePaths=[str(pictures)], widthxHeight="800x600", backgroundColor="#ffffff")
        view = port.act(session, action(view, "Edit Images"), **form)
        assert problem(view) == "Failed to Edit 2 Images" and "No credits left" in markdown(view)
        assert "pk-secret" not in json.dumps(view) and len(seen) == 2 and not opened(port)
        view = port.act(session, action(view, "Back to the Form"))
        assert fields(view)["widthxHeight"]["defaultValue"] == "800x600"
        state["bad"] = False
        reply = port.act(session, action(view, "Edit Images"), **form)
        assert "Saved 2 images" in said(reply) and len(seen) == 4
        saved = sorted(path.name for path in (folder / "Downloads").iterdir())
        assert len(saved) == 2 and saved[0].startswith("two_") and saved[1].startswith("Фото_") and saved[1].endswith(".png"), saved
        assert opened(port) == [str(folder / "Downloads")]
        port.act(session, action(reply, "Open API Playground"))
        assert opened(port)[-1].startswith("https://app.photoroom.com/")


# ---------------------------------------------------------------- qrcp

def ask(address, method="GET", path="/", body=None, **headers):
    connection = http.client.HTTPConnection(address, timeout=10)
    try:
        connection.request(method, path, body, {name.replace("_", "-"): value for name, value in headers.items()})
        reply = connection.getresponse()
        return reply.status, reply.read(), dict(reply.getheaders())
    finally:
        connection.close()


def is_gone(address):
    for _ in range(50):
        try:
            ask(address)
        except OSError:
            return True
        time.sleep(0.1)
    return False


def test_qrcp_receives_only_while_open(folder):
    inbox = folder / "inbox"
    with start("qrcp", folder) as port:
        session, view = port.open("receive", preferences={"downloadDirectory": str(inbox)})
        url = facts(view)["Server URL"]
        address = url.removeprefix("http://").rstrip("/")
        assert address.startswith("127.0.0.1:") and facts(view)["Status"] == "Ready to receive files"
        assert "data:image/png;base64," in markdown(view)
        port.act(session, action(view, "Copy Server URL"))
        port.act(session, action(view, "Open Server URL"))
        assert copied(port) == url and opened(port) == [url]
        status, page, _ = ask(address)
        assert status == 200 and b"x-filename" in page
        # Nothing on this computer is handed out, and other websites stay outside.
        assert ask(address, path="/file/0")[0] == 404 and ask(address, path="/../../etc/passwd")[0] == 404
        assert ask(address, "POST", body=b"x", x_filename="a.txt", Origin="http://evil.example")[0] == 403
        assert ask(address, Host="evil.example")[0] == 403
        assert ask(address, "POST", body=b"x")[0] == 400
        assert ask(address, "POST", body="Привет".encode(), x_filename=quote("../Фото 1.txt"), Origin=f"http://{address}")[0] == 200
        files = list(inbox.iterdir())
        assert len(files) == 1 and files[0].name.endswith("_Фото 1.txt") and files[0].read_text(encoding="utf-8") == "Привет"
        for _ in range(60):
            view = port.refresh(session)
            if "File received" in said(view):
                break
            time.sleep(0.1)
        assert "File received" in said(view) and facts(view)["Status"] == "Received: Фото 1.txt" and tags(view) == ["127.0.0.1"]
        assert opened(port)[-1] == str(inbox) and port.events
        assert "effects" not in port.refresh(session) or not said(port.refresh(session)), "the news came twice"
        port.dispose(session)
        assert is_gone(address)


def test_qrcp_sends_only_the_chosen_files(folder):
    chosen, other = folder / "Отчёт & co.txt", folder / "other.txt"
    chosen.write_bytes(b"0123456789" * 50_000)
    other.write_text("private")
    desk = Desk()
    with start("qrcp", folder, desk) as port:
        session, view = port.open("send")
        assert problem(view) == "No Files Selected"
        desk.effects["host.selection.read"] = [str(chosen)]
        view = port.act(session, action(view, "Refresh"))
        assert tags(view) == [chosen.name] and facts(view)["Status"] == "Ready to send files"
        address = facts(view)["Server URL"].removeprefix("http://").rstrip("/")
        status, page, _ = ask(address)
        assert status == 200 and "Отчёт &amp; co.txt" in page.decode() and "other.txt" not in page.decode()
        assert ask(address, path="/file/1")[0] == 404 and ask(address, path="/other.txt")[0] == 404
        assert ask(address, "POST", body=b"x", x_filename="a.txt")[0] == 404
        status, body, headers = ask(address, path="/file/0")
        assert status == 200 and body == chosen.read_bytes() and "attachment" in headers["content-disposition"]
        view = port.refresh(session)
        assert facts(view)["Status"] == "Files downloaded!" and "Files sent" in said(view)
        port.dispose(session)
        assert is_gone(address)


# ---------------------------------------------------------------- Know Your Meme

MEME = """<html><body><article class='entry'>
<header class='rel'><a href="https://i.kym-cdn.com/entries/icons/original/1/cat.jpg" class="photo"><img alt="A cat"></a>
<section class='info'><h1>Grumpy Cat</h1><aside class='stats'><dl><dd class='views'><a>14,770,221</a></dd></dl></aside></section></header>
<aside><dl><dt>Type:</dt><dd><a>Animal</a></dd><dt>Year</dt><dd><a>2012</a></dd><dt>Origin</dt><dd>Reddit</dd></dl>
<dl id='entry_tags'><dt>Tags</dt><dd><a>кот</a></dd><dt>Additional References</dt><dd><a href="https://imgflip.com/meme/Grumpy">Meme Generator</a></dd></dl></aside>
<section class='bodycopy'><h2>About</h2><p>A <b>cat</b> that looks unhappy.</p>
<center><img data-src="https://i.kym-cdn.com/photos/1.jpg" title="One"></center>
<center><img class="nsfw-img" data-nsfw-src="aHR0cHM6Ly9pLmt5bS1jZG4uY29tL3Bob3Rvcy8yLmpwZw=="></center>
<h2>Search Interest</h2><iframe class="google-trends-iframe" data-src="https://trends.google.com/trends/embed/x?q=cat"></iframe></section>
</article></body></html>"""


def test_know_your_meme(folder):
    state = {"status": 503, "entry": 404}

    def routes(method, host, path, query, headers, body):
        if host == "i.kym-cdn.com":
            return 200, png(4, 3), {"Content-Type": "image/png"}
        assert host == "knowyourmeme.com"
        if path == "/memes/grumpy-cat":
            return (200, MEME, {"Content-Type": "text/html; charset=utf-8"}) if state["entry"] == 200 else (state["entry"], "<html>none</html>")
        assert path == "/search"
        if state["status"] != 200:
            return state["status"], "<html>busy</html>"
        if parse_qs(query)["q"] == ["nothing"]:
            return 200, {"groups": []}
        return 200, {"groups": [{"items": [
            {"title": "Grumpy Cat", "link": "/memes/grumpy-cat", "image_newsfeed": "https://i.kym-cdn.com/s/1.jpg", "views_count": 14770221, "year": 2012, "summary": "An unhappy *cat*", "offset": 0},
            {"title": "Чужое", "link": "https://evil.example/", "offset": 1}]}]}

    saved = folder / "saved"
    saved.mkdir()
    desk = Desk()
    with web(routes) as (origin, seen), start("knowyourmeme", folder, desk, origin) as port:
        session, view = port.open("search", preferences={"downloadPath": str(saved)})
        assert problem(view) == "Start Searching" and not seen
        view = port.search(session, "cat")
        assert problem(view) == "Service Trouble" and view["root"]["type"] == "Grid"
        state["status"] = 200
        view = port.act(session, action(view, "Refresh"))
        assert titles(view, "Grid.Item") == ["Grumpy Cat"]
        view = port.act(session, action(view, "Toggle Layout"))
        assert titles(view) == ["Grumpy Cat"] and facts(view)["Views"] == "14,770,221"
        port.act(session, action(view, "Copy URL"))
        assert copied(port) == "https://knowyourmeme.com/memes/grumpy-cat"

        view = port.act(session, action(view, "Show Details"))
        assert problem(view) == "Not Found"
        state["entry"] = 200
        view = port.act(session, action(view, "Refresh"))
        text = markdown(view)
        assert "## About" in text and "photos/1.jpg" in text and "photos/2.jpg" not in text and "not be safe for work" in text
        assert facts(view)["Year"] == "2012" and tags(view) == ["Animal", "кот"]
        port.act(session, action(view, "Copy Thumbnail"))
        assert desk.pictures[0].startswith(b"\x89PNG")
        reply = port.act(session, action(view, "Download Thumbnail"))
        assert "Image Downloaded" in said(reply) and (saved / "cat.png").is_file()
        assert called(port, "shell.reveal") == [{"path": str(saved / "cat.png")}]
        for title in ("Open Google Trends", "Open Imgflip Meme Generator", "Open in Browser"):
            port.act(session, action(view, title))
        assert opened(port) == ["https://trends.google.com/trends/embed/x?q=cat", "https://imgflip.com/memegenerator/Grumpy", "https://knowyourmeme.com/memes/grumpy-cat"]
        images = port.act(session, action(view, "Get Images"))
        assert titles(images, "Grid.Item") == ["Image 1 (1)", "Image 2 (may be NSFW)"] and "photos/2.jpg" not in json.dumps(images["root"])
        first = items(images, "Grid.Item")[0]
        port.act(session, action(images, "Download Image", first))
        port.act(session, action(images, "Copy Image", first))
        assert (saved / "1.png").is_file() and len(desk.pictures) == 2
        view = back(port, session)
        view = port.act(session, action(view, "Browse Tags"))
        port.act(session, action(view, "Open in Browser"))
        assert titles(view) == ["кот"] and "q=tags" in opened(port)[-1]

        # The layout is kept.
        session, view = port.open("search", preferences={"downloadPath": str(saved)})
        assert view["root"]["type"] == "List" and problem(port.search(session, "nothing")) == "No Memes Found"


# ---------------------------------------------------------------- emojis.com

def test_emojis(folder):
    state = {"status": 502}
    asked = []

    def routes(method, host, path, query, headers, body):
        if host == "attic.example":
            return 200, png(5, 5), {"Content-Type": "image/png"}
        assert (method, host, path) == ("POST", "api.emojis.com", "/api/graphql")
        variables = json.loads(body)["variables"]
        asked.append(variables)
        if state["status"] != 200:
            return state["status"], "busy"
        if variables["query"] == "none":
            return 200, {"data": {"searchEmojis": {"nodes": [], "pageInfo": {"hasNextPage": False}}}}
        slug = "b" if variables.get("after") else "a"
        return 200, {"data": {"searchEmojis": {"nodes": [{"slug": slug, "prompt": f"кот {slug}", "blob": {"url": f"https://attic.example/{slug}.png"}}], "pageInfo": {"endCursor": "c1", "hasNextPage": slug == "a"}}}}

    desk = Desk()
    with web(routes) as (origin, _), start("emojis-com", folder, desk, origin) as port:
        session, view = port.open("search-emojis")
        assert problem(view) == "Service Trouble"
        state["status"] = 200
        view = port.act(session, action(view, "Refresh"))
        assert titles(view, "Grid.Item") == ["кот a"] and view["root"]["props"]["columns"] == 8
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view, "Grid.Item") == ["кот a", "кот b"] and asked[-1]["after"] == "c1" and not view["root"]["props"]["__hasMore"]
        second = items(view, "Grid.Item")[1]
        reply = port.act(session, action(view, "Copy Image", second))
        assert "Copied image to clipboard" in said(reply) and desk.pictures[0].startswith(b"\x89PNG")
        assert called(port, "window.visibility") == [{"visible": False}]
        port.act(session, action(view, "Copy Image URL", second))
        port.act(session, action(view, "Open in Browser", second))
        assert copied(port) == "https://attic.example/b.png" and opened(port) == ["https://emojis.com/emoji/b"]
        view = port.search(session, "none")
        assert problem(view) == "No Emojis Found" and asked[-1]["query"] == "none" and "after" not in asked[-1]


# ---------------------------------------------------------------- Key Value

def test_key_value_index(folder):
    pairs = folder / "pairs.json"
    with start("key-value", folder) as port:
        _, view = port.open("index")
        assert problem(view) == "Choose a File" and "Open Settings" in names(view)
        pairs.write_text("[1]")
        session, view = port.open("index", preferences={"jsonFilePath": str(pairs)})
        assert problem(view) == "Not a Key Value File"
        pairs.write_text(json.dumps({"Кот": "cat", "answer": 42}), encoding="utf-8")
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Кот", "answer", "cat", "42"] and titles(view, "List.Section") == ["Key -> Value", "Value -> Key"]
        port.act(session, action(view, "Copy Value"))
        assert copied(port) == "cat"
        port.act(session, action(view, "Copy Key"))
        assert copied(port) == "Кот"
        assert titles(port.search(session, "кот")) == ["Кот"]
        assert problem(port.search(session, "zzz")) == "Nothing Found"


def test_key_value_reload(folder):
    state = {"reply": (404, "none")}

    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("GET", "data.example", "/list.json")
        return state["reply"]

    preferences = {"jsonURLPath": "https://data.example/list.json", "jsonKeyForKey": "id", "jsonKeyForValue": "name"}
    target = folder / "Downloads" / "raycast_key_value.json"
    with web(routes) as (origin, _), start("key-value", folder, origin=origin) as port:
        _, view = port.open("reload-url-no-view")
        assert problem(view) == "Enter the Address"
        session, view = port.open("reload-url-no-view", preferences=preferences)
        assert problem(view) == "Not Found" and not target.exists()
        for reply, title in [((200, "<html>"), "Unreadable Answer"), ((200, {}), "Not a List"), ((200, [{"id": 1}]), "Nothing Found")]:
            state["reply"] = reply
            view = port.act(session, action(view, "Refresh"))
            assert problem(view) == title and not target.exists()
        state["reply"] = 200, [{"id": "a", "name": "Кот"}, {"id": 7, "name": "b"}, 5]
        view = port.act(session, action(view, "Refresh"))
        assert problem(view) == "Pairs Loaded" and json.loads(target.read_text(encoding="utf-8")) == {"a": "Кот", "7": "b"}
        port.act(session, action(view, SHOW))
        assert called(port, "shell.reveal") == [{"path": str(target)}]
        assert titles(port.open("index")[1])[:2] == ["a", "7"]


# ---------------------------------------------------------------- Repo Launcher

def test_repo_launcher(folder):
    code = folder / "Код"
    for name in ("alpha", "Бета"):
        (code / name).mkdir(parents=True)
    (code / "alpha" / ".git").mkdir()
    (code / "alpha" / ".git" / "config").write_text('[remote "origin"]\n\turl = https://user:hunter2@github.com/a/alpha.git\n')
    (code / "file.txt").write_text("x")
    apps = [{"name": "Zed", "path": "/apps/Zed", "bundleId": "dev.zed.Zed"}, {"name": "Editor", "path": "/apps/Editor"}]
    desk = Desk(apps_list=apps)
    with start("repo-launcher", folder, desk) as port:
        session, view = port.open("index")
        assert problem(view) == "No Projects Found"
        settings, view = port.open("settings")
        view = port.act(settings, action(view, "New Containing Directory"))
        port.act(settings, action(view, "Submit"), error="Check the Form", dir=[str(folder / "none")])
        view = port.act(settings, action(view, "Submit"), dir=[str(code)])
        assert "Directory Added" in said(view) and str(code) in titles(view)

        def add(title, command=None, app=None):
            view = port.act(settings, action(port.now[settings], "New Launch Command"))
            if app:
                view = port.act(settings, fields(view)["app"]["actionId"], value=app)
            values = typed(view, **({"title": title, "command": command} if command else {}))
            return port.act(settings, action(view, "Save Launch Command"), **values), values

        _, values = add("Zed", app="bundleId:dev.zed.Zed")
        assert (values["title"], values["command"]) == ("Zed", "bundleId:dev.zed.Zed")
        add("Editor", app="appPath:/apps/Editor")
        add("Note", command="echo done > made.txt")
        view, _ = add("Broken", command="exit 3")
        assert titles(view)[-5:] == ["Zed", "Editor", "Note", "Broken", "New Launch Command"]
        view = port.act(settings, action(view, "Move to Top", items(view)[-2]))
        assert titles(view)[-5:-1] == ["Broken", "Zed", "Editor", "Note"]
        view = port.act(settings, action(view, "Edit Note"))
        view = port.act(settings, action(view, "Save Launch Command"), **typed(view, title="Memo"))
        assert "Memo" in titles(view)

        view = port.act(session, action(port.now[session], "Refresh"))
        assert titles(view) == ["alpha", "Бета"] and "hunter2" not in json.dumps(view)
        alpha = items(view)[0]
        port.act(session, action(view, "Open with Zed", alpha))
        port.act(session, action(view, "Open with Editor", alpha))
        assert called(port, "shell.openWithApp") == [{"path": str(code / "alpha"), "appPath": path} for path in ("/apps/Zed", "/apps/Editor")]
        reply = port.act(session, action(view, "Open with Memo", alpha))
        assert "Opened with Memo" in said(reply) and (code / "alpha" / "made.txt").read_text().strip() == "done"
        port.act(session, action(view, "Open with Broken", alpha), error="Broken Failed")
        for title in ("Repo Site", "Issues", "Pull Requests", "Commits", "Actions", "Compare Branches"):
            port.act(session, action(view, title, alpha))
        site = "https://github.com/a/alpha"
        assert opened(port) == [site + tail for tail in ("", "/issues", "/pulls", "/commits", "/actions", "/compare")]
        port.act(session, action(view, SHOW, alpha))
        port.act(session, action(view, "Copy Path to Clipboard", alpha))
        assert called(port, "shell.reveal")[-1]["path"] == copied(port) == str(code / "alpha")
        chooser = port.act(session, action(view, "Open With", alpha))
        assert titles(chooser) == ["Editor", "Zed"] and titles(port.search(session, "zed")) == ["Zed"]
        assert titles(port.search(port.open("index")[0], "бет")) == ["Бета"]

        # A program that is gone is named, and nothing is opened instead.
        desk.effects["host.apps.list"] = []
        session, view = port.open("index")
        before = len(called(port, "shell.openWithApp"))
        port.act(session, action(view, "Open with Zed"), error="Application Not Found")
        assert len(called(port, "shell.openWithApp")) == before

        settings, view = port.open("settings")
        desk.confirm = False
        port.act(settings, action(view, "Remove Zed"))
        assert "Zed" in titles(port.open("settings")[1])
        desk.confirm = True
        view = port.act(settings, action(view, "Remove Zed"))
        assert "Zed" not in titles(view)
        assert str(code) not in titles(port.act(settings, action(view, "Remove Directory"))) and code.is_dir()


# ---------------------------------------------------------------- Jotoba

def test_jotoba(folder):
    state = {"words": 429, "sentences": 500}
    word = {"reading": {"kanji": "猫", "kana": "ねこ"}, "common": True, "senses": [{"language": "English", "glosses": ["cat"], "pos": [{"Noun": "Normal"}]}], "pitch": [{"part": "ね", "high": True}, {"part": "こ", "high": False}]}
    kanji = {"literal": "猫", "onyomi": ["ビョウ"], "kunyomi": ["ねこ"], "stroke_count": 11, "jlpt": 1, "grade": 8}

    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("POST", "jotoba.de")
        sent = json.loads(body)
        assert sent["language"] == "English"
        if path == "/api/search/sentences":
            return state["sentences"], {"sentences": [{"content": "猫がいる。", "translation": "There is a cat."}]}
        assert path == "/api/search/words"
        if state["words"] != 200:
            return state["words"], {}, {"Retry-After": "30"}
        return 200, {"words": [word], "kanji": [kanji]} if sent["query"] == "猫" else {"words": [], "kanji": []}

    with web(routes) as (origin, seen), start("jotoba", folder, origin=origin) as port:
        assert problem(port.open("index")[1]) == "Search Jotoba" and not seen
        session, view = port.open("index", arguments={"term": "猫"})
        assert problem(view) == "Too Many Requests" and len(seen) == 1
        state["words"] = 200
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["猫", "猫"] and titles(view, "List.Section") == ["Words – 1", "Kanji – 1"]
        details = port.act(session, action(view, "View Details"))
        assert "猫【ねこ】" in markdown(details) and "- cat" in markdown(details) and "could not be loaded" in markdown(details)
        state["sentences"] = 200
        details = port.act(session, action(details, "Refresh"))
        assert "There is a cat" in markdown(details) and "could not be loaded" not in markdown(details)
        port.act(session, action(details, "Open Search Results on Jotoba.de"))
        assert opened(port) == ["https://jotoba.de/search/%E7%8C%AB"]
        view = back(port, session)
        more = port.act(session, action(view, "See More"))
        assert "11 strokes" in markdown(more) and "ビョウ" in markdown(more)
        back(port, session)
        assert problem(port.search(session, "qqq")) == "Nothing Found"


# ---------------------------------------------------------------- Johnny.Decimal

def test_johnny_decimal(folder):
    root = folder / "JD"
    for path in ("10-19 Дом/11 Bills/11.01 Power", "10-19 Дом/11 Bills/11.10 Gas", "10-19 Дом/11 Bills/11.2 Water", "20-29 Work"):
        (root / path).mkdir(parents=True)
    label = "Open in Explorer" if WINDOWS else "Open in Finder"
    with start("johnny-decimal", folder) as port:
        for command, expected in [("search-areas", ["10-19 Дом", "20-29 Work"]), ("search-categories", ["11 Bills"]), ("search-ids", ["11.01 Power", "11.2 Water", "11.10 Gas"])]:
            _, view = port.open(command)
            assert problem(view) == "Choose Your Folder" and "Open Settings" in names(view)
            session, view = port.open(command, preferences={"rootFolder": str(root)})
            assert titles(view) == expected
            port.act(session, action(view, label, items(view)[-1]))
            assert Path(opened(port)[-1]).name == expected[-1]
        assert titles(port.search(session, "GAS")) == ["11.10 Gas"]
        assert problem(port.search(session, "none")) == "No Folders"
        (root / "10-19 Дом/11 Bills/11.10 Gas").rmdir()
        view = port.search(session, "gas")
        port.act(session, action(view, label), error="Folder Not Found")
        assert problem(port.open("search-ids", preferences={"rootFolder": str(folder / "gone")})[1]) == "Folder Not Found"

        port.open("rebuild-index", error="Choose Your Folder")
        _, reply = port.open("rebuild-index", preferences={"rootFolder": str(root)})
        assert reply["mode"] == "no-view" and "Index saved to" in json.dumps(reply)
        assert (root / "index.md").read_text(encoding="utf-8") == "10-19 Дом\n  11 Bills\n    11.01 Power\n    11.2 Water\n20-29 Work\n"
        port.open("rebuild-index", preferences={"rootFolder": str(root), "indexFilePath": str(folder / "own.md")})
        assert (folder / "own.md").is_file()
        port.open("rebuild-index", preferences={"rootFolder": str(folder / "gone"), "indexFilePath": str(folder / "own.md")}, error="Folder Not Found")
        assert "11 Bills" in (folder / "own.md").read_text(encoding="utf-8"), "a failed run emptied the index"


# ---------------------------------------------------------------- Scratchpad

def test_scratchpad(folder):
    target = folder / "Черновики"
    target.mkdir()
    desk = Desk()
    with start("scratchpad", folder, desk) as port:
        session, view = port.open("index")
        assert problem(view) == "No Editor Found"
        desk.effects["host.apps.list"] = [{"name": "Notepad", "path": "/apps/Notepad"}, {"name": "Zed", "path": "/apps/Zed"}, {"name": "Calculator", "path": "/apps/Calc"}]
        view = port.act(session, action(view, "Refresh"))
        create = action(view, "Create Scratchpad File")
        form = typed(view)
        assert (form["fileType"], form["fileNamePrefix"], form["folders"], form["applicationBundleId"]) == (".sql", "scratch_", [str(folder / "Downloads")], "/apps/Zed")
        port.act(session, create, error="Check the Form", **{**form, "folders": [str(folder / "none")], "fileNamePrefix": "../x"})
        assert not called(port, "shell.openWithApp")
        view = port.act(session, "none")
        assert {name for name, props in fields(view).items() if props.get("error")} == {"folders", "fileNamePrefix"}
        values = {"fileType": ".md", "folders": [str(target)], "fileNamePrefix": "идея_", "applicationBundleId": "/apps/Notepad"}
        reply = port.act(session, action(view, "Create Scratchpad File"), **values)
        made = list(target.iterdir())
        assert "File Created" in said(reply) and len(made) == 1 and made[0].name.startswith("идея_") and made[0].suffix == ".md" and not made[0].read_bytes()
        assert called(port, "shell.openWithApp") == [{"path": str(made[0]), "appPath": "/apps/Notepad"}]
        desk.effects["host.shell.openWithApp"] = False
        port.act(session, action(reply, "Create Scratchpad File"), error="File Created, Not Opened", **values)
        assert len(list(target.iterdir())) == 2
        # The last choice comes back.
        form = typed(port.open("index")[1])
        assert form["applicationBundleId"] == "/apps/Notepad" and form["folders"] == [str(target)]


# ---------------------------------------------------------------- Send to Kindle

KINDLE, SENDER, PASSWORD = "reader@kindle.example", "sender@mail.example", "pass-Слово-7"

# Made for these tests only, for 127.0.0.1. Nothing but a test build with the variable below trusts it.
CERTIFICATE = (
    "MIIBPDCB46ADAgECAgQBAgMEMAoGCCqGSM49BAMCMBsxGTAXBgNVBAMTEHRlemJhciB0ZXN0IG9ubHkwIBcNMjAwMTAxMDAwMDAwWhgPMjEyMDAxMDEwMDAwMDBaMBsxGTAX"
    "BgNVBAMTEHRlemJhciB0ZXN0IG9ubHkwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQsqKUXyR+dXjyF/+B2sKz8abi+8iO6CZPlq+amJ/FUiJP8upyDtlOFIvZ0SHMKDz30"
    "C3SlHk09A5LT+DfvaDLmoxMwETAPBgNVHREECDAGhwR/AAABMAoGCCqGSM49BAMCA0gAMEUCIHnhtynhQqPOg4s+2w1jHQAjT0E+ObxxhbVFZ6QEpNhXAiEArskl5siwW+iC"
    "YgScGa7bb4V/2etcPLuhejRWSywskbo=")
CERTIFICATE_KEY = (
    "MIGiAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBHkwdwIBAQQgWSxKlGI8oUqp7HCG89x5ioWammEHL4MzyPeR+mlz1OugCgYIKoZIzj0DAQehRANCAAQsqKUXyR+dXjyF/+B2"
    "sKz8abi+8iO6CZPlq+amJ/FUiJP8upyDtlOFIvZ0SHMKDz30C3SlHk09A5LT+DfvaDLmoA0wCwYDVR0PMQQDAgCA")


class MailServer:
    """A mail server on this computer. `mails` holds the envelope and the text of every mail."""

    def __init__(self, folder, security="none", auth="LOGIN PLAIN"):
        self.security, self.auth = security, auth
        self.refuse, self.drop, self.commands, self.mails, self.logins = "", False, [], [], []
        if security != "none":
            pem = folder / "server.pem"
            lines = "\n".join(CERTIFICATE_KEY[at:at + 64] for at in range(0, len(CERTIFICATE_KEY), 64))
            pem.write_text(f"-----BEGIN PRIVATE KEY-----\n{lines}\n-----END PRIVATE KEY-----\n{ssl.DER_cert_to_PEM_cert(base64.b64decode(CERTIFICATE))}")
            self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            self.tls.load_cert_chain(pem)

    def __enter__(self):
        self.socket = socket.create_server(("127.0.0.1", 0))
        self.port = self.socket.getsockname()[1]
        Thread(target=self.accept, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.socket.close()

    def accept(self):
        while True:
            try:
                connection, _ = self.socket.accept()
            except OSError:
                return
            Thread(target=self.quietly, args=[connection], daemon=True).start()

    def quietly(self, connection):
        try:
            connection.settimeout(20)
            self.talk(connection)
        except OSError:
            pass
        finally:
            connection.close()

    def talk(self, connection):
        if self.security == "ssl":
            connection = self.tls.wrap_socket(connection, server_side=True)
        lines = connection.makefile("rb")

        def answer(text):
            connection.sendall(text.encode() + b"\r\n")

        answer("220 test server")
        encrypted, mail = self.security != "starttls", {}
        while line := lines.readline():
            line = line.decode().strip()
            command = line.split(" ")[0].upper()
            self.commands.append(line)
            if command == "EHLO":
                offers = ["test"] + ([] if encrypted else ["STARTTLS"]) + [f"AUTH {self.auth}", "8BITMIME"]
                for offer in offers[:-1]:
                    answer(f"250-{offer}")
                answer(f"250 {offers[-1]}")
            elif command == "STARTTLS":
                answer("220 go on")
                connection = self.tls.wrap_socket(connection, server_side=True)
                lines, encrypted = connection.makefile("rb"), True
            elif command == "AUTH":
                if line.startswith("AUTH PLAIN"):
                    _, user, password = base64.b64decode(line.split(" ")[2]).decode().split("\0")
                else:
                    answer("334 VXNlcm5hbWU6")
                    user = base64.b64decode(lines.readline()).decode()
                    answer("334 UGFzc3dvcmQ6")
                    password = base64.b64decode(lines.readline()).decode()
                self.logins.append((user, encrypted))
                good = (user, password) == ("user", PASSWORD)
                # Some servers repeat what they were sent.
                answer("235 welcome" if good else f"535 wrong password {password}")
            elif command == "MAIL":
                mail = {"from": line.split("<")[1].split(">")[0]}
                answer("250 ok")
            elif command == "RCPT":
                mail["to"] = line.split("<")[1].split(">")[0]
                answer("550 unknown reader" if self.refuse == "rcpt" else "250 ok")
            elif command == "DATA":
                answer("354 go on")
                text = b""
                while (part := lines.readline()) not in (b".\r\n", b""):
                    text += part
                self.mails.append({**mail, "text": text})
                if self.drop:
                    return
                answer("552 too large" if self.refuse == "data" else "250 queued")
            elif command == "QUIT":
                answer("221 bye")
                return
            else:
                answer("250 ok")


PAGE_ADDRESS = "https://www.news.example/story"


class Site:
    """The website with the article."""

    def __init__(self):
        self.status = 200

    def __call__(self, method, host, path, query, headers, body):
        assert method == "GET"
        if host != "www.news.example":
            return 404, ""
        if path in ("/hero.png", "/wide.png", "/one.png"):
            return 200, png(*{"/hero.png": (60, 90), "/wide.png": (500, 300), "/one.png": (70, 70)}[path]), {"Content-Type": "image/png"}
        if path != "/story":
            return 404, ""
        words = " is a sentence, with commas, and enough words to look like the text of an article." * 5
        return self.status, f"""<html lang="ru"><head><title>x</title><meta property="og:title" content="Мост & река"></head><body>
            <div class="menu"><a href="/">Home</a></div><article class="story"><h1>Мост &amp; река</h1>
            <p>Alpha{words}</p><p><img src="/hero.png" alt="Hero"></p><p class="tip">Advertising{words}</p>
            <div class="wide-banner-x"><img src="/wide.png" class="picture-wide"></div><p>Beta{words} <a href="/more">more</a> <img src="/one.png" alt="One"> <img src="/gone.png" alt="Gone"></p>
            </article></body></html>""", {"Content-Type": "text/html; charset=utf-8"}


@contextmanager
def kindle(folder, desk=None, address=PAGE_ADDRESS, **env):
    """The extension, the website and the browser that shows it."""
    site = Site()
    environment = {"TEZBAR_PORT_FIXTURE_TAB": address, **env} if address else env
    with web(site) as (origin, seen), start("send-to-kindle", folder, desk, origin, environment) as port:
        port.site, port.seen = site, seen
        yield port


def mail_form(port, server, security="none", **changes):
    """Opens the settings and fills them in. Returns the session, the submit action and the values."""
    session, view = port.open("set-change-sending-method")
    view = port.act(session, fields(view)["sendMethod"]["actionId"], value="email")
    values = {"sendMethod": "email", "kindleEmail": KINDLE, "senderEmail": SENDER, "smtpHost": "127.0.0.1", "smtpPort": str(server.port),
              "smtpSecurity": security, "smtpUsername": "user", "smtpPassword": PASSWORD, **changes}
    assert set(values) == set(fields(view))
    return session, action(view, "Test and Save"), values


def set_up_mail(port, server, security="none"):
    session, save, values = mail_form(port, server, security)
    view = port.act(session, save, **values)
    assert "Delivery Mode Saved" in said(view) and KINDLE in said(view) and not server.mails, view
    assert PASSWORD not in json.dumps(view, ensure_ascii=False)
    return view


def no_secret(folder, port):
    for path in (folder / "data").rglob("*"):
        assert not path.is_file() or PASSWORD.encode() not in path.read_bytes(), path
    assert PASSWORD not in json.dumps(port.calls, ensure_ascii=False)


def book_in(mail):
    """Checks one mail and returns the files of its e-book."""
    message = message_from_bytes(mail["text"], policy=policy.default)
    assert (mail["from"], mail["to"], message["To"], message["From"], message["Subject"]) == (SENDER, KINDLE, KINDLE, SENDER, "Мост & река")
    attached = [part for part in message.walk() if part.get_content_type() == "application/epub+zip"]
    assert len(attached) == 1 and attached[0].get_filename() == "Мост & река.epub", attached and attached[0].get_filename()
    return epub(attached[0].get_payload(decode=True))


def epub(data):
    with zipfile.ZipFile(io.BytesIO(data)) as book:
        assert book.testzip() is None and book.namelist()[0] == "mimetype" and book.read("mimetype") == b"application/epub+zip"
        files = {name: book.read(name) for name in book.namelist()}
    for name, content in files.items():
        if name.endswith((".xhtml", ".opf", ".xml")):
            ElementTree.fromstring(content.decode().replace("<!DOCTYPE html>", ""))
    listed = {item.get("href") for item in ElementTree.fromstring(files["OEBPS/content.opf"]).iter("{http://www.idpf.org/2007/opf}item")}
    assert {f"OEBPS/{name}" for name in listed} <= set(files)
    return files


def test_kindle_mail_goes_out_once(folder):
    desk = Desk()
    with MailServer(folder) as server, kindle(folder, desk) as port:
        set_up_mail(port, server)
        asked = len(server.commands)
        desk.confirm = False
        _, reply = port.open("send-to-kindle")
        assert reply["mode"] == "no-view" and "Nothing was sent" in json.dumps(reply)
        assert not server.mails and len(server.commands) == asked, "the mail server was called without a yes"
        question = called(port, "dialog.confirm")[-1]
        assert KINDLE in question["message"] and SENDER in question["message"] and "Мост & река" in question["message"]

        desk.confirm = True
        session, reply = port.open("send-to-kindle")
        assert reply["mode"] == "no-view" and KINDLE in json.dumps(reply) and "1 picture could not be included" in json.dumps(reply)
        assert len(server.mails) == 1
        files = book_in(server.mails[0])
        chapter = files["OEBPS/chapter.xhtml"].decode()
        assert "Alpha is" in chapter and "Beta is" in chapter and "Home" not in chapter and 'lang="ru"' in chapter
        assert "images/image-1.png" in chapter and "https://www.news.example/more" in chapter and "/gone.png" not in chapter
        assert "OEBPS/images/cover.jpg" in files
        no_secret(folder, port)

        # Without a cover and links, as the settings say.
        port.open("send-to-kindle", preferences={"shareEpubCover": False, "disableArticleLinks": True})
        files = book_in(server.mails[1])
        assert "OEBPS/images/cover.jpg" not in files and b"/more" not in files["OEBPS/chapter.xhtml"]
        assert len(server.mails) == 2

        session, view = port.open("history")
        assert titles(view) == ["Мост & река"], "each address is listed once"
        port.act(session, action(view, "Open in Browser"))
        assert opened(port) == [PAGE_ADDRESS]
        view = port.act(session, action(view, "Remove from History"))
        assert problem(view) == "No History"


def test_kindle_preview(folder):
    desk = Desk()
    with MailServer(folder) as server, kindle(folder, desk) as port:
        set_up_mail(port, server)
        port.site.status = 503
        session, view = port.open("preview-and-send-to-kindle")
        assert problem(view) == "Service Trouble"
        port.site.status = 200
        view = port.act(session, action(view, "Refresh"))
        shown = facts(view)
        assert (shown["Kindle Title"], shown["Domain"], shown["Send To"], shown["Cover Method"]) == ("Мост & река", "news.example", KINDLE, "First article image")
        assert "Advertising is" in markdown(view) and not server.mails

        port.act(session, action(view, "Copy Markdown"))
        assert "Alpha is" in copied(port)
        port.act(session, action(view, "Copy Original Source Code"))
        assert copied(port).startswith("<html")
        port.act(session, action(view, "Reveal Output Folder"))
        assert called(port, "shell.reveal")
        cover = port.act(session, action(view, "View Cover"))
        assert "data:image/jpeg" in markdown(cover)
        view = back(port, session)

        # A filter from the list removes that part of the article.
        choice = port.act(session, action(view, "Add Filter Skill"))
        choice = port.search(session, "p.tip")
        assert titles(choice) == ["p.tip"]
        choice = port.act(session, action(choice, "Add Filter CSS Selector"))
        assert "Skill Created" in said(choice)
        view = back(port, session)
        assert "Advertising is" not in markdown(view) and "Alpha is" in markdown(view)
        covers = port.act(session, action(view, "Add Cover Skill"))
        assert items(covers, "Grid.Item")[0]["title"] == "500×300", titles(covers, "Grid.Item")
        view = port.act(session, action(covers, "Add Cover CSS Selector"))
        assert "Skill Updated" in said(view) and facts(view)["Cover Method"] == "Cover Skill"

        edit = port.act(session, action(view, "Edit Content"))
        view = port.act(session, action(edit, "Save"), title="Мост & река", content="Own **words** only.")
        assert "words" in markdown(view) and "Alpha is" not in markdown(view)

        # The address changed behind the open preview: nothing goes to one that was not shown.
        other, save, values = mail_form(port, server, kindleEmail="second@kindle.example", smtpPassword="")
        port.act(other, save, **values)
        port.act(session, action(view, "Send to Kindle"), error="Address Changed")
        assert not server.mails
        other, save, values = mail_form(port, server, smtpPassword="")
        port.act(other, save, **values)
        port.act(session, action(port.act(session, "none"), "Send to Kindle"), error="Address Changed")
        view = port.act(session, action(port.act(session, "none"), "Send to Kindle"))
        assert "Sent to Kindle" in said(view) and "Send Again" in names(view) and len(server.mails) == 1
        chapter = book_in(server.mails[0])["OEBPS/chapter.xhtml"].decode()
        assert "<strong>words</strong>" in chapter and "Alpha is" not in chapter
        port.refresh(session)
        port.dispose(session)
        assert len(server.mails) == 1

        # Resetting asks first.
        session, view = port.open("preview-and-send-to-kindle")
        assert facts(view)["Cover Method"] == "Cover Skill" and "Advertising is" not in markdown(view)
        desk.confirm = False
        port.act(session, action(view, "Reset All Skills for This Domain"))
        desk.confirm = True
        view = port.act(session, action(port.act(session, "none"), "Reset All Skills for This Domain"))
        assert "Skills Reset" in said(view) and "Advertising is" in markdown(view) and facts(view)["Cover Method"] == "First article image"


def test_kindle_mail_troubles(folder):
    with MailServer(folder) as server, kindle(folder) as port:
        session, save, values = mail_form(port, server)
        port.act(session, save, error="Check the Form", **{**values, "kindleEmail": f"{KINDLE}>\r\nRCPT TO:<x@y.example", "smtpPassword": ""})
        assert not server.commands
        port.act(session, save, error="Sign-In Refused", **{**values, "smtpPassword": "wrong-Слово"})
        view = port.act(session, "none")
        assert "wrong-Слово" not in json.dumps(view, ensure_ascii=False) and fields(view)["kindleEmail"]["defaultValue"] == KINDLE
        # Nothing was saved, so the command leads to the settings.
        _, reply = port.open("send-to-kindle")
        assert reply["mode"] == "no-view" and called(port, "window.launchCommand")[0]["commandName"] == "set-change-sending-method"
        set_up_mail(port, server)

        # The saved password never goes to another server.
        with MailServer(folder) as stranger:
            session, save, values = mail_form(port, stranger, smtpHost="localhost", smtpPassword="")
            port.act(session, save, error="Check the Form", **values)
            assert not stranger.commands

        server.refuse = "rcpt"
        port.open("send-to-kindle", error="unknown reader")
        server.refuse = "data"
        port.open("send-to-kindle", error="too large")
        assert len(server.mails) == 1
        server.refuse, server.drop = "", True
        port.open("send-to-kindle", error="May Have Been Sent")
        assert len(server.mails) == 2, "an unclear mail was repeated"
        assert problem(port.open("history")[1]) == "No History"
        server.drop = False
        port.open("send-to-kindle")
        assert len(server.mails) == 3 and titles(port.open("history")[1]) == ["Мост & река"]
        no_secret(folder, port)
    with MailServer(folder) as server, kindle(folder, address=None) as port:
        set_up_mail(port, server)
        port.open("send-to-kindle", error="No Web Page")
        assert not server.mails and not port.seen


def test_kindle_mail_is_encrypted(folder):
    trusted = {"TEZBAR_W17_MAIL_CERTIFICATE": CERTIFICATE}
    for security, auth in (("ssl", "PLAIN"), ("starttls", "LOGIN")):
        place = folder / security
        place.mkdir()
        with MailServer(place, security, auth) as server, kindle(place, **trusted) as port:
            set_up_mail(port, server, security)
            port.open("send-to-kindle")
            assert len(server.mails) == 1 and server.logins == [("user", True)] * 2
            book_in(server.mails[0])
        # A certificate that nobody vouches for: the password stays here.
        place = folder / f"{security}-stranger"
        place.mkdir()
        with MailServer(place, security, auth) as server, kindle(place) as port:
            session, save, values = mail_form(port, server, security)
            port.act(session, save, error="No Secure Connection", **values)
            assert not server.logins
    with MailServer(folder) as server, kindle(folder, **trusted) as port:
        session, save, values = mail_form(port, server, "starttls")
        port.act(session, save, error="No Encryption", **values)
        assert not server.logins


def test_kindle_app(folder):
    desk = Desk()
    with kindle(folder, desk) as port:
        # Without a setup the preview begins with the choice.
        session, view = port.open("preview-and-send-to-kindle")
        view = port.act(session, action(view, "Save"), sendMethod="app")
        assert "Delivery Mode Saved" in said(view) and facts(view)["Send To"] == "Send to Kindle app"
        port.act(session, action(view, "Send to Kindle"), error="App Not Found")
        desk.effects["host.apps.list"] = [{"name": "Kindle", "path": "/apps/Kindle"}, {"name": "Send to Kindle", "path": "/apps/SendToKindle"}]
        desk.effects["host.shell.openWithApp"] = False
        port.act(session, action(port.act(session, "none"), "Send to Kindle"), error="Something Went Wrong")
        assert problem(port.open("history")[1]) == "No History"
        desk.effects["host.shell.openWithApp"] = True
        view = port.act(session, action(port.act(session, "none"), "Send to Kindle"))
        assert "Opened in Send to Kindle" in said(view)
        given = called(port, "shell.openWithApp")[-1]
        assert given["appPath"] == "/apps/SendToKindle" and Path(given["path"]).parent == folder / "data" / "books"
        assert "Alpha is" in epub(Path(given["path"]).read_bytes())["OEBPS/chapter.xhtml"].decode()
        before = len(called(port, "shell.openWithApp"))
        _, reply = port.open("send-to-kindle")
        assert reply["mode"] == "no-view" and len(called(port, "shell.openWithApp")) == before + 1
        session, view = port.open("history")
        desk.confirm = False
        port.act(session, action(view, "Clear All History"))
        assert titles(port.open("history")[1]) == ["Мост & река"]
        desk.confirm = True
        assert problem(port.act(session, action(view, "Clear All History"))) == "No History"


def test_kindle_skills(folder):
    desk = Desk()
    out = folder / "out"
    out.mkdir()
    with kindle(folder, desk) as port:
        session, view = port.open("my-filters")
        assert problem(view) == "No Skills Yet"
        session, view = port.open("add-filter")
        assert fields(view)["domain"]["defaultValue"] == "news.example"
        save = action(view, "Save Skill")
        port.act(session, save, error="Check the Form", domain="news.example", selector="p:::", coverSelector="")
        view = port.act(session, save, domain="https://www.News.example/x", selector=".ad, .promo", coverSelector=".hero img")
        assert "Skill Saved" in said(view)
        port.act(session, action(view, "Save Skill"), domain="Пример.рф", selector="", coverSelector=".top")

        session, view = port.open("my-filters")
        assert titles(view) == ["news.example", "xn--e1afmkfd.xn--p1ai"]
        assert titles(port.search(session, "promo")) == ["news.example"]
        view = port.search(session, "")
        view = port.act(session, action(view, "Edit", items(view)[0]))
        view = port.act(session, action(view, "Update"), **typed(view, selector=".ad"))
        assert ".promo" not in json.dumps(view["root"])

        one = port.act(session, action(view, "Export Skill JSON", items(view)[0]))
        view = port.act(session, action(one, "Export Skill"), directory=[str(out)], fileName="one.json")
        every = port.act(session, action(view, "Export All Skills JSON"))
        port.act(session, action(every, "Export All Skills"), error="Check the Form", directory=[], fileName="")
        view = port.act(session, action(every, "Export All Skills"), directory=[str(out)], fileName="all.json")
        assert json.loads((out / "one.json").read_text(encoding="utf-8"))["filter"] == {"domain": "news.example", "selector": ".ad", "coverSelector": ".hero img"}
        assert len(json.loads((out / "all.json").read_text(encoding="utf-8"))["filters"]) == 2

        desk.confirm = False
        port.act(session, action(view, "Delete", items(view)[0]))
        assert len(titles(port.open("my-filters")[1])) == 2
        desk.confirm = True
        view = port.act(session, action(port.act(session, "none"), "Delete"))
        assert titles(view) == ["xn--e1afmkfd.xn--p1ai"]
        (out / "bad.json").write_text('{"filters": [{"domain": "a.example"}]}')
        chooser = port.act(session, action(view, "Import All Skills JSON"))
        port.act(session, action(chooser, "Import All Skills"), error="Import Failed", files=[str(out / "bad.json")])
        view = port.act(session, action(chooser, "Import All Skills"), files=[str(out / "all.json")])
        assert "2 skills" in said(view) and titles(view) == ["news.example", "xn--e1afmkfd.xn--p1ai"]

        # One skill fills the form and is saved from there.
        session, view = port.open("add-filter")
        view = port.act(session, action(view, "Import Skill JSON"))
        view = port.act(session, action(view, "Import Skill"), files=[str(out / "one.json")])
        assert "Skill Imported" in said(view) and fields(view)["selector"]["value"] == ".ad"


if __name__ == "__main__":
    run(globals())
