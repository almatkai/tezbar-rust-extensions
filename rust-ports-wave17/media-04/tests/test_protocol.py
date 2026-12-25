"""Protocol tests for the media-04 lane. Run through tools/verify.py.

Every request goes to a local server, and every link, copy and question to this file. The home
folder and the programs aws, gcloud and az are stand-ins in the folder of the test.
"""
import base64
from contextlib import contextmanager
import json
import os
from pathlib import Path
import struct
import sys
import time
from urllib.parse import parse_qsl, unquote
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, check_view, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
KEY = "test-key-abc"


# --- helpers ----------------------------------------------------------------------------------

class Recorder(Port):
    """Keeps the last answer, also when a test expected a failure notice in it."""
    last = None

    def _frame(self, timeout):
        frame = super()._frame(timeout)
        if frame.get("type") == "response":
            self.last = frame.get("result")
        return frame


class Site:
    """Canned answers by "METHOD host/path"; a "*" at the end stands for any rest. An answer is JSON
    data or text, a finished (status, body), or a function of (query, body, headers) returning one."""

    def __init__(self, table):
        self.table, self.down, self.calls, self.queries = table, None, [], []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        self.queries.append(query)
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode())) if "urlencoded" in headers.get("content-type", "") else body
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if answer is None:
            answer = next((a for k, a in self.table.items() if k.endswith("*") and key.startswith(k[:-1])), None)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, key):
        """The calls to exactly this place, or below it with a "*"."""
        return [c for c in self.calls if c[0] == key or key.endswith("*") and c[0].startswith(key[:-1])]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, a host call other than a copy, or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.selection.read": [],
            "host.shell.openWithApp": True, "host.shell.reveal": True, "host.clipboard.writeFiles": True,
            "host.clipboard.read": {}, "host.apps.list": [], "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site or Site({})) as (origin, _):
        port = Recorder(BINS, LANE, slug, data / "store", host, origin, {"TEZBAR_W17_HOME": str(data / "home"), **(env or {})})
        with port:
            port.say, port.views, replies, inner = say, {}, [], port.request

            def request(method, **params):
                reply = inner(method, **params)
                replies.append(port.last)
                if isinstance(port.last, dict) and port.last.get("root"):
                    port.views[params.get("sessionId")] = port.last
                    # The harness knows neither the back and menu actions nor a view that came with
                    # an expected failure, and would call them actions of an earlier view.
                    props = port.last["root"]["props"]
                    menu = ((props.get("searchBarAccessory") or {}).get("props") or {}).get("actionId")
                    port.offered[params.get("sessionId")] = {a["id"] for a in port.last["actions"]} | {props.get("backActionId"), menu}
                return reply
            port.request = request
            yield port
        shown = json.dumps([replies, [c for c in port.calls if c[0] != "host.clipboard.write"]], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in (data / "store").rglob("*"):
        if file.is_file():
            raw = file.read_bytes()
            for secret in secrets:
                assert secret.encode() not in raw, f"{secret} is readable in {file.name}"


def item(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, row=None, kind="List.Item", /, **values):
    """Presses an action in the view on the screen, which is newer than `view` when an answer that
    was not looked at has drawn it again."""
    view = port.views.get(session, view)
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def fails(port, session, view, title, words, row=None, kind="List.Item", /, **values):
    """Presses an action that must fail with `words`, and gives the view that came with the notice."""
    press(port, session, view, title, row, kind, error=words, **values)
    return check_view(port.last) if port.last.get("mode") == "view" else view


def choose(port, session, view, value):
    view = port.views.get(session, view)
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def facts(view, row=None):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row) if row else view["root"]
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def about(view, row):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
    return next(n["props"]["markdown"] for n in nodes(root) if n["type"] == "List.Item.Detail").replace("\\", "")


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, root["type"] + ".EmptyView"))


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["props"].get("id") == name)


def offers(view, row=None, kind="List.Item"):
    ids = item(view, row, kind)["actionIds"] if row else [a["id"] for a in view["actions"]]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def notes(view, row, kind="List.Item"):
    return [a["text"] for a in item(view, row, kind)["accessories"]]


def sections(view, kind="List.Section"):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == kind}


def back(port, session, view):
    view = port.views.get(session, view)
    return port.act(session, view["root"]["props"]["backActionId"])


def used(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params["target"] for params in used(port, "host.shell.open")]


def copied(port):
    return used(port, "host.clipboard.write")[-1]["text"]


def asked(port):
    return used(port, "host.dialog.confirm")


def until(what, probe, seconds=25):
    deadline = time.time() + seconds
    while time.time() < deadline:
        found = probe()
        if found:
            return found
        time.sleep(0.05)
    raise AssertionError(f"Timed out: {what}")


def redrawn(port, session, wanted):
    """Asks for a new drawing, as the app does by the clock, until a view has what is wanted."""
    def probe():
        view = port.refresh(session)
        return view if view.get("root") and wanted(view) else None
    return until("a new drawing", probe)


def survives(port, site, start, denied="did not accept"):
    """`start()` opens a view while the service is broken. Then it is broken in other ways, and at
    last it works. Each time "Refresh" asks again."""
    session = view = None
    broken = [(503, "<h1>down</h1>", "HTTP 503"), (200, "no data", "could not be read"), (200, 7, "could not be read"),
              (404, "", "HTTP 404"), (401, "", denied)]
    for status, body, words in broken:
        site.down = (status, body)
        if session is None:
            session, view = start()
        else:
            view = press(port, session, view, "Refresh")
        assert words.lower() in says(view).lower() and not titles(view) and not titles(view, "Grid.Item"), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    assert "Open Settings" in offers(view)
    site.down = (429, "", {"Retry-After": "60"})
    view = press(port, session, view, "Refresh")
    assert "limits" in says(view).lower(), says(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def png(width, height, color):
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + bytes(color) * width for _ in range(height))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


GIF = base64.b64decode("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7")
PLAYER = [{"name": "VLC", "path": "/Applications/VLC.app", "bundleId": "org.videolan.vlc"}, {"name": "Notes", "path": "/Applications/Notes.app"}]


# --- Real-Debrid ------------------------------------------------------------------------------

RD = "api.real-debrid.com/rest/1.0"
RD_KEY = {"api_token": KEY}
MAGNET = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=film"
FILM = {"id": "D1", "filename": "Фильм 🎬.mkv", "mimeType": "video/x-matroska", "filesize": 2048, "host": "hoster.example", "link": "https://hoster.example/f",
        "download": "https://dl.example/d/1", "generated": "2026-01-02T03:04:05.000Z"}
ZIP = {"id": "D2", "filename": "files.zip", "mimeType": "application/zip", "filesize": 0, "host": "real-debrid.com", "link": "https://x.example/", "download": "https://dl.example/d/2"}


def debrid():
    downloads = [FILM, ZIP, None]
    torrents = [{"id": "T1", "filename": "Waiting", "status": "waiting_files_selection", "progress": 0, "bytes": 4096}, {"id": "T2", "filename": "Готово", "status": "downloaded", "progress": 100, "bytes": 10}]
    files = [{"id": 1, "path": "/a/one.mkv", "bytes": 1024, "selected": 0}, {"id": 2, "path": "/a/two.srt", "bytes": 10, "selected": 0}]

    def drop(where, name):
        def answer(*_):
            where[:] = [one for one in where if not one or one["id"] != name]
            return 204, b""
        return answer
    return Site({
        f"GET {RD}/downloads": lambda *_: downloads, f"GET {RD}/torrents": lambda *_: torrents,
        f"DELETE {RD}/downloads/delete/D1": drop(downloads, "D1"), f"DELETE {RD}/torrents/delete/T2": drop(torrents, "T2"),
        f"GET {RD}/streaming/mediaInfos/D1": {"filename": "The Film", "year": 2020, "type": "movie", "size": 2048, "duration": 3725, "availableFormats": {"m3u8": "m3u8"}, "backdrop_path": "https://img.example/b.jpg"},
        f"GET {RD}/torrents/info/T1": lambda *_: {**torrents[0], "files": files}, f"GET {RD}/torrents/info/NEW": {"id": "NEW", "filename": "New", "status": "waiting_files_selection", "files": files},
        f"GET {RD}/torrents/info/T2": {**torrents[1], "files": [{**files[0], "selected": 1}, files[1]], "links": ["https://real-debrid.com/d/1", "https://real-debrid.com/d/2"]},
        f"POST {RD}/torrents/selectFiles/T1": (204, b""), f"POST {RD}/torrents/selectFiles/NEW": (204, b""),
        f"POST {RD}/unrestrict/link": lambda _, sent, __: {"id": "D3", "filename": "got " + sent["link"]},
        f"POST {RD}/torrents/addMagnet": (201, {"id": "NEW"}), f"PUT {RD}/torrents/addTorrent": (201, {"id": "NEW"}),
        f"GET {RD}/user": {"username": "someone", "email": "me@example.com", "type": "premium", "premium": 100, "points": 1500, "expiration": "2999-01-01T00:00:00.000Z"},
        f"GET {RD}/traffic": {"remote": {"left": 1073741824, "type": "gigabytes"}, "host.example": {"left": 3, "type": "links", "limit": 10, "reset": "daily"}},
    })


