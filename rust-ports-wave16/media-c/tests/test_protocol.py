"""Protocol tests for the media-c lane. Run through tools/verify.py."""
import base64
from contextlib import contextmanager
import json
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "Очень длинное название 🎬 " * 400
JPEG = b"\xff\xd8\xff\xe0" + b"0" * 64


def effects(**more):
    known = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True}
    known.update({name.replace("_", "."): value for name, value in more.items()})
    return known


@contextmanager
def extension(slug, data, routes=None, extra=None):
    """A running port with a local server. `routes(host, path, query, headers)` is only asked
    while the returned `down` list is empty; otherwise `down[0]` is the answer."""
    down = []

    def answer(_method, host, path, query, headers, body):
        if down:
            return down[0]
        query = {k: v[0] for k, v in parse_qs(query, keep_blank_values=True).items()}
        headers = {k.lower(): v for k, v in headers.items()}
        headers["body"] = body.decode("utf-8", "replace")
        return routes(host, path, query, headers)

    with web(answer) as (origin, seen):
        with Port(BINS, LANE, slug, data, effects(**(extra or {})), origin) as port:
            yield port, seen, down


def said(view):
    """Title and description of the message on an empty screen."""
    props = items(view, "List.EmptyView")[0]
    return props["title"] + " | " + props["description"]


def press(port, session, view, title, item=None, **values):
    return port.act(session, action(view, title, item), **values)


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
    """Label texts of a detail page or of the panel beside one row."""
    kinds = ("Detail", "List.Item.Detail")
    return {n["title"]: n["text"] for kind in kinds for n in items(node, f"{kind}.Metadata.Label")}


def last(port):
    method, params = port.calls[-1]
    return params.get("text") or params.get("target") or method


def failures_recover(port, session, down, text, expected):
    """Every kind of failure is a screen with Refresh, and Refresh works once the service does."""
    cases = [((500, "x"), "HTTP 500"), ((429, "x"), ""), ((200, "<html>"), ""), ((200, ""), "")]
    for number, (reply, reason) in enumerate(cases):
        down[:] = [reply]
        view = port.search(session, f"{text} {number}")
        assert reason in said(view) and "Refresh" in [a["title"] for a in view["actions"]], (reply, said(view))
    down.clear()
    view = press(port, session, view, "Refresh")
    assert expected in json.dumps(view, ensure_ascii=False), view


def reload_recovers(port, session, view, down, expected):
    """The same for a screen that has no search."""
    for reply, reason in [((500, "x"), "HTTP 500"), ((429, "x"), "rate limiting"), ((200, "<html>"), "")]:
        down[:] = [reply]
        view = press(port, session, view, "Refresh")
        assert reason in said(view), said(view)
    down.clear()
    view = press(port, session, view, "Refresh")
    assert expected in json.dumps(view, ensure_ascii=False), view
    return view


# ---- Apple Books ----

def apple(host, path, query, _headers):
    assert (host, path) == ("itunes.apple.com", "/search") and query["limit"] == "25"
    if query["term"] == "nothing":
        return 200, {"resultCount": 0, "results": []}
    if query["media"] == "audiobook":
        return 200, {"results": [{"wrapperType": "audiobook", "collectionId": 9, "collectionName": "Dune (Unabridged)", "artistName": "Frank Herbert",
                                  "collectionPrice": 14.99, "currency": "USD", "trackCount": 1, "collectionViewUrl": "https://books.apple.com/us/audiobook/9"}]}
    return 200, {"results": [{"trackId": 1, "trackName": "Дюна 🏜️", "artistName": "Frank Herbert", "formattedPrice": "$9.99", "genres": ["Sci-Fi"],
                              "trackViewUrl": "https://books.apple.com/us/book/1", "artistViewUrl": "https://books.apple.com/us/author/2",
                              "artworkUrl100": "https://is1-ssl.mzstatic.com/x/100x100bb.jpg", "description": "<b>Sand</b> *and* spice",
                              "averageUserRating": 4.5, "userRatingCount": 1200, "releaseDate": "2003-08-26T07:00:00Z"}, {"kind": "broken"}]}


def test_apple_books(data):
    with extension("apple-books", data, apple) as (port, seen, down):
        session, view = port.open("index")
        assert "Type a title" in said(view) and not seen
        view = port.search(session, "дюна")
        assert titles(view) == ["Дюна 🏜️"] and view["root"]["props"]["isShowingDetail"]
        shown = facts(view)
        assert (shown["Rating"], shown["Released"], shown["Price"]) == ("4.5 / 5 (1,200 ratings)", "Aug 26, 2003", "$9.99")
        assert "Sand \\*and\\* spice" in items(view, "List.Item.Detail")[0]["markdown"]
        press(port, session, view, "Open Book")
        assert last(port) == "https://books.apple.com/us/book/1"
        press(port, session, view, "Copy Title")
        assert last(port) == "Дюна 🏜️"
        view = press(port, session, view, "Hide Details")
        assert not view["root"]["props"]["isShowingDetail"] and items(view)[0]["subtitle"] == "$9.99"
        view = choose(port, session, view, "audiobook")
        assert titles(view) == ["Dune (Unabridged)"] and items(view)[0]["subtitle"] == "14.99 USD"
        assert "Nothing found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "dune", "Unabridged")
        port.search(session, LONG)
        # The kind and the layout are kept for the next time.
        session, view = port.open("index")
        assert menu(view)["props"]["value"] == "audiobook"


# ---- Chords and Tabs ----

def tab_sites(host, path, query, _headers):
    if host == "www.songsterr.com":
        assert path == "/api/search" and query["size"] == "50"
        if query["pattern"] == "nothing":
            return 200, {"records": []}
        song = {"songId": 27, "artist": "Кино", "title": "Группа крови", "hasChords": True, "popularTrack": 0, "tracks": [{"instrument": "Lead Guitar", "difficulty": 4}]}
        first = query["from"] == "0"
        return 200, {"records": [song] * 50 if first else [{**song, "songId": 28, "title": "Last One", "hasChords": False}]}
    assert host == "www.guitaretab.com" and path == "/fetch/"
    row = ('<div class="gt-list__row"><div class="gt-list__cell gt-list__cell-subtitle"><a href="/n/">Nirvana</a></div>'
           '<div class="gt-list__cell gt-list__cell-title"><a href="/n/nirvana/{0}.html" title="x">Come As You Are {0} &amp; more</a></div>'
           '<div class="gt-list__cell gt-list__cell-meta">1,703 hits</div></div>')
    page = '<div class="gt-hero"></div>'
    if query["query"] != "nothing":
        page += row.format(query["p"]) + ('<a href="/fetch/?type=tab&query=x&p=2">2</a>' if query["p"] == "1" else "")
    return 200, page


