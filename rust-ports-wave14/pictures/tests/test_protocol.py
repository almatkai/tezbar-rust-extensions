"""Protocol tests for the pictures lane. Run through tools/verify.py.

Nothing here touches the desktop: host calls are synthetic, requests go to a local server, and
the test build only writes down the wallpaper it would have set (TEZBAR_W14_WALLPAPER_LOG).
"""
from base64 import b64encode
import json
import os
from pathlib import Path
from struct import pack
import sys
import time
from urllib.parse import parse_qs, unquote
from zlib import compress, crc32

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web, windows_only  # noqa: E402

BINS = sys.argv[1]
OK = {"ok": True}


def png(width=4, height=3, color=(200, 40, 40)):
    def chunk(kind, data):
        return pack(">I", len(data)) + kind + data + pack(">I", crc32(kind + data))
    rows = b"".join(b"\0" + bytes(color) * width for _ in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", compress(rows)) + chunk(b"IEND", b""))


class Host:
    """Synthetic host effects that remember what was asked."""

    def __init__(self, confirm=1, **more):
        self.confirm, self.opened, self.copied, self.images, self.files, self.asked = confirm, [], [], [], [], []
        self.pasted = 0
        self.effects = {
            "host.shell.open": lambda p: self.opened.append(p["target"]) or OK,
            "host.shell.reveal": lambda p: self.opened.append(p["path"]) or OK,
            "host.clipboard.write": lambda p: self.copied.append(p["text"]) or OK,
            "host.clipboard.writeImage": lambda p: self.images.append(Path(p["path"]).read_bytes()) or OK,
            "host.clipboard.writeFiles": lambda p: self.files.extend(p["paths"]) or OK,
            "host.clipboard.paste": self._paste,
            "host.dialog.confirm": self._confirm,
            "host.settings.open": lambda p: self.opened.append("settings:" + p["section"]) or OK,
            **more,
        }

    def _paste(self, _):
        self.pasted += 1
        return OK

    def _confirm(self, params):
        self.asked.append(params["title"])
        return {"response": self.confirm}


class Server:
    """Answers by `host + path`. A value is a body, (status, body) or a function of the request."""

    def __init__(self, routes):
        self.routes, self.down, self.seen = routes, None, []

    def __call__(self, method, host, path, query, headers, body):
        headers = {name.lower(): value for name, value in headers.items()}
        self.seen.append((method, host + path, query, headers, body))
        if self.down is not None:
            return self.down
        found = self.routes.get(host + path)
        if callable(found):
            found = found(method, query, headers, body)
        if found is None:
            return 404, {"detail": "Not Found"}
        return found if isinstance(found, tuple) else (200, found)

    def paths(self):
        return [path for _, path, *_ in self.seen]


def said(reply):
    return " ".join(e.get("title") or "" for e in reply.get("effects") or [])


def text(reply):
    return json.dumps(reply, ensure_ascii=False)


def empty(view):
    """Title and description of the empty view, which must be the only thing on screen."""
    assert not items(view) and not items(view, "Grid.Item"), titles(view)
    found = items(view, "List.EmptyView") + items(view, "Grid.EmptyView")
    assert len(found) == 1, view["root"]
    return found[0]["title"] + " | " + found[0]["description"]


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def markdown(view):
    return view["root"]["props"]["markdown"]


def labels(view, kind="Detail"):
    return {p["title"]: p.get("text") for p in items(view, kind + ".Metadata.Label")}


FAILURES = [(500, "x"), (429, "slow"), (200, "not json"), (404, "x")]


def recovers(port, server, open_, good, only=FAILURES):
    """Every failure gives a readable screen, and Refresh works again afterwards."""
    for failure in only:
        server.down = failure
        session, view = open_()
        assert " | " in empty(view), view["root"]
        assert "Refresh" in [a["title"] for a in view["actions"]], view["actions"]
        again = port.act(session, action(view, "Refresh"))
        assert " | " in empty(again)
        server.down = None
        good(port.act(session, action(again, "Refresh")))
        port.dispose(session)


# ------------------------------------------------------------------ xkcd

ARCHIVE = "".join(f'<a href="/{n}/" title="2026-1-{n % 28 + 1}">Comic {n}</a><br/>' for n in range(1, 406) if n != 404) \
    + '<a href="/406/" title="2026-12-23">Кот &amp; 🚀</a>'


def comic(n, img="https://imgs.xkcd.com/comics/a.png"):
    return {"num": n, "title": f"Title {n}", "img": img, "alt": "Alt *text*", "year": "2026", "month": "1", "day": "2"}


def xkcd_server():
    return Server({
        "xkcd.com/archive/": ARCHIVE,
        "xkcd.com/info.0.json": comic(406),
        "imgs.xkcd.com/comics/a.png": png(),
        **{f"xkcd.com/{n}/info.0.json": comic(n) for n in range(1, 407) if n != 404},
        "xkcd.com/7/info.0.json": comic(7, "https://imgs.xkcd.com/comics/"),
    })


def test_xkcd_index(folder):
    server, host = xkcd_server(), Host()
    with web(server) as (origin, _), Port(BINS, LANE, "xkcd", folder, host.effects, origin) as port:
        session, view = port.open("index")
        assert titles(view)[:4] == ["Random Unread", "Random", "Latest", "Кот & 🚀"]
        assert "0 read out of 405" in items(view, "List.Section")[1]["title"]
        assert len(items(view)) == 103 and view["root"]["props"]["pagination"]["hasMore"]
        assert len(items(more(port, session))) == 203

        found = port.search(session, "#403")
        assert titles(found) == ["Comic 403"]
        page = port.act(session, action(found, "Show Comic", items(found)[0]))
        assert "# Title 403 - #403" in markdown(page) and "https://imgs.xkcd.com/comics/a.png" in markdown(page)
        assert "Alt \\*text\\*" in markdown(page) and labels(page)["Published"] == "2026-01-02"
        page = port.act(session, action(page, "Next Comic"))
        assert "#405" in markdown(page), "comic 404 does not exist"
        page = port.act(session, action(page, "Previous Comic"))
        assert "#403" in markdown(page)
        page = port.act(session, action(page, "Next Comic"))
        port.act(session, action(page, "Open in Explain xkcd"))
        assert host.opened == ["https://www.explainxkcd.com/wiki/index.php/405"]
        assert "copied" in said(port.act(session, action(page, "Copy Image")))
        assert host.images == [png()]

        view = port.search(session, "")
        assert view["mode"] != "view", "a search does not close the comic"
        view = back(port, session, page)
        view = port.search(session, "")
        assert "2 read out of 405" in items(view, "List.Section")[1]["title"]
        assert titles(view)[0] == "Last Viewed"
        history = port.act(session, action(view, "View History"))
        assert [i["subtitle"] for i in items(history)] == ["#405", "#403"]
        page = port.act(session, action(history, "Show Comic", items(history)[1]))
        history = back(port, session, page)
        assert titles(history) == ["Comic 403", "Comic 405"]

        view = back(port, session, history)
        view = port.search(session, "Comic 405")
        first = items(view)[0]
        assert first["title"] == "Comic 405"
        view = port.act(session, action(view, "Mark as Unread", first))
        assert "Mark as Read" in [a["title"] for a in view["actions"] if a["id"] in items(view)[0]["actionIds"]]
        view = port.search(session, "7")
        page = port.act(session, action(view, "Show Comic", items(view)[0]))
        assert "interactive" in markdown(page)
        assert empty(port.search(back(port, session, page) and session, "нет такого 🥧")).startswith("No comics found")
    # What was read survives a restart; the archive is not downloaded again.
    before = len(server.seen)
    with web(server) as (origin, _), Port(BINS, LANE, "xkcd", folder, host.effects, origin) as port:
        _, view = port.open("index")
        assert titles(view)[0] == "Last Viewed" and len(server.seen) == before


def test_xkcd_random_unread_skips_read_comics(folder):
    server = Server({"xkcd.com/archive/": '<a href="/1/" title="a">One</a><a href="/2/" title="b">Two</a>',
                     "xkcd.com/1/info.0.json": comic(1), "xkcd.com/2/info.0.json": comic(2)})
    with web(server) as (origin, _), Port(BINS, LANE, "xkcd", folder, Host().effects, origin) as port:
        session, view = port.open("index")
        seen = set()
        for _ in range(2):
            view = port.act(session, action(view, "Random Unread" if view["root"]["type"] == "Detail" else "Show Comic", None if view["root"]["type"] == "Detail" else items(view)[0]))
            seen.add(markdown(view).split("#")[-1][0])
        assert seen == {"1", "2"}, seen
        port.act(session, action(view, "Random Unread"), error="You have read every comic")


def test_xkcd_failures(folder):
    server = xkcd_server()
    with web(server) as (origin, _), Port(BINS, LANE, "xkcd", folder, Host().effects, origin) as port:
        def good(view):
            assert "Latest" in titles(view)
            (folder / "saved" / "archive.json").unlink()
        recovers(port, server, lambda: port.open("index"), good)
        session, view = port.open("index")
        server.down = (500, "x")
        port.act(session, action(view, "Show Comic", items(view)[2]), error="having problems")
        view = port.act(session, action(view, "Refresh"))
        assert "Saved" in items(view, "List.Section")[1]["title"], "saved titles stay usable"
    # Without the archive page the numbers still work.
    server = Server({"xkcd.com/info.0.json": comic(5)})
    with web(server) as (origin, _), Port(BINS, LANE, "xkcd", folder / "b", Host().effects, origin) as port:
        assert titles(port.open("index")[1])[-5:] == [f"Comic #{n}" for n in (5, 4, 3, 2, 1)]


# ------------------------------------------------------------------ nasa

APOD = {"title": "Туманность [M1]", "date": "2026-12-24", "explanation": "A *cloud*.", "copyright": "\nAnn\n",
        "media_type": "image", "url": "https://apod.nasa.gov/apod/image/a.png", "hdurl": "https://apod.nasa.gov/apod/image/big.png"}
FEED = """<?xml version="1.0"?><rss><channel><title>NASA</title>
<item><title>Older</title><link>https://www.nasa.gov/1</link><pubDate>Mon, 21 Dec 2026 10:00:00 +0000</pubDate></item>
<item><title>Newer &amp; better</title><link>https://www.nasa.gov/2</link><pubDate>Tue, 22 Dec 2026 10:00:00 +0000</pubDate>
<content:encoded><![CDATA[<p>Hello <b>there</b></p><script>bad()</script>]]></content:encoded></item></channel></rss>"""
SPACE = "ll.thespacedevs.com/2.2.0/"


def nasa_server():
    def apod(_method, query, headers, _body):
        assert "good-key" not in query
        return (200, APOD) if headers.get("x-api-key") == "good-key" else (403, {"error": {"code": "API_KEY_INVALID"}})
    return Server({
        "api.nasa.gov/planetary/apod": apod,
        "apod.nasa.gov/apod/image/a.png": png(),
        "www.nasa.gov/news-release/feed/": FEED,
        SPACE + "astronaut/": {"results": [
            {"name": "Анна Кикина", "nationality": "Russian", "age": 42, "date_of_birth": "1984-08-27", "bio": "Pilot",
             "time_in_space": "P253DT12H", "agency": {"name": "Roscosmos"}, "flights_count": 1, "wiki": "https://en.wikipedia.org/wiki/X",
             "profile_image_thumbnail": "https://x.y/a.png", "first_flight": "2022-10-05T16:00:00Z"},
            {"name": "Sparse", "age": None, "agency": None}]},
        SPACE + "spacecraft/": {"results": [{"name": "Dragon", "time_in_space": "P1D", "mission_ends_count": 3,
                                             "spacecraft_config": {"type": {"name": "Capsule"}, "agency": {"name": "SpaceX"}}}]},
        SPACE + "launch/upcoming/": {"results": [{"name": "Falcon 9 | Test", "status": {"abbrev": "Go"}, "mission": {"description": "Go up"},
                                                  "net": "2099-01-01T00:00:00Z", "window_start": "2099-01-01T00:00:00Z", "webcast_live": True}]},
    })


def test_nasa_apod(folder):
    server, host = nasa_server(), Host()
    with web(server) as (origin, _), Port(BINS, LANE, "nasa", folder, host.effects, origin) as port:
        session, view = port.open("apod")
        assert "key is needed" in empty(view) and not server.seen
        port.act(session, action(view, "Open Settings"))
        port.act(session, action(view, "Get a Free Key"))
        assert host.opened == ["settings:extensions", "https://api.nasa.gov/"]
        _, view = port.open("apod", preferences={"apiKey": "wrong"})
        assert "rejected the API key" in empty(view) and "wrong" not in empty(view)
        action(view, "Open Settings")

        def open_():
            return port.open("apod", preferences={"apiKey": "good-key"})

        def good(view):
            assert "# Туманность \\[M1\\]" in markdown(view) and "A \\*cloud\\*" in markdown(view)
            (folder / "saved" / "apod.json").unlink()
        recovers(port, server, open_, good)
        session, view = open_()
        assert labels(view) == {"Date": "2026-12-24", "Copyright": "Ann"} and "good-key" not in text(view)
        port.act(session, action(view, "Read More"))
        port.act(session, action(view, "Open Full Size Image"))
        assert host.opened[-2:] == ["https://apod.nasa.gov/apod/ap261224.html", APOD["hdurl"]]
        port.act(session, action(view, "Copy Image"))
        assert host.images == [png()]


def test_nasa_lists(folder):
    server, host = nasa_server(), Host()
    with web(server) as (origin, _), Port(BINS, LANE, "nasa", folder, host.effects, origin) as port:
        session, view = port.open("news")
        assert titles(view) == ["Newer & better", "Older"] and view["root"]["props"]["isShowingDetail"]
        assert "Hello **there**" in items(view, "List.Item.Detail")[0]["markdown"] and "bad()" not in text(view)
        port.act(session, action(view, "View on nasa.gov"))
        assert host.opened == ["https://www.nasa.gov/2"]

        _, view = port.open("astronauts")
        assert titles(view) == ["Анна Кикина 🇷🇺", "Sparse 🌍"]
        shown = labels(view, "List.Item.Detail")
        assert (shown["Time in space"], shown["Age"], shown["Agency"]) == ("253 days, 12 h", "42, born 1984-08-27", "Roscosmos")
        assert shown["First flight"].startswith("2022-10-05 16:00 UTC (")

        _, view = port.open("spacecrafts")
        assert titles(view) == ["Dragon"]
        shown = labels(view, "List.Item.Detail")
        assert (shown["Type"], shown["Agency"], shown["Landings"]) == ("Capsule", "SpaceX", "3")

        _, view = port.open("launches")
        assert titles(view) == ["Falcon 9 | Test"] and "in 7" in items(view)[0]["accessories"][0]["text"]
        shown = labels(view, "List.Item.Detail")
        assert (shown["Status"], shown["Webcast live"]) == ("Go", "Yes")
        # The service allows few requests: opening again uses what is saved.
        count = server.paths().count(SPACE + "launch/upcoming/")
        port.open("launches")
        assert server.paths().count(SPACE + "launch/upcoming/") == count == 1


def test_nasa_failures(folder):
    server = nasa_server()
    with web(server) as (origin, _), Port(BINS, LANE, "nasa", folder, Host().effects, origin) as port:
        for command, first in [("news", "Newer & better"), ("astronauts", "Анна Кикина 🇷🇺"), ("spacecrafts", "Dragon"), ("launches", "Falcon 9 | Test")]:
            def good(view):
                assert titles(view)[0] == first
                (folder / "saved" / f"{command}.json").unlink()
            recovers(port, server, lambda: port.open(command), good)
        server.down = (429, {})
        assert "few requests an hour" in empty(port.open("launches")[1])
        server.down = None
        session, view = port.open("launches")
        server.down = (429, {})
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Falcon 9 | Test"] and "Saved just now" in items(view, "List.Section")[0]["title"]
        server.down = (200, {"results": []})
        assert empty(port.open("spacecrafts")[1]).startswith("No spacecraft")


# ------------------------------------------------------------------ duckduckgo-image-search

def ddg_server():
    def search(_method, query, headers, _body):
        fields = {k: v[0] for k, v in parse_qs(query).items()}
        assert fields["vqd"] == "4-12-3" and headers["referer"] == "https://duckduckgo.com/", (fields, headers)
        start = int(fields["s"])
        row = lambda n: {"image": f"https://img.example/{n}.png", "image_token": f"t{n}", "title": f"{fields['q']} {n} ⛰", "width": 4,
                         "height": 3, "thumbnail": f"https://tse.example/{n}", "url": f"https://site.example/{n}", "source": "Bing"}
        # The second page repeats the first one, the third is new and the last.
        rows = {0: [1, 2, 2], 100: [1, 2], 200: [3]}[start]
        reply = {"results": [row(n) for n in rows], "vqd": {}}
        if start < 200:
            reply["next"] = f"i.js?q=x&s={start + 100}&o=json"
        return reply
    return Server({"duckduckgo.com/": 'var x; vqd="4-12-3"; y', "duckduckgo.com/i.js": search,
                   "img.example/1.png": png(), "img.example/2.png": "<html>no picture</html>"})


def test_duckduckgo_search_image(folder):
    server, host = ddg_server(), Host()
    saved = folder / "Снимки 📷"
    with web(server) as (origin, _), Port(BINS, LANE, "duckduckgo-image-search", folder / "data", host.effects, origin) as port:
        session, view = port.open("search-image", preferences={"saveDirectory": str(saved), "license": "Public", "moderate": True})
        assert empty(view).startswith("Type to search") and not server.seen
        assert port.search(session, "a")["mode"] != "view", "one letter is not searched"
        view = port.act(session, action(view, "Use Example Search"))
        assert len(items(view, "Grid.Item")) == 2
        view = port.search(session, "кот & 🐈")
        assert titles(view, "Grid.Item") == ["кот & 🐈 1 ⛰", "кот & 🐈 2 ⛰"] and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert len(items(view, "Grid.Item")) == 3 and not view["root"]["props"]["pagination"]["hasMore"]
        first, second = items(view, "Grid.Item")[:2]
        port.act(session, action(view, "Open Image in Browser", first))
        port.act(session, action(view, "Open Site in Browser", first))
        port.act(session, action(view, "Copy Image URL", first))
        port.act(session, action(view, "Copy Site URL", first))
        assert host.opened == ["https://img.example/1.png", "https://site.example/1"]
        assert host.copied == host.opened
        port.act(session, action(view, "Copy Image", first))
        port.act(session, action(view, "Paste Image", first))
        assert host.images == [png(), png()] and host.pasted == 1
        port.act(session, action(view, "Copy Image", second), error="did not return a picture")
        view = choose(port, session, view, "Wide")
        assert "layout:Wide" in unquote(server.seen[-1][2])
        port.dispose(session)
        _, view = port.open("search-image")
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "Wide", "the layout is remembered"


def test_duckduckgo_settings_and_saving(folder):
    server, host = ddg_server(), Host()
    downloads = folder / "Загрузки"
    env = {"TEZBAR_W14_DOWNLOADS": str(downloads)}
    with web(server) as (origin, _), Port(BINS, LANE, "duckduckgo-image-search", folder / "data", host.effects, origin, env) as port:
        settings = {"saveDirectory": "~/Downloads", "license": "Public", "moderate": True, "locale": "de-de"}
        session, _ = port.open("search-image", preferences=settings)
        view = port.search(session, "a/b")
        query = {k: v[0] for k, v in parse_qs(server.seen[-1][2]).items()}
        assert (query["p"], query["l"], query["f"]) == ("1", "de-de", ",,,,,license:Public"), query
        first = items(view, "Grid.Item")[0]
        for _ in range(2):
            reply = port.act(session, action(view, "Save Image", first))
            assert "Image saved" in said(reply)
        assert sorted(p.name for p in downloads.iterdir()) == ["a_b 1 ⛰.png", "a_b 1 ⛰_1.png"]
        session, _ = port.open("search-image", preferences={**settings, "saveDirectory": "relative"})
        view = port.search(session, "fox")
        port.act(session, action(view, "Save Image"), error="full folder path")


def test_duckduckgo_failures(folder):
    server, host = ddg_server(), Host()
    with web(server) as (origin, _), Port(BINS, LANE, "duckduckgo-image-search", folder, host.effects, origin) as port:
        def open_():
            session, _ = port.open("search-image")
            return session, port.search(session, "red fox")

        def good(view):
            assert len(items(view, "Grid.Item")) == 2
        recovers(port, server, open_, good, [(500, "x"), (202, "puzzle"), (403, "x"), (404, "x")])
        server.down = (202, "puzzle")
        session, view = open_()
        assert "refused this request" in empty(view)
        port.act(session, action(view, "Open Search in Browser"))
        assert host.opened[-1].startswith("https://duckduckgo.com/?q=red+fox&iax=images&ia=images")
        server.down = None
        view = port.act(session, action(view, "Refresh"))
        server.down = (500, "x")
        assert "Could not load more" in said(more(port, session))
        server.down = None
        assert len(items(more(port, session), "Grid.Item")) == 3


# ------------------------------------------------------------------ hdri-library

HDR = b"#?RADIANCE" + b"x" * 200_000


def hdri_server():
    def file(name, size=len(HDR)):
        return {"url": f"https://dl.polyhaven.org/file/{name}", "size": size, "md5": "x"}
    assets = {f"sky_{n}": {"name": f"Sky {n}", "download_count": n, "authors": {"Ann": "All"}, "tags": ["sunset" if n == 7 else "day"],
                           "thumbnail_url": f"https://cdn.polyhaven.com/{n}.png"} for n in range(130)}
    return Server({
        "api.polyhaven.com/assets": assets,
        "api.polyhaven.com/files/sky_7": {"hdri": {"4k": {"exr": file("7.exr"), "hdr": file("7.hdr")}, "1k": {"exr": file("1.exr")}},
                                          "tonemapped": file("7.jpg")},
        "api.polyhaven.com/files/sky_8": {"hdri": {"1k": {"exr": file("1.exr")}}},
        "dl.polyhaven.org/file/7.exr": HDR,
        "dl.polyhaven.org/file/7.jpg": png(),
    })


def finished(port, session, old):
    """Follows a download until it is over, like the app does: refresh after each invalidation."""
    for _ in range(100):
        view = port.refresh(session)
        if "Downloading" not in markdown(view):
            assert any(e.get("event") == "session.invalidated" for e in port.events) or old
            return view
        time.sleep(0.05)
    raise AssertionError("The download did not end")


def test_hdri_find_hdri(folder):
    server, host = hdri_server(), Host()
    downloads = folder / "Downloads"
    env = {"TEZBAR_W14_DOWNLOADS": str(downloads)}
    with web(server) as (origin, _), Port(BINS, LANE, "hdri-library", folder / "data", host.effects, origin, env) as port:
        session, view = port.open("find-hdri")
        assert titles(view, "Grid.Item")[0] == "Sky 129" and len(items(view, "Grid.Item")) == 100
        assert len(items(more(port, session), "Grid.Item")) == 130
        view = port.search(session, "sunset sky")
        assert titles(view, "Grid.Item") == ["Sky 7"]
        tile = items(view, "Grid.Item")[0]
        listed = port.act(session, action(view, "Download Options", tile))
        assert titles(listed) == ["1k EXR", "4k EXR", "4k HDR", "Tonemapped JPG"]
        port.act(session, action(listed, "Copy URL", items(listed)[1]))
        assert host.copied == ["https://dl.polyhaven.org/file/7.exr"]
        view = port.act(session, action(listed, "Download", items(listed)[1]))
        assert "Downloading Sky 7 4k EXR" in markdown(view)
        view = finished(port, session, False)
        path = downloads / "Sky 7_4k.exr"
        assert "Downloaded" in markdown(view) and path.read_bytes() == HDR and host.copied[-1] == str(path)
        port.act(session, action(view, "Show in Folder"))
        assert host.opened == [str(path)]
        view = back(port, session, view)
        assert titles(view, "Grid.Item") == ["Sky 7 ✓"]
        view = port.act(session, action(view, "Add to Favorites"))
        assert titles(view, "Grid.Item") == ["Sky 7 ★✓"]
        view = port.search(session, "")
        assert titles(choose(port, session, view, "favorites"), "Grid.Item") == ["Sky 7 ★✓"]
        view = choose(port, session, port.search(session, ""), "downloaded")
        # A second download gets its own name.
        port.act(session, action(view, "Quick Download (4k EXR)"))
        finished(port, session, True)
        assert sorted(p.name for p in downloads.iterdir()) == ["Sky 7_4k.exr", "Sky 7_4k_1.exr"]
        port.dispose(session)
        jpg = {"defaultFormat": "jpg", "downloadDirectory": str(folder / "Другая 📁")}
        session, view = port.open("find-hdri", preferences=jpg)
        port.act(session, action(view, "Quick Download (JPG)"))
        finished(port, session, True)
        assert (folder / "Другая 📁" / "Sky 7_tonemapped.jpg").read_bytes() == png()


def test_hdri_failures(folder):
    server, host = hdri_server(), Host()
    downloads = folder / "Downloads"
    env = {"TEZBAR_W14_DOWNLOADS": str(downloads)}
    with web(server) as (origin, _), Port(BINS, LANE, "hdri-library", folder / "data", host.effects, origin, env) as port:
        def good(view):
            assert len(items(view, "Grid.Item")) == 100
            (folder / "data" / "saved" / "hdris.json").unlink()
        recovers(port, server, lambda: port.open("find-hdri"), good)
        session, view = port.open("find-hdri")
        view = port.search(session, "sky 8")
        eighth = next(i for i in items(view, "Grid.Item") if i["title"] == "Sky 8")
        port.act(session, action(view, "Quick Download (4k EXR)", eighth), error="no 4k EXR file")
        server.down = (503, "x")
        options = port.act(session, action(view, "Download Options", eighth))
        assert "Could not load the download options" in empty(options)
        server.down = None
        assert titles(port.act(session, action(options, "Refresh"))) == ["1k EXR"]
        # The file itself is missing: nothing stays behind in the folder.
        view = port.act(session, action(port.act(session, action(options, "Refresh")), "Download"))
        view = finished(port, session, True)
        assert "HTTP 404" in markdown(view) and list(downloads.iterdir()) == []

        def slow(*_):
            time.sleep(1.5)
            return HDR
        server.routes["dl.polyhaven.org/file/1.exr"] = slow
        view = port.act(session, action(view, "Try Again"))
        view = port.act(session, action(view, "Download"))
        grid = back(port, session, view)
        grid = port.search(session, "sky 7")
        seventh = next(i for i in items(grid, "Grid.Item") if i["title"] == "Sky 7")
        port.act(session, action(grid, "Quick Download (4k EXR)", seventh), error="Another download is running")
        shown = port.act(session, action(grid, "Show Download of Sky 8 1k EXR"))
        port.act(session, action(shown, "Cancel Download"))
        view = finished(port, session, True)
        assert "You cancelled the download" in markdown(view) and list(downloads.iterdir()) == []


# ------------------------------------------------------------------ try-museum

def art(n, title, palette):
    return {"id": f"met:{n}", "title": title, "artist": "Анна", "date": "1900", "sourceUrl": f"https://met.example/{n}",
            "image": {"key": f"met/{n}.png", "width": 4, "height": 3}, "palette": [{"hex": h, "share": s} for h, s in palette]}


def museum_server():
    return Server({
        "trymuseum.com/catalog/manifest.json": {"total": 3, "batches": [{"file": "batch-0.json"}, {"file": "batch-1.json"}]},
        "trymuseum.com/catalog/batch-0.json": [art(1, "Red *Sun*", [("#C82828", 60), ("#101010", 40)]), art(2, "Blue Sea", [("#2040C0", 90)])],
        "trymuseum.com/catalog/batch-1.json": {"items": [art(3, "", [("#30A050", 50)])]},
        **{f"media.trymuseum.com/met/{n}.png": png() for n in (1, 2, 3)},
    })


def test_museum_find_art_by_color(folder):
    server, host = museum_server(), Host()
    log, downloads = folder / "wallpaper.log", folder / "Downloads"
    env = {"TEZBAR_W14_WALLPAPER_LOG": str(log), "TEZBAR_W14_DOWNLOADS": str(downloads)}
    with web(server) as (origin, _), Port(BINS, LANE, "try-museum", folder / "data", host.effects, origin, env) as port:
        session, view = port.open("find-art-by-color")
        assert len(items(view, "Grid.Item")) == 5 and not server.seen
        assert items(view, "Grid.Item")[0]["content"] == {"color": "#B35A43"}
        assert "not a color" in empty(port.search(session, "красный"))
        view = port.search(session, "rgb(200, 40, 40)")
        assert titles(view, "Grid.Item") == ["Red *Sun*"] and "#C82828" in items(view, "Grid.Section")[0]["title"]
        assert view["actions"][0]["title"] == "Copy #C82828" or items(view, "Grid.Item")[0]["actionIds"][0] == action(view, "Show Details")
        page = port.act(session, action(view, "Show Details"))
        assert "# Red \\*Sun\\*" in markdown(page) and labels(page)["Museum"] == "The Metropolitan Museum of Art"
        assert [t["text"] for t in items(page, "Detail.Metadata.TagList.Item")] == ["#C82828", "#101010"]
        port.act(session, action(page, "Copy Image"))
        assert host.images == [png()]
        assert "Image saved" in said(port.act(session, action(page, "Download Image")))
        assert [p.name for p in downloads.iterdir()] == ["Red _Sun_.png"]
        assert "Wallpaper set" in said(port.act(session, action(page, "Set as Wallpaper")))
        entry = json.loads(log.read_text(encoding="utf-8"))
        assert Path(entry["path"]).read_bytes() == png() and entry["pointerOnly"] is False
        port.act(session, action(page, "Open Source Page"))
        port.act(session, action(page, "Copy Palette"))
        assert host.opened == ["https://met.example/1"] and host.copied == ["#C82828, #101010"]
        view = port.act(session, action(page, "Find Art with #101010"))
        assert titles(view, "Grid.Item") == ["Red *Sun*"]
        assert titles(back(port, session, view), "Grid.Item")[:2] == ["#101010", "#C82828"], "used colors are remembered"
        port.dispose(session)

        session, view = port.open("find-art-by-color", arguments={"color": "yellow"}, preferences={"defaultAction": "source"})
        assert "No close match" in items(view, "Grid.Section")[0]["title"] and len(items(view, "Grid.Item")) == 3
        tile = items(view, "Grid.Item")[0]
        assert tile["actionIds"][0] == action(view, "Open Source Page", tile)
        view = back(port, session, view)
        assert "#FFFF00" in titles(view, "Grid.Item")
        view = port.act(session, action(view, "Clear Recent Colors"))
        assert len(items(view, "Grid.Item")) == 5
        assert server.paths().count("trymuseum.com/catalog/manifest.json") == 1


def test_museum_search_art_from_clipboard(folder):
    state = {"selected": "", "copied": "color: hsl(120, 100%, 50%);"}
    host = Host(**{"host.selection.read": lambda _: state["selected"], "host.clipboard.read": lambda _: {"text": state["copied"]},
                   "host.window.launchCommand": {"status": "accepted"}})
    server = museum_server()
    with web(server) as (origin, _), Port(BINS, LANE, "try-museum", folder, host.effects, origin) as port:
        port.open("search-art-from-clipboard")
        assert port.calls[-1] == ("host.window.launchCommand", {"commandName": "find-art-by-color", "launchContext": {"hex": "#00FF00"}})
        state["selected"] = "teal"
        port.open("search-art-from-clipboard")
        assert port.calls[-1][1]["launchContext"] == {"hex": "#008080"}
        state.update(selected="", copied="привет")
        port.open("search-art-from-clipboard", error="There is no color")
        # What the app then opens.
        view = port.request("session.open", sessionId="s", commandName="find-art-by-color", argumentValues={}, preferences={},
                            launchContext={"hex": "#2040C0"})
        assert titles(view, "Grid.Item") == ["Blue Sea"]


@mac_only
def test_museum_pick_color_with_the_macos_tool(folder):
    tools = FakeTools(folder / "tools", screencapture="")
    with web(museum_server()) as (origin, _), Port(BINS, LANE, "try-museum", folder / "data", Host().effects, origin, tools.env) as port:
        session, view = port.open("pick-color-from-screen")
        assert empty(view).startswith("No color picked")
        assert tools.calls("screencapture")[0][1:5] == ["-i", "-x", "-t", "png"]
        tools.put("screencapture", f"open(sys.argv[-1], 'wb').write({png(40, 32, (32, 64, 192))!r})")
        view = port.act(session, action(view, "Pick Color"))
        assert titles(view, "Grid.Item") == ["Blue Sea"] and "#2040C0" in view["title"]


@windows_only
def test_museum_pick_color_from_screen(folder):
    class CapturePort(Port):
        features = ["screen.capture.targets.v1"]

    shot = {"status": "cancelled", "images": []}
    host = Host(**{"host.screen.capture": lambda p: shot if p["target"] == "interactive-region" else ValueError("wrong target")})
    server = museum_server()
    with web(server) as (origin, _), CapturePort(BINS, LANE, "try-museum", folder, host.effects, origin) as port:
        session, view = port.open("pick-color-from-screen")
        assert empty(view).startswith("No color picked")
        shot = {"status": "captured", "images": [
            {"displayId": "0", "mimeType": "image/png", "data": b64encode(png(40, 32, (32, 64, 192))).decode(), "width": 40, "height": 32}]}
        view = port.act(session, action(view, "Pick Color"))
        assert titles(view, "Grid.Item") == ["Blue Sea"] and "#2040C0" in view["title"]
        shot = {"status": "cancelled", "images": []}

    with web(server) as (origin, _), Port(BINS, LANE, "try-museum", folder, host.effects, origin) as port:
        session, view = port.open("pick-color-from-screen")
        assert "Update Tezbar" in empty(view), "an older Tezbar cannot choose an area"
        view = port.act(session, action(view, "Enter Color Manually"))
        assert "#2040C0" in titles(view, "Grid.Item")


def test_museum_random_artwork(folder):
    server, host = museum_server(), Host()
    with web(server) as (origin, _), Port(BINS, LANE, "try-museum", folder, host.effects, origin) as port:
        def good(view):
            assert view["root"]["type"] == "Detail" and "https://media.trymuseum.com/met/" in markdown(view)
            (folder / "saved" / "catalog.json").unlink()
        recovers(port, server, lambda: port.open("random-artwork"), good)
        recovers(port, server, lambda: port.open("find-art-by-color", arguments={"color": "#c82828"}),
                 lambda view: (titles(view, "Grid.Item") == ["Red *Sun*"] or 1 / 0, (folder / "saved" / "catalog.json").unlink()))
        session, view = port.open("random-artwork")
        seen = set()
        for _ in range(60):
            seen.add(markdown(view).split("\n")[0])
            view = port.act(session, action(view, "Another Artwork"))
        assert seen == {"# Red \\*Sun\\*", "# Blue Sea", "# Untitled"}
        view = port.act(session, next(a["id"] for a in view["actions"] if a["title"].startswith("Find Art with")))
        assert view["root"]["type"] == "Grid"


# ------------------------------------------------------------------ cover-art-search

IMDB = "v2.sg.media-imdb.com/suggestion/"


def cover_server():
    def object_(method, query, _headers, body):
        if method == "PATCH" and b'"t1"' in body and server.refuse:
            return 422, {"message": "Not allowed for cap-secret", "code": "x"}
        return {"id": "ok"}
    server = Server({
        IMDB + "m/matrix.json": {"d": [
            {"id": "tt1", "l": "The Matrix", "qid": "movie", "y": 1999, "i": {"imageUrl": "https://m.media-amazon.com/a._V1_.jpg", "width": 9, "height": 9}},
            {"id": "tt2", "l": "Episode", "qid": "tvEpisode", "i": {"imageUrl": "https://m.media-amazon.com/b.jpg"}},
            {"id": "nm3", "l": "Person", "i": {"imageUrl": "https://m.media-amazon.com/c.jpg"}}]},
        IMDB + "_/%D1%91%D0%BB%D0%BA%D0%B8.json": {"d": []},
        "m.media-amazon.com/a._V1_.jpg": png(),
        "api.capacities.io/space/structures": {"structures": [
            {"id": "s1", "title": "Medium", "pluralName": "Media", "propertyDefinitions": [
                {"id": "p1", "name": "Cover image", "type": "entity", "writable": True}], "collections": []}]},
        "api.capacities.io/objects/search": {"results": [{"id": "t1", "structureId": "s1", "title": "The Matrix (1999)"}]},
        "api.capacities.io/object/url": {"id": "new"},
        "api.capacities.io/object": object_,
    })
    server.refuse = False
    return server


def test_cover_search_cover_art(folder):
    server, host = cover_server(), Host()
    with web(server) as (origin, _), Port(BINS, LANE, "cover-art-search", folder, host.effects, origin) as port:
        session, view = port.open("search-cover-art")
        assert empty(view).startswith("Type to search") and not server.seen
        view = port.search(session, " Matrix ")
        assert titles(view, "Grid.Item") == ["The Matrix"]
        tile = items(view, "Grid.Item")[0]
        assert tile["subtitle"] == "Movie · 1999 · 9x9" and "UX380" in tile["content"]
        assert "Add as Cover in Capacities" not in [a["title"] for a in view["actions"]]
        port.act(session, action(view, "Copy Image"))
        port.act(session, action(view, "Copy Image URL"))
        port.act(session, action(view, "View on IMDb"))
        assert host.images == [png()] and host.copied == ["https://m.media-amazon.com/a._V1_.jpg"]
        assert host.opened == ["https://www.imdb.com/title/tt1/"]
        assert empty(port.search(session, "Ёлки")).startswith("No covers found")

        def open_():
            session, _ = port.open("search-cover-art")
            return session, port.search(session, "matrix")
        recovers(port, server, open_, lambda view: titles(view, "Grid.Item") == ["The Matrix"] or 1 / 0, [(500, "x"), (429, "x"), (200, "[")])


def test_cover_capacities(folder):
    server, host = cover_server(), Host(confirm=0)
    settings = {"capacitiesApiToken": "cap-secret", "capacitiesObjectType": "Media", "capacitiesCoverProperty": "Cover image"}
    with web(server) as (origin, _), Port(BINS, LANE, "cover-art-search", folder, host.effects, origin) as port:
        def add():
            session, _ = port.open("search-cover-art", preferences=settings)
            view = port.search(session, "matrix")
            server.seen.clear()
            return port.act(session, action(view, "Add as Cover in Capacities"))
        add()
        assert host.asked == ['Set the cover of "The Matrix (1999)"?']
        assert [s[1] for s in server.seen] == ["api.capacities.io/space/structures", "api.capacities.io/objects/search"], "No changes nothing"
        host.confirm = 1
        assert "Cover added" in said(add())
        methods = [(s[0], s[1].removeprefix("api.capacities.io")) for s in server.seen]
        assert methods == [("GET", "/space/structures"), ("POST", "/objects/search"), ("POST", "/object/url"), ("PATCH", "/object"), ("PATCH", "/object")]
        assert all(s[3]["authorization"] == "Bearer cap-secret" for s in server.seen)
        assert json.loads(server.seen[-1][4]) == {"id": "t1", "properties": {"p1": {"type": "entity", "entity": [{"id": "new"}]}}}
        server.refuse = True
        failed = said(add())
        assert "Not allowed" in failed and "cap-secret" not in failed
        assert server.seen[-1][:3] == ("DELETE", "api.capacities.io/object", "id=new"), "the unused image is removed"
        settings["capacitiesObjectType"] = "Books"
        assert 'no object type named "Books"' in said(add())
        settings["capacitiesObjectType"] = "Media"
        server.routes["api.capacities.io/space/structures"] = (401, {"message": "bad"})
        assert "rejected the token" in said(add())


# ------------------------------------------------------------------ your-name-in-landsat

NASA_SITE = "science.nasa.gov/specials/your-name-in-landsat/"


def landsat_server():
    place = lambda i, title, link: (f'"{i}"==x.alt&&(locationTitle.innerHTML="{title}",locationTitle.href="{link}",'
                                    f'locationCoordinates.innerHTML="1 N 2 W",locationCoordinates.href="https://maps.example/{i}")')
    script = "a;" + ",".join([place("a_0", "Lake A", "https://go.example/a0"), place("a_1", "River A", "https://none.com"),
                              place("b_0", "Озеро Б", "https://go.example/b0")]) + ";"
    tiles = {f"{NASA_SITE}images/{i}.jpg": png(20, 40, c) for i, c in [("a_0", (9, 9, 9)), ("a_1", (99, 9, 9)), ("b_0", (9, 99, 9))]}
    return Server({NASA_SITE + "assets/main.min.js": script, **tiles})


def test_landsat_generate_name(folder):
    server, host = landsat_server(), Host()
    downloads = folder / "Downloads"
    env = {"TEZBAR_W14_DOWNLOADS": str(downloads)}
    with web(server) as (origin, _), Port(BINS, LANE, "your-name-in-landsat", folder / "data", host.effects, origin, env) as port:
        session, view = port.open("generate-name", arguments={"name": "Аb a", "spacing": "3"})  # the first letter is Cyrillic
        assert view["title"] == "Landsat: B A" and "data:image/jpeg;base64," in markdown(view)
        port.act(session, action(view, "Copy Image"))
        width, height = int.from_bytes(host.images[0][16:20], "big"), int.from_bytes(host.images[0][20:24], "big")
        assert (width, height) == (20 + 3 + 7 + 3 + 20, 40)
        port.act(session, action(view, "Copy Links"))
        port.act(session, action(view, "Copy Coordinates"))
        assert host.copied[0].startswith("B: Озеро Б https://go.example/b0\nA: ") and "1 N 2 W (https://maps.example/b_0)" in host.copied[1]
        port.act(session, action(view, "Paste Image to Active App"))
        assert host.pasted == 1
        port.act(session, action(view, "Save to Downloads"))
        assert [p.name for p in downloads.iterdir()] == ["B A.png"]
        first = items(view, "Detail.Metadata.Link")[1]["text"]
        view = port.act(session, action(view, "Regenerate with Other Places"))
        assert {first, items(view, "Detail.Metadata.Link")[1]["text"]} == {"Lake A", "River A"}

        form = port.act(session, action(view, "Edit Name"))
        assert [f["value"] for f in items(form, "Form.TextField")] == ["Аb a", "3"]
        for name, gap, problem in [("Жанна 🌍", "", "Latin letters"), ("a" * 17, "", "at most 16"), ("ab", "wide", "whole number"), ("c", "", "no picture for the letter c")]:
            form = port.act(session, action(form, "Generate"), name=name, spacing=gap)
            assert problem in items(form, "Form.Description")[0]["text"], form
        view = port.act(session, action(form, "Generate"), name="abab ab", spacing="")
        assert view["title"] == "Landsat: ABAB AB"
        history = port.act(session, action(view, "Show History"))
        assert titles(history) == ["ABAB AB", "B A", "B A"]


def test_landsat_show_history(folder):
    server, host = landsat_server(), Host(confirm=0)
    with web(server) as (origin, _), Port(BINS, LANE, "your-name-in-landsat", folder, host.effects, origin) as port:
        session, view = port.open("show-history")
        assert empty(view).startswith("No pictures yet")
        view = port.act(session, action(view, "Generate Name"))
        view = port.act(session, action(view, "Generate"), name="ab", spacing="")
        for name in ("ba", "aa"):
            port.open("generate-name", arguments={"name": name})
        session, view = port.open("show-history")
        assert titles(view) == ["AA", "BA", "AB"] and "data:image/jpeg" in items(view, "List.Item.Detail")[0]["markdown"]
        page = port.act(session, action(view, "View", items(view)[1]))
        assert page["title"] == "Landsat: BA"
        view = back(port, session, page)
        files = lambda: len(list((folder / "generations").iterdir()))
        assert files() == 6
        port.act(session, action(view, "Remove from History", items(view)[1]))
        assert files() == 6, "Cancel keeps the picture"
        host.confirm = 1
        view = port.act(session, action(view, "Remove from History", items(view)[1]))
        assert titles(view) == ["AA", "AB"] and files() == 4
        view = port.act(session, action(view, "Clear All"))
        assert empty(view) and files() == 0 and len(host.asked) == 3


def test_landsat_failures(folder):
    server = landsat_server()
    with web(server) as (origin, _), Port(BINS, LANE, "your-name-in-landsat", folder, Host().effects, origin) as port:
        for failure, problem in [((500, "x"), "having problems"), ((429, "x"), "rate limiting"), ((200, "nothing here"), "changed its format")]:
            server.down = failure
            session, view = port.open("generate-name", arguments={"name": "ab"})
            assert problem in items(view, "Form.Description")[0]["text"]
        server.down = None
        server.routes[NASA_SITE + "images/b_0.jpg"] = "not a picture"
        view = port.act(session, action(view, "Generate"), name="ab", spacing="")
        assert "did not return a picture" in items(view, "Form.Description")[0]["text"]
        server.routes[NASA_SITE + "images/b_0.jpg"] = png(10, 10)
        view = port.act(session, action(view, "Generate"), name="ab", spacing="")
        assert view["title"] == "Landsat: AB"


# ------------------------------------------------------------------ pick-your-wallpaper

def wallpaper_folder(folder):
    root = folder / "Обои 🖼"
    for name, color in [("blue-sea.png", (10, 10, 200)), ("Горы/red_hill.png", (200, 10, 10)), ("Горы/deep/закат.png", (200, 100, 10)), ("space/star.png", (0, 0, 0))]:
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(png(300, 200, color))
    (root / "notes.txt").write_text("x")
    (root / "broken.jpg").write_text("not a picture")
    return root


def test_pick_choose_wallpaper(folder):
    root, log = wallpaper_folder(folder), folder / "wallpaper.log"
    answer = 'Here: [{"n": 0, "description": "Calm water", "tags": "calm, ocean"}, {"n": 9, "tags": "x"}]'
    prompts = []
    host = Host(**{"host.ai.ask": lambda p: prompts.append(p["prompt"]) or answer})
    settings = {"wallpaperFolder": str(root), "displaySize": "large"}
    with Port(BINS, LANE, "pick-your-wallpaper", folder / "data", host.effects, env={"TEZBAR_W14_WALLPAPER_LOG": str(log)}) as port:
        session, view = port.open("choose-wallpaper", preferences=settings)

        def do(title, item=None, view=None, **values):
            return port.act(session, action(view or shown, title, item), **values)
        shown = view
        tiles = items(shown, "Grid.Item")
        assert [Path(t["id"]).name for t in tiles] == ["blue-sea.png", "broken.jpg", "red_hill.png", "star.png", "закат.png"]
        assert [t["title"] for t in tiles] == ["", "broken", "", "", ""], "only a picture without a preview needs its name"
        assert tiles[0]["content"].startswith("data:image/jpeg;base64,") and shown["root"]["props"]["columns"] == 3
        assert "Wallpaper updated" in said(do("Set as Wallpaper", tiles[2]))
        assert json.loads(log.read_text(encoding="utf-8"))["path"] == str(root / "Горы" / "red_hill.png")
        assert "not a picture" in said(do("Set as Wallpaper", tiles[1])) and len(log.read_text(encoding="utf-8").splitlines()) == 1
        do("Show in Folder", tiles[0])
        do("Open Wallpaper Folder")
        do("Open Settings")
        assert host.opened == [str(root / "blue-sea.png"), str(root), "settings:extensions"]

        session, shown = port.open("choose-wallpaper", preferences={**settings, "showTitle": True})
        dropdown = shown["root"]["props"]["searchBarAccessory"]
        assert [c["props"]["title"] for c in dropdown["children"]] == ["All Wallpapers", "Uncategorized", "space", "Горы"]
        shown = choose(port, session, shown, "category:Горы")
        assert titles(shown, "Grid.Item") == ["red hill", "закат"]
        shown = port.search(session, "ЗАКАТ ocean")
        assert titles(shown, "Grid.Item") == ["закат"]
        shown = choose(port, session, shown, "all")
        host.confirm = 0
        do("Describe Wallpapers with AI")
        assert not prompts, "nothing is sent without consent"
        host.confirm = 1
        reply = do("Describe Wallpapers with AI")
        assert "1 wallpapers described, 4 left" in said(reply) and "#1515C1" in prompts[0] and str(root) not in prompts[0]
        assert titles(reply, "Grid.Item") == ["blue sea", "закат"], "descriptions are searched too"
        answer = "Sorry"
        shown = reply
        assert "no usable descriptions" in said(do("Describe Wallpapers with AI"))


def test_pick_pages_and_problems(folder):
    root = folder / "many"
    root.mkdir()
    for n in range(130):
        (root / f"p{n:03}.png").write_bytes(png(2, 2, (n, n, n)))
    settings = {"wallpaperFolder": str(root), "showTitle": True}
    host = Host()
    with Port(BINS, LANE, "pick-your-wallpaper", folder / "data", host.effects) as port:
        session, view = port.open("choose-wallpaper", preferences=settings)
        while view["root"]["props"]["pagination"]["hasMore"]:
            size = len(items(view, "Grid.Item"))
            view = more(port, session)
            assert len(items(view, "Grid.Item")) == size + 24
        view = port.act(session, action(view, "Next Page"))
        assert titles(view, "Grid.Item")[0] == "p096"
        view = port.act(session, action(view, "Previous Page"))
        assert titles(view, "Grid.Item")[0] == "p000"
        assert "did not allow" in said(port.act(session, action(view, "Set as Wallpaper")))

        for chosen, problem in [("", "Choose the folder"), (str(folder / "gone"), "does not exist"), ("relative", "full wallpaper folder path")]:
            settings["wallpaperFolder"] = chosen
            session, view = port.open("choose-wallpaper", preferences=settings)
            assert problem in empty(view)
            action(view, "Open Settings")
        later = folder / "later"
        session, view = port.open("choose-wallpaper", preferences={"wallpaperFolder": str(later)})
        later.mkdir()
        view = port.act(session, action(view, "Refresh"))
        assert "Add pictures" in empty(view)
        (later / "a.png").write_bytes(png())
        assert len(items(port.act(session, action(view, "Refresh")), "Grid.Item")) == 1


def test_pick_set_as_wallpaper(folder):
    root, log = wallpaper_folder(folder), folder / "wallpaper.log"
    selected = []
    host = Host(**{"host.selection.read": lambda p: selected if p["kind"] == "files" else ValueError("files expected")})
    with Port(BINS, LANE, "pick-your-wallpaper", folder / "data", host.effects, env={"TEZBAR_W14_WALLPAPER_LOG": str(log)}) as port:
        port.open("set-as-wallpaper", error="Select a picture")
        selected = [str(root / "blue-sea.png"), str(root / "space" / "star.png")]
        port.open("set-as-wallpaper", error="Select only one picture")
        selected = [str(root / "notes.txt")]
        port.open("set-as-wallpaper", error="Only these pictures can be used: jpg")
        selected = [str(root / "gone.png")]
        port.open("set-as-wallpaper", error="no longer exists")
        assert not log.exists()
        selected = [str(root / "blue-sea.png")]
        _, reply = port.open("set-as-wallpaper")
        assert reply["message"] == "Wallpaper updated"
        assert json.loads(log.read_text(encoding="utf-8"))["path"] == selected[0]


# ------------------------------------------------------------------ windows-default-wallpapers

if os.name == "nt":
    def test_windows_browse_wallpapers(folder):
        root, log = folder / "Web", folder / "wallpaper.log"
        host = Host()
        env = {"TEZBAR_W14_WEB_ROOT": str(root), "TEZBAR_W14_WALLPAPER_LOG": str(log)}
        with Port(BINS, LANE, "windows-default-wallpapers", folder / "data", host.effects, env=env) as port:
            session, view = port.open("browse-wallpapers")
            assert empty(view).startswith("No wallpapers found")
            for name in ("Wallpaper/Windows/img0.jpg", "Wallpaper/Windows/img19.jpg", "Wallpaper/ThemeD/img33.jpg", "Screen/img100.jpg"):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes(png(300, 200, (1, 2, 200)))
            view = port.act(session, action(view, "Refresh"))
            assert titles(view, "Grid.Item") == ["Windows Light", "Windows Dark", "Flow 1", "Lock Screen 1"]
            assert view["root"]["props"]["columns"] == 3 and items(view, "Grid.Item")[0]["content"].startswith("data:image/jpeg")
            view = choose(port, session, view, "2")
            assert view["root"]["props"]["columns"] == 2
            page = port.act(session, action(view, "Preview Wallpaper", items(view, "Grid.Item")[1]))
            assert page["title"] == "Preview of img19.jpg" and "data:image/jpeg" in markdown(page)
            assert "Wallpaper set" in said(port.act(session, action(page, "Set Wallpaper")))
            assert Path(json.loads(log.read_text(encoding="utf-8"))["path"]) == root / "Wallpaper/Windows/img19.jpg"
            port.act(session, action(page, "Copy Wallpaper"))
            assert host.images == [png(300, 200, (1, 2, 200))]
            port.act(session, action(page, "Show in Folder"))
            assert len(items(back(port, session, page), "Grid.Item")) == 4
            _, view = port.open("browse-wallpapers", preferences={"primaryAction": "setWallpaper"})
            tile = items(view, "Grid.Item")[0]
            assert tile["actionIds"][0] == action(view, "Set Wallpaper", tile) and view["root"]["props"]["columns"] == 2


# ------------------------------------------------------------------ mozaika

SYSTEM = {"site": "Linear", "url": "https://linear.app", "color_scheme": "dark", "confidence": 0.9, "source": "x", "cached": False,
          "colors": {"background": "#08090A", "primary": "#5E6AD2"}, "font_roles": {"heading": "Inter", "body": "Inter"},
          "type_scale": {"h1": "64px"}, "radius": "8px", "note": "```\n# x"}
MOZAIKA = "mozaika.design/api/"


def test_mozaika_decode_site(folder):
    server, host = Server({MOZAIKA + "decode": lambda _m, query, _h, _b: SYSTEM if unquote(query) == "url=https://linear.app/" else (
        502, {"detail": "Couldn't decode that site"})}), Host()
    with web(server) as (origin, _), Port(BINS, LANE, "mozaika", folder, host.effects, origin) as port:
        session, view = port.open("decode-site", arguments={"url": "linear.app"}, preferences={"mozaikaToken": "mzk_secret"})
        assert server.seen[0][3]["authorization"] == "Bearer mzk_secret" and "mzk_secret" not in text(view)
        assert "| Primary | \\#5E6AD2 |" in markdown(view) and markdown(view).count("```") == 2
        assert labels(view)["Fonts"] == "Inter · Inter" and labels(view)["Type scale"] == "H1 64px"
        port.act(session, action(view, "Copy Agent Prompt"))
        port.act(session, action(view, "Copy Design System as JSON"))
        assert "Linear (linear.app)" in host.copied[0] and json.loads(host.copied[1])["radius"] == "8px"
        assert not {"cached", "source", "confidence"} & set(json.loads(host.copied[1]))
        port.act(session, action(view, "Open linear.app"))
        assert host.opened == ["https://linear.app/"]

        _, view = port.open("decode-site", arguments={"url": "пример.рф"})
        assert "Couldn't decode that site" in empty(view)
        session, view = port.open("decode-site", arguments={"url": "not a site"})
        assert view["root"]["type"] == "Form"
        view = port.act(session, action(view, "Decode"), url="https://linear.app")
        assert "# Linear" in markdown(view)
        recovers(port, server, lambda: port.open("decode-site", arguments={"url": "linear.app"}), lambda view: "# Linear" in markdown(view) or 1 / 0,
                 [(500, "x"), (401, {}), (200, "[]"), (200, "{")])
        server.down = (429, {})
        session, view = port.open("decode-site", arguments={"url": "linear.app"})
        assert "Daily limit" in empty(view)
        port.act(session, action(view, "Get a Token"))
        port.act(session, action(view, "Open Settings"))
        assert host.opened[-2:] == ["https://mozaika.design/connect", "settings:extensions"]


def test_mozaika_search_references(folder):
    def rows(_method, query, _headers, _body):
        word = parse_qs(query).get("q", [""])[0]
        return [] if word == "нет" else [
            {"slug": "a-1", "title": f"Pricing {word}", "site": "Ada", "site_url": "ada.example", "thumb": "/api/files/a.webp"}, {"slug": "../bad"}]
    server, host = Server({MOZAIKA + "inspirations": rows}), Host()
    with web(server) as (origin, _), Port(BINS, LANE, "mozaika", folder, host.effects, origin) as port:
        session, view = port.open("search-references")
        tile = items(view, "Grid.Item")[0]
        assert (tile["title"], tile["content"], view["root"]["props"]["columns"]) == ("Ada", "https://mozaika.design/api/files/a.webp", 3)
        view = port.search(session, "кот & 🐈")
        assert items(view, "Grid.Item")[0]["subtitle"] == "Pricing кот & 🐈"
        port.act(session, action(view, "Open in Mozaika"))
        port.act(session, action(view, "Visit Ada"))
        port.act(session, action(view, "Copy Screen Link"))
        assert host.opened == ["https://mozaika.design/inspiration/a-1", "https://ada.example/"] and host.copied == host.opened[:1]
        assert empty(port.search(session, "нет")).startswith("No screens found")
        recovers(port, server, lambda: port.open("search-references"), lambda view: titles(view, "Grid.Item") == ["Ada"] or 1 / 0)


if __name__ == "__main__":
    run(globals())