def test_real_debrid_downloads_are_played_copied_and_deleted(data):
    site = debrid()
    with drive(data, "real-debrid-manager", site, [KEY], {"host.apps.list": PLAYER}) as port:
        session, view = port.open("downloads", preferences={**RD_KEY, "item_limit": "50"})
        assert titles(view) == ["Фильм 🎬.mkv", "files.zip", "Untitled"] and notes(view, "Фильм 🎬.mkv") == ["2.0 KB"], titles(view)
        assert site.calls[0][1] == {"limit": "50"} and site.calls[0][3]["authorization"] == f"Bearer {KEY}"
        press(port, session, view, "Stream in VLC", "Фильм 🎬.mkv")
        assert used(port, "host.shell.openWithApp") == [{"path": "https://dl.example/d/1", "appPath": "/Applications/VLC.app"}]
        press(port, session, view, "Stream in Browser", "Фильм 🎬.mkv")
        press(port, session, view, "Open in Browser", "files.zip")
        assert opened(port) == ["https://real-debrid.com/streaming-D1", "https://dl.example/d/2"]
        press(port, session, view, "Copy Original Link", "Фильм 🎬.mkv")
        assert copied(port) == "https://hoster.example/f" and "Copy Original Link" not in offers(view, "files.zip")
        page = press(port, session, view, "Show More Details", "Фильм 🎬.mkv")
        assert "The Film (2020)" in says(page) and "https://img.example/b.jpg" in says(page)
        assert facts(page)["Duration"] == "01:02:05" and facts(page)["Media Type"] == "Movie", facts(page)
        port.say["response"] = 0
        press(port, session, page, "Delete Download")
        assert not site.sent("DELETE *") and "Фильм" in asked(port)[0]["message"]
        port.say["response"] = 1
        view = press(port, session, page, "Delete Download")
        assert len(site.sent("DELETE *")) == 1 and "Фильм 🎬.mkv" not in titles(view) and "Deleted" in notice(view)


def test_real_debrid_torrents_are_selected_sent_and_deleted(data):
    site = debrid()
    with drive(data, "real-debrid-manager", site, [KEY]) as port:
        session, view = port.open("torrents", preferences=RD_KEY)
        assert notes(view, "Waiting") == ["Waiting for File Selection", "4.0 KB"] and "Send to Downloads" not in offers(view, "Waiting")
        page = press(port, session, view, "View More Details", "Готово")
        assert "✅ a/one.mkv" in says(page) and "▫️ a/two.srt" in says(page) and facts(page)["Status"] == "Downloaded"
        view = back(port, session, page)
        pick = press(port, session, view, "Select Files", "Waiting")
        fails(port, session, pick, "Confirm Selection", "No Files Selected", "a/one.mkv")
        pick = press(port, session, pick, "Select", "a/two.srt")
        assert "1 of 2 selected" in sections(pick)
        view = press(port, session, pick, "Confirm Selection", "a/two.srt")
        assert [c[2] for c in site.sent(f"POST {RD}/torrents/selectFiles/T1")] == [{"files": "2"}] and "Files Selected" in notice(view)
        assert "2 files" in notice(press(port, session, view, "Send to Downloads", "Готово"))
        assert [c[2]["link"] for c in site.sent(f"POST {RD}/unrestrict/link")] == ["https://real-debrid.com/d/1", "https://real-debrid.com/d/2"]
        # The second of two links fails: it is neither tried again nor passed over in silence.
        site.table[f"POST {RD}/unrestrict/link"] = lambda _, sent, __: (503, {"error": "hoster_unavailable"}) if sent["link"].endswith("2") else {}
        fails(port, session, view, "Send to Downloads", "1 of 2 files were sent", "Готово")
        assert len(site.sent(f"POST {RD}/unrestrict/link")) == 4
        view = press(port, session, view, "Delete Torrent", "Готово")
        assert titles(view) == ["Waiting"] and len(asked(port)) == 1


def test_real_debrid_takes_links_magnets_and_files(data):
    site = debrid()
    file = data / "мой.torrent"
    file.write_bytes(b"d8:announce3:urle")
    with drive(data, "real-debrid-manager", site, [KEY]) as port:
        session, view = port.open("new-download", preferences=RD_KEY)
        view = fails(port, session, view, "Add to Real-Debrid", "Enter a link", link="", files=[])
        assert "Enter a link" in field(view, "link")["error"]
        view = fails(port, session, view, "Add to Real-Debrid", "neither a web address", link="два слова", files=[])
        assert field(view, "link")["defaultValue"] == "два слова"
        view = fails(port, session, view, "Add to Real-Debrid", "not both", link=MAGNET, files=[str(file)])
        assert not site.calls
        view = press(port, session, view, "Add to Real-Debrid", link=" https://hoster.example/x ", files=[])
        assert "got https://hoster.example/x" in notice(view) and field(view, "link")["defaultValue"] == ""
        port.say["response"] = 0
        press(port, session, view, "Add to Real-Debrid", link="", files=[str(file)])
        assert not site.sent("PUT *")
        port.say["response"] = 1
        pick = press(port, session, view, "Add to Real-Debrid", link="", files=[str(file)])
        call, = site.sent("PUT *")
        assert call[2] == b"d8:announce3:urle" and titles(pick) == ["a/one.mkv", "a/two.srt"]
        pick = press(port, session, pick, "Select All", "a/one.mkv")
        view = press(port, session, pick, "Confirm Selection", "a/one.mkv")
        assert site.sent(f"POST {RD}/torrents/selectFiles/NEW")[0][2] == {"files": "all"} and view["root"]["type"] == "Form"
        press(port, session, view, "Add to Real-Debrid", link=MAGNET, files=[])
        assert [c[2] for c in site.sent(f"POST {RD}/torrents/addMagnet")] == [{"magnet": MAGNET}]
        site.table[f"POST {RD}/unrestrict/link"] = (503, {"error": "hoster_unsupported"})
        view = back(port, session, view)
        fails(port, session, view, "Add to Real-Debrid", "not supported", link="https://no.example/x", files=[])
        assert len(site.sent(f"POST {RD}/unrestrict/link")) == 2


def test_real_debrid_sends_what_was_copied(data):
    site, board = debrid(), {"text": f" {MAGNET}\n"}
    with drive(data, "real-debrid-manager", site, [KEY], {"host.clipboard.read": lambda _: dict(board)}) as port:
        port.say["response"] = 0
        assert "Nothing Was Sent" in json.dumps(port.open("new-download-from-clipboard", preferences=RD_KEY)[1]) and not site.calls
        port.say["response"] = 1
        assert "Magnet Added" in json.dumps(port.open("new-download-from-clipboard", preferences=RD_KEY)[1])
        assert len(site.sent("POST *")) == 1 and "magnet:" in asked(port)[-1]["message"]
        board["text"] = "https://hoster.example/y"
        assert "Download Added" in json.dumps(port.open("new-download-from-clipboard", preferences=RD_KEY)[1])
        board["text"] = "просто текст"
        port.open("new-download-from-clipboard", preferences=RD_KEY, error="neither a web address")
        assert len(site.calls) == 2