def test_guitaretab(data):
    with extension("chords-and-tabs", data, tab_sites) as (port, seen, down):
        session, view = port.open("guitaretab")
        assert "Type a song" in said(view) and not seen
        view = port.search(session, "nirvana 🎸")
        assert titles(view) == ["Come As You Are 1 & more"] and items(view)[0]["subtitle"] == "Nirvana"
        view = more(port, session)
        assert titles(view) == ["Come As You Are 1 & more", "Come As You Are 2 & more"] and not view["root"]["props"]["pagination"]["hasMore"]
        press(port, session, view, "Open Tab", items(view)[1])
        assert last(port) == "https://www.guitaretab.com/n/nirvana/2.html"
        assert "No tabs found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "сбой", "Come As You Are")
        port.search(session, LONG)


def test_songsterr(data):
    with extension("chords-and-tabs", data, tab_sites) as (port, seen, down):
        session, view = port.open("songsterr")
        assert "Popular" in titles(view, "List.Section") and len(titles(view)) == 50
        view = port.search(session, "кино")
        assert {"text": "Intermediate"} in items(view)[0]["accessories"]
        press(port, session, view, "Open Chords")
        assert last(port) == "https://www.songsterr.com/a/wsa/song-chords-s27"
        view = more(port, session)
        assert len(titles(view)) == 51 and seen[-1][3].endswith("from=50")
        press(port, session, view, "Open Tab", items(view)[50])
        assert last(port) == "https://www.songsterr.com/a/wsa/last-one-tab-s28"
        assert "No tabs found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "сбой", "Группа крови")


# ---- Douban ----

DOUBAN = {"search-movies": ("1002", "原名:Dune / Villeneuve / Timothée / 2021", "Original Title", "Dune"),
          "search-books": ("1001", "Herbert / Ace / 1990", "Publisher", "Ace"),
          "search-music": ("1003", "Madonna / 流行 / 2000", "Type", "流行"),
          "search-groups": ("1019", "9368 成员", "Members", "9368 成员"),
          "search-users": ("1005", "97人关注", "Followers", "97人关注"),
          "search-sites": ("2012", "3588 人关注", "Followers", "3588 人关注"),
          "search-games": ("3114", "游戏 / iPhone", "About", "游戏 / iPhone")}


def douban(host, path, query, _headers):
    assert (host, path) == ("www.douban.com", "/search")
    line = {number: text for number, text, *_ in DOUBAN.values()}[query["cat"]]
    if query["q"] == "nothing":
        return 200, '<div class="search-result"><p class="no-result">x</p></div>'
    cell = f'<span class="subject-cast">{line}</span>' if " / " in line else f'<div class="info"> {line} </div>'
    return 200, ('<div class="search-result"><div class="result-list"><div class="result"><div class="pic"><a href="https://x"><img src="https://img3.doubanio.com/a.jpg"></a></div>'
                 '<div class="content"><div class="title"><h3><span>[类]</span>&nbsp;<a href="https://www.douban.com/link2/?q=1&amp;url=https%3A%2F%2Fmovie.douban.com%2Fsubject%2F1%2F" >沙丘 [1] </a></h3>'
                 f'<span class="rating_nums">7.7</span> <span>(1204人评价)</span>{cell}</div><p>Sand</p></div></div></div></div>')


def test_douban(data):
    with extension("douban", data, douban) as (port, seen, down):
        for command, (number, _, label, value) in DOUBAN.items():
            session, view = port.open(command)
            assert "Search Douban" in said(view)
            view = port.search(session, "沙丘 dune")
            assert titles(view) == ["沙丘 [1]"] and f"cat={number}&" in seen[-1][3]
            assert facts(view)[label] == value, facts(view)
            port.dispose(session)
        session, _ = port.open("search-movies")
        view = port.search(session, "沙丘")
        assert facts(view)["Rating"] == "★ 7.7 (1,204 votes)"
        press(port, session, view, "Open in Browser")
        assert last(port) == "https://movie.douban.com/subject/1/"
        press(port, session, view, "Copy as Markdown")
        assert last(port) == "[沙丘 \\[1\\]](https://movie.douban.com/subject/1/)"
        view = press(port, session, view, "Hide Details")
        assert not items(view, "List.Item.Detail") and {"text": "2021"} in items(view)[0]["accessories"]
        assert "Nothing found" in said(port.search(session, "nothing"))
        down[:] = [(302, "", {"Location": "https://sec.douban.com/"})]
        assert "that you are a person" in said(port.search(session, "robot"))
        failures_recover(port, session, down, "сбой", "沙丘")
        port.search(session, LONG)


# ---- Guitar Chords ----

def chord_file():
    keys = ["C", "Csharp", "D", "Eb", "E", "F", "Fsharp", "G", "Ab", "A", "Bb", "B"]
    position = {"frets": [-1, 3, 2, 0, 1, 0], "fingers": [0, 3, 2, 0, 1, 0], "barres": [], "baseFret": 1}
    high = {"frets": [1, 3, 3, 2, 1, 1], "fingers": [1, 3, 4, 2, 1, 1], "barres": [1], "baseFret": 8}
    chords = [{"suffix": s, "positions": [position, high]} for s in ("major", "minor", "7b5", "m9/Eb", "7", "m7", "sus4", "dim", "aug")]
    return {"chords": {key: chords for key in keys}}


