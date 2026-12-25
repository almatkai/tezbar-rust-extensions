"""Protocol tests for the media-02 lane. Run through tools/verify.py.

Saved files go to a temporary folder and every service is a local stand-in, so no test touches
real files, accounts or the network.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qs, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "Очень длинное название 🎬 " * 400
PNG = b"\x89PNG\r\n\x1a\n" + b"0" * 64


def effects(more):
    names = ("shell.open", "shell.reveal", "settings.open", "clipboard.write", "clipboard.writeFiles", "tray.set", "tray.remove")
    known = {f"host.{name}": True for name in names}
    known["host.dialog.confirm"] = {"response": 1}
    known["host.background.retain"] = lambda p: {"retained": True, "key": p["key"]}
    known["host.background.release"] = lambda p: {"retained": False, "key": p["key"]}
    return {**known, **more}


@contextmanager
def extension(slug, data, routes, extra=None):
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
        with Port(BINS, LANE, slug, data / "store", effects(extra or {}), origin, env) as port:
            yield port, seen, down


def said(view):
    """Title and description of the message on an empty screen."""
    props = items(view, "List.EmptyView")[0]
    return props["title"] + " | " + props["description"]


def press(port, session, view, title, item=None, **values):
    return port.act(session, action(view, title, item), **values)


def names(view, item=None):
    return [a["title"] for a in view["actions"] if item is None or a["id"] in item["actionIds"]]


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
    return view["root"]["props"]["markdown"].replace("\\", "")


def facts(view):
    return {n["title"]: n["text"] for kind in ("Label", "Link") for n in items(view, f"Detail.Metadata.{kind}")}


def tags(view):
    return [n["text"] for n in items(view, "Detail.Metadata.TagList.Item")]


def marks(row):
    return [mark["text"] for mark in row["accessories"]]


def sections(view):
    return titles(view, "List.Section")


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


def everything(view):
    return json.dumps(view, ensure_ascii=False)


FAILURES = [((500, "x"), "HTTP 500"), ((429, "x"), "limiting"), ((404, "x"), "not find"), ((200, "<html>"), ""), ((200, ""), "")]


def failures_recover(port, session, down, text, expected):
    """Every kind of failure is a screen with Refresh, and Refresh works once the service does."""
    for number, (reply, reason) in enumerate(FAILURES):
        down[:] = [reply]
        view = port.search(session, f"{text} {number}")
        assert reason in said(view) and "Refresh" in names(view), (reply, said(view))
    down.clear()
    view = press(port, session, view, "Refresh")
    assert expected in everything(view), view
    return view


def refresh_recovers(port, session, view, down, title, failures=tuple(FAILURES)):
    """The same for a screen without a search of the service."""
    for reply, reason in failures:
        down[:] = [reply]
        view = press(port, session, view, "Refresh")
        assert title in said(view) and reason in said(view), (reply, said(view))
    down.clear()
    view = press(port, session, view, "Refresh")
    assert not items(view, "List.EmptyView"), said(view)
    return view


# ---- Tabler ----

def drawing(name, style):
    return f"<svg class='{style}'>{name}</svg>"


def tabler(host, path, query, _headers):
    assert (host, path) == ("tabler.io", "/api/icons"), (host, path)
    search, style, page = query.get("search", ""), query.get("style", "all"), int(query["page"])
    if search in ("nothing", "привет 🌍"):
        return 200, {"icons": [], "pagination": {"hasNextPage": False}}
    shown = ["outline", "filled"] if style == "all" else [style]
    icon = lambda name: {"name": name, "styles": {s: {"svg": drawing(name, s), "unicode": "eac1"} for s in shown}}
    icons = [icon(f"{search.replace(' ', '-') or 'icon'}-{page}-{number}") for number in range(110)]
    # Names that could leave the folder, and entries that are not icons.
    odd = [{"name": "../../evil", "styles": {"outline": {"svg": "<svg/>"}}}, {"name": None}, 5]
    return 200, {"icons": icons + odd, "pagination": {"hasNextPage": page < 2}}


def test_tabler(data):
    with extension("tabler", data, tabler) as (port, seen, down):
        session, view = port.open("index")
        tiles = items(view, "Grid.Item")
        assert len(tiles) == 110 and tiles[0]["title"] == "icon-1-0" and tiles[0]["subtitle"] == "Outline, Filled"
        assert tiles[0]["content"].endswith("/icons/outline/icon-1-0.svg") and view["root"]["props"]["pagination"] == {"hasMore": True}
        press(port, session, view, "Copy Filled SVG", tiles[3])
        assert last(port) == drawing("icon-1-3", "filled")
        for _ in range(2):
            assert toast(press(port, session, view, "Download Outline SVG", tiles[3])).startswith("Downloaded: icon-1-3")
        assert saved(data) == ["icon-1-3.svg", "icon-1-3_1.svg"] and (data / "downloads/icon-1-3.svg").read_text() == drawing("icon-1-3", "outline")
        assert Path(sent(port, "shell.reveal")[-1]["path"]).name == "icon-1-3_1.svg"
        press(port, session, view, "Copy Name", tiles[3])
        assert last(port) == "icon-1-3"
        press(port, session, view, "Copy Outline HTML Char", tiles[3])
        assert last(port) == "&#xeac1;"

        # A second page that fails leaves the first one, and works afterwards.
        down[:] = [(500, "x")]
        view = more(port, session)
        assert len(items(view, "Grid.Item")) == 110 and "Could not load more" in toast(view) and "HTTP 500" in toast(view)
        down.clear()
        view = more(port, session)
        assert len(items(view, "Grid.Item")) == 220 and view["root"]["props"]["pagination"] == {"hasMore": False}
        press(port, session, view, "Copy Outline SVG", items(view, "Grid.Item")[-1])
        assert last(port) == drawing("icon-2-109", "outline")

        view = choose(port, session, view, "filled")
        assert "style=filled" in seen[-1][3] and len(items(view, "Grid.Item")) == 110
        tile = items(view, "Grid.Item")[0]
        assert "/filled/" in tile["content"] and "Copy Outline SVG" not in names(view, tile)
        view = port.search(session, "heart")
        assert "search=heart" in seen[-1][3] and "style=filled" in seen[-1][3] and titles(view, "Grid.Item")[0] == "heart-1-0"
        assert "No icons found" in said(port.search(session, "привет 🌍"))
        port.search(session, LONG)
        failures_recover(port, session, down, "x", "Copy Filled SVG")


# ---- IPTV ----

def playlist(host, path, _query, _headers):
    assert host == "iptv-org.github.io", host
    category = path.removeprefix("/iptv/categories/").removesuffix(".m3u")
    if category == "xxx":
        return 200, "#EXTM3U\n"
    lines = ["\ufeff#EXTM3U", '#EXTINF:-1 tvg-id="2GB.au@SD" tvg-logo="https://i.example/a(1).png" group-title="News, World",Канал 🎬 (1080p) [Geo-blocked]',
             "#EXTVLCOPT:http-user-agent=x", "https://example.com/live.m3u8", '#EXTINF:-1 tvg-id="",Radio', "rtmp://example.com/live", "https://example.com/orphan.m3u8"]
    for number in range(249):
        lines += [f'#EXTINF:-1 tvg-id="{category}{number}.fr@HD",{category} {number}', f"https://example.com/{number}.m3u8"]
    return 200, "\n".join(lines).encode()


def test_iptv(data):
    with extension("iptv", data, playlist) as (port, seen, down):
        session, view = port.open("index")
        rows = items(view)
        assert sections(view) == ["250 channels"] and len(rows) == 100 and seen[-1][2] == "/iptv/categories/auto.m3u"
        assert rows[0]["title"] == "Канал 🎬" and marks(rows[0]) == ["2GB.au@SD", "1080p", "🇦🇺"] and rows[0]["icon"] == "https://i.example/a%281%29.png"
        assert marks(rows[1]) == ["auto0.fr@HD", "360p", "🇫🇷"] and rows[1]["icon"] == "📺"
        press(port, session, view, "Open in Browser", rows[0])
        assert last(port) == "https://example.com/live.m3u8" and port.calls[-1][0] == "host.shell.open"
        press(port, session, view, "Copy m3u8 URL", rows[1])
        assert last(port) == "https://example.com/0.m3u8" and port.calls[-1][0] == "host.clipboard.write"
        assert len(items(more(port, session))) == 200
        view = more(port, session)
        assert len(items(view)) == 250 and view["root"]["props"]["pagination"] == {"hasMore": False}
        requests = len(seen)
        assert titles(port.search(session, "канал")) == ["Канал 🎬"] and titles(port.search(session, "auto 248")) == ["auto 248"]
        view = port.search(session, LONG)
        assert "No channels found" in said(view) and len(seen) == requests

        view = choose(port, session, port.search(session, ""), "xxx")
        assert "no channels at the moment" in said(view)
        view = choose(port, session, view, "news")
        assert titles(view)[1] == "news 0"
        view = refresh_recovers(port, session, view, down, "The channels could not be loaded")
        assert titles(view)[1] == "news 0"
        # The category is remembered.
        _, view = port.open("index")
        assert menu(view)["props"]["value"] == "news" and titles(view)[1] == "news 0"


# ---- Pika ----

def test_pika(data):
    uploads, answer = [], {"response": 1}

    def routes(host, path, _query, headers):
        assert (host, path, headers["method"]) == ("pika.style", "/api/addPublicImage", "POST")
        uploads.append(json.loads(headers["raw"]))
        return 200, {"url": "https://pika.style/images/ф 1.png"}

    def used(port):
        target = urlsplit(last(port))
        assert (target.scheme, target.netloc, port.calls[-1][0]) == ("https", "pika.style", "host.shell.open")
        query = parse_qs(target.query)
        return query["utm_source"][0], query["use"][0]

    with extension("pika", data, routes, {"host.dialog.confirm": lambda _: answer}) as (port, seen, down):
        session, view = port.open("openFromURL")
        send = action(view, "Open in pika.style")
        for bad in ("", "   ", "привет", "localhost", "javascript:alert(1)", "file:///etc/passwd", "two words.com", LONG):
            port.act(session, send, url=bad, error="That is not a web address")
        assert not port.calls
        port.act(session, send, url=" example.com/a?b=1&c=ж ")
        source, link = used(port)
        assert source == "Pika for Raycast(URL)" and link.startswith("https://example.com/a?b=1&c=")
        _, view = port.open("openFromURL")
        assert fields(view)["url"]["defaultValue"] == "example.com/a?b=1&c=ж"

        picture, text, large = data / "фото 🎬.png", data / "secret.txt", data / "large.png"
        picture.write_bytes(PNG)
        text.write_text("secret")
        large.write_bytes(PNG + b"0" * 4_100_000)
        session, view = port.open("openImage")
        send = action(view, "Open in Pika")
        for file, reason in [([], "Choose a picture first"), ([str(text)], "not a picture"), ([str(large)], "3.9 MB"), ([str(data)], "not a folder"),
                             ([str(data / "gone.png")], "does not exist")]:
            port.act(session, send, file=file, error=reason)
        assert not sent(port, "dialog.confirm")
        answer["response"] = 0
        port.act(session, send, file=[str(picture)])
        assert "фото 🎬.png" in sent(port, "dialog.confirm")[-1]["message"] and not seen
        answer["response"] = 1
        for reply, reason in [((500, "x"), "HTTP 500"), ((429, "x"), "limiting"), ((400, {"error": "Too big"}), "Too big"), ((200, "<html>"), "address"), ((200, {}), "address")]:
            down[:] = [reply]
            port.act(session, send, file=[str(picture)], error=reason)
        down.clear()
        port.act(session, send, file=[str(picture)])
        assert uploads == [{"baseData": base64.b64encode(PNG).decode(), "source": "raycast"}]
        source, link = used(port)
        assert source == "Pika for Raycast(Image)" and link.startswith("https://pika.style/images/")


# ---- ArXiv ----

def atom(*entries):
    return ('<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom" xmlns:arxiv="http://arxiv.org/schemas/atom">'
            + "".join(f"<entry>{entry}</entry>" for entry in entries) + "</feed>")


def arxiv(host, path, query, _headers):
    assert (host, path, query["max_results"], query["sortBy"]) == ("export.arxiv.org", "/api/query", "30", "relevance")
    if query["search_query"] == "nothing":
        return 200, atom()
    if query["search_query"] == "bad(":
        return 400, atom("<id>http://arxiv.org/api/errors#x</id><title>Error</title><summary>malformed query</summary>")
    return 200, atom(
        "<id>http://arxiv.org/abs/1706.03762v7</id><title>Attention Is\n  All You Need &amp; более 🎬</title><published>2017-06-12T17:57:34Z</published>"
        "<author><name>Ashish Vaswani</name></author><author><name>Noam Shazeer</name></author><arxiv:doi>10.1/x</arxiv:doi>"
        "<arxiv:comment>15 pages, 5 figures</arxiv:comment><arxiv:journal_ref>Neural Systems 30 (2017)</arxiv:journal_ref>"
        '<link href="http://arxiv.org/pdf/1706.03762v7" type="application/pdf"/><category term="cs.CL"/><category term="cs.LG"/>',
        "<id>http://arxiv.org/abs/math/0211159v1</id><title>Entropy</title><published>2002-11-11T00:00:00Z</published>"
        '<author><name>Grisha Perelman</name></author><category term="math.DG"/>')


def test_arxiv(data):
    with extension("arxiv", data, arxiv) as (port, seen, down):
        session, view = port.open("index")
        assert said(view).startswith("Search arXiv | Type a title") and not seen
        view = port.search(session, "внимание 🎬 & more")
        rows = items(view)
        assert parse_qs(seen[-1][3])["search_query"] == ["внимание 🎬 & more"] and sections(view) == ["2 results"]
        assert titles(view) == ["Attention Is All You Need & более 🎬", "Entropy"]
        assert [row["subtitle"] for row in rows] == ["Ashish Vaswani et al. (2017)", "Grisha Perelman (2002)"] and marks(rows[0])[0].endswith("years ago")
        for title, target in [("Open Abstract", "https://arxiv.org/abs/1706.03762v7"), ("Open HTML (if available)", "https://ar5iv.org/abs/1706.03762v7"),
                              ("Download LaTeX Source", "https://arxiv.org/e-print/1706.03762v7"), ("Open PDF", "https://arxiv.org/pdf/1706.03762v7"),
                              ("Copy Abstract Link", "https://arxiv.org/abs/1706.03762v7"), ("Copy PDF Link", "https://arxiv.org/pdf/1706.03762v7")]:
            press(port, session, view, title, rows[0])
            assert last(port) == target
        assert "Open PDF" not in names(view, rows[1])
        press(port, session, view, "Copy BibTeX", rows[0])
        assert last(port).startswith("@article{vaswani2017attention,\n  author = {Ashish Vaswani and Noam Shazeer},\n  title = {Attention Is All You Need \\& более 🎬}")
        press(port, session, view, "Copy Citation (ACM)", rows[0])
        assert last(port).startswith("Vaswani, Ashish and Noam Shazeer. 2017. Attention") and "https://doi.org/10.1/x" in last(port)

        view = press(port, session, view, "Select Citation Style", rows[0])
        assert len(items(view)) == 7 and marks(items(view)[0]) == ["Current"]
        view = press(port, session, view, "Select Citation Style", next(row for row in items(view) if row["title"] == "APA"))
        assert "Citation style set to APA" in toast(view)
        press(port, session, view, "Copy Citation (APA)", items(view)[0])
        assert last(port).startswith("Vaswani, A., & Shazeer, N. (2017). Attention")

        view = choose(port, session, view, "math")
        assert titles(view) == ["Entropy"]
        view = choose(port, session, view, "phys")
        assert len(items(view)) == 2
        assert "No papers found" in said(choose(port, session, view, "econ"))
        assert "did not accept the search: malformed query" in said(port.search(session, "bad("))
        view = port.search(session, LONG)
        choose(port, session, view, "")
        assert "No papers found" in said(port.search(session, "nothing"))
        failures_recover(port, session, down, "x", "Entropy")

        session, view = port.open("index", preferences={"accessoryDisplay": "publicationInfo"})
        view = port.search(session, "other")
        assert marks(items(view)[0]) == ["Neural Systems 30", "15 pages"]

        session, view = port.open("select-citation-style")
        assert [row["title"] for row in items(view) if marks(row)] == ["APA"]
        view = press(port, session, view, "Select Citation Style", next(row for row in items(view) if row["title"] == "MLA"))
        assert "Citation style set to MLA" in toast(view) and [row["title"] for row in items(view) if marks(row)] == ["MLA"]


# ---- Goodreads ----

BOOK = """<html><div class="BookCover"><img src="https://m.media-amazon.com/a.jpg"></div><div class="BookPageTitleSection"><h1>Дюна</h1></div>
<div class="DetailsLayoutRightParagraph"><span>A <i>desert</i> planet.</span></div>
<div class="FeaturedDetails"><p>658 pages, Hardcover</p><p>First published June 1, 1965</p></div>
<div class="AuthorPreview"><a class="ContributorLink" href="https://www.goodreads.com/author/show/58"><span>Frank Herbert</span></a></div>
<div class="ReviewsSectionStatistics"><div class="RatingStatistics__rating">4.29</div><div class="RatingStatistics__meta" aria-label="1,744,072 ratings and 92,467 reviews"></div></div>
<div class="RatingsHistogram__bar"><div class="RatingsHistogram__labelTotal">912,065 (52%)</div></div>
<div class="BookPageMetadataSection__genres"><a>Fantasy</a></div>
<article class="ReviewCard"><div class="ReviewerProfile__name"><a>Ann</a></div><section class="ReviewCard__row"><span class="RatingStars" aria-label="Rating 4 out of 5"></span>
<span><a href="https://www.goodreads.com/review/show/1">May 1, 2020</a></span></section><section class="ReviewText__content"><span>Good book</span></section></article></html>"""
PEOPLE = """<table><tr><td><a href="/author/show/58"><img src="https://i.gr/a.jpg"></a></td><td><a href="/author/show/58">Frank Herbert</a><a>302 books</a><a>5 friends</a></td></tr>
<tr><td><a href="/user/show/7"></a></td><td><a href="/user/show/7">Скрытый</a></td></tr><tr><td><a href="https://evil.example/author/1"></a><a>Evil</a></td></tr></table>"""
PERSON = """<div class="rightContainer"><h1 class="authorName"><span>Frank Herbert</span></h1><div class="dataTitle">Website</div><div class="dataItem"><a href="http://dune.com">dune.com</a></div>
<div class="dataTitle">Genre</div><div class="dataItem"><a href="/genres/sf">Science Fiction</a></div><div class="aboutAuthorInfo"><span>Born in <b>1920</b></span></div>
<div class="hreview-aggregate"><span class="average">4.1</span><span class="votes">3,000</span><span class="count">20</span></div></div>"""


def goodreads(host, path, query, _headers):
    assert host == "www.goodreads.com", host
    if path == "/book/auto_complete":
        assert query["format"] == "json"
        if query["q"] == "nothing":
            return 200, []
        book = lambda number: {"bookId": str(number), "bookUrl": f"/book/show/{number}-dune", "title": f"Дюна {number}", "author": {"name": "Frank Herbert"},
                               "avgRating": "4.29", "imageUrl": "https://i.gr/b.jpg"}
        return 200, [*map(book, range(1, 13)), {"bookId": "99", "bookUrl": "https://evil.example/x", "title": "Evil"}, 5]
    if path == "/search":
        assert query["search_type"] == "people"
        return 200, "<table></table>" if query["q"] == "nothing" else PEOPLE
    if path.startswith("/book/show/"):
        return 200, BOOK
    return 200, '<div class="leftContainer"><div id="privateProfile"></div></div>' if path.startswith("/user") else PERSON


def test_goodreads_books(data):
    with extension("goodreads", data, goodreads) as (port, seen, down):
        session, view = port.open("search-books-page")
        assert "Search Books" in said(view) and not seen
        _, view = port.open("search-books-page", arguments={"title": "dune ж"})
        assert parse_qs(seen[-1][3])["q"] == ["dune ж"] and view["root"]["props"]["searchText"] == "dune ж" and len(items(view)) == 12
        view = port.search(session, "дюна 🎬")
        row = items(view)[0]
        assert sections(view) == ["Search Results"] and (row["title"], row["subtitle"], marks(row)) == ("Дюна 1", "Frank Herbert", ["4.29 ⭐️"])
        press(port, session, view, "Open in Browser", row)
        assert last(port) == "https://www.goodreads.com/book/show/1-dune"
        press(port, session, view, "Copy Title", row)
        assert last(port) == "Дюна 1"
        page = press(port, session, view, "Show Details", row)
        shown = facts(page)
        assert "# Дюна\n" in markdown(page) and "A *desert* planet." in markdown(page) and "912,065 (52%)" in markdown(page) and "⭐️⭐️⭐️⭐️ · May 1, 2020" in markdown(page)
        assert (shown["Author"], shown["Format"], shown["Community Reviews"]) == ("Frank Herbert", "658 pages, Hardcover", "1,744,072 ratings · 92,467 reviews")
        assert tags(page) == ["Fantasy"]
        press(port, session, page, "Copy Cover URL")
        assert last(port) == "https://m.media-amazon.com/a.jpg"
        page = press(port, session, page, "Toggle Metadata")
        assert not facts(page) and markdown(page).startswith("# Дюна")
        # A page that is not complete is asked for again.
        before = len(seen)
        down[:] = [(200, "<html>half</html>")]
        page = press(port, session, page, "Refresh")
        assert "The book could not be loaded" in said(page) and "not complete" in said(page) and len(seen) == before + 3
        down[:] = [(202, "")]
        page = press(port, session, page, "Refresh")
        assert "not a robot" in said(page)
        down.clear()
        view = back(port, session, press(port, session, page, "Refresh"))
        press(port, session, view, "Show Details", items(view)[1])

        session, view = port.open("search-books-page")
        assert sections(view) == ["Recent Books"] and titles(view) == ["Дюна 2", "Дюна 1"]
        view = press(port, session, view, "Remove from Recent", items(view)[0])
        assert titles(view) == ["Дюна 1"]
        assert "Search Books" in said(press(port, session, view, "Clear All Recent Views", items(view)[0]))
        assert "No books found" in said(port.search(session, "nothing"))
        port.search(session, LONG)
        failures_recover(port, session, down, "x", "Дюна 1")


def test_goodreads_people(data):
    with extension("goodreads", data, goodreads) as (port, seen, down):
        session, view = port.open("search-people-page")
        assert "Search People" in said(view) and not seen
        session, view = port.open("search-people-page", arguments={"name": "Frank"})
        rows = items(view)
        assert titles(view) == ["Frank Herbert", "Скрытый"] and rows[0]["subtitle"] == "302 books · 5 friends"
        press(port, session, view, "Copy Name", rows[0])
        assert last(port) == "Frank Herbert"
        page = press(port, session, view, "Show Details", rows[0])
        assert "Born in **1920**" in markdown(page) and "Average rating 4.1 · 3,000 ratings · 20 reviews" in markdown(page)
        assert (facts(page)["Website"], facts(page)["Genre"], facts(page)["Rating"]) == ("dune.com", "Science Fiction", "4.1")
        page = press(port, session, page, "Toggle Metadata")
        assert not facts(page)
        press(port, session, page, "Copy URL")
        assert last(port) == "https://www.goodreads.com/author/show/58"
        view = back(port, session, page)
        page = press(port, session, view, "Show Details", items(view)[1])
        assert "profile is private" in markdown(page)
        back(port, session, page)
        assert "No people found" in said(port.search(session, "nothing"))
        # Refusals are final at once; troubles of the service are tried three times.
        for reply, reason, tries in [((429, "x"), "limiting", 1), ((500, "x"), "HTTP 500", 3), ((202, ""), "robot", 3)]:
            before, down[:] = len(seen), [reply]
            view = port.search(session, f"x{reply[0]}")
            assert "The search did not work" in said(view) and reason in said(view) and len(seen) == before + tries, (reply, said(view))
        down.clear()
        assert titles(press(port, session, view, "Refresh")) == ["Frank Herbert", "Скрытый"]


# ---- Imageflow ----

WORKFLOWS = """
workflows:
  default:
    - {name: Resize Größe, action: resize, params: {type: cover, width: 1200, height: 800}}
    - {name: Convert, action: convert, params: {format: webp}}
    - {name: Copy, action: clipboard}
  file:
    - {name: Rename, action: rename, params: {to: "фото 🎬"}}
    - {name: Upload, action: upload, params: {bucket: pics, root: a/b, cdn: "https://cdn.example/"}}
    - {name: Markdown, action: tomarkdown}
    - {name: Copy, action: clipboard}
  replace:
    - {name: Compress, action: compress}
    - {name: Overwrite, action: overwrite}
  link:
    - {name: Compress, action: compress, params: {output_type: url}}
  odd:
    - {action: explode}
  empty:
services:
  tinypng: {apiKey: tiny-secret}
  s3: {endpoint: "https://id.r2.cloudflarestorage.com", region: auto, access_key_id: AKID, secret_access_key: s3-secret}
"""
LINK = "https://api.tinify.com/output/abc"


def finished(port, session, view):
    """Waits for the end of a run the way the app does."""
    for _ in range(200):
        if "Working on it" not in markdown(view):
            assert "secret" not in everything(view)
            return view
        time.sleep(0.05)
        reply = port.refresh(session)
        view = reply if isinstance(reply, dict) and "root" in reply else view
    raise AssertionError(markdown(view))


def test_image_flow(data):
    selection, clipboard, answer, calls = [], {}, {"response": 1}, []

    def routes(host, path, _query, headers):
        body = headers["raw"]
        calls.append((headers["method"], host, path))
        if host == "api.tinify.com":
            assert headers["authorization"] == "Basic " + base64.b64encode(b"api:tiny-secret").decode()
            if path == "/shrink":
                assert body.startswith(PNG[:8]) or body.startswith(b"tiny")
                return 201, {"output": {"url": LINK}}
            calls[-1] += (json.loads(body) if body else None,)
            return 200, b"tiny" + body
        assert headers["authorization"].startswith("AWS4-HMAC-SHA256 Credential=AKID/") and "s3-secret" not in str(headers)
        calls[-1] += (body,)
        return 200, b""

    file = data / "flow.yaml"
    file.write_text(WORKFLOWS, encoding="utf-8")
    settings = {"workflow": str(file)}
    extra = {"host.selection.read": lambda _: selection, "host.dialog.confirm": lambda _: answer,
             "host.clipboard.read": lambda p: clipboard.get(p["format"], {})}
    picture = data / "кот 1.png"
    picture.write_bytes(PNG)
    with extension("image-flow", data, routes, extra) as (port, seen, down):
        # What is missing is said, and nothing runs.
        for path, reason in [("", "Choose your workflow file"), (str(data / "x.txt"), "end in .yaml"), (str(data / "gone.yaml"), "does not exist")]:
            _, view = port.open("process-image", preferences={"workflow": path})
            assert reason in markdown(view) and "Open Settings" in names(view), markdown(view)
        session, view = port.open("process-image", preferences=settings)
        assert "Select pictures in" in markdown(view)
        clipboard["content"] = {"text": "https://example.com/a.png"}
        view = press(port, session, view, "Try Again")
        assert "web address" in markdown(view)
        assert not seen

        # The picture on the clipboard goes through three steps.
        clipboard.update(content={}, image={"data": base64.b64encode(PNG).decode()})
        view = finished(port, session, press(port, session, view, "Try Again"))
        assert "All steps are done" in markdown(view) and "Resize Größe" in markdown(view)
        assert calls == [("POST", "api.tinify.com", "/shrink"), ("POST", "api.tinify.com", "/output/abc", {"resize": {"method": "cover", "width": 1200, "height": 800}}),
                         ("POST", "api.tinify.com", "/shrink"), ("POST", "api.tinify.com", "/output/abc", {"convert": {"type": "image/webp"}})]
        result = Path(sent(port, "clipboard.writeFiles")[-1]["paths"][0])
        assert result.name == "clipboard.webp" and result.read_bytes().startswith(b"tiny")
        press(port, session, view, "Copy Result")
        assert last(port) == str(result)
        press(port, session, view, "Show in Folder")
        assert sent(port, "shell.reveal")[-1]["path"] == str(result)
        # Neither polling nor reading on runs it again.
        port.refresh(session)
        assert len(calls) == 4 and not sent(port, "dialog.confirm")

        # A step that fails says why, and can be tried again.
        selection.append(str(picture))
        for reply, reason in [((401, {"message": "Credentials are invalid."}), "Credentials are invalid."), ((500, "x"), "HTTP 500"),
                              ((201, {"output": {"url": "https://evil.example/x"}}), "could not read")]:
            down[:] = [reply]
            session, view = port.open("process-image", preferences=settings)
            view = finished(port, session, view)
            assert "A step failed" in markdown(view) and reason in markdown(view), markdown(view)
        assert all(call[1] == "api.tinify.com" for call in seen)
        down.clear()
        view = finished(port, session, press(port, session, view, "Try Again"))
        assert "All steps are done" in markdown(view) and "кот 1.png" in markdown(view) and picture.read_bytes() == PNG

        # Files are renamed and uploaded only after a question.
        selection[:] = [str(picture)]
        answer["response"] = 0
        session, view = port.open("process-file", preferences=settings)
        question = sent(port, "dialog.confirm")[-1]
        assert "nothing was changed" in markdown(view) and picture.exists()
        assert "renamed" in question["message"] and '"pics" on id.r2.cloudflarestorage.com' in question["message"]
        answer["response"] = 1
        view = finished(port, session, press(port, session, view, "Try Again"))
        assert not picture.exists() and (data / "фото 🎬.png").read_bytes() == PNG
        assert calls[-1][:2] == ("PUT", "pics.id.r2.cloudflarestorage.com") and calls[-1][3] == PNG and calls[-1][2].startswith("/a/b/")
        assert last(port).startswith("![image](https://cdn.example/a/b/%D1%84") and "All steps are done" in markdown(view)

        # Any workflow can be picked for the selected file.
        photo = data / "photo.png"
        photo.write_bytes(PNG)
        selection[:] = [str(photo)]
        session, view = port.open("process-all", preferences=settings)
        assert sections(view) == ["Run on photo.png"] and titles(view) == ["default", "file", "replace", "link", "odd", "empty"]
        row = {row["title"]: row for row in items(view)}
        assert marks(row["file"]) == ["4 steps"]
        view = finished(port, session, press(port, session, view, "Run Workflow", row["replace"]))
        assert photo.read_bytes() == b"tiny" and "replaced" in sent(port, "dialog.confirm")[-1]["message"]
        for name, text in [("link", LINK), ("odd", 'no action called "explode"'), ("empty", "has no steps yet")]:
            view = back(port, session, view)
            view = finished(port, session, press(port, session, view, "Run Workflow", next(row for row in items(view) if row["title"] == name)))
            assert text in markdown(view), markdown(view)
        selection.clear()
        _, view = port.open("process-all", preferences=settings)
        assert "No files found" in markdown(view)
        file.write_text("workflows: [" + LONG, encoding="utf-8")
        _, view = port.open("process-all", preferences=settings)
        assert "not valid YAML" in markdown(view)


# ---- SportsSync ----

NOW = datetime.now(timezone.utc)
STAMP = "%Y-%m-%dT%H:%MZ"
TEAMS = {"25": ("ANA", "Anaheim Ducks", "Ducks"), "1": ("BOS", "Boston Bruins", "Bruins")}


def day(moment):
    local = moment.astimezone()
    return f"{local:%b} {local.day}, {local.year}"


def team_of(number):
    short, name, nick = TEAMS[number]
    return {"id": number, "abbreviation": short, "displayName": name, "name": nick, "logo": f"https://a.espncdn.com/{short}.png",
            "logos": [{"href": f"https://a.espncdn.com/{short}.png"}], "links": [{"href": f"https://www.espn.com/team/{number}"}]}


def event(number, start, state, completed=False, what="", scores=("0", "0")):
    side = lambda place, team, score: {"homeAway": place, "score": score, "team": team_of(team)}
    status = {"type": {"state": state, "completed": completed, "description": what, "detail": "Top 3rd"}, "displayClock": "11:04", "period": 2}
    return {"id": str(number), "date": start.strftime(STAMP), "name": "Boston Bruins at Anaheim Ducks", "shortName": "BOS @ ANA", "status": status,
            "competitions": [{"competitors": [side("home", "25", scores[1]), side("away", "1", scores[0])]}], "links": [{"href": f"https://www.espn.com/game/{number}"}]}


LIVE, SOON = NOW - timedelta(hours=1), NOW + timedelta(minutes=10)
OLD, LATER = NOW - timedelta(days=3), NOW + timedelta(days=3)
EVENTS = [event(4, LATER, "pre"), event(1, OLD, "post", True, scores=("3", "4")), event(2, LIVE, "in", scores=("2", "1")), event(3, OLD, "post", False, "Postponed"), event(5, SOON, "pre")]


def race(number, start, state, name):
    drivers = [{"order": 2, "athlete": {"shortName": "L. Norris"}}, {"order": 1, "athlete": {"shortName": "M. Verstappen"}}]
    part = lambda kind: {"type": {"abbreviation": kind}, "date": start.strftime(STAMP), "status": {"type": {"state": state, "completed": state == "post"}, "period": 12}, "competitors": drivers}
    return {"id": str(number), "date": start.strftime(STAMP), "name": name, "shortName": name, "status": {"type": {"state": state, "completed": state == "post"}},
            "competitions": [part("FP1"), part("Race")], "circuit": {"address": {"city": "Monza", "country": "Italy"}},
            "links": [{"href": f"https://www.espn.com/f1/race/{number}"}, {"href": f"https://www.espn.com/f1/circuit/{number}"}]}


def table():
    stats = {"gamesPlayed": "30", "overall": "20-8-2", "points": "42", "pointsFor": "100", "pointsAgainst": "80", "winPercent": ".667", "leagueWinPercent": ".667",
             "differential": "+20", "championshipPts": "350"}
    entry = lambda number, place: {"team": team_of(number), "stats": [*({"name": k, "displayValue": v} for k, v in stats.items()), {"name": "playoffSeed", "displayValue": place}, {"name": "rank", "displayValue": place}]}
    return {"entries": [entry("25", "1"), entry("1", "2")]}


def summary(sport):
    names = {"hockey": ["hits", "shotsTotal"], "basketball": ["fieldGoalsMade-fieldGoalsAttempted", "fieldGoalPct"], "football": ["totalYards", "turnovers"], "baseball": []}[sport]
    team = lambda place, number, value: {"homeAway": place, "team": team_of(number), "statistics": [{"name": name, "displayValue": value} for name in names]
                                         + [{"name": "batting", "stats": [{"name": "hits", "displayValue": value}]}]}
    play = lambda number, period, kind, text: {"id": str(number), "type": {"text": kind}, "text": text, "period": {"number": period, "type": "Top"}, "clock": {"displayValue": "5:00"},
                                               "team": {"id": "25"}, "participants": [{"type": "pitcher", "athlete": {"id": "9"}}]}
    plays = [play(1, 1, "Period Start", "Start"), play(2, 1, "Goal", "Троян scores 🎬"), play(3, 2, "Shot", "Wrist shot saved"), play(4, 2, "Hit", "")]
    pitching = {"type": "pitching", "names": ["IP", "ERA"], "athletes": [{"athlete": {"id": "9", "shortName": "S. Ohtani"}, "stats": ["6.0", "2.50"]}]}
    answer = {"boxscore": {"teams": [team("away", "1", "10"), team("home", "25", "20")], "players": [{"statistics": [pitching]}]},
              "leaders": [{"team": {"id": "25"}, "leaders": [{"name": name, "leaders": [{"displayValue": "2", "athlete": {"shortName": "T. Terry"}}]} for name in ("goals", "points", "passingYards")]}],
              "situation": {"onFirst": {"id": 1}, "balls": 3, "strikes": 2, "outs": 1}}
    return {**answer, **({"drives": {"previous": [{"plays": plays}]}} if sport == "football" else {"plays": plays})}


def espn(host, path, query, _headers):
    article = {"id": 77, "type": "HeadlineNews", "headline": "Ducks win & Утки 🦆", "published": OLD.strftime(STAMP), "images": [{"url": "https://a.espncdn.com/n.jpg"}], "links": {"web": {"href": "https://www.espn.com/story/77"}}}
    if host == "content.core.api.espn.com":
        assert path == "/v1/sports/news/77", path
        return 200, {"headlines": [{**article, "byline": "Ann *Lee*", "story": "<p>First <a href='https://www.espn.com/x'>link</a></p><script>x</script><ul><li>One</li></ul>"}]}
    found = re.fullmatch(r"/apis(?:/site)?/v2/sports/(\w+)/([\w.-]+)/(.+)", path)
    assert found and host in ("site.api.espn.com", "site.web.api.espn.com"), (host, path)
    sport, league, rest = found.groups()
    athlete = {"displayName": "Trevor Zegras", "position": {"displayName": "Center"}, "links": [{"href": "https://www.espn.com/player/3"}], "team": team_of("25")}
    if rest == "scoreboard":
        # Only the list of races asks for a whole year; the menu bar takes the current ones.
        assert query["dates"] in (("", str(datetime.now().year)) if sport == "racing" else ("",)), query
        return 200, {"events": [race(1, OLD, "post", "Italian GP"), race(2, LIVE, "in", "Live GP"), race(3, LATER, "pre", "Next GP")] if sport == "racing" else EVENTS}
    if rest == "standings":
        return 200, {"name": "All", "standings": table()} if "level" in query else {"children": [{"name": "Eastern Conference", "standings": table()}, {"name": "Empty"}]}
    if rest == "summary":
        assert query["event"] in "12"
        return 200, summary(sport)
    if rest == "news":
        return 200, {"articles": [article, {"id": 78, "headline": "Other", "published": NOW.strftime(STAMP)}]}
    if rest == "injuries":
        injury = {"athlete": athlete, "status": "Day-To-Day", "details": {"returnDate": "2026-12-30"}}
        return 200, {"injuries": [{"injuries": [injury, {"athlete": {"displayName": "No Date", "team": team_of("1")}, "status": "15-Day-IL"}]}]}
    if rest == "transactions":
        return 200, {"transactions": [{"date": OLD.strftime(STAMP), "description": f"Signed C Иван {n}.", "team": team_of("25" if n % 2 else "1")} for n in range(75)]}
    if not rest.startswith("teams/25"):
        return 404, {"code": 404}
    if rest == "teams/25/schedule":
        return 200, {"events": EVENTS}
    if rest == "teams/25/roster":
        player = {**athlete, "jersey": "11", "displayHeight": "6' 0\"", "displayWeight": "185 lbs", "injuries": [{"status": "Day-To-Day"}]}
        return 200, {"athletes": [{"items": [player]}, {**athlete, "displayName": "Healthy Man"}], "coach": [{"firstName": "Joel", "lastName": "Q", "experience": 3}]}
    records = [{"type": "total", "summary": "20-8-2"}, {"type": "home", "summary": "12-2-1"}]
    return 200, {"team": {**team_of("25"), "record": {"items": records}, "standingSummary": "1st in Pacific", "nextEvent": [{"shortName": "BOS @ ANA"}],
                          "franchise": {"venue": {"fullName": "Honda Center", "address": {"city": "Anaheim", "state": "CA"}}}}}


def test_sports_scores(data):
    with extension("sportssync", data, espn) as (port, seen, down):
        session, view = port.open("nhl-scores-and-schedule")
        rows = {marks(row)[0]: row for row in items(view)}
        assert view["title"] == "NHL Scores and Schedule" and sections(view)[0] == f"{day(OLD)} · 2 Games" and sections(view)[-1] == f"{day(LATER)} · 1 Game"
        clock = lambda moment: f"{moment.astimezone():%H:%M}"
        assert list(rows) == ["Final · BOS 3 - ANA 4", "🟠 Postponed", "🟢 BOS 2 - ANA 1 · P2 11:04", f"🟡 Starting Soon · {clock(SOON)}", clock(LATER)], list(rows)
        live = rows["🟢 BOS 2 - ANA 1 · P2 11:04"]
        assert live["title"] == "Boston Bruins vs Anaheim Ducks" and live["icon"] == "https://a.espncdn.com/BOS.png"
        assert set(names(view, live)) == {"View Box Score", "View Play by Play", "View Game Details on ESPN", "View Boston Bruins Details", "View Anaheim Ducks Details", "Refresh"}
        assert "View Box Score" not in names(view, rows["🟠 Postponed"]) and "View Play by Play" not in names(view, rows["🟠 Postponed"])
        press(port, session, view, "View Game Details on ESPN", live)
        assert last(port) == "https://www.espn.com/game/2"

        page = press(port, session, view, "View Box Score", live)
        assert "Wrist shot saved" in markdown(page) and "- Hits: 20 🏆" in markdown(page) and "- Hits: 10\n" in markdown(page)
        assert facts(page)["Leading Scorers"] == "T. Terry (2), No data"
        plays = press(port, session, page, "View Play by Play")
        assert sections(plays) == ["Play by Play for P1 · 2 Plays"] and titles(plays) == ["Троян scores 🎬", "Start"] and marks(items(plays)[0]) == ["🚨", "P1 5:00"]
        plays = choose(port, session, plays, "P2")
        assert titles(plays) == ["Hit", "Wrist shot saved"] and marks(items(plays)[1]) == ["🧤", "P2 5:00"]
        assert "No Results Found" in said(port.search(session, "троян"))
        plays = port.search(session, "")
        team = press(port, session, plays, "View Anaheim Ducks Details", items(plays)[0])
        assert "Honda Center" in facts(team)["Venue"] and tags(team) == ["20-8-2", "12-2-1"] and facts(team)["Next Event"] == "BOS vs ANA"
        roster = press(port, session, team, "View Anaheim Ducks Roster")
        assert sections(roster) == ["Athletes", "Head Coach"] and titles(roster) == ["Trevor Zegras", "Healthy Man", "Joel Q"]
        assert marks(items(roster)[0]) == ["#11", "6'0\"", "185 lbs", "🩹 Day To Day"] and "💚 Healthy" in marks(items(roster)[1])
        team = back(port, session, roster)
        schedule = press(port, session, team, "View Anaheim Ducks Schedule")
        assert len(items(schedule)) == 5 and "View Box Score" not in names(schedule)
        team = back(port, session, schedule)
        plays = back(port, session, team)
        # The period is still chosen, and is remembered for the next game.
        assert menu(plays)["props"]["value"] == "P2"
        view = back(port, session, back(port, session, plays))
        rows = {marks(row)[0]: row for row in items(view)}
        assert menu(press(port, session, view, "View Play by Play", rows["Final · BOS 3 - ANA 4"]))["props"]["value"] == "P2"
        view = port.open("nhl-scores-and-schedule", session="again")[1]
        gone = press(port, "again", view, "View Boston Bruins Details", items(view)[0])
        assert "Could Not Load This Page" in said(gone) and "Refresh" in names(gone)

        session, view = port.open("nhl-scores-and-schedule")
        assert len(items(port.search(session, "postponed bruins"))) == 1 and "No Results Found" in said(port.search(session, LONG))
        refresh_recovers(port, session, port.search(session, ""), down, "Could Not Load This Page")


def test_sports_other_scores(data):
    with extension("sportssync", data, espn) as (port, seen, _down):
        address = lambda: seen[-1][2].removeprefix("/apis/site/v2/sports/").removesuffix("/scoreboard")
        expected = {"basketball-scores-and-schedule": ("basketball/nba", "wnba", "basketball/wnba", "Q2 11:04"), "football-scores-and-schedule": ("football/nfl", "college-football", "football/college-football", "Q2 11:04"),
                    "soccer-scores-and-schedule": ("soccer/ENG.1", "uefa.champions", "soccer/uefa.champions", "Top 3rd")}
        for command, (first, choice, second, progress) in expected.items():
            session, view = port.open(command)
            assert address() == first and any(progress in marks(row)[0] for row in items(view)), command
            view = choose(port, session, view, choice)
            assert address() == second and len(items(view)) == 5
            _, view = port.open(command)
            assert menu(view)["props"]["value"] == choice
        assert "View Play by Play" not in names(view) and "View Box Score" not in names(view)

        session, view = port.open("football-scores-and-schedule")
        page = press(port, session, view, "View Box Score", next(row for row in items(view) if "🟢" in marks(row)[0]))
        assert facts(page)["Home QB"] == "T. Terry (2)" and facts(page)["Away QB"] == "No data" and "- Total Yards: 20" in markdown(page)
        assert titles(press(port, session, page, "View Play by Play")) == ["Троян scores 🎬", "Start"]

        session, view = port.open("mlb-scores-and-schedule")
        assert address() == "baseball/mlb"
        page = press(port, session, view, "View Box Score", next(row for row in items(view) if "🟢" in marks(row)[0]))
        shown = facts(page)
        assert (shown["Pitcher"], shown["Bases"], shown["Count"], shown["Outs"]) == ("S. Ohtani (6.0 IP, 2.50 ERA)", "1st", "3-2", "●○○") and "- Hits: 20" in markdown(page)
        plays = press(port, session, page, "View Play by Play")
        assert menu(plays)["props"]["value"] == "Inning 1" and marks(items(plays)[0]) == ["Top"]

        session, view = port.open("f1-results-and-schedule")
        rows = items(view)
        assert address() == "racing/f1" and sections(view)[0] == f"{day(OLD)} · 1 Race" and titles(view) == ["Italian GP", "Live GP", "Next GP"]
        assert (marks(rows[0]), rows[0]["subtitle"], rows[0]["icon"]) == (["🏁 1", "🏆 M. Verstappen"], "Monza, Italy", "https://a.espncdn.com/i/teamlogos/countries/500/ita.png")
        assert marks(rows[1])[1] == "🟢 Leader M. Verstappen · L12" and marks(rows[2])[1].startswith("Race ")
        press(port, session, view, "View Circuit Details on ESPN", rows[0])
        assert last(port) == "https://www.espn.com/f1/circuit/1"


def test_sports_standings(data):
    with extension("sportssync", data, espn) as (port, seen, down):
        figures = {"nhl-standings": ("hockey/nhl", "30 GP | 20-8-2 | 42 pts | GF: 100 | GA: 80"), "basketball-standings": ("basketball/nba", "20-8-2 | Pct: 66.7% | PF: 100 | PA: 80 | Dif: +20"),
                   "football-standings": ("football/nfl", "20-8-2 | Pct: 66.7% | PF: 100 | PA: 80 | Dif: +20"), "mlb-standings": ("baseball/mlb", "30 GP | 20-8-2 | Pct: 66.7% | PF: 100 | PA: 80"),
                   "soccer-standings": ("soccer/ENG.1", "30 GP | 20-8-2 | 42 pts | GF: 100 | GA: 80"), "f1-standings": ("racing/f1", "350 pts")}
        for command, (league, text) in figures.items():
            session, view = port.open(command)
            assert seen[-1][1:3] == ("site.web.api.espn.com", f"/apis/v2/sports/{league}/standings") and sections(view) == ["Eastern Conference"], command
            assert [marks(row) for row in items(view)] == [[text, "🏆 1"], [text, "🟢 2"]], command
        press(port, session, view, "View F1 on ESPN", items(view)[0])
        assert last(port) == "https://www.espn.com/f1"
        session, view = port.open("soccer-standings")
        choose(port, session, view, "GER.1")
        assert "/soccer/GER.1/" in seen[-1][2] and menu(port.open("soccer-standings")[1])["props"]["value"] == "GER.1"
        session, view = port.open("nhl-standings")
        page = press(port, session, view, "View Anaheim Ducks Schedule", items(view)[0])
        assert page["title"] == "Schedule" and len(items(page)) == 5
        view = back(port, session, page)
        back(port, session, press(port, session, view, "View Anaheim Ducks Roster", items(view)[0]))
        view = port.search(session, "bruins")
        assert titles(view) == ["Boston Bruins"]
        refresh_recovers(port, session, view, down, "Could Not Load This Page")


def test_sports_trackers(data):
    with extension("sportssync", data, espn) as (port, seen, down):
        for command, league, choice in [("nhl-tracker", "hockey/nhl", None), ("basketball-tracker", "basketball/nba", "NCAA W Articles"), ("football-tracker", "football/nfl", "NCAA Articles"),
                                        ("mlb-tracker", "baseball/mlb", None), ("soccer-news", "soccer/ENG.1", None), ("f1-news", "racing/f1", None)]:
            session, view = port.open(command)
            assert seen[-1][2:4] == (f"/apis/site/v2/sports/{league}/news", "limit=50"), seen[-1]
            assert sections(view) == [f"{day(OLD)} · 1 Article", f"{day(NOW)} · 1 Article"] and titles(view) == ["Ducks win & Утки 🦆", "Other"] and marks(items(view)[0]) == ["Headline"]
            if choice:
                choose(port, session, view, choice)
                assert ("womens-college-basketball" if command.startswith("b") else "college-football") in seen[-1][2]
                assert menu(port.open(command)[1])["props"]["value"] == choice

        session, view = port.open("nhl-tracker")
        page = press(port, session, view, "View Article", items(view)[0])
        text = markdown(page)
        assert "# Ducks win & Утки 🦆" in text and "Author: Ann *Lee*" in text and "First [link](https://www.espn.com/x)" in text and "- One" in text and "x</" not in text
        press(port, session, page, "Copy Article Link")
        assert last(port) == "https://www.espn.com/story/77"
        page = refresh_recovers(port, session, page, down, "Could Not Load This Page", [((500, "x"), "HTTP 500")])
        view = back(port, session, page)
        view = choose(port, session, view, "Injuries")
        assert titles(view) == ["Trevor Zegras", "No Date"] and marks(items(view)[0]) == ["🟡 Day To Day", "Est. return 2026-12-30"] and marks(items(view)[1]) == ["🔴 15 Day IL", "Est. return unknown"]
        press(port, session, view, "View Trevor Zegras Profile on ESPN", items(view)[0])
        assert last(port) == "https://www.espn.com/player/3"
        view = choose(port, session, view, "Transactions")
        assert sections(view) == [f"{day(OLD)} · 75 Transactions"] and marks(items(view)[1]) == ["Anaheim Ducks"]
        page = press(port, session, view, "View Anaheim Ducks Details", items(view)[1])
        assert page["title"] == "Anaheim Ducks"
        view = refresh_recovers(port, session, back(port, session, page), down, "Could Not Load This Page")
        assert titles(port.search(session, "иван 74")) == ["Signed C Иван 74."]
        assert menu(port.open("nhl-tracker")[1])["props"]["value"] == "Transactions"


def test_sports_dashboard(data):
    with extension("sportssync", data, espn) as (port, seen, down):
        session, view = port.open("favorite-team-dashboard")
        assert view["title"] == "Favorite Team Dashboard" and len(items(view)) == 4 and "View Box Score" not in names(view)
        press(port, session, view, "View Anaheim Ducks Details", items(view)[0])
        assert last(port) == "https://www.espn.com/team/25"
        view = choose(port, session, view, "Completed Games")
        assert [marks(row) for row in items(view)] == [["Final · BOS 3 - ANA 4"]]
        view = choose(port, session, view, "Tracker")
        assert sections(view) == ["Team Standings", "Injury Status", f"{day(OLD)} · 1 Article", f"{day(OLD)} · 37 Transactions"]
        assert titles(view)[:3] == ["Anaheim Ducks", "Trevor Zegras", "Ducks win & Утки 🦆"] and marks(items(view)[0])[1] == "🏆 1"
        view = refresh_recovers(port, session, view, down, "Could Not Load Your Team")
        assert menu(port.open("favorite-team-dashboard")[1])["props"]["value"] == "Tracker"

        _, view = port.open("favorite-team-dashboard", preferences={"team": "999"})
        assert "Check that the team" in said(view) and "Open Settings" in names(view)
        before = len(seen)
        for wrong, reason in [({"sport": "basketball"}, "matching pair"), ({"sport": "racing", "league": "f1"}, "no dashboard for F1"), ({"league": ""}, "Choose your favorite league")]:
            session, view = port.open("favorite-team-dashboard", preferences=wrong)
            assert "Check Your Favorites" in said(view) and reason in said(view)
        press(port, session, view, "Open Settings")
        assert last(port) == "host.settings.open" and len(seen) == before


def test_sports_menu(data):
    def last_menu():
        return sent(port, "tray.set")[-1]

    def entry(entries, title):
        return next(i for i in entries if i["title"].startswith(title) and i.get("kind") != "separator")

    def games():
        return last_menu()["items"][0]["items"]

    def click(chosen):
        return port.request("background.event", resourceId=last_menu()["resourceId"], actionId=chosen["id"])

    with extension("sportssync", data, espn) as (port, _, _down):
        _, reply = port.open("live-scores-menubar")
        assert reply["mode"] == "no-view" and last_menu()["title"] == "Select a Game" and last_menu()["resourceId"] == "live-scores-menubar"
        assert (port.package / last_menu()["icon"]).is_file() and last_menu()["items"][0]["title"] == "NHL Games"
        lease = sent(port, "background.retain")[-1]
        click(entry(games(), "BOS 2 - ANA 1"))
        assert last_menu()["title"].startswith("BOS 2 - ANA 1") and "P2 11:04" in last_menu()["title"]
        click(entry(games(), "Clear Set Game"))
        assert last_menu()["title"] == "Select a Game"
        click(entry(games(), "BOS 3 - ANA 4"))
        assert "(Final)" in last_menu()["title"]
        # Changed settings reach the menu with the next command.
        port.open("f1-standings", preferences={"sport": "racing", "league": "f1"})
        assert last_menu()["items"][0]["title"] == "F1 Races" and entry(games(), "M. Verstappen")
        port.open("f1-standings", preferences={"sport": "racing", "league": "nhl"})
        assert last_menu()["title"] == "⚠️ SportsSync"
        click(entry(last_menu()["items"], "Open Settings"))
        assert sent(port, "settings.open")
    with extension("sportssync", data, espn) as (port, _, down):
        down[:] = [(500, "x")]
        assert port.request("background.activate", key=lease["key"], data=lease["data"]) is True
        assert last_menu()["title"] == "⚠️ NHL" and "HTTP 500" in last_menu()["items"][0]["title"]
        down.clear()
        click(entry(last_menu()["items"], "Try Again"))
        assert "(Final)" in last_menu()["title"]
        click(entry(last_menu()["items"], "Remove This Item"))
        assert sent(port, "tray.remove") == [{"resourceId": "live-scores-menubar"}] and sent(port, "background.release")


if __name__ == "__main__":
    run(globals())