def test_real_debrid_shows_the_account(data):
    site = debrid()
    with drive(data, "real-debrid-manager", site, [KEY]) as port:
        session, view = port.open("account-info", preferences=RD_KEY)
        known = facts(view)
        assert (known["Username"], known["Account"], known["Fidelity Points"]) == ("someone", "Premium", "1,500"), known
        assert "| Remote | 1.0 GB | – |" in says(view) and "| host.example | 3 links | 10 links / day |" in says(view), says(view)
        site.table[f"GET {RD}/traffic"] = (500, "")
        assert "HTTP 500" in says(press(port, session, view, "Refresh"))


def test_real_debrid_recovers(data):
    site = debrid()
    with drive(data, "real-debrid-manager", site, [KEY]) as port:
        _, view = port.open("torrents")
        assert "Enter the API token" in says(view) and not site.calls
        _, view = survives(port, site, lambda: port.open("torrents", preferences=RD_KEY), "did not accept the token")
        assert titles(view) == ["Waiting", "Готово"]


# --- TorrServer -------------------------------------------------------------------------------

NAS = "nas.example"
PASSWORD = "s3cret-pass"
HASH, OTHER = "ab12" * 10, "cd34" * 10
SERVER = {"torrserverUrl": "nas.example:8090/", "login": "me", "password": PASSWORD, "mediaPlayerApp": "VLC", "jackettParserUrl": "http://nas.example:9117", "jackettApiKey": KEY}


def torr():
    torrents = [{"hash": OTHER, "title": "Second", "torrent_size": 0}, {"hash": HASH, "title": "Фильм/1", "torrent_size": 2048}, {"hash": "../x", "title": "bad"}]

    def change(_, sent, headers):
        assert headers["authorization"] == "Basic " + base64.b64encode(f"me:{PASSWORD}".encode()).decode()
        if sent["action"] == "rem":
            torrents[:] = [t for t in torrents if t["hash"] != sent["hash"]]
            return ""
        return torrents if sent["action"] == "list" else {"hash": HASH, "title": sent["title"]}
    results = [{"Title": "Дом (2026)", "Seeders": 5, "Peers": 1200, "Size": 1048576, "TrackerId": "one", "CategoryDesc": "Movies", "PublishDate": "2026-01-02T00:00:00", "Details": "https://tracker.example/1", "Link": f"http://nas.example:9117/dl/one/?jackett_apikey={KEY}&file=x"},
               {"Title": "Magnet only", "Seeders": 50, "MagnetUri": MAGNET, "Tracker": "Two"}, {"Title": "Nobody has it", "Seeders": 0, "Link": "https://x.example"}, None]
    return Site({f"POST {NAS}/torrents": change, f"POST {NAS}/torrent/upload": {"hash": HASH}, f"GET {NAS}/api/v2.0/indexers/all/results": {"Results": results},
                 f"GET {NAS}/dl/one/": b"d4:infoe", f"GET {NAS}/": "<html>", f"GET {NAS}/download/80": b"x" * 100_000})


def test_torr_manager_lists_plays_and_removes(data):
    site = torr()
    with drive(data, "torr-manager", site, [KEY, PASSWORD], {"host.apps.list": PLAYER}) as port:
        session, view = port.open("list", preferences=SERVER)
        assert titles(view) == ["Second", "Фильм/1"] and notes(view, "Фильм/1") == ["2.0 KB"]
        press(port, session, view, "Open in VLC", "Фильм/1")
        call, = used(port, "host.shell.openWithApp")
        assert call["appPath"] == "/Applications/VLC.app" and call["path"] == f"http://nas.example:8090/stream/%D0%A4%D0%B8%D0%BB%D1%8C%D0%BC%2F1.m3u?link={HASH}&m3u&fn=file.m3u"
        view = press(port, session, view, "Add to Favorites", "Фильм/1")
        assert titles(view) == ["Фильм/1", "Second"]
        session, view = port.open("list", preferences=SERVER)
        assert notes(view, "Фильм/1") == ["2.0 KB", "★ Favorite"]
        port.say["response"] = 0
        press(port, session, view, "Remove Torrent", "Фильм/1")
        assert all(c[2]["action"] == "list" for c in site.calls)
        port.say["response"] = 1
        view = press(port, session, view, "Remove Torrent", "Фильм/1")
        assert titles(view) == ["Second"] and [c[2]["hash"] for c in site.calls if c[2]["action"] == "rem"] == [HASH]


def test_torr_manager_uploads_a_file(data):
    site = torr()
    good, bad = data / "кино.torrent", data / "bad.torrent"
    good.write_bytes(b"d4:infoe")
    bad.write_bytes(b"<html>")
    with drive(data, "torr-manager", site, [KEY, PASSWORD]) as port:
        session, view = port.open("upload", preferences=SERVER)
        view = fails(port, session, view, "Upload Torrent", "Choose a torrent file", torrentFile=[], title="", posterUrl="")
        view = fails(port, session, view, "Upload Torrent", "not a torrent file", torrentFile=[str(bad)], title="", posterUrl="")
        view = fails(port, session, view, "Upload Torrent", "Enter a web address", torrentFile=[str(good)], title="", posterUrl="poster")
        assert "error" in field(view, "posterUrl")
        port.say["response"] = 0
        press(port, session, view, "Upload Torrent", torrentFile=[str(good)], title="", posterUrl="")
        assert not site.calls
        port.say["response"] = 1
        view = press(port, session, view, "Upload Torrent", torrentFile=[str(good)], title="", posterUrl="https://img.example/p.jpg")
        call, = site.calls
        assert "Torrent Added" in notice(view) and b"d4:infoe" in call[2] and "кино.torrent".encode() in call[2] and b"https://img.example/p.jpg" in call[2] and b'name="save"' in call[2]
        site.table[f"POST {NAS}/torrent/upload"] = (500, "")
        fails(port, session, view, "Upload Torrent", "HTTP 500", torrentFile=[str(good)], title="Имя", posterUrl="")
        assert len(site.calls) == 2


def test_torr_manager_searches_with_jackett(data):
    site = torr()
    # The links of Jackett hold its key, so the key may be in an address that is opened.
    with drive(data, "torr-manager", site, [PASSWORD], {"host.apps.list": PLAYER}) as port:
        session, view = port.open("jackett-parser", preferences={**SERVER, "Movies": True, "TVHD": True})
        assert "at least 3 characters" in says(view)
        assert "at least 3" in says(port.search(session, "до")) and not site.calls
        view = port.search(session, "дом & сад")
        assert titles(view) == ["Magnet only", "Дом (2026)"] and site.calls[0][1]["Query"] == "дом & сад"
        assert f"apikey={KEY}&Category=2000&Category=5040" in site.queries[0]
        known = facts(view, "Дом (2026)")
        assert (known["Seeds"], known["Peers"], known["Size"], known["Tracker"], known["Publish Date"]) == ("5", "1,200", "1.0 MB", "one", "2026-01-02"), known
        assert KEY not in json.dumps(view), "the key is in the view"
        press(port, session, view, "Copy Magnet", "Magnet only")
        assert copied(port) == MAGNET and "Copy Magnet" not in offers(view, "Дом (2026)")
        port.say["response"] = 0
        press(port, session, view, "Add Torrent to Server", "Magnet only")
        assert not site.sent("POST *")
        port.say["response"] = 1
        assert "Torrent Added" in notice(press(port, session, view, "Add Torrent to Server", "Magnet only"))
        assert site.sent("POST *")[0][2] == {"action": "add", "title": "Magnet only", "link": MAGNET, "save_to_db": True}
        press(port, session, view, "Open in VLC", "Дом (2026)")
        upload, = site.sent(f"POST {NAS}/torrent/upload")
        assert b"d4:infoe" in upload[2] and b'name="save"' not in upload[2] and HASH in used(port, "host.shell.openWithApp")[0]["path"]
        press(port, session, view, "Open in Browser", "Дом (2026)")
        press(port, session, view, "Download Torrent File", "Дом (2026)")
        assert opened(port)[0] == "https://tracker.example/1" and "/dl/one/" in opened(port)[1]
        # A link that leads to a magnet, and one that leads round in circles.
        site.table[f"GET {NAS}/dl/one/"] = (302, "", {"Location": MAGNET})
        press(port, session, view, "Add Torrent to Server", "Дом (2026)")
        assert site.sent(f"POST {NAS}/torrents")[-1][2]["link"] == MAGNET
        site.table[f"GET {NAS}/dl/one/"] = (302, "", {"Location": "/dl/one/"})
        fails(port, session, view, "Add Torrent to Server", "redirected too often", "Дом (2026)")
        site.table[f"GET {NAS}/api/v2.0/indexers/all/results"] = (302, "", {"Location": "/UI/Login"})
        view = port.search(session, "other")
        assert "API key of Jackett" in says(view) and view["root"]["type"] == "List"
        site.table[f"GET {NAS}/api/v2.0/indexers/all/results"] = {"Results": []}
        assert "No Torrents Found" in says(port.search(session, "nothing"))


