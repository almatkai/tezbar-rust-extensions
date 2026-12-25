"""Protocol tests for the applications-02 lane. Run through tools/verify.py.

Every request goes to a local server, every link, copy, paste and question to this file, FFmpeg is a
stand-in on a test PATH (except in the test that uses a real one on clips it makes itself), and
"Downloads" is a folder of the test. Nothing here can reach an account, a browser or the clipboard.
"""
import base64
from contextlib import contextmanager
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time
from urllib.parse import parse_qsl, unquote
import zipfile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import MAC, Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data or text, a finished (status, body),
    or a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode())) if "form" in headers.get("content-type", "") else body
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"error": {"message": f"no {key}"}}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.shell.reveal": True, "host.clipboard.write": True, "host.clipboard.pasteText": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    env = {"TEZBAR_PORT_FIXTURE_DOWNLOADS": str(data / "Downloads"), **(env or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data / "store", host, origin, env) as port:
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            return reply
        port.request = request
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, kind="List.Item", **values):
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def facts(view, row):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def picture(view, row):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return next(n["props"]["markdown"] for n in nodes(root) if n["type"] == "List.Item.Detail")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    kind = "Grid.EmptyView" if root["type"] == "Grid" else "List.EmptyView"
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, kind))


def sections(view, kind="List.Section"):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == kind}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def used(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params["target"] for params in used(port, "host.shell.open")]


def copied(port):
    return used(port, "host.clipboard.write")[-1]["text"]


def until(what, probe, seconds=25):
    deadline = time.time() + seconds
    while time.time() < deadline:
        found = probe()
        if found:
            return found
        time.sleep(0.05)
    raise AssertionError(f"Timed out: {what}")


def screen(port, session, test, what, seconds=25):
    """Asks for a new drawing until `test(view)` holds, as the app does after an invalidation."""
    seen = []

    def probe():
        view = port.refresh(session)
        if view.get("root"):
            seen[:] = [view]
            return view if test(view) else None
    try:
        return until(what, probe, seconds)
    except AssertionError as error:
        raise AssertionError(f"{error}; last: {json.dumps(seen, ensure_ascii=False)[:900]}") from None


def job(view):
    return facts(view, sections(view)["Task"][0]) if "Task" in sections(view) else {}