def test_guitar_chords(data):
    def source(host, path, _query, _headers):
        assert host == "raw.githubusercontent.com" and path.endswith("/lib/guitar.json")
        return 200, chord_file()

    with extension("guitar-chords", data, source) as (port, seen, down):
        down[:] = [(500, "x")]
        session, view = port.open("chords-quickfind", arguments={"chordKey": "f#", "chordSuffix": "7B5"})
        assert "HTTP 500" in said(view)
        down[:] = [(200, {"chords": {}})]
        view = press(port, session, view, "Refresh")
        assert "could not be read" in said(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        assert "# F\\#7b5" in markdown(view) and "`8 10 10 9 8 8`" in markdown(view)
        pictures = [base64.b64decode(p).decode() for p in re.findall(r"data:image/svg\+xml;base64,([^)]+)", markdown(view))]
        assert len(pictures) == 2 and all(p.startswith("<svg ") for p in pictures)
        press(port, session, view, "Copy Position 2 as SVG")
        assert last(port) == pictures[1]
        _, view = port.open("chords-quickfind", arguments={"chordKey": "🎸", "chordSuffix": LONG[:900]})
        assert "Chord not found" in markdown(view)

        session, view = port.open("chords-search")
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert len(titles(view)) == 108 and not view["root"]["props"]["pagination"]["hasMore"]
        view = choose(port, session, view, "Eb")
        assert len(titles(view)) == 9 and titles(view)[0] == "D# major" and {"text": "2 positions"} in items(view)[0]["accessories"]
        view = port.search(session, "eb m7")
        assert titles(view) == ["D#m7"]
        view = press(port, session, view, "View Chord")
        assert "# D\\#m7" in markdown(view)
        assert titles(back(port, session, view)) == ["D#m7"]
        assert "No chords found" in said(port.search(session, "привет"))
        asked = len(seen)
    # The collection is kept, so a new start needs no network.
    with extension("guitar-chords", data, source) as (port, seen, _):
        port.open("chords-search")
        assert asked == 3 and not seen


# ---- itch.io ----

def itch(host, path, query, headers):
    assert host == "itch.io", host
    if path == "/api/1/key/my-games":
        if headers["authorization"] == "Bearer empty":
            return 200, {"games": {}}
        if headers["authorization"] != "Bearer good":
            return 200, {"errors": ["invalid key"]}
        return 200, {"games": [{"id": 5, "title": "Моя игра", "url": "https://me.itch.io/game", "published": False, "classification": "game", "min_price": 499,
                                "views_count": 1200, "downloads_count": 3, "purchases_count": 1, "cover_url": "https://img.itch.zone/c.png"}]}
    page = int(query.get("page", 1))
    name = "Pixel" if "tag-pixel-art" in path else "Top"
    row = ("<item><plainTitle>{0} {1} &amp; Co</plainTitle><imageurl>https://img.itch.zone/a.png</imageurl><price>$0.00</price><link>https://a.itch.io/{1}</link>"
           "<description><![CDATA[Short text<img src=\"x\"/>]]></description><platforms><windows>yes</windows></platforms></item>")
    numbers = range(36) if page == 1 else range(100, 102)
    return 200, "<rss><channel>" + "".join(row.format(name, n) for n in numbers) + "</channel></rss>"


def test_itch_popular_games(data):
    with extension("itch-io", data, itch) as (port, seen, down):
        session, view = port.open("index")
        assert len(titles(view)) == 36 and seen[-1][2] == "/games/top-rated.xml"
        assert items(view)[0]["accessories"] == [{"text": "Windows"}, {"text": "Free"}] and items(view)[0]["subtitle"] == "Short text"
        press(port, session, view, "Open in Browser")
        assert last(port) == "https://a.itch.io/0"
        view = more(port, session)
        assert len(titles(view)) == 38
        view = choose(port, session, view, "pixel-art")
        assert titles(view)[0] == "Pixel 0 & Co" and seen[-1][2] == "/games/top-rated/tag-pixel-art.xml"
        reload_recovers(port, session, view, down, "Pixel 1 ")
        session, view = port.open("index")
        assert menu(view)["props"]["value"] == "pixel-art"


def test_itch_my_games(data):
    with extension("itch-io", data, itch) as (port, seen, down):
        session, view = port.open("my_games")
        assert "Add your API key" in said(view) and not seen
        press(port, session, view, "Open Settings")
        assert port.calls[-1] == ("host.settings.open", {"section": "extensions"})
        _, view = port.open("my_games", preferences={"api_key": "bad"})
        assert "rejected the API key" in said(view) and action(view, "Open Settings")
        session, view = port.open("my_games", preferences={"api_key": "empty"})
        press(port, session, view, "Upload New Project")
        assert last(port) == "https://itch.io/game/new"
        session, view = port.open("my_games", preferences={"api_key": "good"})
        assert titles(view) == ["Моя игра"] and items(view)[0]["subtitle"] == "Draft · game · $4.99"
        press(port, session, view, "Edit Project")
        assert last(port) == "https://itch.io/game/edit/5"
        assert '"good"' not in json.dumps(view)
        reload_recovers(port, session, view, down, "Моя игра")


# ---- Kinopoisk ----

def test_kinopoisk(data):
    def films(host, path, query, headers):
        assert (host, path) == ("kinopoiskapiunofficial.tech", "/api/v2.1/films/search-by-keyword")
        if headers["x-api-key"] != "good":
            return 401, {"message": "bad"}
        if query["keyword"] == "nothing":
            return 404, {}
        if query["page"] == "2":
            return 200, {"pagesCount": 2, "films": [{"filmId": 3, "nameRu": "Вторая страница"}]}
        return 200, {"pagesCount": 2, "films": [
            {"filmId": 1, "nameRu": "Без оценки", "rating": "null"},
            {"filmId": 2, "nameRu": "Дюна", "nameEn": "Dune", "rating": "7.8", "year": "2021", "description": "Песок *везде*", "filmLength": "02:35",
             "posterUrlPreview": "https://kinopoiskapiunofficial.tech/images/2.jpg"}]}

    with extension("kinopoisk", data, films) as (port, seen, down):
        session, view = port.open("searchMovie")
        assert "Add your API token" in said(view) and not seen
        session, _ = port.open("searchMovie", preferences={"token": "bad"})
        view = port.search(session, "дюна")
        assert "rejected your credentials" in said(view) and action(view, "Open Settings")
        session, view = port.open("searchMovie", preferences={"token": "good"})
        assert "Type the title" in said(view)
        view = port.search(session, "дюна")
        assert titles(view) == ["Дюна (Dune)", "Без оценки"]
        assert facts(view)["Length"] == "02:35" and "Песок \\*везде\\*" in items(view, "List.Item.Detail")[0]["markdown"]
        press(port, session, view, "Open in Browser")
        assert last(port) == "https://www.kinopoisk.ru/film/2/"
        assert titles(more(port, session))[-1] == "Вторая страница"
        assert "Nothing found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "дюна", "Dune")
        port.search(session, LONG)


# ---- Music Link Converter ----

SPOTIFY = "https://open.spotify.com/track/0Jcij1eWd5bDMU5iPbxe2i?si=me"


def song_link(host, path, _query, _headers):
    assert host == "song.link", host
    if "unknown" in path:
        page = {"error": {"statusCode": 400}, "pageData": {}}
    else:
        links = [{"platform": "deezer", "url": "https://www.deezer.com/track/1"},
                 {"platform": "spotify", "url": "https://open.spotify.com/track/x", "nativeAppUriDesktop": "spotify:track:x"},
                 {"platform": "appleMusic", "url": "https://geo.music.apple.com/x", "nativeAppUriDesktop": "file:///c:/x"}, {"platform": "tidal", "show": True}]
        page = {"pageData": {"pageUrl": "https://song.link/s/x", "entityData": {"title": "Группа крови", "artistName": "Кино"}, "sections": [{}, {"links": links}]}}
    return 200, '<script id="__NEXT_DATA__" type="application/json">' + json.dumps({"props": {"pageProps": page}}) + "</script>"


def test_music_links(data):
    clip = {"host_clipboard_read": f"Послушай {SPOTIFY}"}
    with extension("music-link-converter", data, song_link, clip) as (port, seen, down):
        session, view = port.open("index")
        assert seen[-1][2] == "/s/0Jcij1eWd5bDMU5iPbxe2i" and titles(view, "List.Section") == ["Группа крови · Кино"]
        assert titles(view) == ["Deezer", "Apple Music", "Spotify"]
        press(port, session, view, "Copy Link")
        assert last(port) == "https://www.deezer.com/track/1"
        press(port, session, view, "Open in App", items(view)[2])
        assert last(port) == "spotify:track:x"
        assert len([a for a in view["actions"] if a["title"] == "Open in App"]) == 1, "Only music apps may be opened"
        press(port, session, view, "Copy All Links with Names")
        assert last(port).splitlines()[0] == "Deezer: https://www.deezer.com/track/1"
        # Services can be switched off from here, and the result follows.
        services = press(port, session, view, "Manage Services")
        deezer = next(row for row in items(services) if row["title"] == "Deezer")
        services = press(port, session, services, "Disable", deezer)
        assert titles(back(port, session, services)) == ["Apple Music", "Spotify"]

        port.effects["host.clipboard.read"] = RuntimeError("no access")
        session, view = port.open("index")
        assert "Paste a music link" in said(view)
        assert "does not know that website" in said(port.search(session, "https://example.com/я"))
        assert "cannot be converted" in said(port.search(session, "привет"))
        assert "does not know this song" in said(port.search(session, "https://soundcloud.com/unknown/x"))
        for number, reply in enumerate([(500, "x"), (429, "x"), (200, "<html>"), (200, "")]):
            down[:] = [reply]
            view = port.search(session, f"https://soundcloud.com/a/{number}")
            assert "Could not convert" in said(view)
        down.clear()
        assert "Spotify" in titles(press(port, session, view, "Refresh"))
        session, view = port.open("index", arguments={"text": SPOTIFY})
        assert titles(view) == ["Apple Music", "Spotify"]


def test_music_services(data):
    with extension("music-link-converter", data) as (port, _, _down):
        session, view = port.open("manage-providers")
        assert len(titles(view)) == 18
        view = press(port, session, view, "Disable All")
        assert all(row["accessories"] == [{"text": "Disabled"}] for row in items(view))
        view = press(port, session, view, "Enable", next(row for row in items(view) if row["title"] == "Tidal"))
        view = choose(port, session, view, "on")
        assert titles(view) == ["Tidal"]
        assert "No services here" in said(port.search(session, "zzz"))
        view = choose(port, session, port.search(session, ""), "all")
        view = press(port, session, view, "Enable All")
        assert titles(port.search(session, "you")) == ["YouTube", "YouTube Music"]
        session, view = port.open("manage-providers")
        assert all(row["accessories"] == [{"text": "Enabled"}] for row in items(view))


# ---- Navidrome ----

NAVIDROME = {"serverUrl": "http://nas.local:4533/music/", "username": "я", "password": "pass word"}


def navidrome(host, path, query, _headers):
    assert host == "nas.local" and path.startswith("/music/rest/") and query["u"] == "я" and "p" not in query
    import hashlib
    if query["t"] != hashlib.md5(("pass word" + query["s"]).encode()).hexdigest():
        return 200, {"subsonic-response": {"status": "failed", "error": {"code": 40, "message": "Wrong username or password"}}}
    if path.endswith("/getCoverArt"):
        return 200, JPEG
    album = {"id": "al1", "name": "Альбом 💿", "artist": "Кино", "year": 1988, "songCount": 11, "coverArt": "al-1", "playCount": 7}
    if path.endswith("/getPlaylists"):
        body = {"playlists": {"playlist": [{"id": "p1", "name": "Road Trip", "comment": "summer", "songCount": 2, "duration": 3905}, {"id": "p2", "name": "Кино лучшее"}]}}
    elif path.endswith("/getAlbumList2"):
        body = {"albumList2": {"album": [album] if query["type"] == "newest" else [{**album, "name": "Often"}]}}
    elif query["query"] == "nothing":
        body = {"searchResult3": {}}
    else:
        body = {"searchResult3": {"artist": {"id": "ar1", "name": "Кино", "albumCount": 1}, "album": [album],
                                  "song": [{"id": "s1", "albumId": "al1", "title": "Группа крови", "artist": "Кино", "duration": 285}]}}
    return 200, {"subsonic-response": {"status": "ok", **body}}


def test_navidrome_search(data):
    with extension("navidrome", data, navidrome) as (port, seen, down):
        _, view = port.open("search")
        assert "address of your server" in said(view) and action(view, "Open Settings") and not seen
        session, view = port.open("search", preferences=NAVIDROME)
        assert "Type an artist" in said(view)
        view = port.search(session, "кино")
        assert titles(view) == ["Кино", "Альбом 💿", "Группа крови", "Кино лучшее"]
        assert titles(view, "List.Section") == ["Artists", "Albums", "Songs", "Playlists"]
        assert items(view)[1]["icon"].startswith("data:image/jpeg;base64,") and {"text": "4:45"} in items(view)[2]["accessories"]
        text = json.dumps(view, ensure_ascii=False)
        assert "pass word" not in text and "&t=" not in text, "No sign-in data in a view"
        press(port, session, view, "Open in Navidrome", items(view)[2])
        assert last(port) == "http://nas.local:4533/music/app/#/album/al1/show"
        assert "Nothing found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "кино", "Группа крови")
        port.search(session, LONG)
        session, view = port.open("search", preferences=NAVIDROME)
        assert titles(view) == ["кино"]
        assert "Группа крови" in titles(press(port, session, view, "Search Again"))
        session, view = port.open("search", preferences=NAVIDROME)
        assert "Type an artist" in said(press(port, session, view, "Remove from Recent Searches"))
        session, _ = port.open("search", preferences={**NAVIDROME, "password": "wrong"})
        view = port.search(session, "кино")
        assert "rejected the user name or password" in said(view) and action(view, "Open Settings")


def test_navidrome_lists(data):
    with extension("navidrome", data, navidrome) as (port, _, down):
        for command, title, subtitle in [("recently-added", "Альбом 💿", "Кино"), ("most-played", "Often", "Кино · 7 plays")]:
            down[:] = [(503, "x")]
            session, view = port.open(command, preferences=NAVIDROME)
            assert "HTTP 503" in said(view)
            view = reload_recovers(port, session, view, down, title)
            tile = items(view, "Grid.Item")[0]
            assert (tile["title"], tile["subtitle"]) == (title, subtitle) and tile["content"].startswith("data:image/jpeg")
            press(port, session, view, "Open in Navidrome")
            assert last(port).endswith("/app/#/album/al1/show")
        down[:] = [(200, {"subsonic-response": {"status": "failed", "error": {"code": 0, "message": "Музыки нет"}}})]
        session, view = port.open("playlists", preferences=NAVIDROME)
        assert "Музыки нет" in said(view)
        view = reload_recovers(port, session, view, down, "Road Trip")
        assert titles(view) == ["Road Trip", "Кино лучшее"] and {"text": "1h 5m"} in items(view)[0]["accessories"]
        press(port, session, view, "Copy Link")
        assert last(port).endswith("/app/#/playlist/p1/show")


# ---- Plex ----

PLEX = {"plexBaseUrl": "http://nas.local:32400", "plexToken": "s3cret"}


def plex(host, path, query, headers):
    assert host == "nas.local" and "s3cret" not in json.dumps(query)
    if headers.get("x-plex-token") != "s3cret":
        return 401, "<html>Unauthorized</html>"
    film = {"ratingKey": "7", "title": "Чужой 👽", "year": 1979, "type": "movie", "rating": 8.9, "duration": 7020000, "thumb": "/library/metadata/7/thumb/1", "viewCount": 1}
    if path == "/library/sections":
        return 200, {"MediaContainer": {"Directory": [{"key": "1", "title": "Фильмы", "type": "movie", "language": "ru"}]}}
    if path == "/library/sections/1/all":
        start = int(query["X-Plex-Container-Start"])
        if query.get("title") == "nothing":
            return 200, {"MediaContainer": {"totalSize": 0}}
        return 200, {"MediaContainer": {"totalSize": 61, "Metadata": [film if start == 0 else {**film, "ratingKey": "8", "title": "Page Two"}]}}
    if path == "/library/metadata/7":
        return 200, {"MediaContainer": {"Metadata": [{**film, "summary": "In *space*", "Director": [{"tag": "Ridley Scott"}], "Genre": [{"tag": "Horror"}]}]}}
    if path == "/photo/:/transcode":
        return 200, JPEG
    if path == "/identity":
        return 200, {"MediaContainer": {"machineIdentifier": "abc"}}
    assert path == "/status/sessions", path
    return 200, {"MediaContainer": {"Metadata": [{"ratingKey": "7", "title": "Pilot", "grandparentTitle": "Dark", "User": {"title": "Аня"}, "viewOffset": 1, "duration": 4,
                                                  "Player": {"title": "TV", "state": "playing"}}]}}


def test_plex_libraries(data):
    with extension("plex", data, plex) as (port, seen, down):
        _, view = port.open("index")
        assert "address of your server" in said(view) and action(view, "Open Settings") and not seen
        _, view = port.open("index", preferences={**PLEX, "plexToken": "bad"})
        assert "rejected your credentials" in said(view)
        session, view = port.open("index", preferences=PLEX)
        assert titles(view) == ["Фильмы"]
        view = press(port, session, view, "Browse Library")
        tile = items(view, "Grid.Item")[0]
        assert (tile["title"], tile["subtitle"]) == ("Чужой 👽", "1979") and tile["content"].startswith("data:image/jpeg")
        assert "s3cret" not in json.dumps(view)
        view = more(port, session)
        assert titles(view, "Grid.Item") == ["Чужой 👽", "Page Two"] and not view["root"]["props"]["pagination"]["hasMore"]
        view = choose(port, session, view, "rating:desc")
        assert items(view, "Grid.Item")[0]["subtitle"] == "1979 · ⭐ 8.9" and "sort=rating:desc" in unquote(json.dumps(seen[-1][3]))
        view = press(port, session, view, "Use This Order by Default")
        assert "Use This Order by Default" not in [a["title"] for a in view["actions"]]
        assert "No title in this library" in said(port.search(session, "nothing"))
        for number, reply in enumerate([(500, "x"), (429, "x"), (200, "<html>")]):
            down[:] = [reply]
            view = port.search(session, f"alien {number}")
            assert "Could not load the library" in said(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        view = press(port, session, view, "Show Details")
        assert "In \\*space\\*" in markdown(view) and facts(view)["Director"] == "Ridley Scott" and facts(view)["Status"] == "Watched"
        press(port, session, view, "Open in Plex")
        assert last(port) == "http://nas.local:32400/web/index.html#!/server/abc/details?key=%2Flibrary%2Fmetadata%2F7"
        press(port, session, view, "Search on IMDb")
        assert last(port).startswith("https://www.imdb.com/find/?q=%D0%A7")
        assert titles(back(port, session, view), "Grid.Item")[0] == "Чужой 👽"


def test_plex_sessions(data):
    with extension("plex", data, plex) as (port, _, down):
        session, view = port.open("sessions", preferences=PLEX)
        assert titles(view) == ["Dark · Pilot"] and items(view)[0]["subtitle"] == "Аня"
        assert items(view)[0]["accessories"] == [{"text": "TV"}, {"text": "playing"}, {"text": "25%"}]
        down[:] = [(200, {"MediaContainer": {"size": 0}})]
        view = port.refresh(session)
        assert "Nothing is playing" in said(view)
        down[:] = [(503, "x")]
        view = port.refresh(session)
        assert "HTTP 503" in said(view)
        down.clear()
        view = port.refresh(session)
        assert titles(view) == ["Dark · Pilot"]
        press(port, session, view, "Open in Plex")
        assert "/server/abc/" in last(port)


# ---- RatingsDB ----

KEYS = {"omdbToken": "omdb-key", "watchModeApiKey": "watch-key"}


def ratings(host, path, query, _headers):
    if host == "api.watchmode.com":
        assert path == "/v1/title/tt5753856/details" and query["regions"] == "US"
        if query["apiKey"] != "watch-key":
            return 401, {"success": False}
        return 200, {"sources": [{"name": "Netflix", "type": "sub", "web_url": "https://www.netflix.com/title/1", "seasons": 3}, {"name": "Apple TV", "type": "buy", "price": 9.99}]}
    assert host == "www.omdbapi.com"
    if query["apikey"] == "used-up":
        return 401, {"Response": "False", "Error": "Request limit reached!"}
    if query["apikey"] != "omdb-key":
        return 401, {"Response": "False", "Error": "Invalid API key!"}
    show = {"Title": "Dark 🕳️", "Year": "2017–2020", "imdbID": "tt5753856", "Type": "series", "Poster": "https://m.media-amazon.com/p.jpg"}
    if "s" in query:
        if query["s"] == "nothing":
            return 200, {"Response": "False", "Error": "Movie not found!"}
        found = [show] if query.get("type") == "series" else [show, {"Title": "Dark City", "Year": "1998", "imdbID": "tt0118929", "Type": "movie", "Poster": "N/A"}, {"Type": "game", "imdbID": "tt1", "Title": "x"}]
        return 200, {"Response": "True", "totalResults": "3", "Search": found}
    if "Season" in query:
        number = int(query["Season"])
        return 200, {"Response": "True", "Episodes": [{"Title": "Secrets", "Episode": "1", "imdbRating": "8.6", "imdbID": "tt6305578", "Released": "2017-12-01"},
                                                      {"Title": f"Second {number}", "Episode": "2", "imdbRating": "N/A"}]}
    return 200, {**show, "Response": "True", "totalSeasons": "3", "Plot": "A *missing* child", "Director": "N/A", "Genre": "Crime, Drama", "imdbVotes": "500,000",
                 "Ratings": [{"Source": "Internet Movie Database", "Value": "8.7/10"}, {"Source": "Rotten Tomatoes", "Value": "95%"}]}


def test_ratings(data):
    with extension("ratingsdb", data, ratings, {"host_ai_ask": {"text": "**Bleak** and clever."}}) as (port, seen, down):
        _, view = port.open("search-ratings", arguments={"search": "dark"})
        assert "Add your OMDb key" in said(view) and not seen
        _, view = port.open("search-ratings", arguments={"search": "dark"}, preferences={**KEYS, "omdbToken": "bad"})
        assert "rejected the API key" in said(view) and action(view, "Open Settings")
        _, view = port.open("search-ratings", arguments={"search": "dark"}, preferences={**KEYS, "omdbToken": "used-up"})
        assert "daily limit" in said(view)

        with_keys = lambda session, view, title, item=None: press(port, session, view, title, item)
        session, view = port.open("search-ratings", arguments={"search": "dark"}, preferences=KEYS)
        assert titles(view) == ["Dark City", "Dark 🕳️"] and titles(view, "List.Section") == ["Movies", "TV Series"]
        view = choose(port, session, view, "series")
        assert titles(view) == ["Dark 🕳️"]
        view = with_keys(session, view, "Add to Watchlist")
        assert {"text": "On watchlist"} in items(view)[0]["accessories"] and view["effects"]
        page = with_keys(session, view, "Show Ratings")
        assert facts(page)["IMDb"] == "8.7/10 (500,000 votes)" and facts(page)["Rotten Tomatoes"] == "95%" and "Director" not in facts(page)
        assert "A \\*missing\\* child" in markdown(page)
        press(port, session, page, "Open Metacritic")
        assert last(port) == "https://www.metacritic.com/tv/dark/"

        offers = with_keys(session, page, "Where to Watch")
        assert titles(offers, "List.Section") == ["Subscription", "Buy"] and {"text": "3 seasons"} in items(offers)[0]["accessories"]
        press(port, session, offers, "Open in Browser")
        assert last(port) == "https://www.netflix.com/title/1"
        page = back(port, session, offers)

        episodes = with_keys(session, page, "Show Episodes")
        assert titles(episodes) == ["1. Secrets", "2. Second 1"] and {"text": "🟩 8.6"} in items(episodes)[0]["accessories"]
        episodes = choose(port, session, episodes, "2")
        assert titles(episodes)[1] == "2. Second 2"
        episodes = port.search(session, "secret")
        assert titles(episodes) == ["1. Secrets"]
        page = back(port, session, episodes)

        graph = with_keys(session, page, "Show Ratings Graph")
        assert "### Season 3" in markdown(graph) and "| 🟩 8.6 | ⬛ – |" in markdown(graph)
        press(port, session, graph, "Copy Shareable Ratings")
        assert "S2 🟩⬛" in last(port)
        page = back(port, session, graph)

        overview = with_keys(session, page, "AI Overview")
        assert "**Bleak** and clever." in markdown(overview) and "Dark" in port.calls[-1][1]["prompt"]
        port.effects["host.ai.ask"] = RuntimeError("No AI provider is set up")
        overview = with_keys(session, overview, "Ask Again")
        assert "No AI provider" in said(overview)
        page = back(port, session, overview)
        assert "omdb-key" not in json.dumps([page, graph]) and "watch-key" not in json.dumps(offers)

        back(port, session, page)
        assert "Nothing found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "dark", "Dark 🕳️")
        port.search(session, LONG)

        session, view = port.open("view-watchlist", preferences=KEYS)
        assert titles(view) == ["Dark 🕳️"]
        view = with_keys(session, view, "Remove from Watchlist")
        assert "watchlist is empty" in said(view)


# ---- The Movie Database ----

TMDB = {"apiKey": "tmdb-key"}


def tmdb(host, path, query, headers):
    assert host == "api.themoviedb.org" and path.startswith("/3/")
    if query.get("api_key") != "tmdb-key" and headers.get("authorization") != "Bearer eyJtoken":
        return 401, {"status_code": 7}
    path = path[2:]
    page = int(query.get("page", 1))
    film = {"id": 603, "title": "Матрица", "media_type": "movie", "release_date": "1999-03-31", "vote_average": 8.22, "vote_count": 25000, "poster_path": "/p.jpg", "overview": "A *hacker*"}
    show = {"id": 70523, "name": "Dark", "media_type": "tv", "first_air_date": "2017-12-01", "vote_average": 8.4, "backdrop_path": "/b.jpg"}
    listing = lambda *rows: (200, {"results": list(rows), "total_pages": 2})
    if path == "/trending/all/day":
        return listing(film, show, {"id": 5, "media_type": "person", "name": "Someone"})
    if path == "/trending/tv/day":
        return listing({**show, "name": "Trending Show"})
    if path in ("/search/multi", "/search/tv"):
        return listing() if query["query"] == "nothing" else listing(show if page == 1 else {**show, "id": 9, "name": "Page Two"})
    if path in ("/movie/now_playing", "/movie/top_rated", "/movie/upcoming", "/tv/airing_today", "/tv/top_rated"):
        return listing({**(film if "movie" in path else show), "id": page, "title": f"{path} {page}"})
    if path == "/movie/603":
        return 200, {**film, "runtime": 136, "budget": 63000000, "genres": [{"name": "Action"}], "imdb_id": "tt0133093", "homepage": "https://warnerbros.example/",
                     "watch/providers": {"results": {"US": {"link": "https://www.themoviedb.org/movie/603/watch", "flatrate": [{"provider_name": "Max"}]}}}}
    if path == "/movie/603/images":
        image = {"width": 2000, "height": 3000}
        return 200, {"posters": [{**image, "file_path": f"/{n}.jpg", "iso_639_1": "en"} for n in range(61)] + [{**image, "file_path": "/ru.jpg", "iso_639_1": "ru"}, {**image, "file_path": "/x.jpg", "iso_639_1": None}]}
    if path == "/configuration/languages":
        return 200, [{"iso_639_1": "ru", "english_name": "Russian"}, {"iso_639_1": "en", "english_name": "English"}]
    if path == "/tv/70523":
        return 200, {**show, "seasons": [{"season_number": n, "name": f"Season {n}", "episode_count": 2, "poster_path": "/s.jpg", "air_date": "2017-12-01"} for n in (1, 2, 3)]}
    if match := re.fullmatch(r"/tv/70523/season/(\d+)", path):
        return 200, {"name": f"Season {match[1]}", "episodes": [{"episode_number": n, "season_number": int(match[1]), "name": f"Folge {n}", "vote_average": 8, "still_path": "/e.jpg"} for n in (1, 2)]}
    if match := re.fullmatch(r"/tv/70523/season/(\d+)/episode/(\d+)", path):
        return 200, {"name": f"S{match[1]}E{match[2]}", "season_number": int(match[1]), "episode_number": int(match[2]), "overview": "Rain", "air_date": "2019-06-21",
                     "crew": [{"job": "Director", "name": "Baran bo Odar"}], "guest_stars": [{"name": "Гость"}]}
    return 404, {}


def test_tmdb_search_and_details(data):
    with extension("tmdb", data, tmdb) as (port, seen, down):
        _, view = port.open("search")
        assert "Add your TMDB API key" in said(view) and not seen
        _, view = port.open("search", preferences={"apiKey": "bad"})
        assert "rejected your credentials" in said(view) and action(view, "Open Settings")
        _, view = port.open("search", preferences={"apiKey": "eyJtoken"})
        assert titles(view) == ["Матрица", "Dark"] and "api_key" not in seen[-1][3]
        session, view = port.open("search", preferences=TMDB)
        assert titles(view, "List.Section") == ["Trending Today"] and facts(view)["TMDB ID"] == "70523"
        page = press(port, session, view, "Show Details")
        shown = facts(page)
        assert (shown["Runtime"], shown["Budget"], shown["Streaming in the US"]) == ("2h 16m", "$63,000,000", "Max") and "A \\*hacker\\*" in markdown(page)
        press(port, session, page, "Open IMDb")
        assert last(port) == "https://www.imdb.com/title/tt0133093/"
        press(port, session, page, "Copy TMDB ID")
        assert last(port) == "603"
        posters = press(port, session, page, "Show Posters")
        assert len(titles(posters, "Grid.Item")) == 60 and posters["root"]["props"]["pagination"]["hasMore"]
        posters = more(port, session)
        assert len(titles(posters, "Grid.Item")) == 63
        posters = choose(port, session, posters, "ru")
        assert len(titles(posters, "Grid.Item")) == 1
        press(port, session, posters, "Open Full Size")
        assert last(port) == "https://image.tmdb.org/t/p/original/ru.jpg"
        posters = choose(port, session, posters, "none")
        assert len(titles(posters, "Grid.Item")) == 1
        page = back(port, session, posters)
        backdrops = press(port, session, page, "Show Backdrops")
        assert "No backdrops found" in said(backdrops)
        page = back(port, session, backdrops)
        view = back(port, session, press(port, session, page, "Refresh"))
        assert titles(view) == ["Матрица", "Dark"]
        view = port.search(session, "тьма")
        assert titles(view) == ["Dark"]
        assert titles(more(port, session)) == ["Dark", "Page Two"]
        assert "Nothing found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "dark", '"Dark"')
        port.search(session, LONG)
        assert "tmdb-key" not in json.dumps(view)


def test_tmdb_charts(data):
    with extension("tmdb", data, tmdb) as (port, _, down):
        session, view = port.open("now-playing", preferences=TMDB)
        assert titles(view, "Grid.Item") == ["/movie/now_playing 1"] and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert titles(view, "Grid.Item") == ["/movie/now_playing 1", "/movie/now_playing 2"]
        view = choose(port, session, view, "tv")
        assert titles(view, "Grid.Item") == ["/tv/airing_today 1"]
        reload_recovers(port, session, view, down, "/tv/airing_today 1")
        session, view = port.open("top-rated", preferences=TMDB)
        assert titles(view, "Grid.Item") == ["/tv/top_rated 1"], "The choice is kept"
        session, view = port.open("upcoming-movies", preferences=TMDB)
        assert titles(view, "Grid.Item") == ["/movie/upcoming 1"] and items(view, "Grid.Item")[0]["subtitle"].startswith("Mar 31, 1999")
        press(port, session, view, "Open in TMDB")
        assert last(port) == "https://www.themoviedb.org/movie/1"


def test_tmdb_episodes(data):
    with extension("tmdb", data, tmdb) as (port, _, down):
        session, view = port.open("get-episode-info", preferences=TMDB)
        assert titles(view) == ["Trending Show"]
        port.act(session, action(view, "Show Current Season from Settings"), error="Set the current show")
        view = port.search(session, "dark")
        seasons = press(port, session, view, "Show Seasons")
        assert titles(seasons, "Grid.Item") == ["Season 1", "Season 2", "Season 3"]
        assert titles(port.search(session, "3"), "Grid.Item") == ["Season 3"]
        seasons = port.search(session, "")
        episodes = press(port, session, seasons, "Show Episodes")
        assert titles(episodes) == ["1. Folge 1", "2. Folge 2"] and episodes["title"] == "Dark: Season 1"
        episodes = press(port, session, episodes, "Previous Season")
        assert episodes["title"] == "Dark: Season 3"
        down[:] = [(500, "x")]
        failed = press(port, session, episodes, "Refresh")
        assert "Could not load the episodes" in said(failed)
        down.clear()
        episodes = press(port, session, failed, "Refresh")
        page = press(port, session, episodes, "Show Episode", items(episodes)[1])
        assert "# S3E2" in markdown(page) and facts(page)["Director"] == "Baran bo Odar" and facts(page)["Aired"] == "Jun 21, 2019"
        page = press(port, session, page, "Next Episode")
        assert "# S3E1" in markdown(page)

        session, view = port.open("get-episode-info", preferences={**TMDB, "currShow": "Dark", "currShowSeason": "2"})
        assert titles(view, "List.Section") == ["Recent Shows", "Trending Today"] and titles(view)[0] == "Dark"
        assert press(port, session, view, "Show Current Season from Settings")["title"] == "Dark: Season 2"
        session, view = port.open("get-episode-info", preferences=TMDB)
        view = press(port, session, view, "Remove from Recent Shows")
        assert titles(view) == ["Trending Show"]


# ---- Sonos ----

class Household:
    """Synthetic speakers behind the local test server. No real network is involved."""

    def __init__(self):
        self.present, self.state, self.volume, self.log, self.refuse = True, "PLAYING", 20, [], False
        self.groups = [("R1", "192.168.1.21", ["Kitchen", "Bar"]), ("R3", "192.168.1.23", ["Attic"])]

    def __call__(self, host, path, _query, headers):
        if host == "239.255.255.250":
            answers = ["HTTP/1.1 200 OK\nLOCATION: http://192.168.1.1:80/x.xml\nSERVER: Router/1.0",
                       "HTTP/1.1 200 OK\nLOCATION: http://192.168.1.21:1400/xml/device_description.xml\nSERVER: Linux UPnP/1.0 Sonos/83.1"]
            return 200, "\n\n".join(answers) if self.present else ""
        if not self.present:
            return 503, ""
        assert host in ("192.168.1.21", "192.168.1.23"), host
        name = headers["soapaction"].strip('"').split("#")[1]
        assert f"<u:{name} " in headers["body"]
        if name == "GetZoneGroupState":
            return 200, self.answer(name, ZoneGroupState=self.topology())
        if name == "GetTransportInfo":
            return 200, self.answer(name, CurrentTransportState=self.state)
        if name == "GetMediaInfo":
            return 200, self.answer(name, CurrentURIMetaData="")
        if name == "GetPositionInfo":
            track = "<DIDL-Lite><item><dc:title>Группа &amp; крови</dc:title><dc:creator>Кино</dc:creator></item></DIDL-Lite>"
            return 200, self.answer(name, TrackMetaData=track)
        self.log.append((host, name))
        if self.refuse:
            return 500, "<s:Fault><errorCode>701</errorCode></s:Fault>"
        if name in ("Play", "Pause"):
            self.state = "PLAYING" if name == "Play" else "PAUSED_PLAYBACK"
        if name == "SetRelativeGroupVolume":
            self.volume += int(re.search(r"<Adjustment>(-?\d+)<", headers["body"])[1])
            return 200, self.answer(name, NewVolume=str(self.volume))
        return 200, self.answer(name)

    @staticmethod
    def escape(text):
        return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")

    def answer(self, name, **values):
        inner = "".join(f"<{key}>{self.escape(value)}</{key}>" for key, value in values.items())
        return f"<s:Envelope><s:Body><u:{name}Response>{inner}</u:{name}Response></s:Body></s:Envelope>"

    def topology(self):
        out = ""
        for leader, host, rooms in self.groups:
            members = "".join(f'<ZoneGroupMember UUID="{leader if n == 0 else leader + str(n)}" Location="http://{host}:1400/x" ZoneName="{room}"/>' for n, room in enumerate(rooms))
            out += f'<ZoneGroup Coordinator="{leader}" ID="{leader}:1">{members}</ZoneGroup>'
        return f"<ZoneGroupState><ZoneGroups>{out}</ZoneGroups></ZoneGroupState>"


def test_sonos_commands(data):
    home = Household()
    with extension("sonos", data, home, {"host_window_launchCommand": True}) as (port, seen, _):
        # Two groups and none chosen: the command offers the choice instead of guessing.
        _, reply = port.open("play-pause")
        assert port.calls[-1] == ("host.window.launchCommand", {"commandName": "set-group", "launchContext": {}}) and not home.log
        session, view = port.open("set-group")
        assert titles(view) == ["Attic", "Kitchen + 1"] and items(view)[1]["subtitle"] == "Kitchen, Bar"
        view = press(port, session, view, "Control This Group", items(view)[1])
        assert {"text": "✓ Active"} in items(view)[1]["accessories"] and "Now controlling" in view["effects"][0]["title"]

        _, reply = port.open("play-pause")
        assert "Paused in Kitchen + 1" in reply["message"] and home.log == [("192.168.1.21", "Pause")]
        _, reply = port.open("play-pause")
        assert "Playing in Kitchen + 1" in reply["message"]
        _, reply = port.open("increase-volume", preferences={"volumeStep": "10"})
        assert "Increased volume to 30%" in reply["message"]
        _, reply = port.open("decrease-volume")
        assert "Decreased volume to 28%" in reply["message"]
        port.open("next-track")
        port.open("previous-track")
        assert [name for _, name in home.log[-2:]] == ["Next", "Previous"]
        assert len([call for call in seen if call[1] == "239.255.255.250"]) == 1, "A known speaker is asked directly"
        home.refuse = True
        port.open("next-track", error="The current media cannot be skipped")
        port.open("play-pause", error="Can't toggle playback")
        home.refuse, home.present = False, False
        port.open("play-pause", error="No Sonos system detected")
        view = press(port, session, view, "Refresh")
        assert "No Sonos system detected" in said(view)
        home.present = True
        # With a single group there is nothing to choose.
        home.groups = home.groups[1:]
        assert titles(press(port, session, view, "Refresh")) == ["Attic"]
        _, reply = port.open("play-pause")
        assert "in Attic" in reply["message"]


def test_sonos_menu(data):
    home, trays, held = Household(), [], []
    home.groups = home.groups[:1]
    extra = {"host_tray_set": lambda params: trays.append(params) or True, "host_tray_remove": lambda params: trays.append(None) or True,
             "host_background_retain": lambda params: held.append(params["key"]) or {"retained": True, "key": params["key"]},
             "host_background_release": lambda params: held.clear() or {"retained": False, "key": params["key"]}}

    def event(port, name):
        assert port.request("background.event", resourceId="now-playing", actionId=name) is True
        return [item["title"] for item in trays[-1]["items"]] if trays[-1] else None

    with extension("sonos", data, home, extra) as (port, _, _down):
        assert not trays
        _, reply = port.open("now-playing")
        assert "Sonos is in the" in reply["message"] and held == ["now-playing"]
        assert trays[-1]["title"] == "▶ Группа & крови - Кино" and trays[-1]["icon"] == "resources/icon.png"
        shown = event(port, "toggle")
        assert home.log[-1][1] == "Pause" and "Play" in shown and trays[-1]["title"].startswith("⏸")
        assert "Pause" in event(port, "toggle")
        event(port, "next")
        assert home.log[-1][1] == "Next"
        home.refuse = True
        event(port, "previous")
        assert any("cannot be skipped" in item["title"] for tray in trays if tray for item in tray["items"])
        home.refuse, home.present = False, False
        assert "No Sonos system" in event(port, "refresh")[0]
        home.present = True
        assert "Группа & крови - Кино" in event(port, "refresh")
        # The menu follows a change that was made elsewhere.
        home.state = "PAUSED_PLAYBACK"
        until = time.time() + 10
        while not trays[-1]["title"].startswith("⏸") and time.time() < until:
            time.sleep(0.05)
            port.request("background.event", resourceId="now-playing", actionId="none")
        assert trays[-1]["title"].startswith("⏸")
        port.request("background.event", resourceId="other", actionId="none", error="Unknown tray resource")
        event(port, "remove")
        assert trays[-1] is None and not held
    trays.clear()
    with extension("sonos", data, home, extra) as (port, _, _down):
        assert port.request("background.activate", key="now-playing", data={}) is True
        assert trays[-1]["title"].startswith("⏸") and held == ["now-playing"]
        port.effects["host.background.retain"] = {"retained": False}
        port.open("now-playing", error="could not keep the menu running")
        assert trays[-1] is None


if __name__ == "__main__":
    run(globals())