def test_torr_manager_tests_the_connection(data):
    site = torr()
    with drive(data, "torr-manager", site, [KEY, PASSWORD]) as port:
        session, view = port.open("test-connection", preferences=SERVER)
        assert titles(view)[:3] == ["Connection Status", "Login Status", "Connection Speed"]
        view = redrawn(port, session, lambda v: "All Checks Finished" in titles(v))
        assert notes(view, "Login Status") == ["Login successful"] and "Mbps" in notes(view, "All Checks Finished")[0]
        assert any(e.get("event") or e.get("type") for e in port.events), "nobody asked for a new drawing"
        site.down = (401, "")
        press(port, session, view, "Retry", "Login Status")
        view = redrawn(port, session, lambda v: "Login failed" in notes(v, "Login Status")[0])
        assert "All Checks Finished" not in titles(view)
        site.down = (500, "")
        press(port, session, view, "Retry", "Login Status")
        redrawn(port, session, lambda v: "HTTP 500" in notes(v, "Connection Status")[0])


def test_torr_manager_recovers(data):
    site = torr()
    with drive(data, "torr-manager", site, [KEY, PASSWORD]) as port:
        _, view = port.open("list")
        assert "Enter the address of your TorrServer" in says(view) and not site.calls
        session, view = survives(port, site, lambda: port.open("list", preferences={**SERVER, "mediaPlayerApp": "Missing Player"}), "did not accept the login")
        assert titles(view) == ["Second", "Фильм/1"]
        fails(port, session, view, "Open in Missing Player", "Application Not Found", "Second")


# --- Replicate --------------------------------------------------------------------------------

API = "api.replicate.com/v1"
TOKEN = {"token": KEY}
OTHER_KEY = "hf_typed_secret"
RED = png(500, 300, (250, 0, 0))
SCHEMA = {"components": {"schemas": {"Input": {"required": ["prompt"], "properties": {
    "prompt": {"type": "string", "title": "Prompt", "x-order": 0}, "steps": {"enum": [1, 4], "type": "integer", "default": 4, "x-order": 1},
    "image": {"type": "string", "format": "uri", "x-order": 2}, "seed": {"type": "integer", "x-order": 3, "maximum": 100}, "hd": {"type": "boolean", "default": True, "x-order": 4},
    "hf_token": {"type": "string", "format": "password", "x-order": 5}}}}}}


def model(name, runs, **more_fields):
    return {"owner": "acme", "name": name, "run_count": runs, "description": f"About {name}", "cover_image_url": "https://img.example/c.png", **more_fields}


def ran(name, status, **more_fields):
    return {"id": name, "model": "acme/paint", "status": status, "input": {"prompt": f"prompt of {name}"}, "created_at": "2026-01-02T03:04:05Z", **more_fields}


def replicate():
    lists = {"text-to-image": [model("paint", 2_500_000, default_example={"input": {"prompt": "кот 🐈"}, "output": ["https://replicate.delivery/ex.webp"]}, github_url="https://code.example/paint"), model("draw", 10)],
             "language-models": [model("write", 5_000)]}

    def collection(name):
        return lambda *_: {"name": name, "models": lists.get(name, [])}
    table = {f"GET {API}/collections/{name}": collection(name) for name in ("text-to-image", "image-editing", "language-models", "text-to-video", "upscale-images", "audio-generation")}
    return Site({**table,
        f"GET {API}/collections": {"results": [{"slug": "zoo", "name": "Zoo"}, {"slug": "language-models", "name": "Language models"}, {"slug": "text-to-image", "name": "Text to image"}], "next": None},
        f"GET {API}/collections/zoo": {"models": [model("zebra", 1)]}, f"GET {API}/search": {"models": [{"model": model("found", 7)}, {"model": {"owner": "..", "name": "x"}}]},
        f"GET {API}/models/acme/paint": {**model("paint", 1), "latest_version": {"id": "v1", "openapi_schema": SCHEMA}},
        f"POST {API}/predictions": (201, ran("p1", "starting")), f"POST {API}/models/acme/paint/predictions": (201, ran("p1", "starting")),
        f"POST {API}/files": (201, {"urls": {"get": "https://api.replicate.com/v1/files/f1"}}),
        f"GET {API}/predictions/p1": ran("p1", "processing", logs="10%|#\r20%|##\r"),
        "GET replicate.delivery/x/out.png": RED, "GET replicate.delivery/ex.webp": RED,
    })


def test_replicate_finds_models(data):
    site = replicate()
    with drive(data, "replicate", site, [KEY]) as port:
        session, view = port.open("replicate", preferences=TOKEN)
        assert titles(view) == ["Run a Model", "View Predictions", "Explore Models", "Dashboard", "Docs"] and not site.calls
        press(port, session, view, "Open in Browser", "Docs")
        assert opened(port) == ["https://replicate.com/docs"]
        view = press(port, session, view, "Run a Model", "Run a Model")
        assert sections(view) == {"Most Run": ["acme/paint", "acme/write", "acme/draw"]} and notes(view, "acme/paint") == ["2.5M runs"]
        menu = [n["props"]["title"] for n in nodes(view["root"]["props"]["searchBarAccessory"]) if n["type"] == "List.Dropdown.Item"]
        assert menu == ["Most Run", "Text to image", "Language models", "Zoo"]
        assert "ex.webp" in about(view, "acme/paint") and "кот 🐈" in about(view, "acme/paint") and "[Source](https://code.example/paint)" in about(view, "acme/paint")
        press(port, session, view, "Copy Example Prompt", "acme/paint")
        assert copied(port) == "кот 🐈"
        press(port, session, view, "Copy Model Name", "acme/draw")
        assert copied(port) == "acme/draw" and "Copy Example Prompt" not in offers(view, "acme/draw")
        view = choose(port, session, view, "zoo")
        assert sections(view) == {"Zoo": ["acme/zebra"]}
        view = port.search(session, "что-то & else")
        assert sections(view) == {"Results": ["acme/found"]} and site.sent(f"GET {API}/search")[0][1] == {"query": "что-то & else", "limit": "20"}
        before = len(site.calls)
        view = choose(port, session, port.search(session, ""), "")
        assert "Most Run" in sections(view) and len(site.calls) == before, "a list of this day was loaded again"
        assert all(c[3]["authorization"] == f"Bearer {KEY}" for c in site.calls)


def paint(port, preferences=None):
    session, view = port.open("replicate", preferences={**TOKEN, **(preferences or {})})
    view = press(port, session, view, "Run a Model", "Run a Model")
    return session, press(port, session, view, "Configure Inputs", "acme/paint")