def fails_then_recovers(port, site, command, garbage, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no data"), garbage), ((429, "", {"Retry-After": "60"}), "limits"), ((404, ""), "HTTP 404")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view) and not titles(view, "Grid.Item"), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


# --- Laravel Livewire -------------------------------------------------------------------------

MENU = ("---\nGetting Started:\n    Quickstart: { uri: /docs/3.x/quickstart, file: /quickstart.md }\n"
        "HTML Directives:\n    wire:click: { uri: /docs/3.x/wire-click, file: /wire-click.md }\n---\n")
OLD = ('<ul><li><a href="/docs/2.x/quickstart"\n class="lvl0 active nav-menu__item">\n Quickstart\n</a></li>'
       '<li><p class="nav-menu__item pt-2">The Essentials</p><ul><li><a href="/docs/2.x/events" class="lvl1 nav-menu__item">Events</a></li></ul></li></ul>')


def livewire():
    return Site({"GET raw.githubusercontent.com/livewire/livewire/3.x/docs/__nav.md": MENU,
                 "GET laravel-livewire.com/docs/2.x/quickstart": OLD,
                 "GET laravel-livewire.com/docs/1.x/quickstart": OLD.replace("2.x", "1.x")})


def test_livewire_pages_can_be_searched_opened_and_copied(data):
    site = livewire()
    with drive(data, "laravel-livewire", site) as port:
        session, view = port.open("index")
        assert sections(view) == {"Getting Started": ["Quickstart"], "The Essentials": ["Events"]}
        press(port, session, view, "Open in Browser", "Events")
        press(port, session, view, "Copy URL", "Quickstart")
        assert opened(port) == ["https://laravel-livewire.com/docs/2.x/events"]
        assert copied(port) == "https://laravel-livewire.com/docs/2.x/quickstart"
        assert titles(port.search(session, "essentials EV")) == ["Events"]
        view = port.search(session, "нет такого 🎬")
        assert "No Matching Page" in says(view)
        assert len(site.calls) == 1
        session, view = port.open("index", preferences={"livewireVersion": "3.x"})
        assert titles(port.search(session, "wire:click")) == ["wire:click"]
        _, view = port.open("index", preferences={"livewireVersion": "1.x"})
        press(port, _, view, "Open in Browser", "Events")
        assert opened(port)[-1] == "https://laravel-livewire.com/docs/1.x/events"
        # The list is kept, and a new one only fetched when asked for.
        port.open("index")
        assert len(site.calls) == 3
        session, view = port.open("index")
        site.down = (500, "")
        failed = press(port, session, view, "Refresh", "Events")
        assert "HTTP 500" in says(failed)
        assert titles(press(port, session, failed, "Refresh")) == ["Quickstart", "Events"]


def test_livewire_recovers(data):
    site = livewire()
    with drive(data, "laravel-livewire", site) as port:
        _, view = fails_then_recovers(port, site, "index", "could not be read")
        assert titles(view) == ["Quickstart", "Events"]


# --- React Icons ------------------------------------------------------------------------------

CDN = "GET cdn.jsdelivr.net/npm/react-icons@5"


def icon_set(names, attributes='"viewBox":"0 0 24 24","fill":"none","strokeWidth":"2"'):
    body = '{"tag":"svg","attr":{%s},"child":[{"tag":"path","attr":{"d":"M%d 1","fillRule":"evenodd"},"child":[]}]}'
    types = "import type { IconType } from '../lib/index'\n" + "".join(f"export declare const {n}: IconType;\n" for n in names)
    code = "import { GenIcon } from '../lib/index.mjs';\n" + "".join(
        f"export function {n} (props) {{\n  return GenIcon({body % (attributes, i)})(props);\n}};\n" for i, n in enumerate(names))
    return types, code


def icons():
    many = [f"FiShape{i}" for i in range(100)]
    fi, md = icon_set(["FiActivity", "FiArrowUp", "FiHeart", *many]), icon_set(["MdArrowBack", "MdHeart"])
    manifest = 'export var IconsManifest = [{"id": "fi", "name": "Feather"}, {"id": "md", "name": "Material Design"}];'
    return Site({f"{CDN}/lib/iconsManifest.mjs": manifest, f"{CDN}/fi/index.d.ts": fi[0], f"{CDN}/fi/index.mjs": fi[1],
                 f"{CDN}/md/index.d.ts": md[0], f"{CDN}/md/index.mjs": md[1]})


def grid(view):
    return sections(view, "Grid.Section")


def test_icons_can_be_searched_copied_and_pasted(data):
    site = icons()
    with drive(data, "react-icons", site) as port:
        session, view = port.open("index")
        props = view["root"]["props"]
        assert props["columns"] == 8 and [o["value"] for o in items({"root": props["searchBarAccessory"]}, "List.Dropdown.Item")] == ["all", "fi", "md"]
        assert len(grid(view)["Icons"]) == 96
        assert "1 to 96 of 103" in json.dumps(view)
        view = press(port, session, view, "Next Page", "FiHeart", "Grid.Item")
        assert grid(view)["Icons"] == [f"FiShape{i}" for i in range(93, 100)]
        view = port.search(session, "arrow up")
        assert grid(view)["Icons"] == ["FiArrowUp"]
        shown = item(view, "FiArrowUp", "Grid.Item")["content"]["value"]["source"]
        for theme, colour in [("light", "#1f2328"), ("dark", "#f0f3f6")]:
            svg = base64.b64decode(shown[theme].partition(",")[2]).decode()
            assert colour in svg and 'fill-rule="evenodd"' in svg and "currentColor" not in svg, svg
        for title, text in [("Copy Icon Name", "FiArrowUp"), ("Copy Component", "<FiArrowUp />"),
                            ("Copy Import Statement", 'import { FiArrowUp } from "react-icons/fi";')]:
            view = press(port, session, view, title, "FiArrowUp", "Grid.Item")
            assert copied(port) == text and "Copied" in notice(view)
        assert view["actions"][0]["title"] == "Copy Icon Name"
        session, view = port.open("index", preferences={"action": "Paste", "size": "5"})
        assert view["actions"][0]["title"] == "Paste Icon Name" and view["root"]["props"]["columns"] == 5
        view = press(port, session, view, "Paste Component", "FiHeart", "Grid.Item")
        assert used(port, "host.clipboard.pasteText") == [{"text": "<FiHeart />"}] and "Pasted" in notice(view)
        assert grid(view)["Recent"] == ["FiHeart", "FiArrowUp"]
        assert "No Icons Found" in says(port.search(session, "нет 🎬"))
        assert len(site.calls) == 3, "files are kept"


def test_icons_all_sets_pins_and_recent(data):
    site = icons()
    with drive(data, "react-icons", site) as port:
        session, view = port.open("index")
        view = choose(port, session, view, "all")
        assert "at least two characters" in says(view)
        view = port.search(session, "heart")
        assert grid(view)["Icons"] == ["FiHeart", "MdHeart"]
        for name in ["FiHeart", "MdHeart"]:
            view = press(port, session, view, "Pin Icon", name, "Grid.Item")
        assert grid(view)["Pinned"] == ["FiHeart", "MdHeart"]
        view = press(port, session, view, "Move Right", "FiHeart", "Grid.Item")
        assert grid(view)["Pinned"] == ["MdHeart", "FiHeart"]
        view = press(port, session, view, "Copy Icon Name", "MdHeart", "Grid.Item")
        assert grid(view)["Recent"] == ["MdHeart"]
        # The set, pins and recent icons are remembered.
        session, view = port.open("index")
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "all" and grid(view) == {"Pinned": ["MdHeart", "FiHeart"], "Recent": ["MdHeart"]}
        view = press(port, session, view, "Unpin Icon", "MdHeart", "Grid.Item")
        assert grid(view)["Pinned"] == ["FiHeart"]
        view = press(port, session, view, "Remove from Recent")
        view = press(port, session, view, "Clear Pinned Icons")
        assert not grid(view)
        view = choose(port, session, view, "md")
        assert grid(view)["Icons"] == ["MdArrowBack", "MdHeart"]
        # One broken set does not hide the others.
        site.table[f"{CDN}/fi/index.d.ts"] = (500, "")
        choose(port, session, view, "all")
        view = port.search(session, "arrow")
        view = press(port, session, view, "Refresh Icons")
        assert grid(view)["Icons"] == ["MdArrowBack"] and "1 set could not be loaded" in json.dumps(view)


def test_icons_are_saved_without_replacing(data):
    folder = data / "Иконки"
    with drive(data, "react-icons", icons()) as port:
        session, view = port.open("index", preferences={"downloadDirectory": str(folder)})
        view = press(port, session, view, "Copy SVG", "FiHeart", "Grid.Item")
        assert copied(port).startswith("<svg ") and 'xmlns="http://www.w3.org/2000/svg"' in copied(port)
        for _ in range(2):
            view = press(port, session, view, "Download SVG", "FiHeart", "Grid.Item")
        assert "FiHeart (2).svg" in notice(view)
        assert sorted(p.name for p in folder.iterdir()) == ["FiHeart (2).svg", "FiHeart.svg"]
        assert (folder / "FiHeart.svg").read_text(encoding="utf-8") == copied(port)


def test_icons_recover(data):
    site = icons()
    with drive(data, "react-icons", site) as port:
        session, view = fails_then_recovers(port, site, "index", "not an icon set")
        assert "FiHeart" in grid(view)["Icons"]
        # Without its drawings a set still gives names.
    site = icons()
    site.table[f"{CDN}/fi/index.mjs"] = (500, "")
    with drive(data / "two", "react-icons", site) as port:
        session, view = port.open("index")
        assert "1 set could not be drawn" in json.dumps(view) and "FiHeart" in grid(view)["Icons"]
        view = press(port, session, view, "Copy SVG", "FiHeart", "Grid.Item")
        assert "Service Trouble" in notice(view) and not used(port, "host.clipboard.write")


# --- Instagram Media Downloader ---------------------------------------------------------------

FILES = "https://scontent.cdninstagram.com/v"
QUERY = "GET www.instagram.com/graphql/query"
JPEG, MP4 = (200, b"jpeg data", {"Content-Type": "image/jpeg"}), (200, b"mp4 data", {"Content-Type": "video/mp4; codecs=x"})
FAR, SIGNED = "6fffffff", "sigSECRET"


def photo(name, **extra):
    return {"pk": name, "media_type": 1, "image_versions2": {"candidates": [
        {"url": f"{FILES}/{name}.jpg?oe={FAR}&s={SIGNED}", "width": 1080, "height": 1080}, {"url": f"{FILES}/{name}-small.jpg", "width": 10, "height": 10}]}, **extra}


def clip(name, **extra):
    return photo(name, **{"media_type": 2, "video_versions": [{"url": f"{FILES}/{name}.mp4?oe={FAR}", "width": 720, "height": 1280}], **extra})


def source(data):
    return (f'<!DOCTYPE html><html><title>Instagram</title>{" " * 300}<script>let x = 1;</script>'
            f'<script type="application/json" data-sjs>{json.dumps({"require": [["a", {"data": data}]]})}</script></html>')


def instagram(answer=(401, {"message": "Please wait"}), **files):
    table = {f"GET scontent.cdninstagram.com/v/{name.replace('_', '.')}": file for name, file in files.items()}
    return Site({QUERY: answer, **table})


def clipboard(text):
    return {"host.clipboard.read": text}


def saved(folder):
    return {p.name: p.read_bytes() for p in folder.iterdir()} if folder.exists() else {}


def test_instagram_post_directly(data):
    node = {"__typename": "XDTGraphImage", "display_url": f"{FILES}/a.jpg"}
    movie = {"__typename": "XDTGraphVideo", "is_video": True, "display_url": f"{FILES}/a.jpg", "video_url": f"{FILES}/b.mp4"}
    answers = {"One_1": node, "Two-2": {"__typename": "XDTGraphSidecar", "edge_sidecar_to_children": {"edges": [{"node": node}, {"node": movie}]}}}

    def query(query, _, headers):
        assert headers["x-ig-app-id"] and query["doc_id"]
        return {"data": {"xdt_shortcode_media": answers.get(json.loads(query["variables"])["shortcode"])}}
    site = instagram(query, a_jpg=JPEG, b_mp4=MP4)
    with drive(data, "instagram-media-downloader", site, effects=clipboard("something private")) as port:
        for link, choice in [("https://www.instagram.com/p/One_1/?igsh=abc", "browser"), ("instagram.com/user/reel/One_1", "instagram")]:
            _, reply = port.open("download-instagram-media", arguments={"instagramUrl": link}, preferences={"downloadMethod": choice})
            assert reply["mode"] == "no-view" and "Saved" in reply["message"], reply
        _, reply = port.open("download-instagram-media", arguments={"instagramUrl": "https://instagram.com/p/Two-2"}, preferences={"mediaDownloadPath": str(data / "Фото")})
        assert "Saved 2 files" in reply["message"], reply
    assert saved(data / "Downloads") == {"One_1.jpg": b"jpeg data", "One_1 (2).jpg": b"jpeg data"}
    assert saved(data / "Фото") == {"Two-2-1.jpg": b"jpeg data", "Two-2-2.mp4": b"mp4 data"}


def test_instagram_falls_back_and_explains(data):
    embed = f'<div data-media-type="GraphImage"><img class="EmbeddedMediaImage" src="{FILES}/s.jpg?a=1&amp;b=2" srcset="{FILES}/s.jpg 640w,{FILES}/l.jpg?a=1&amp;b=2 1080w">'
    site = instagram(l_jpg=JPEG)
    link = {"instagramUrl": "https://www.instagram.com/p/Abc/"}
    with drive(data, "instagram-media-downloader", site, effects=clipboard("")) as port:
        port.open("download-instagram-media", arguments=link, error="press Ctrl+U")
        site.table["GET www.instagram.com/p/Abc/embed/captioned/"] = embed.replace("GraphImage", "GraphVideo")
        port.open("download-instagram-media", arguments=link, error="without a sign-in")
        for status, words in [(404, "private, was deleted"), (503, "HTTP 503"), (200, "without a sign-in")]:
            site.table[QUERY] = (status, "")
            port.open("download-instagram-media", arguments=link, error=words)
        assert not saved(data / "Downloads")
        site.table["GET www.instagram.com/p/Abc/embed/captioned/"] = embed
        _, reply = port.open("download-instagram-media", arguments=link)
        assert "Abc.jpg" in reply["message"]
        for bad in ["https://example.com/p/Abc", "привет", "https://www.instagram.com/stories/highlights/x"]:
            port.open("download-instagram-media", arguments={"instagramUrl": bad}, error="not the link")
        port.open("download-instagram-media", arguments={"instagramUrl": "https://www.instagram.com/stories/highlights/17/"}, error="Highlight Story")


def test_instagram_copied_page(data):
    page = source({"code": "Abc", "media_type": 8, "carousel_media_count": 2, "carousel_media": [photo("a"), clip("b")]})
    site = instagram(a_jpg=JPEG, b_mp4=MP4)
    link = {"instagramUrl": "https://www.instagram.com/p/Abc/"}
    clip_board = {"text": page}
    with drive(data, "instagram-media-downloader", site, [SIGNED], {"host.clipboard.read": lambda _: clip_board["text"]}) as port:
        _, reply = port.open("download-instagram-media", arguments=link)
        assert "Saved 2 files" in reply["message"] and not site.sent("graphql")
        port.open("download-instagram-media", arguments=link, preferences={"downloadMethod": "instagram"})
        assert len(site.sent("graphql")) == 1
        # Another post, an incomplete one, and one whose addresses have run out.
        port.open("download-instagram-media", arguments={"instagramUrl": "instagram.com/p/Other"}, error="sign-in")
        clip_board["text"] = page.replace('"carousel_media_count": 2', '"carousel_media_count": 3')
        port.open("download-instagram-media", arguments=link, error="sign-in")
        clip_board["text"] = page.replace(FAR, "60000000")
        port.open("download-instagram-media", arguments=link, error="Too Old")
        # A page instead of a file: nothing may be left behind.
        clip_board["text"] = page
        before = saved(data / "Downloads")
        site.table["GET scontent.cdninstagram.com/v/b.mp4"] = (200, "<html>", {"Content-Type": "text/html"})
        port.open("download-instagram-media", arguments=link, error="neither a photo nor a video")
        site.table["GET scontent.cdninstagram.com/v/b.mp4"] = (403, "")
        port.open("download-instagram-media", arguments=link, error="expired")
        assert saved(data / "Downloads") == before and len(before) == 4, list(before)


def test_instagram_story(data):
    reel = source({"reels_media": [{"id": "5", "reel_type": "user_reel", "user": {"username": "Some.One"}, "items": [photo("11"), clip("22")]}]})
    site = instagram(**{"22_mp4": MP4})
    clip_board = {"text": ""}
    link = {"instagramUrl": "https://www.instagram.com/stories/some.one/22/"}
    with drive(data, "instagram-media-downloader", site, effects={"host.clipboard.read": lambda _: clip_board["text"]}) as port:
        port.open("download-instagram-story", arguments=link, error="signed in to Instagram")
        clip_board["text"] = reel
        _, reply = port.open("download-instagram-story", arguments=link)
        assert "story-22.mp4" in reply["message"] and saved(data / "Downloads") == {"story-22.mp4": b"mp4 data"}
        port.open("download-instagram-story", arguments={"instagramUrl": "https://www.instagram.com/stories/some.one/33/"}, error="Only After a Sign-In")


def test_instagram_highlight(data):
    site = instagram(a_jpg=JPEG, b_mp4=MP4)
    clip_board = {"text": "a private note"}
    effects = {"host.clipboard.read": lambda _: clip_board["text"]}
    link = {"instagramUrl": "https://www.instagram.com/stories/highlights/17/?x=1"}
    with drive(data, "instagram-media-downloader", site, effects=effects) as port:
        _, view = port.open("download-instagram-highlight-story", arguments={"instagramUrl": "https://www.instagram.com/p/Abc"})
        assert "Not the Link of a Highlight" in says(view)
        session, view = port.open("download-instagram-highlight-story", arguments=link)
        assert "Copy the Page" in says(view) and "private note" not in json.dumps(view)
        press(port, session, view, "Open in Browser")
        assert opened(port) == ["https://www.instagram.com/stories/highlights/17/"]
        view = press(port, session, view, "Read Copied Page")
        assert "Not in the Clipboard" in notice(view)
        clip_board["text"] = source({"reels_media": [{"id": "highlight:17", "user": {"username": "x"}, "items": [photo("a"), clip("b")]}]})
        view = press(port, session, view, "Read Copied Page")
        assert titles(view, "Grid.Item") == ["1", "2"] and "0 selected" in json.dumps(view)
        view = press(port, session, view, "Select", "2", "Grid.Item")
        assert titles(view, "Grid.Item") == ["1", "✓ 2"]
        view = press(port, session, view, "Download Selected (1)")
        assert "highlight-17-2.mp4" in notice(view)
        view = press(port, session, view, "Download This One", "1", "Grid.Item")
        view = press(port, session, view, "Select All")
        for _ in range(2):
            view = press(port, session, view, "Save Selected URLs as JSON")
        view = press(port, session, view, "Deselect All")
        assert titles(view, "Grid.Item") == ["1", "2"]
    files = saved(data / "Downloads")
    assert sorted(files) == ["highlight-17-1.jpg", "highlight-17-2.mp4", "highlight-urls (2).json", "highlight-urls.json"]
    urls = json.loads(files["highlight-urls.json"])
    assert [sorted(u) for u in urls] == [["img", "url"]] * 2 and ".mp4" in urls[1]["url"]


# --- FFmpeg -----------------------------------------------------------------------------------

TOOL = r'''
import json, os, re, sys, time
from pathlib import Path
args = sys.argv[1:]
if "ffprobe" in Path(sys.argv[0]).name:
    name = Path(args[-1]).name
    sound = {"codec_type": "audio", "codec_name": "pcm_s16le", "codec_long_name": "PCM", "sample_fmt": "s16", "sample_rate": "44100", "channels": 2, "duration": "10"}
    video = {"codec_type": "video", "codec_long_name": "H.264", "width": 641, "height": 480, "r_frame_rate": "25/1"}
    streams = {".wav": [sound], ".mov": [video, sound], ".mp4": [video]}.get(Path(name).suffix)
    if not streams:
        sys.exit(1)
    print(json.dumps({"format": {"duration": "10", "bit_rate": "1000000"}, "streams": streams}))
    sys.exit()
source, line = args[args.index("-i") + 1], " ".join(args)
with open(os.environ["FAKE_LOG"], "a", encoding="utf-8") as log:
    log.write(json.dumps(args) + "\n")
if "broken" in source and "-vf" in args and "scale=w='min" not in line:
    print("moov atom not found\nConversion failed!", file=sys.stderr)
    sys.exit(1)
quiet = "silent" in source
if "ebur128" in line:
    # A file this program made says how it was made. Encoding "hot" files raises their peaks.
    made = Path(source).read_text(encoding="utf-8")
    gain, extra = re.search(r"volume=(\S+?)dB", made), 2 if "hot" in made else 0
    level, top = -20 + float(gain[1] if gain else 0), -5 + float(gain[1] if gain else 0) + extra
    if "linear=true" in made:
        level, top = -17, -1
    peak = "-inf" if quiet else f"{top - 1:.1f}"
    print(f"Summary:\n\n  Integrated loudness:\n    I:  {'-70.0' if quiet else level} LUFS\n    Threshold: -30.0 LUFS\n\n  Loudness range:\n    LRA: 4.0 LU\n\n"
          f"  Sample peak:\n    Peak: {peak} dBFS\n\n  True peak:\n    Peak: {'-inf' if quiet else top} dBFS", file=sys.stderr)
if "print_format=json" in line:
    print(json.dumps({"input_i": "-20.0", "input_tp": "-5.0", "input_lra": "4.0", "input_thresh": "-30.0", "target_offset": "0.2"}, indent=1), file=sys.stderr)
if "silencedetect" in line and "loud" not in source:
    print("[s] silence_start: 0\n[s] silence_end: 1.5 | silence_duration: 1.5\n[s] silence_start: 9\n[s] silence_end: 10 | silence_duration: 1", file=sys.stderr)
if args[-1] != "-":
    with open(args[-1], "wb") as out:
        out.write(b"result " + line.encode())
        out.flush()
        if "slow" in source and "-vf" in args and "scale=w='min" not in line:
            print("out_time_us=4200000", flush=True)
            time.sleep(60)
'''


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


def ffmpeg(data, *files, tools=True, effects=None):
    if tools:
        for name in ["ffmpeg", "ffprobe"]:
            fake(data / "bin", name, TOOL)
    media = data / "media"
    media.mkdir(exist_ok=True)
    paths = [str(media / name) for name in files]
    for path in paths:
        Path(path).write_bytes(b"original")
    nowhere = {key: str(data / "nowhere") for key in ["LOCALAPPDATA", "PROGRAMDATA", "USERPROFILE"]}
    env = {**nowhere, "PATH": str(data / "bin"), "FFMPEG_PATH": "", "FFPROBE_PATH": "", "FAKE_LOG": str(data / "ffmpeg.log")}
    return drive(data, "ffmpeg", effects={"host.selection.read": paths, **(effects or {})}, env=env)


def runs(data, part):
    log = data / "ffmpeg.log"
    lines = log.read_text(encoding="utf-8").splitlines() if log.exists() else []
    return [line for line in (" ".join(json.loads(line)) for line in lines) if part in line]


def finished(port, session):
    return screen(port, session, lambda v: job(v).get("Status", "%")[-1] != "%", "the job is over")


def test_ffmpeg_missing(data):
    with ffmpeg(data, "a.wav", tools=False) as port:
        session, view = port.open("index")
        assert "FFmpeg Is Needed" in says(view)
        press(port, session, view, "Copy Install Command")
        assert "ffmpeg" in copied(port).lower()
        for name in ["ffmpeg", "ffprobe"]:
            fake(data / "bin", name, TOOL)
        view = press(port, session, view, "Check Again")
        assert titles(view) == ["a.wav"]


def test_ffmpeg_shows_facts_and_previews(data):
    with ffmpeg(data, "Клип 🎬.mov", "s.wav", "note.txt") as port:
        session, view = port.open("index")
        assert titles(view) == ["Клип 🎬.mov", "s.wav", "note.txt"]
        known = facts(view, "Клип 🎬.mov")
        assert (known["Type"], known["Size"], known["Resolution"], known["FPS"], known["Audio Channels"]) == ("Video", "8 B", "641x480", "25", "2"), known
        assert facts(view, "note.txt")["Type"].startswith("Not a media file")
        view = screen(port, session, lambda v: picture(v, "s.wav") and picture(v, "Клип 🎬.mov"), "previews")
        assert picture(view, "s.wav").startswith("![Preview](data:image/png;base64,") and not picture(view, "note.txt")
        view = press(port, session, view, "Preview Sound as Spectrogram")
        view = screen(port, session, lambda v: "image/jpeg" in picture(v, "s.wav"), "the spectrogram")
        assert runs(data, "showspectrumpic") and runs(data, "showwavespic")
        view = press(port, session, view, "Hide Preview Image")
        assert not picture(view, "s.wav")
        view = press(port, session, view, "Show Only Supported Files")
        assert titles(view) == ["Клип 🎬.mov", "s.wav"]
        press(port, session, view, "Copy File Info", "s.wav")
        assert "- File Name: s.wav" in copied(port) and "# Audio Stream 1" in copied(port)
        press(port, session, view, "Copy File Path", "s.wav")
        assert copied(port) == str(data / "media" / "s.wav")
        # What is shown is remembered.
        _, view = port.open("index")
        assert any(a["title"] == "Show Preview Image" for a in view["actions"])


def test_ffmpeg_without_a_selection(data):
    with ffmpeg(data, "a.wav", effects={"host.selection.read": Exception("nothing selected")}) as port:
        session, view = port.open("index")
        assert "No Files Selected" in says(view)
        view = press(port, session, view, "Choose Files…")
        assert "at least one file" in notice(press(port, session, view, "Show Files", files=[]))
        view = press(port, session, port.request("session.call", sessionId=session, operation="extension:invoke-action", payload={"actionId": "old"}),
                     "Show Files", files=[str(data / "media" / "a.wav"), "relative.wav"])
        assert titles(view) == ["a.wav"]


def test_ffmpeg_loudness_and_peak(data):
    media = data / "media"
    with ffmpeg(data, "s.wav", "silent.wav", "hot.wav") as port:
        session, view = port.open("index")
        press(port, session, view, "Measure Loudness", "s.wav")
        view = finished(port, session)
        assert facts(view, "s.wav")["Integrated"] == "-20.0 LUFS" and facts(view, "s.wav")["True Peak"] == "-5.0 dBTP", facts(view, "s.wav")
        assert "-20.0 LUFS" in job(view)["Status"]

        def submit(row, form, button, **values):
            view = press(port, session, port.refresh(session) if not port_view else port_view[0], form, row)
            port_view[:] = [press(port, session, view, button, **values)]
            if "Started" not in notice(port_view[0]):
                return notice(port_view[0])
            port_view[:] = [finished(port, session)]
            return job(port_view[0])
        port_view = [view]
        # Plain gain fits below the ceiling, a higher target does not, unless limited.
        done = submit("s.wav", "Normalize Loudness…", "Normalize Loudness", target="-18", ceiling="-1", over="stop")
        assert "+2.0 dB, now -18.0 LUFS, true peak -3.0 dBTP" in done["Status"] and done["File"] == str(media / "s_-18LUFS.wav"), done
        assert "volume=2.000dB,aresample=dither_method=triangular_hp" in runs(data, "volume=")[0] and "-c:a pcm_s16le -ar 44100" in runs(data, "volume=")[0]
        assert "above the ceiling" in submit("s.wav", "Normalize Loudness…", "Normalize Loudness", target="-14", ceiling="-1", over="stop")["Status"]
        # The new file is measured, and a missed target is said.
        limited = submit("s.wav", "Normalize Loudness…", "Normalize Loudness", target="-14", ceiling="-1", over="limit")["Status"]
        assert "now -17.0 LUFS" in limited and "target of -14.0 LUFS was not reached" in limited, limited
        hot = submit("hot.wav", "Normalize Peak…", "Normalize Peak", target="-3", peak="sample")["Status"]
        assert "peak now at -1.0 dBFS instead of -3.0 dBFS" in hot, hot
        assert "loudnorm=I=-14:TP=-1:LRA=50:measured_I=-20:measured_TP=-5" in runs(data, "measured_I")[0]
        assert "silent" in submit("silent.wav", "Normalize Loudness…", "Normalize Loudness", target="-14", ceiling="-1", over="limit")["Status"]
        assert "gain" not in json.dumps(submit("s.wav", "Normalize Peak…", "Normalize Peak", target="-1", peak="sample"))
        assert "volume=5.000dB" in runs(data, "volume=")[-1]
        assert "silent" in submit("silent.wav", "Normalize Peak…", "Normalize Peak", target="-1", peak="true")["Status"]
        port_view[:] = [press(port, session, port_view[0], "Refresh")]
        assert "a number from -70 to 0" in submit("s.wav", "Normalize Loudness…", "Normalize Loudness", target="много", ceiling="-1", over="stop")
        view = back(port, session, port_view[0])
        # The last values come back.
        view = press(port, session, view, "Normalize Peak…", "s.wav")
        assert items(view, "Form.Dropdown")[0]["defaultValue"] == "true"
    assert sorted(p.name for p in media.iterdir()) == ["hot.wav", "hot_peak-3dB.wav", "s.wav", "s_-14LUFS.wav", "s_-18LUFS.wav", "s_peak-1dB.wav", "silent.wav"]
    assert (media / "s.wav").read_bytes() == b"original"


def test_ffmpeg_trims_silence(data):
    with ffmpeg(data, "s.wav", "loud.wav") as port:
        session, view = port.open("index")
        for name, where, expected in [("s.wav", "both", "Cut 1.40 s at the start and 0.90 s"), ("loud.wav", "both", "no silence")]:
            form = press(port, session, view, "Trim Silence…", name)
            press(port, session, form, "Trim Silence", where=where, threshold="-60", keep="100")
            view = finished(port, session)
            assert expected in job(view)["Status"], job(view)
        assert "atrim=start=1.400000:end=9.100000,asetpts=PTS-STARTPTS" in runs(data, "atrim")[0]
        press(port, session, view, "Copy File Path", "s.wav")
    assert sorted(p.name for p in (data / "media").iterdir()) == ["loud.wav", "s.wav", "s_trimmed.wav"]


def test_ffmpeg_edits_videos_and_cancels(data):
    media = data / "media"
    with ffmpeg(data, "v.mov", "broken.mp4", "slow.mp4") as port:
        session, view = port.open("index")
        assert facts(view, "slow.mp4")["Type"] == "Video, No Audio"
        for _ in range(2):
            press(port, session, view, "Rotate Left", "v.mov")
            view = finished(port, session)
            assert "Rotated" in job(view)["Status"]
        press(port, session, view, "Show Result in Folder")
        assert used(port, "host.shell.reveal") == [{"path": str(media / "v_rotate_left (2).mov")}]
        press(port, session, view, "Convert to Video Loop", "v.mov")
        view = finished(port, session)
        assert job(view)["File"] == str(media / "v_videoloop.mp4")
        assert "transpose=2,scale=trunc" in runs(data, "transpose")[0] and "-an -c:v libx264" in runs(data, "libx264")[0]
        press(port, session, view, "Rotate 180°", "broken.mp4")
        view = finished(port, session)
        assert "moov atom not found" in job(view)["Status"]
        before = sorted(media.iterdir())
        press(port, session, view, "Rotate Right", "slow.mp4")
        view = screen(port, session, lambda v: job(v)["Status"] == "42%", "progress")
        assert len(list(media.iterdir())) == len(before) + 1
        busy = press(port, session, view, "Rotate Right", "v.mov")
        assert "already running" in notice(busy)
        press(port, session, busy, "Cancel")
        view = screen(port, session, lambda v: job(v)["Status"] == "Cancelled", "cancelled")
        assert sorted(media.iterdir()) == before


def test_ffmpeg_real(data):
    real = shutil.which("ffmpeg")
    if not real or not shutil.which("ffprobe"):
        print("     skipped: FFmpeg is not installed")
        return
    media = data / "media"
    media.mkdir()
    make = [real, "-loglevel", "error", "-f", "lavfi", "-i"]
    subprocess.run([*make, "sine=f=440:d=2,volume=-10dB,adelay=1000:all=1,apad=pad_dur=1", "-c:a", "pcm_s16le", str(media / "Звук.wav")], check=True)
    subprocess.run([real, "-loglevel", "error", "-i", str(media / "Звук.wav"), "-c:a", "flac", str(media / "s.flac")], check=True)
    subprocess.run([*make, "testsrc=s=65x49:d=1:r=10", "-f", "lavfi", "-i", "sine=d=1", "-pix_fmt", "yuv444p", "-c:a", "aac", str(media / "v.mov")], check=True)

    def probe(name):
        out = subprocess.run(["ffprobe", "-v", "error", "-of", "json", "-show_streams", "-show_format", str(media / name)], capture_output=True, check=True)
        found = json.loads(out.stdout)
        return {s["codec_type"]: s for s in found["streams"]}, float(found["format"]["duration"])
    paths = [str(media / name) for name in ["Звук.wav", "s.flac", "v.mov"]]
    with drive(data, "ffmpeg", effects={"host.selection.read": paths}) as port:
        session, view = port.open("index")
        view = screen(port, session, lambda v: all(picture(v, n) for n in ["Звук.wav", "s.flac", "v.mov"]), "real previews", 60)
        press(port, session, view, "Measure Loudness", "Звук.wav")
        view = finished(port, session)
        before = float(facts(view, "Звук.wav")["Integrated"].split()[0])
        assert -60 < before < -10, before

        def edit(row, title, button=None, **values):
            nonlocal view
            view = press(port, session, view, title, row)
            if button:
                view = press(port, session, view, button, **values)
            view = finished(port, session)
            assert "File" in job(view), job(view)
            return Path(job(view)["File"]).name
        assert edit("Звук.wav", "Trim Silence…", "Trim Silence", where="both", threshold="-60", keep="0") == "Звук_trimmed.wav"
        assert 1.9 < probe("Звук_trimmed.wav")[1] < 2.1, probe("Звук_trimmed.wav")
        assert edit("s.flac", "Normalize Peak…", "Normalize Peak", target="-3", peak="sample") == "s_peak-3dB.flac"
        streams, _ = probe("s_peak-3dB.flac")
        assert (streams["audio"]["codec_name"], streams["audio"]["sample_fmt"], streams["audio"]["sample_rate"]) == ("flac", "s16", "44100"), streams
        assert edit("Звук.wav", "Normalize Loudness…", "Normalize Loudness", target="-10", ceiling="-9", over="limit") == "Звук_-10LUFS.wav"
        assert "was not reached" in job(view)["Status"], job(view)
        assert edit("v.mov", "Rotate Left") == "v_rotate_left.mov"
        streams, _ = probe("v_rotate_left.mov")
        assert (streams["video"]["width"], streams["video"]["height"], streams["audio"]["codec_name"]) == (48, 64, "aac"), streams
        assert edit("v.mov", "Convert to Video Loop") == "v_videoloop.mp4"
        streams, _ = probe("v_videoloop.mp4")
        assert streams["video"]["height"] == 1080 and streams["video"]["pix_fmt"] == "yuv420p" and "audio" not in streams, streams
    assert not [p for p in media.iterdir() if p.name.startswith(".tezbar")]


# --- Microsoft OneDrive -----------------------------------------------------------------------

LOGIN, GRAPH = "POST login.microsoftonline.com/common/oauth2/v2.0", "graph.microsoft.com/v1.0"
SECRETS = ["devSECRET", "accSECRET1", "accSECRET2", "refSECRET"]
APP_ID, UNKNOWN_ID = "11111111-2222-3333-4444-555555555555", "99999999-2222-3333-4444-555555555555"


class Cloud(Site):
    """A small OneDrive. `self.pending` answers that are still to come before the sign-in is through."""

    def __init__(self, kind="business"):
        self.kind, self.pending, self.token, self.log = kind, 0, "accSECRET1", []
        super().__init__({
            f"{LOGIN}/devicecode": self.device,
            f"{LOGIN}/token": self.sign_in,
            **{f"GET {GRAPH}{path}": self.signed(answer) for path, answer in {
                "/me/drive": lambda q: {"id": "d1", "name": "OneDrive", "driveType": self.kind},
                "/me/followedSites": lambda q: {"value": [{"id": "site,1", "displayName": "Команда"}, {"id": "site2", "displayName": "Closed"}]},
                "/sites/site,1/drives": lambda q: {"value": [{"id": "d2", "name": "Documents", "driveType": "documentLibrary"}]},
                "/drives/d1/root/children": lambda q: {"value": [self.file("f1", "Letters", folder=True), self.file("x1", "Отчёт.docx")], "@odata.nextLink": f"https://{GRAPH}/next/page"},
                "/next/page": lambda q: {"value": [self.file("x2", "photo.jpg")]},
                "/drives/d2/root/children": lambda q: {"value": [self.file("s1", "shared.txt")]},
                "/drives/d1/items/f1/children": lambda q: {"value": []},
                "/drives/d1/items/deep/children": lambda q: {"value": [self.file("x3", "deep.txt")]},
                "/drives/d1/items/f1": lambda q: {"webUrl": "https://onedrive.example/f1", "parentReference": {"path": "/drives/d1/root:"}},
                "/drives/d1/items/deep": lambda q: {"parentReference": {"id": "f1", "name": "Letters", "path": "/drives/d1/root:/Letters"}},
                "/drives/d1/items/x1": lambda q: {"name": "Отчёт.docx", "@microsoft.graph.downloadUrl": "https://files.example/x1?sig=1"},
                "/drives/d1/root/search(q='it''s')": lambda q: {"value": [self.file("deep", "it's deep", folder=True)]},
                "/me/insights/used": self.used,
            }.items()},
            "GET files.example/x1": (200, b"document", {"Content-Type": "application/octet-stream"}),
            f"POST {GRAPH}/drives/d1/items/x1/createLink": self.signed(lambda q: {"link": {"webUrl": "https://share.example/abc"}}),
            f"DELETE {GRAPH}/drives/d1/items/x1": self.signed(lambda q: (204, "")),
            f"POST {GRAPH}/$batch": self.batch,
        })

    @staticmethod
    def file(key, name, folder=False, drive="d1"):
        kind = {"folder": {"childCount": 3}} if folder else {"file": {"mimeType": "text/plain"}, "webDavUrl": f"https://dav.example/{key}"}
        return {"id": key, "name": name, "size": 1500, "webUrl": f"https://onedrive.example/{key}", "lastModifiedDateTime": "2026-05-01T10:00:00Z",
                "createdBy": {"user": {"displayName": "Someone"}}, "parentReference": {"driveId": drive, "driveType": "business", "id": "f1", "path": "/drives/d1/root:/My%20Docs"}, **kind}

    def signed(self, answer):
        def check(query, body, headers):
            if headers.get("authorization") != f"Bearer {self.token}":
                return 401, {"error": {"code": "InvalidAuthenticationToken", "message": "expired"}}
            return answer(query)
        return check

    @staticmethod
    def device(query, body, headers):
        assert "client_secret" not in body and "offline_access" in body["scope"]
        if body["client_id"] != APP_ID:  # Microsoft's words about an application that does not exist
            return 400, {"error": "invalid_request", "error_description": "AADSTS50059: No tenant-identifying information found in either the request or implied by any provided credentials. Trace ID: 1"}
        return {"device_code": "devSECRET", "user_code": "ABC-123", "verification_uri": "https://login.microsoft.com/device", "expires_in": 900, "interval": 5}

    def sign_in(self, query, body, headers):
        if body["grant_type"] == "refresh_token":
            if body["refresh_token"] != "refSECRET":
                return 400, {"error": "invalid_grant"}
            self.token = "accSECRET2"
        elif self.pending:
            self.pending -= 1
            return 400, {"error": "authorization_pending"}
        assert body["client_id"] == APP_ID and (body["grant_type"] == "refresh_token" or body["device_code"] == "devSECRET")
        return {"access_token": self.token, "refresh_token": "refSECRET", "expires_in": 3600}

    def used(self, query):
        if self.kind == "personal":
            return 400, {"error": {"message": "not supported"}}
        entry = {"lastUsed": {"lastAccessedDateTime": "2026-06-01T10:00:00Z"}}
        ids = ["drives/d1/items/x1", "drives/d1/items/f1", "drives/d9/items/gone", "../evil", "drives/d1/items/x2"]
        return {"value": [{**entry, "resourceReference": {"type": "x", "id": i}} for i in ids]}

    def batch(self, query, body, headers):
        known = {"/drives/d1/items/x1": self.file("x1", "Отчёт.docx"), "/drives/d1/items/f1": self.file("f1", "Letters", folder=True), "/drives/d1/items/x2": self.file("x2", "photo.jpg")}
        answers = []
        for request in body["requests"]:
            found = known.get(request["url"].split("?")[0])
            answers.append({"id": request["id"], "status": 200 if found else 404, "body": found or {}})
        return {"responses": answers[::-1]}


def set_up(port, session, view, client=APP_ID, title="Enter Application ID…"):
    return press(port, session, press(port, session, view, title), "Save", client=client)


def signed_in(port, command="search-files", **options):
    session, view = port.open(command, **options)
    view = press(port, session, set_up(port, session, view), "Sign In")
    return session, port.refresh(session) if "Enter This Code" in says(view) else view


def test_onedrive_needs_an_application(data):
    cloud = Cloud()
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        for command in ["my-recent-files", "search-files"]:
            session, view = port.open(command)
            for part in ["Set Up Microsoft OneDrive", "personal Microsoft accounts", "public client flows", "delegated", "Files.ReadWrite.All", "No client secret"]:
                assert part in says(view), (part, says(view))
            assert [a["title"] for a in view["actions"]] == ["Open App Registrations", "Enter Application ID…"], view["actions"]
        press(port, session, view, "Open App Registrations")
        assert opened(port)[-1].startswith("https://portal.azure.com/#view/Microsoft_AAD_RegisteredApps/")
        # Something that is no ID is not saved.
        form = press(port, session, view, "Enter Application ID…")
        for bad in ["", "привет", APP_ID[:-1], f"{APP_ID} x"]:
            reply = press(port, session, form, "Save", client=bad)
            assert "looks like" in notice(reply), (bad, reply)
            form = port.act(session, "old")
        assert "Set Up Microsoft OneDrive" in says(port.open("search-files")[1]) and not cloud.calls
        # An ID that Microsoft does not know can be corrected.
        session, view = port.open("search-files")
        view = set_up(port, session, view, UNKNOWN_ID)
        assert "Sign In to Microsoft" in says(view) and "Saved" in notice(view)
        assert "does not know this application ID" in notice(press(port, session, view, "Sign In"))
        assert cloud.sent("devicecode")[-1][2]["client_id"] == UNKNOWN_ID
        view = port.act(session, "old")
        form = press(port, session, view, "Change Application ID…")
        assert items(form, "Form.TextField")[0]["defaultValue"] == UNKNOWN_ID
        view = press(port, session, form, "Save", client=f" {APP_ID.upper()} ")
        assert "ABC-123" in says(press(port, session, view, "Sign In"))
        assert cloud.sent("devicecode")[-1][2]["client_id"] == APP_ID


def test_onedrive_sign_in(data):
    cloud = Cloud()
    cloud.pending = 1
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        session, view = port.open("search-files")
        view = set_up(port, session, view)
        assert "Sign In to Microsoft" in says(view) and not cloud.calls
        cloud.down = (503, "")
        assert "HTTP 503" in notice(press(port, session, view, "Sign In"))
        cloud.down = None
        view = press(port, session, port.act(session, "old"), "Sign In")
        assert "ABC-123" in says(view) and view["refreshMs"] == 5000
        press(port, session, view, "Copy Code and Open Sign-In Page")
        assert copied(port) == "ABC-123" and opened(port) == ["https://login.microsoft.com/device"]
        assert "ABC-123" in says(port.refresh(session))
        view = port.refresh(session)
        assert titles(view) == ["Letters", "Отчёт.docx"] and view["refreshMs"] is None
        # Nothing happens by the clock any more, and the sign-in lasts.
        count = len(cloud.calls)
        assert port.refresh(session)["mode"] != "view" and len(cloud.calls) == count
        assert titles(port.open("search-files")[1]) == ["Letters", "Отчёт.docx"]
        view = press(port, session, view, "Sign Out")
        assert "Sign In to Microsoft" in says(view)
        # Another ID ends the sign-in made with the old one.
        view = press(port, session, view, "Sign In")
        assert titles(port.refresh(session)) == ["Letters", "Отчёт.docx"]
        press(port, session, port.act(session, "old"), "Sign Out")
        view = set_up(port, session, port.act(session, "old"), UNKNOWN_ID, "Change Application ID…")
        assert "Sign In to Microsoft" in says(view) and "Sign In to Microsoft" in says(port.open("search-files")[1])


def test_onedrive_declined_sign_in(data):
    cloud = Cloud()
    cloud.table[f"{LOGIN}/token"] = (400, {"error": "authorization_declined"})
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        session, view = port.open("my-recent-files")
        press(port, session, set_up(port, session, view), "Sign In")
        view = port.refresh(session)
        assert "declined" in says(view) and any(a["title"] == "Sign In" for a in view["actions"])


def test_onedrive_browse_and_search(data):
    cloud = Cloud()
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        session, view = signed_in(port)
        assert view["root"]["props"]["pagination"]["hasMore"] and "some SharePoint sites" in list(sections(view))[0]
        known = facts(view, "Отчёт.docx")
        assert (known["Where"], known["Size"], known["Created By"], known["Drive"]) == ("My Docs", "1.5 KB", "Someone", "OneDrive for Business"), known
        view = more(port, session)
        assert titles(view) == ["Letters", "Отчёт.docx", "photo.jpg"] and "pagination" not in view["root"]["props"]
        for title, target in [("Open in Browser", "https://onedrive.example/x1"), ("Open in Word", "ms-word:ofe|u|https://dav.example/x1"), ("Reveal in OneDrive for Business", "https://onedrive.example/f1")]:
            press(port, session, view, title, "Отчёт.docx")
            assert opened(port)[-1] == target
        press(port, session, view, "Copy Direct Link", "Отчёт.docx")
        assert copied(port) == "https://onedrive.example/x1"
        view = press(port, session, view, "Enter Directory", "Letters")
        assert "This Folder Is Empty" in says(view) and "OneDrive for Business › Letters" in says(view)
        view = back(port, session, view)
        assert titles(view) == ["Letters", "Отчёт.docx"]
        # From a search result deep down, the way up is asked from the service.
        view = port.search(session, "it's")
        assert titles(view) == ["it's deep"]
        view = press(port, session, view, "Enter Directory", "it's deep")
        assert titles(view) == ["deep.txt"] and view["root"]["props"]["searchText"] == ""
        view = press(port, session, view, "Go to Parent Directory", "deep.txt")
        assert "› Letters" in says(view)
        view = press(port, session, view, "Go to Parent Directory")
        assert titles(view) == ["Letters", "Отчёт.docx"]
        press(port, session, view, "Sort Search by Last Modified", "Letters")
        port.search(session, "it's")
        assert cloud.calls[-1][1]["$orderby"] == "lastModifiedDateTime desc"
        view = choose(port, session, port.search(session, ""), "d2")
        assert titles(view) == ["shared.txt"]
        assert titles(port.open("search-files")[1]) == ["shared.txt"], "the drive is remembered"


def test_onedrive_recovers_and_renews(data):
    cloud = Cloud("personal")
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        signed_in(port)
        _, view = fails_then_recovers(port, cloud, "search-files", "not valid JSON")
        assert titles(view) == ["Letters", "Отчёт.docx"] and "searchBarAccessory" not in view["root"]["props"]
        # The service no longer accepts the token: it is renewed without a question.
        cloud.token = "other"
        session, view = port.open("search-files")
        assert titles(view) == ["Letters", "Отчёт.docx"] and cloud.token == "accSECRET2"
        more_down = cloud.table.pop(f"GET {GRAPH}/next/page")
        view = more(port, session)
        assert "Not Found" in notice(view) and len(titles(view)) == 2
        cloud.table[f"GET {GRAPH}/next/page"] = more_down
        assert len(titles(more(port, session))) == 3
        # A sign-in that has ended leads back to the sign-in page.
        cloud.token = "other"
        cloud.table[f"{LOGIN}/token"] = (400, {"error": "invalid_grant"})
        _, view = port.open("search-files")
        assert "Refresh to sign in again" in says(view)
        assert "Sign In to Microsoft" in says(press(port, _, view, "Refresh"))


def test_onedrive_share_and_delete_ask_first(data):
    cloud = Cloud()
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        session, view = signed_in(port, preferences={"sharePermission": "view"})
        port.say["response"] = 0
        press(port, session, view, "Delete File", "Отчёт.docx")
        links = press(port, session, view, "Share Link…", "Отчёт.docx")
        assert [len(rows) for rows in sections(links).values()] == [4, 5]
        press(port, session, links, "Create and Copy Link", "Expires in 7 days")
        assert not cloud.sent("createLink") and not cloud.sent("DELETE") and not used(port, "host.clipboard.write")
        assert "Отчёт.docx" in used(port, "host.dialog.confirm")[0]["message"]
        port.say["response"] = 1
        view = press(port, session, links, "Create and Copy Link", "Expires in 7 days")
        (_, _, body, _), = cloud.sent("createLink")
        assert (body["type"], body["scope"]) == ("view", "anonymous") and body["expirationDateTime"].endswith("Z")
        assert copied(port) == "https://share.example/abc" and "Link Copied" in notice(view)
        cloud.table[f"POST {GRAPH}/drives/d1/items/x1/createLink"] = (403, {"error": {"message": "Sharing is turned off"}})
        links = press(port, session, view, "Share Link…", "Отчёт.docx")
        assert "Sharing is turned off" in notice(press(port, session, links, "Create and Copy Link", "Never expires"))
        assert "expirationDateTime" not in cloud.sent("createLink")[-1][2]
        view = back(port, session, port.act(session, "old"))
        view = press(port, session, view, "Delete File", "Отчёт.docx")
        assert "Deleted" in notice(view) and len(cloud.sent("DELETE")) == 1


def test_onedrive_download(data):
    cloud = Cloud()
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        session, view = signed_in(port)
        for _ in range(2):
            press(port, session, view, "Download File", "Отчёт.docx")
            view = finished(port, session)
            assert job(view)["Status"] == "Downloaded", job(view)
        press(port, session, view, "Show Result in Folder")
        assert used(port, "host.shell.reveal")[0]["path"].endswith("Отчёт (2).docx")
        assert all("authorization" not in call[3] for call in cloud.sent("files.example"))
        cloud.table["GET files.example/x1"] = (403, "")
        press(port, session, view, "Download File", "Отчёт.docx")
        assert "HTTP 403" in job(finished(port, session))["Status"]
    assert saved(data / "Downloads") == {"Отчёт.docx": b"document", "Отчёт (2).docx": b"document"}


def test_onedrive_upload(data):
    cloud, stored, parts = Cloud(), {}, []
    folder = data / "Папка"
    folder.mkdir()
    (folder / "a b#.txt").write_bytes(b"small")
    big = data / "big.bin"
    big.write_bytes(bytes(range(256)) * 24_000)  # 6.1 MB, two parts

    def put(name):
        return lambda q, body, h: stored.update({name: (body, q["@microsoft.graph.conflictBehavior"])}) or (201, {"id": "n"})

    def part(query, body, headers):
        assert "authorization" not in headers
        parts.append((headers["content-range"], len(body)))
        return (503, "") if len(parts) == 2 else (202 if len(parts) == 1 else 201, {})
    cloud.table |= {
        f"GET {GRAPH}/drives/d1/root:/big.bin": cloud.signed(lambda q: {"id": "old"}),
        f"POST {GRAPH}/drives/d1/root/children": cloud.signed(lambda q: {"id": "new"}),
        f"PUT {GRAPH}/drives/d1/items/new:/a b#.txt:/content": put("a"),
        f"POST {GRAPH}/drives/d1/root:/big.bin:/createUploadSession": cloud.signed(lambda q: {"uploadUrl": "https://up.example/s?tok=1"}),
        "PUT up.example/s": part, "DELETE up.example/s": (204, ""),
    }
    chosen = [str(folder), str(big)]
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        session, view = signed_in(port)
        form = press(port, session, view, "Upload to Current Directory…")
        assert "at least one" in notice(press(port, session, form, "Upload", items=[]))
        port.say["response"] = 0
        press(port, session, port.act(session, "old"), "Upload", items=chosen)
        assert "big.bin" in used(port, "host.dialog.confirm")[0]["message"] and not cloud.sent("POST graph")
        port.say["response"] = 1
        view = press(port, session, port.act(session, "old"), "Upload", items=chosen)
        assert "Upload Started" in notice(view)
        view = finished(port, session)
        assert job(view)["Status"] == "Uploaded 2 files", job(view)
        assert stored == {"a": (b"small", "rename")}
        assert parts == [("bytes 0-5242879/6144000", 5242880), *[("bytes 5242880-6143999/6144000", 901120)] * 2], parts
        # A refusal in the middle says how far it came, and ends the unfinished upload.
        cloud.table["PUT up.example/s"] = (400, "")
        form = press(port, session, view, "Upload to Current Directory…", "Letters")
        press(port, session, form, "Upload", items=[str(big)])
        assert "0 of 1 uploaded" in job(finished(port, session))["Status"] and cloud.sent("DELETE up.example")


def test_onedrive_recent(data):
    cloud = Cloud()
    with drive(data, "microsoft-onedrive", cloud, SECRETS) as port:
        session, view = signed_in(port, "my-recent-files")
        assert titles(view) == ["Отчёт.docx", "photo.jpg"] and "2026" in facts(view, "Отчёт.docx")["Last Accessed"]
        assert not any(a["title"] in ("Enter Directory", "Upload to Current Directory…") for a in view["actions"])
        assert "evil" not in json.dumps(cloud.sent("$batch")[0][2])
        cloud.kind = "personal"
        assert "Not Available" in says(press(port, session, view, "Refresh"))
        cloud.down = (500, "")
        assert "HTTP 500" in says(press(port, session, port.act(session, "old"), "Refresh"))


run(globals())