def test_replicate_runs_a_model_once_and_keeps_the_picture(data):
    site = replicate()
    values = {"prompt": "красный", "steps": "4", "image": [], "image__url": "", "seed": "", "hd": False, "hf_token": OTHER_KEY}
    with drive(data, "replicate", site, [KEY, OTHER_KEY]) as port:
        session, view = paint(port)
        assert field(view, "prompt")["title"] == "Prompt *" and field(view, "steps")["defaultValue"] == "4" and field(view, "hd")["defaultValue"] is True
        view = fails(port, session, view, "Run Model", "Prompt is required", **{**values, "prompt": " "})
        view = fails(port, session, view, "Run Model", "at most 100", **{**values, "seed": "101"})
        assert field(view, "prompt")["defaultValue"] == "красный"
        port.say["response"] = 0
        view = press(port, session, view, "Run Model", **values)
        assert view["root"]["type"] == "Form" and not site.sent("POST *") and "charges" in asked(port)[0]["message"]
        port.say["response"] = 1
        view = press(port, session, view, "Run Model", **values)
        call, = site.sent("POST *")
        assert call[0] == f"POST {API}/predictions" and call[2] == {"version": "v1", "input": {"prompt": "красный", "steps": 4, "hd": False, "hf_token": OTHER_KEY}}, call
        assert "Waiting for the model" in says(view) and "Cancel Prediction" in offers(view)
        view = port.refresh(session)
        assert "Running" in says(view) and "20%|##" in says(view)
        assert not port.refresh(session).get("root"), "nothing changed"
        site.table[f"GET {API}/predictions/p1"] = ran("p1", "succeeded", output=["https://replicate.delivery/x/out.png"], metrics={"predict_time": 1.25})
        view = port.refresh(session)
        assert "data:image/jpeg;base64," in says(view) and facts(view)["Saved"] == "On this computer" and facts(view)["Ran for"] == "1.2 s", facts(view)
        kept = data / "store" / "generations" / "p1-0.png"
        assert kept.read_bytes() == RED and "authorization" not in site.sent("GET replicate.delivery/x/out.png")[0][3]
        press(port, session, view, "Copy Image")
        assert used(port, "host.clipboard.writeFiles") == [{"paths": [str(kept)]}]
        assert "Saved to Downloads" in notice(press(port, session, view, "Save Image"))
        assert (data / "home" / "Downloads" / "p1-0.png").read_bytes() == RED
        press(port, session, view, "Show in Explorer" if os.name == "nt" else "Show in Finder")
        assert used(port, "host.shell.reveal") == [{"path": str(kept)}]
        press(port, session, view, "Open Image")
        assert opened(port) == [str(kept)]
        press(port, session, view, "Copy Prompt")
        assert copied(port) == "prompt of p1" and len(site.sent("POST *")) == 1
        form = back(port, session, view)
        assert field(form, "prompt")["defaultValue"] == "красный"
        # The next time the form starts with these inputs, without the key.
        _, form = paint(port)
        assert field(form, "prompt")["defaultValue"] == "красный" and field(form, "hd")["defaultValue"] is False and field(form, "hf_token")["defaultValue"] == ""
        session, view = port.open("replicate", preferences=TOKEN)
        assert sections(press(port, session, view, "Run a Model", "Run a Model"))["Recent"] == ["acme/paint"]


def test_replicate_uploads_files_for_a_run(data):
    site = replicate()
    site.table[f"GET {API}/models/acme/paint"]["is_official"] = True
    picture = data / "мой кот.png"
    picture.write_bytes(RED)
    values = {"prompt": "x", "steps": "1", "image": [str(picture)], "image__url": "", "seed": "7", "hd": True, "hf_token": ""}
    with drive(data, "replicate", site, [KEY]) as port:
        session, view = paint(port)
        site.table[f"POST {API}/files"] = (500, "")
        view = fails(port, session, view, "Run Model", "The Model Was Not Run", **values)
        assert len(site.sent("POST *")) == 1 and "мой кот.png" in asked(port)[0]["message"]
        site.table[f"POST {API}/files"] = (201, {"urls": {"get": "https://api.replicate.com/v1/files/f1"}})
        site.table[f"POST {API}/models/acme/paint/predictions"] = (402, {"detail": "Out of credit"})
        view = fails(port, session, view, "Run Model", "Out of credit", **values)
        upload, start = site.sent("POST *")[1:]
        assert RED in upload[2] and start[2] == {"input": {"prompt": "x", "steps": 1, "image": "https://api.replicate.com/v1/files/f1", "seed": 7, "hd": True}}
        site.table[f"POST {API}/models/acme/paint/predictions"] = (502, "")
        fails(port, session, view, "Run Model", "HTTP 502", **{**values, "image": []})
        assert len(site.sent(f"POST {API}/models/acme/paint/predictions")) == 2, "a run was sent twice"


def test_replicate_lists_predictions(data):
    site = replicate()
    pages = {"": {"results": [ran("p1", "processing"), ran("p2", "succeeded", output=["Hel", "lo ```"]), ran("p3", "failed", error="Плохо"), ran("p4", "succeeded", output=None), None],
                  "next": "https://api.replicate.com/v1/predictions?cursor=two"},
             "two": {"results": [ran("p4", "succeeded"), ran("p5", "canceled")], "next": "https://evil.example/v1/predictions?cursor=x"}}
    site.table[f"GET {API}/predictions"] = lambda query, *_: pages[query.get("cursor", "")]
    kept = data / "store" / "generations"
    kept.mkdir(parents=True)
    (kept / "p4-0.png").write_bytes(RED)
    with drive(data, "replicate", site, [KEY]) as port:
        session, view = port.open("replicate", preferences=TOKEN)
        view = press(port, session, view, "View Predictions", "View Predictions")
        assert titles(view) == [f"prompt of p{n}" for n in (1, 2, 3, 4)] and view["root"]["props"]["pagination"]["hasMore"]
        assert "Hello" in about(view, "prompt of p2") and "Плохо" in about(view, "prompt of p3") and "data:image/jpeg" in about(view, "prompt of p4")
        press(port, session, view, "Copy Output", "prompt of p2")
        assert copied(port) == "Hello ```"
        view = more(port, session)
        assert titles(view)[-1] == "prompt of p5" and len(titles(view)) == 5 and not view["root"]["props"]["pagination"]["hasMore"]
        assert not port.refresh(session).get("root")
        site.table[f"POST {API}/predictions/p1/cancel"] = {}
        pages[""]["results"][0] = site.table[f"GET {API}/predictions/p1"] = ran("p1", "canceled")
        view = press(port, session, view, "Cancel Prediction", "prompt of p1")
        assert "Prediction Canceled" in notice(view) and "Cancel Prediction" not in offers(view) and len(site.sent("POST *")) == 1
        page = press(port, session, view, "View Prediction", "prompt of p1")
        assert "was canceled" in says(page) and facts(page)["Model"] == "acme/paint"
        assert len(titles(back(port, session, page))) == 4


def test_replicate_notices_a_finished_run_in_the_list(data):
    site = replicate()
    site.table[f"GET {API}/predictions"] = {"results": [ran("p1", "starting")], "next": None}
    with drive(data, "replicate", site, [KEY]) as port:
        session, view = port.open("replicate", preferences=TOKEN)
        press(port, session, view, "View Predictions", "View Predictions")
        site.down = (500, "")
        assert not port.refresh(session).get("root")
        site.down = None
        site.table[f"GET {API}/predictions/p1"] = ran("p1", "succeeded", output="https://replicate.delivery/x/out.png")
        view = port.refresh(session)
        assert "out.png" in about(view, "prompt of p1") and "Open Image" in offers(view, "prompt of p1")


def test_replicate_output_cannot_reach_the_own_network(data):
    site = replicate()
    site.table["GET replicate.delivery/moved.png"] = (302, "", {"Location": "http://192.168.0.1/admin.png"})
    site.table["GET 127.0.0.1/*"] = site.table["GET 192.168.0.1/*"] = RED
    site.table[f"GET {API}/predictions/p1"] = ran("p1", "succeeded", output=["http://127.0.0.1/x.png", "https://replicate.delivery/moved.png", "https://localhost/y.png"])
    site.table[f"GET {API}/predictions"] = {"results": [ran("p1", "succeeded")], "next": None}
    with drive(data, "replicate", site, [KEY]) as port:
        session, view = port.open("replicate", preferences=TOKEN)
        view = press(port, session, view, "View Predictions", "View Predictions")
        page = press(port, session, view, "View Prediction", "prompt of p1")
        assert facts(page)["Saved"] == "3 files could not be saved" and "data:" not in says(page)
        assert site.sent("GET replicate.delivery/moved.png") and not site.sent("GET 127.0.0.1/*") and not site.sent("GET 192.168.0.1/*") and not site.sent("GET localhost/*")
        fails(port, session, page, "Copy Image", "private network")


def test_replicate_does_not_keep_files_when_told_so(data):
    site = replicate()
    site.table[f"POST {API}/predictions"] = (201, ran("p1", "succeeded", output="https://replicate.delivery/x/out.png"))
    with drive(data, "replicate", site, [KEY]) as port:
        session, view = paint(port, {"saveImages": False})
        view = press(port, session, view, "Run Model", prompt="x", steps="4", image=[], image__url="", seed="", hd=False, hf_token="")
        assert "data:image/jpeg" in says(view) and "Saved" not in facts(view) and not (data / "store" / "generations").exists()
        press(port, session, view, "Copy Image")
        assert Path(used(port, "host.clipboard.writeFiles")[0]["paths"][0]).read_bytes() == RED


def test_replicate_recovers(data):
    site = replicate()
    site.table[f"GET {API}/predictions"] = {"results": [], "next": None}
    with drive(data, "replicate", site, [KEY]) as port:
        session, view = port.open("replicate")
        assert "Enter your Replicate API token" in says(press(port, session, view, "View Predictions", "View Predictions")) and not site.calls

        def start():
            session, view = port.open("replicate", preferences=TOKEN)
            return session, press(port, session, view, "View Predictions", "View Predictions")
        _, view = survives(port, site, start)
        assert "No Predictions Found" in says(view)
        site.down = (500, "")
        session, view = port.open("replicate", preferences=TOKEN)
        view = press(port, session, view, "Run a Model", "Run a Model")
        assert "HTTP 500" in says(view)
        site.down = None
        assert "acme/paint" in titles(press(port, session, view, "Refresh"))


# --- Sink -------------------------------------------------------------------------------------

SINK = "links.example"
SINK_KEY = {"host": "https://links.example/dashboard", "token": KEY}


def sink():
    links = {slug: {"id": f"id-{slug}", "slug": slug, "url": f"https://{slug}.example/", "comment": f"note {slug}", "createdAt": 1767323045, "updatedAt": 1767323045, "title": "Kept"} for slug in ("blog", "my-blog", "новости")}

    def change(_, sent, __):
        if sent["slug"] not in links:
            return 404, {}
        links[sent["slug"]] = {**sent, "id": "id-x", "createdAt": 1, "updatedAt": 1867323045}
        return 201, {"link": links[sent["slug"]]}

    def create(_, sent, __):
        if sent.get("slug") in links:
            return 409, {"statusText": "exists"}
        slug = sent.get("slug") or "rnd1"
        links[slug] = {"id": "new", "createdAt": 1767323045, "updatedAt": 1767323045, **sent, "slug": slug}
        return 201, {"link": links[slug]}
    return Site({
        f"GET {SINK}/api/link/list": lambda query, *_: {"links": list(links.values())[:2], "cursor": "c2", "list_complete": False} if "cursor" not in query else {"links": list(links.values())[2:], "list_complete": True},
        f"GET {SINK}/api/link/query": lambda query, *_: links.get(query["slug"]), f"GET {SINK}/api/stats/counters": {"data": [{"visits": 12, "visitors": "3", "referers": 1}]},
        f"PUT {SINK}/api/link/edit": change, f"POST {SINK}/api/link/create": create, f"POST {SINK}/api/link/delete": lambda _, sent, __: (204, b"") if links.pop(sent["slug"], None) else (404, {}),
    })


def test_sink_links_are_listed_searched_and_deleted(data):
    site = sink()
    with drive(data, "raycast-sink", site, [KEY]) as port:
        session, view = port.open("listLink", preferences=SINK_KEY)
        assert sections(view) == {"Short Links (3)": ["blog", "my-blog", "новости"]} and [c[3]["authorization"] for c in site.calls] == [f"Bearer {KEY}"] * 2
        assert item(view, "blog")["icon"].startswith("https://unavatar.io/blog.example")
        press(port, session, view, "Open Short Link", "новости")
        press(port, session, view, "Open Target URL", "blog")
        assert opened(port) == ["https://links.example/%D0%BD%D0%BE%D0%B2%D0%BE%D1%81%D1%82%D0%B8", "https://blog.example/"]
        press(port, session, view, "Copy Short Link", "blog")
        assert copied(port) == "https://links.example/blog"
        view = port.search(session, "MY-B")
        assert titles(view) == ['Search online for "MY-B"', "my-blog"] and len(site.calls) == 2
        page = press(port, session, view, "View Link Details", "my-blog")
        assert "| 12 | 3 | 1 |" in says(page) and facts(page)["Comment"] == "note my-blog"
        port.say["response"] = 0
        press(port, session, page, "Delete Link")
        assert not site.sent("POST *")
        port.say["response"] = 1
        view = press(port, session, page, "Delete Link")
        assert "Short Link Deleted" in notice(view) and [c[2] for c in site.sent("POST *")] == [{"slug": "my-blog"}]
        assert titles(port.search(session, "")) == ["blog", "новости"]
        # The list is kept until it is refreshed.
        before = len(site.calls)
        session, view = port.open("listLink", preferences={**SINK_KEY, "showWebsitePreview": False, "language": "zh"})
        assert len(site.calls) == before and "短链接 (2)" in sections(view) and "unavatar" not in item(view, "blog")["icon"]
        session, view = port.open("listLink", preferences=SINK_KEY)
        press(port, session, view, "Clear Cache", "blog")
        port.open("listLink", preferences=SINK_KEY)
        assert len(site.calls) > before


def test_sink_links_are_created_and_changed(data):
    site = sink()
    with drive(data, "raycast-sink", site, [KEY]) as port:
        port.open("listLink", preferences=SINK_KEY)
        session, form = port.open("createLink", preferences=SINK_KEY)
        form = fails(port, session, form, "Create Short Link", "Enter a web address", url="javascript:alert(1)", slug="", comment="")
        assert "error" in field(form, "url") and not site.sent("POST *")
        form = fails(port, session, form, "Create Short Link", "exists already", url="https://long.example/", slug="blog", comment="")
        page = press(port, session, form, "Create Short Link", url="https://long.example/", slug="", comment="Мой")
        assert site.sent("POST *")[-1][2] == {"url": "https://long.example/", "comment": "Мой"} and facts(page)["Slug"] == "rnd1"
        session, view = port.open("listLink", preferences=SINK_KEY)
        assert titles(view)[0] == "rnd1"
        page = press(port, session, view, "View Link Details", "blog")
        form = press(port, session, page, "Edit Link")
        assert field(form, "url")["defaultValue"] == "https://blog.example/" and field(form, "comment")["defaultValue"] == "note blog"
        page = press(port, session, form, "Edit Link: blog", url="https://new.example/", comment="")
        call, = site.sent("PUT *")
        assert call[2] == {"slug": "blog", "url": "https://new.example/", "comment": "", "title": "Kept"} and "https://new.example/" in says(page)
        # A link that is not in the list can be looked up.
        port.search(session, "rnd")
        view = back(port, session, page)
        view = port.search(session, "absent")
        fails(port, session, view, "Search", "Link Not Found", 'Search online for "absent"')
        view = port.search(session, "blog")
        assert "https://new.example/" in says(press(port, session, view, "Search", 'Search online for "blog"'))


def test_sink_recovers(data):
    site = sink()
    with drive(data, "raycast-sink", site, [KEY]) as port:
        _, view = port.open("listLink", preferences={"token": KEY})
        assert "Enter the address of your Sink server" in says(view) and not site.calls
        _, view = port.open("createLink", preferences={"host": "links.example"})
        assert "Enter the site token" in says(view)
        session, view = survives(port, site, lambda: port.open("listLink", preferences=SINK_KEY))
        assert titles(view) == ["blog", "my-blog", "новости"]
        site.table[f"GET {SINK}/api/stats/counters"] = (500, "")
        assert "statistics could not be loaded" in says(press(port, session, view, "View Link Details", "blog"))


# --- Redirect Trace ---------------------------------------------------------------------------

LONG = "https://long.example/?" + "&".join(f"id{n}=value{n}" for n in range(60))


def hops():
    def go(where, status=302):
        return status, "", {"Location": where, "Set-Cookie": "id=1", "X-Note": "привет".encode().decode("latin-1")}
    return Site({"GET short.example/a": go("https://mid.example/b", 301), "GET mid.example/b": go("/c?utm_source=mail&id=5"), "GET mid.example/c": (200, b"x" * 5_000_000),
                 "GET round.example/1": go("/2"), "GET round.example/2": go("/1"), "GET out.example/": go("myapp://open"), "GET long.example/": (404, ""),
                 "GET endless.example/*": lambda query, *_: go(f"/x?n={int(query.get('n', 0)) + 1}")})


def test_redirect_trace_follows_a_link(data):
    site = hops()
    with drive(data, "redirect-trace", site) as port:
        session, view = port.open("trace-redirects")
        assert "How to Use" in sections(view) and not site.calls
        view = port.search(session, "https://me:pw@short.example/a")
        assert sections(view) == {"Summary": ["2 redirects", "Final Destination", "Clean URL (Tracking Removed)"], "Redirect Chain": ["301 Moved Permanently", "302 Found", "200 OK"]}
        assert notes(view, "2 redirects") == ["Complete"] and [c[0] for c in site.calls] == ["GET short.example/a", "GET mid.example/b", "GET mid.example/c"]
        assert all("cookie" not in c[3] and "authorization" not in c[3] and "referer" not in c[3] for c in site.calls)
        press(port, session, view, "Copy Final URL", "Final Destination")
        assert copied(port) == "https://mid.example/c?utm_source=mail&id=5"
        press(port, session, view, "Copy Clean URL", "Clean URL (Tracking Removed)")
        assert copied(port) == "https://mid.example/c?id=5"
        press(port, session, view, "Open Clean URL", "Clean URL (Tracking Removed)")
        assert opened(port) == ["https://mid.example/c?id=5"]
        assert "removed" in notice(press(port, session, view, "Compare URLs", "Clean URL (Tracking Removed)"))
        press(port, session, view, "Copy Full Chain Report", "2 redirects")
        assert "1. 301 Moved Permanently - https://short.example/a" in copied(port) and "pw" not in copied(port)
        press(port, session, view, "Copy Headers", "302 Found")
        assert json.loads(copied(port))["set-cookie"] == "id=1"
        press(port, session, view, "Copy All URLs up to This Step", "302 Found")
        assert copied(port) == "https://short.example/a\nhttps://mid.example/b"
        page = press(port, session, view, "Show Clean URL", "Final Destination")
        assert "https://mid.example/c?id=5" in says(page)
        assert "Summary" in sections(back(port, session, page))
        assert "How to Use" in sections(port.search(session, ""))


def test_redirect_trace_stops(data):
    site = hops()
    with drive(data, "redirect-trace", site) as port:
        session, _ = port.open("trace-redirects", preferences={"maxRedirects": "4", "timeout": "2000"})
        view = port.search(session, "round.example/1")
        assert "circle" in item(view, "Error")["subtitle"] and notes(view, "2 redirects") == ["Incomplete"] and len(site.calls) == 2
        view = port.search(session, "http://endless.example/x")
        assert len(site.sent("GET endless.example/*")) == 4 and notes(view, "4 redirects") == ["Incomplete"]
        view = port.search(session, "out.example")
        assert "out of the web" in item(view, "Error")["subtitle"] and titles(view)[-2:] == ["302 Found", "Error"]
        press(port, session, view, "Copy Error", "Error")
        assert "out of the web" in copied(port)
        before = len(site.calls)
        for bad in ("file:///etc/passwd", "ftp://a.example/", "https://"):
            assert "Cannot Trace This" in says(port.search(session, bad)), bad
        assert len(site.calls) == before
        site.down = (500, "")
        assert "500 Internal Server Error" in titles(port.search(session, "short.example/a"))
        site.down = None
        assert "2 redirects" in titles(port.search(session, "short.example/a "))


def test_redirect_trace_takes_long_links_from_the_clipboard(data):
    site, board = hops(), {"text": LONG}
    with drive(data, "redirect-trace", site, effects={"host.clipboard.read": lambda _: dict(board)}) as port:
        session, view = port.open("trace-redirects")
        assert "Clipboard URL Detected" in sections(view) and not site.calls
        traced = press(port, session, view, "Trace This URL")
        assert "404 Not Found" in titles(traced) and len(site.calls) == 1 and site.calls[0][1]["id59"] == "value59"
        session, view = port.open("trace-redirects")
        view = press(port, session, view, "Clear Clipboard Detection")
        board["text"] = "короткий текст"
        fails(port, session, view, "Check Clipboard", "Not a Web Address", "Type or Paste an Address")
        board["text"] = ""
        fails(port, session, view, "Check Clipboard", "Clipboard Is Empty", "Type or Paste an Address")
        board["text"] = "https://short.example/a"
        assert "2 redirects" in titles(press(port, session, view, "Check Clipboard", "Type or Paste an Address"))


# --- Cloud CLI Login Statuses -----------------------------------------------------------------

def programs(folder, **sources):
    """Stand-ins for programs on the PATH. Each notes its arguments in calls.log."""
    folder.mkdir(exist_ok=True)
    for name, source in sources.items():
        text = f"import json, os, sys\nhere = os.path.dirname(os.path.abspath(__file__))\nwith open(os.path.join(here, 'calls.log'), 'a') as log:\n    log.write(json.dumps([{name!r}, *sys.argv[1:]]) + '\\n')\n{source}\n"
        if os.name == "nt":
            (folder / f"{name}.py").write_text(text, encoding="utf-8")
            (folder / f"{name}.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0{name}.py" %*\n', encoding="utf-8")
        else:
            (folder / name).write_text(f"#!{sys.executable} -IB\n{text}", encoding="utf-8")
            (folder / name).chmod(0o755)
    return {"PATH": str(folder)}


def test_cloud_logins_are_shown_without_tokens(data):
    who = "sys.exit(0 if os.environ.get('AWS_PROFILE') == 'work' else 255) if sys.argv[1] == 'sts' else print('default\\nwork')"
    google = "print('ya29.SECRET') if 'print-access-token' in sys.argv else None"
    azure = "print(json.dumps({'name': 'Plan', 'user': {'name': 'me@example.com'}, 'token': 'SECRET-2'}))"
    folder = data / "bin"
    adc = data / "home" / ".config" / "gcloud" / "application_default_credentials.json"
    adc.parent.mkdir(parents=True)
    adc.write_text("{}")
    with drive(data, "cloud-cli-login-statuses", None, ["ya29", "SECRET-2"], env=programs(folder, aws=who, gcloud=google, az=azure)) as port:
        session, view = port.open("check-cloud-cli-login-statuses")
        assert {i["title"]: (i["subtitle"], i["accessories"][0]["text"]) for i in items(view)} == {
            "AWS": ("work", "Logged In"), "Google Cloud": ("Application Default Credentials", "Logged In"), "Azure": ("me@example.com", "Logged In")}
        press(port, session, view, "Copy Status", "Azure")
        assert copied(port) == "Azure: Logged In as me@example.com"
        programs(folder, aws="sys.exit(1)", gcloud="sys.exit(1) if 'print-access-token' in sys.argv else None", az="sys.exit(1)")
        view = press(port, session, view, "Refresh Status")
        assert [notes(view, name) for name in titles(view)] == [["Not Logged In"]] * 3
        programs(folder, gcloud="print('me@example.com')")
        view = press(port, session, view, "Refresh Status")
        assert item(view, "Google Cloud")["subtitle"] == "me@example.com"
    asked_for = [json.loads(line)[1:] for line in (folder / "calls.log").read_text().splitlines()]
    assert not any({"login", "logout", "revoke", "configure-docker"} & set(call) for call in asked_for), asked_for


def test_cloud_programs_may_be_missing(data):
    with drive(data, "cloud-cli-login-statuses", env=programs(data / "bin")) as port:
        _, view = port.open("check-cloud-cli-login-statuses")
        assert [notes(view, name) for name in titles(view)] == [["Not Installed"]] * 3


# --- Cloudinary -------------------------------------------------------------------------------

CLOUD = {"cloudinaryCloudName": "demo", "cloudinaryApiKey": "123", "cloudinaryApiSecret": KEY}
LIBRARY = "api.cloudinary.com/v1_1/demo"


def library():
    def search(_, sent, headers):
        assert headers["authorization"] == "Basic " + base64.b64encode(f"123:{KEY}".encode()).decode()
        if sent.get("next_cursor") == "n2":
            return {"resources": [{"public_id": "clip", "secure_url": "https://res.cloudinary.com/demo/video/upload/clip.mp4", "resource_type": "video", "format": "mp4"}]}
        return {"resources": [{"public_id": "папка/cat", "secure_url": "https://res.cloudinary.com/demo/image/upload/v1/cat.png", "resource_type": "image", "format": "png", "bytes": 100}, None], "next_cursor": "n2"}
    return Site({f"POST {LIBRARY}/resources/search": search, f"POST {LIBRARY}/image/upload": {"public_id": "new", "secure_url": "https://res.cloudinary.com/demo/image/upload/v1/new.png", "resource_type": "image", "format": "png"}})


def test_cloudinary_files_are_found(data):
    site = library()
    with drive(data, "cloudinary", site, [KEY]) as port:
        session, view = port.open("search", preferences=CLOUD, arguments={"query": "кот", "tag": "pets"})
        assert titles(view, "Grid.Item") == ["папка/cat"] and site.calls[0][2] == {"expression": "кот AND tags:pets", "max_results": 30}
        press(port, session, view, "Copy Optimized URL", "папка/cat", "Grid.Item")
        assert copied(port) == "https://res.cloudinary.com/demo/image/upload/f_auto,q_auto/v1/%D0%BF%D0%B0%D0%BF%D0%BA%D0%B0/cat"
        view = more(port, session)
        assert titles(view, "Grid.Item") == ["папка/cat", "clip"] and not view["root"]["props"]["pagination"]["hasMore"]
        page = press(port, session, view, "View Item", "папка/cat", "Grid.Item")
        assert titles(page)[:3] == ["Optimized", "Raw", "Resized to 16:9"] and len(titles(page)) == 9
        press(port, session, page, "Copy URL", "Resized to 1:1")
        assert "/ar_1:1,c_fill,f_auto,q_auto/" in copied(port)
        press(port, session, page, "Open in Browser", "Raw")
        assert opened(port) == ["https://res.cloudinary.com/demo/image/upload/v1/cat.png"]
        site.table[f"POST {LIBRARY}/resources/search"] = {"resources": []}
        assert "No Assets Found" in says(port.open("search", preferences=CLOUD)[1])


def test_cloudinary_uploads_from_an_address(data):
    site = library()
    link = {"url": "https://pic.example/кот.png"}
    with drive(data, "cloudinary", site, [KEY]) as port:
        port.say["response"] = 0
        session, view = port.open("upload-url", preferences=CLOUD, arguments=link)
        assert "Not Uploaded" in says(view) and not site.calls and "raycast-uploads" in asked(port)[0]["message"]
        port.say["response"] = 1
        view = press(port, session, view, "Upload")
        call, = site.calls
        assert call[2] == {"file": "https://pic.example/%D0%BA%D0%BE%D1%82.png", "folder": "raycast-uploads"} and titles(view)[0] == "Optimized"
        site.table[f"POST {LIBRARY}/image/upload"] = (400, {"error": {"message": "Resource not found"}})
        _, view = port.open("upload-url", preferences=CLOUD, arguments=link)
        assert "Resource not found" in says(view) and len(site.calls) == 2
        _, view = port.open("upload-url", preferences=CLOUD, arguments={"url": "file:///etc/passwd"})
        assert "Not a Web Address" in says(view) and len(site.calls) == 2


def test_cloudinary_uploads_the_clipboard(data):
    site, chosen = library(), []
    board = {"image": {"data": base64.b64encode(RED).decode()}, "content": {}}
    note = data / "note.txt"
    note.write_text("text")
    picture = data / "снимок.png"
    picture.write_bytes(RED)
    with drive(data, "cloudinary", site, [KEY], {"host.clipboard.read": lambda p: board[p["format"]], "host.selection.read": lambda _: chosen}) as port:
        _, view = port.open("upload-clipboard", preferences=CLOUD)
        assert titles(view)[0] == "Optimized" and RED in site.calls[0][2] and b"raycast-uploads" in site.calls[0][2] and "PNG" in asked(port)[0]["message"]
        board.update(image={}, content={"text": "hello"})
        session, view = port.open("upload-clipboard", preferences=CLOUD)
        assert "No Picture on the Clipboard" in says(view)
        board["content"] = {"hasFiles": True}
        assert "only file selected" in says(press(port, session, view, "Refresh"))
        chosen[:] = [str(note)]
        assert "not a picture" in says(press(port, session, view, "Refresh"))
        assert len(site.calls) == 1
        chosen[:] = [str(picture)]
        press(port, session, view, "Refresh")
        assert RED in site.calls[1][2] and "снимок.png" in asked(port)[1]["message"]


def test_cloudinary_recovers(data):
    site = library()
    with drive(data, "cloudinary", site, [KEY]) as port:
        _, view = port.open("search", preferences={"cloudinaryCloudName": "demo"})
        assert "API key" in says(view) and "Open API Keys" in offers(view) and not site.calls
        _, view = survives(port, site, lambda: port.open("search", preferences=CLOUD))
        assert titles(view, "Grid.Item") == ["папка/cat"]


# --- Rain Radars ------------------------------------------------------------------------------

def test_rain_radars_show_and_open(data):
    site = Site({"GET s.w-x.co/staticmaps/wu/wxtype/county_loc/den/animate.png": GIF, "GET s.w-x.co/staticmaps/wu/wxtype/county_loc/bfl/animate.png": b"GIF89a broken"})
    with drive(data, "rain-radars", site) as port:
        session, view = port.open("search-rain-radars")
        assert len(titles(view, "Grid.Item")) == 24 and len(site.calls) == 4
        assert item(view, "Denver", "Grid.Item")["content"].startswith("data:image/jpeg") and "bfl" in item(view, "Bakersfield", "Grid.Item")["content"]
        assert "KBOX_0.gif" in item(view, "Boston", "Grid.Item")["content"]
        page = press(port, session, view, "Enlarge Radar View", "Boston", "Grid.Item")
        assert "KBOX_0.gif" in says(page)
        press(port, session, page, "Open in Browser")
        assert "KBOX_loop.gif?" in opened(port)[0]
        view = back(port, session, page)
        press(port, session, view, "Open in Browser", "Wellington", "Grid.Item")
        assert "metservice.com" in opened(port)[1]
        site.down = (500, "")
        view = press(port, session, view, "Refresh")
        assert "den/animate.png" in item(view, "Denver", "Grid.Item")["content"]


# --- all --------------------------------------------------------------------------------------

def test_odd_answers_never_hang_a_command(data):
    odd = [None, [], [None, 1, "x", []], {}, {"results": [None, 1, {}]}, {"models": {"a": 1}}, {"links": [None, {"slug": 1}], "cursor": 5}, {"resources": [[], {"public_id": 1}]}, "[" * 5000]
    opened_by = [("real-debrid-manager", "downloads", RD_KEY), ("real-debrid-manager", "torrents", RD_KEY), ("real-debrid-manager", "account-info", RD_KEY), ("torr-manager", "list", SERVER),
                 ("raycast-sink", "listLink", SINK_KEY), ("cloudinary", "search", CLOUD)]
    for slug, command, preferences in opened_by:
        site = Site({})
        with drive(data / f"{slug}-{command}", slug, site, [KEY]) as port:
            for answer in odd:
                site.down = (200, json.dumps(answer) if answer != odd[-1] else answer)
                _, view = port.open(command, preferences=preferences)
                assert view["root"], (slug, command, answer)
    site = Site({})
    with drive(data / "replicate", "replicate", site, [KEY]) as port:
        for answer in [*odd, {"id": "p1", "output": {"a": [[[]]]}, "input": 5, "logs": 7, "metrics": []}, {"results": [ran("p1", 5, input=[], output=[{}, None, 7, "x"])], "next": 5}]:
            site.down = (200, json.dumps(answer) if answer != odd[-1] else answer)
            for command in ("Run a Model", "View Predictions"):
                session, view = port.open("replicate", preferences=TOKEN)
                view = press(port, session, view, command, command)
                assert view["root"], (command, answer)
                if view["actions"] and "View Prediction" in offers(view):
                    assert press(port, session, view, "View Prediction")["root"]


if __name__ == "__main__":
    run(globals())
