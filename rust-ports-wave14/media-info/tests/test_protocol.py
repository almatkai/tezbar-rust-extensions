"""Protocol tests for the media-info lane. Run through tools/verify.py."""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import sys
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "Очень длинное название 🎬 " * 400


def effects(**more):
    known = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
             "host.dialog.confirm": {"response": 1}}
    known.update({name.replace("_", "."): value for name, value in more.items()})
    return known


@contextmanager
def extension(slug, data, routes=None, extra=None, env=None):
    """A running port with a local server. `routes(host, path, query, headers)` is only asked
    while the returned `down` list is empty; otherwise `down[0]` is the answer."""
    down = []

    def answer(_method, host, path, query, headers, _body):
        if down:
            return down[0]
        return routes(host, path, {k: v[0] for k, v in parse_qs(query).items()}, {k.lower(): v for k, v in headers.items()})

    with web(answer) as (origin, seen):
        with Port(BINS, LANE, slug, data, effects(**(extra or {})), origin, env) as port:
            yield port, seen, down


def said(view):
    """Title and description of the message on an empty screen."""
    props = items(view, "List.EmptyView")[0]
    return props["title"] + " | " + props["description"]


def press(port, session, view, title, item=None, **values):
    return port.act(session, action(view, title, item), **values)


def choose(port, session, view, value):
    menu = view["root"]["props"]["searchBarAccessory"]
    assert value in [option["props"]["value"] for option in menu["children"]]
    return port.act(session, menu["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def markdown(view):
    return view["root"]["props"]["markdown"]


def facts(view):
    return {n["title"]: n["text"] for kind in ("Detail", "List.Item.Detail") for n in items(view, f"{kind}.Metadata.Label")}


def failures_recover(port, session, down, text, expected):
    """Every kind of failure is a screen with Refresh, and Refresh works once the service does."""
    cases = [((500, "x"), "HTTP 500"), ((429, "x"), "rate limiting"), ((404, "x"), "could not find"),
             ((200, "<html>"), ""), ((200, ""), "")]
    for number, (reply, reason) in enumerate(cases):
        down[:] = [reply]
        view = port.search(session, f"{text} {number}")
        assert reason in said(view), (reply, said(view))
    down.clear()
    view = press(port, session, view, "Refresh")
    assert expected in json.dumps(view, ensure_ascii=False), view


# ---- Genius ----

def genius(host, path, query, _headers):
    assert host == "genius.com"
    hit = {"result": {"id": 7, "full_title": "Группа крови by Кино", "url": "https://genius.com/kino-lyrics",
                      "song_art_image_thumbnail_url": "https://images.genius.com/a.jpg"},
           "highlights": [{"property": "lyrics", "value": "word " * 300}]}
    if path == "/api/songs/7":
        return 200, {"response": {"song": {
            "title": "Группа крови", "primary_artist": {"name": "Кино"}, "album": {"name": "Альбом"},
            "description_preview": "About *this* song", "release_date_for_display": "1988",
            "writer_artists": [{"name": "Цой"}], "media": [{"provider": "youtube", "url": "https://www.youtube.com/watch?v=x"}],
        }}}
    hits = [] if query["q"] == "nothing" else [hit]
    if path == "/api/search/lyrics":
        return 200, {"response": {"sections": [{"hits": hits}]}}
    assert path == "/api/search"
    return 200, {"response": {"hits": hits}}


def test_genius_titles_details_and_history(data):
    with extension("genius-lyrics", data, genius) as (port, seen, _):
        session, view = port.open("index", arguments={"query": "Кино 🎸"})
        assert unquote(seen[0][3]) == "q=Кино 🎸" and titles(view) == ["Группа крови by Кино"]
        press(port, session, view, "Open Lyrics on Genius")
        assert port.calls[-1] == ("host.shell.open", {"target": "https://genius.com/kino-lyrics"}), port.calls
        page = press(port, session, view, "Show Song Details")
        assert "About \\*this\\* song" in markdown(page) and facts(page)["Album"] == "Альбом"
        press(port, session, page, "Copy Link")
        assert port.calls[-1][1]["text"] == "https://genius.com/kino-lyrics"
        assert titles(back(port, session, page)) == ["Группа крови by Кино"]
        view = port.search(session, "nothing")
        assert "No songs found" in said(view)
        view = port.search(session, "")
        assert titles(view) == ["Группа крови by Кино"] and "Recently Viewed" in titles(view, "List.Section")
        port.effects["host.dialog.confirm"] = {"response": 0}
        press(port, session, view, "Remove from History")
        assert port.calls[-1][0] == "host.dialog.confirm"
        port.effects["host.dialog.confirm"] = {"response": 1}
        view = press(port, session, view, "Remove from History")
        assert "Search Genius" in said(view)
        port.dispose(session)


def test_genius_words_and_failures(data):
    with extension("genius-lyrics", data, genius) as (port, _, down):
        session, view = port.open("lyric-search", arguments={"query": "some words"})
        assert len(items(view)[0]["subtitle"]) <= 61, "Only a few matched words may be shown"
        failures_recover(port, session, down, "сбой", "Группа крови")
        port.search(session, LONG)
        down[:] = [(403, "no")]
        session, view = port.open("index", arguments={"query": "other"})
        assert "HTTP 403" in said(view)


# ---- Odesli ----

SPOTIFY = "https://open.spotify.com/track/0Jcij1eWd5bDMU5iPbxe2i?si=me"


def test_odesli_converts_and_keeps_history(data):
    clip = {"host_selection_read": "", "host_clipboard_read": f"Послушай {SPOTIFY}"}
    with extension("odesli", data, extra=clip) as (port, seen, _):
        _, reply = port.open("index", arguments={"url": ""})
        assert "Spotify song" in reply["message"], reply
        assert port.calls[-1][1]["text"] == "https://song.link/s/0Jcij1eWd5bDMU5iPbxe2i"
        port.effects["host.selection.read"] = "https://artist.bandcamp.com/album/x"
        port.open("index")
        assert port.calls[-1][1]["text"] == "https://song.link/https://artist.bandcamp.com/album/x"
        port.open("index", arguments={"url": "https://example.com/я"}, error="does not know that website")
        port.effects["host.selection.read"] = RuntimeError("no access")
        port.effects["host.clipboard.read"] = "🎵"
        port.open("index", error="No link found")

        session, view = port.open("history")
        assert titles(view) == ["Bandcamp album", "Spotify song"]
        view = press(port, session, view, "Add to Favorites", items(view)[1])
        view = choose(port, session, view, "favorites")
        assert titles(view) == ["Spotify song"]
        press(port, session, view, "Copy Original Link")
        assert port.calls[-1][1]["text"] == SPOTIFY
        press(port, session, view, "Open in Browser")
        assert port.calls[-1][1]["target"].startswith("https://song.link/s/")
        view = press(port, session, view, "Delete")
        assert "No favorites yet" in said(view)
        view = choose(port, session, view, "all")
        view = press(port, session, view, "Clear All History")
        assert "No history yet" in said(view) and not seen


# ---- setlist.fm ----

def setlist(host, path, query, headers):
    assert host == "api.setlist.fm" and headers["x-api-key"] in ("good", "bad"), headers
    if headers["x-api-key"] == "bad":
        return 403, {"message": "Forbidden"}
    page = int(query["p"])
    if path == "/rest/1.0/search/artists":
        if query["artistName"] == "nobody":
            return 404, {"code": 404}
        return 200, {"total": 1, "itemsPerPage": 30, "artist": [
            {"mbid": "a-1", "name": "Björk", "disambiguation": "Icelandic singer", "url": "https://www.setlist.fm/b"}]}
    assert path == "/rest/1.0/search/setlists" and query["artistMbid"] == "a-1"
    city = query.get("cityName", "Rome" if page == 1 else "Oslo")
    songs = {"set": [{"song": [{"name": "Jóga"}, {"name": "Army of Me", "cover": {"name": "Other"}}]}, {"encore": 1, "song": [{"name": "Hyperballad"}]}]}
    return 200, {"total": 4, "itemsPerPage": 2, "setlist": [
        {"id": f"s{page}", "eventDate": "23-08-2019", "url": "https://www.setlist.fm/s", "artist": {"name": "Björk"}, "sets": songs,
         "venue": {"name": "Hall", "city": {"name": city, "country": {"code": "IT"}}}},
        {"id": f"empty{page}", "eventDate": "01-01-2019", "sets": {"set": []}}]}


def test_setlist_fm(data):
    with extension("setlist-fm", data, setlist) as (port, seen, down):
        session, view = port.open("search-by-artist")
        assert "API key" in said(view)
        press(port, session, view, "Open Settings")
        assert port.calls[-1] == ("host.settings.open", {"section": "extensions"}) and not seen
        session, _ = port.open("search-by-artist", preferences={"apiKey": "bad"})
        view = port.search(session, "x")
        assert "rejected the API key" in said(view) and action(view, "Open Settings")

        session, _ = port.open("search-by-artist", preferences={"apiKey": "good"})
        assert "No artists found" in said(port.search(session, "nobody"))
        failures = [((500, "x"), "HTTP 500"), ((429, "x"), "rate limiting"), ((200, "{"), "invalid JSON")]
        for number, (reply, reason) in enumerate(failures):
            down[:] = [reply]
            view = port.search(session, f"bjork {number}")
            assert reason in said(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Björk"]
        view = press(port, session, view, "View Setlists")
        assert titles(view) == ["🇮🇹 Rome / Hall"] and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert titles(view) == ["🇮🇹 Rome / Hall", "🇮🇹 Oslo / Hall"] and not view["root"]["props"]["pagination"]["hasMore"]
        assert titles(port.search(session, "oslo")) == ["🇮🇹 Oslo / Hall"]
        view = choose(port, session, port.search(session, ""), "city")
        view = port.search(session, "São Paulo")
        assert titles(view) == ["🇮🇹 São Paulo / Hall"]
        assert "four digits" in said(choose(port, session, view, "year"))
        view = port.search(session, "2019")
        assert "year=2019" in seen[-1][3]
        view = press(port, session, view, "View Setlist")
        assert titles(view) == ["1. Jóga", "2. Army of Me", "1. Hyperballad"]
        press(port, session, view, "Search on Spotify", items(view)[1])
        assert port.calls[-1][1]["target"] == "https://open.spotify.com/search/Other%20Army%20of%20Me"
        press(port, session, view, "Copy Setlist")
        assert "Encore\nHyperballad" in port.calls[-1][1]["text"]
        assert "good" not in json.dumps(view), "The key must not be in a view"


# ---- Letterboxd ----

FILM_PAGE = """<script type="application/ld+json">
/* <![CDATA[ */
{"@type":"Movie","name":"Чужой","image":"https://a.ltrbxd.com/p.jpg","director":[{"name":"Ridley Scott","sameAs":"https://letterboxd.com/director/ridley-scott/"}],
"description":"A crew *wakes*.","aggregateRating":{"ratingValue":4.24,"ratingCount":2122287},"genre":["Horror"],"dateCreated":"1979-05-25","inLanguage":"English"}
/* ]]> */
</script><h4 class="tagline">In space.</h4><a href="https://www.themoviedb.org/movie/348/">TMDB</a>
<article class="production-viewing -viewing"><a href="/ann/film/alien/" class="context"><strong class="displayname">Ann</strong></a>
<div class="js-review-body"><p>Leave the <i>cat</i> at home</p></div></article>
<article class="production-viewing -viewing"><strong class="displayname">Bob</strong><div class="contains-spoilers"></div>
<div class="js-review-body"><p>SECRET ENDING</p></div></article>"""


def letterboxd(host, path, query, _headers):
    if host == "letterboxd.com":
        assert path == "/film/alien/", path
        return 200, FILM_PAGE
    assert host == "api.letterboxd.com" and path == "/api/v0/search"
    second = query.get("cursor") == "Dw=="
    slug, name = ("aliens", "Aliens") if second else ("alien", "Alien")
    film = {"id": "x", "name": name, "link": f"https://letterboxd.com/film/{slug}/", "releaseYear": 1979, "runTime": 117, "rating": 4.24,
            "top250Position": 77, "directors": [{"name": "Ridley Scott"}], "poster": {"sizes": [{"width": 300, "url": "https://a.ltrbxd.com/p.jpg"}]},
            "links": [{"type": "imdb", "url": "http://www.imdb.com/title/tt0078748/maindetails"}]}
    if query["input"] == "nothing":
        return 200, {"items": []}
    return 200, {"items": [{"type": "FilmSearchItem", "film": film}, {"type": "Other"}], **({} if second else {"next": "cursor=Dw%3D%3D"})}


def test_letterboxd(data):
    with extension("letterboxd", data, letterboxd) as (port, _, down):
        session, view = port.open("search-movies-page")
        assert "Search for a film" in said(view)
        failures_recover(port, session, down, "чужой", "Alien")
        assert "No films found" in said(port.search(session, "nothing"))
        port.search(session, LONG)
        session, view = port.open("search-movies-page", arguments={"title": "alien"})
        assert titles(view) == ["Alien"] and {"text": "Top 250: #77"} in items(view)[0]["accessories"]
        press(port, session, view, "Copy Markdown Link")
        assert port.calls[-1][1]["text"] == "[Alien (1979)](https://letterboxd.com/film/alien/)"
        press(port, session, view, "Open in IMDb")
        assert port.calls[-1][1]["target"].startswith("http://www.imdb.com/")
        down[:] = [(500, "x")]
        view = more(port, session)
        assert titles(view) == ["Alien"] and "Could not load more" in view["effects"][0]["title"]
        view = press(port, session, view, "Show Details")
        assert "Could not load the film" in said(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        text = markdown(view)
        assert "2.1M ratings" in text and "Leave the cat at home" in text and "SECRET" not in text, text
        press(port, session, view, "Open in TMDB")
        assert port.calls[-1][1]["target"] == "https://www.themoviedb.org/movie/348/"
        assert titles(back(port, session, view)) == ["Alien"]
        view = more(port, session)
        assert titles(view) == ["Alien", "Aliens"] and not view["root"]["props"]["pagination"]["hasMore"]
        session, view = port.open("search-movies-page")
        assert titles(view) == ["alien"]
        assert titles(press(port, session, view, "Search Again")) == ["Alien"]
        session, view = port.open("search-movies-page")
        assert "Search for a film" in said(press(port, session, view, "Clear Recent Searches"))


# ---- Series Rating Graphs ----

JPEG = b"\xff\xd8\xff\xe0" + b"0" * 64


def series(host, path, query, headers):
    show = {"id": "tt0386676", "type": "tvSeries", "primaryTitle": "The Office: US", "startYear": 2005, "endYear": 2013,
            "rating": {"aggregateRating": 9, "voteCount": 700000}, "primaryImage": {"url": "https://m.media-amazon.com/p.jpg"}}
    if host == "m.media-amazon.com":
        return 200, JPEG
    if host == "api.themoviedb.org":
        assert path == "/3/find/tt0386676" and query["external_source"] == "imdb_id"
        return (200, {"tv_results": [{"id": 2316}]}) if headers["authorization"] == "Bearer good" else (401, {})
    assert host in ("api.tiffara.com", "nas.local"), host
    if path == "/search/titles":
        found = [show, {"id": "tt1", "type": "movie", "primaryTitle": "Film"}, {"id": "../x", "type": "tvSeries", "primaryTitle": "Bad"}]
        return 200, {"titles": [] if query["query"] == "nothing" else found}
    if path == "/titles/tt0386676":
        return 200, {**show, "plot": "An office [comedy]", "genres": ["Comedy"]}
    assert path == "/titles/tt0386676/episodes" and query["pageSize"] == "50"
    if query.get("pageToken") == "b=2":
        many = [{"season": str(n), "episodeNumber": 1, "rating": {"aggregateRating": 5.5}} for n in range(2, 13)]
        return 200, {"episodes": many}
    return 200, {"episodes": [{"season": "1", "episodeNumber": 1, "rating": {"aggregateRating": 9.4}}, {"season": "1", "episodeNumber": 2}],
                 "nextPageToken": "b=2"}


def test_series_rating_graphs(data):
    downloads = data / "Мои загрузки"
    extra = {"host_shell_reveal": True, "host_clipboard_writeFiles": True}
    with extension("series-rating-graphs", data / "store", series, extra) as (port, _, down):
        settings = {"downloadPath": str(downloads)}
        session, view = port.open("search-shows", preferences=settings)
        assert "Search TV shows" in said(view)
        failures_recover(port, session, down, "офис", "The Office")
        assert "No TV shows found" in said(port.search(session, "nothing"))
        view = port.search(session, "office")
        assert titles(view, "Grid.Item") == ["The Office: US"]
        assert choose(port, session, view, "8")["root"]["props"]["columns"] == 8
        view = press(port, session, port.search(session, "office"), "Show as List")
        assert facts(view)["Rating"] == "9.0 (700,000 votes)"

        page = press(port, session, view, "Show Details")
        assert "An office \\[comedy\\]" in markdown(page) and "| 1 | 🔵 9.4 | 🔴 5.5 |" in markdown(page), markdown(page)
        assert "Part 1 of 2" in markdown(page) and facts(page)["Episodes"] == "13"
        page = press(port, session, page, "Next Part")
        assert "S12" in markdown(page) and "Part 2 of 2" in markdown(page)

        press(port, session, page, "Copy Poster")
        copied = Path(port.calls[-1][1]["paths"][0])
        assert port.calls[-1][0] == "host.clipboard.writeFiles" and copied.read_bytes() == JPEG
        for expected in ("The Office US poster.jpg", "The Office US poster (2).jpg"):
            press(port, session, page, "Download Poster")
            assert (downloads / expected).read_bytes() == JPEG
            assert port.calls[-1][0] == "host.shell.reveal"
        down[:] = [(200, "<html>")]
        port.act(session, action(page, "Download Poster"), error="did not return an image")
        down.clear()

        press(port, session, page, "Open IMDb Page")
        assert port.calls[-1][1]["target"] == "https://www.imdb.com/title/tt0386676/"
        view = press(port, session, page, "Open TMDB Page")
        assert "TMDB access token" in said(view) and action(view, "Open Settings")

        settings |= {"tmdbAccessToken": "good", "apiBaseUrl": "http://nas.local/"}
        session, view = port.open("search-shows", preferences=settings)
        view = port.search(session, "office")
        assert view["root"]["type"] == "List", "The layout is remembered"
        press(port, session, view, "Open SeriesGraph Page")
        assert port.calls[-1][1]["target"] == "https://seriesgraph.com/show/2316"
        assert "good" not in json.dumps(view)


def test_series_rating_graphs_bad_token_and_missing_ratings(data):
    broken = [False]

    def routes(host, path, query, headers):
        return (500, "x") if broken[0] and path.endswith("/episodes") else series(host, path, query, headers)

    with extension("series-rating-graphs", data, routes) as (port, _, _down):
        session, _ = port.open("search-shows", preferences={"tmdbAccessToken": "bad", "viewMode": "list", "preferredWebsite": "tmdb"})
        view = port.search(session, "office")
        port.act(session, action(view, "Open TMDB Page"), error="rejected the access token")
        broken[0] = True
        page = press(port, session, view, "Show Details")
        assert "Could not load the ratings" in markdown(page)
        broken[0] = False
        assert "9.4" in markdown(press(port, session, page, "Refresh"))


# ---- Binge Clock ----

def test_binge_clock(data):
    def routes(host, path, _query, _headers):
        assert host == "www.bingeclock.com" and path.startswith("/api/search_new/")
        return 200, {"results": [] if path.endswith("nothing") else [
            {"media_type": "show", "title": "Lost", "urlname": "lost", "how_long_day": 3, "how_long_hour": 16, "how_long_minute": 5,
             "from_year": 2004, "to_year": 2010, "episodes": 121, "haspic": "y", "pic_name": "lost"},
            {"media_type": "film", "title": "Потерянный", "urlname": "lost film", "how_long_hour": 2, "year": 1999}]}

    with extension("binge-clock", data, routes) as (port, seen, down):
        session, view = port.open("calculate-time")
        assert "at least two characters" in said(port.search(session, "я")) and not seen
        down[:] = [(401, {"detail": "Members only."})]
        view = port.search(session, "lost")
        assert "signed-in members" in said(view)
        press(port, session, view, "Open in Browser")
        assert port.calls[-1][1]["target"] == "https://www.bingeclock.com/"
        failures_recover(port, session, down, "lost", "Потерянный")
        assert "No results" in said(port.search(session, "nothing"))
        view = port.search(session, "lost")
        assert titles(view) == ["Lost", "Потерянный"] and facts(view)["In minutes"] in ("5,285", "120")
        press(port, session, view, "Copy Watch Time")
        assert port.calls[-1][1]["text"] == "Lost: 3 days, 16 hours, 5 minutes"
        press(port, session, view, "Open in Browser", items(view)[1])
        assert port.calls[-1][1]["target"] == "https://www.bingeclock.com/film/title/lost%20film/"
        view = press(port, session, view, "Hide Details")
        assert items(view)[0]["subtitle"] == "3d 16h 5m"
        view = press(port, session, view, "Show as Grid")
        view = choose(port, session, view, "film")
        assert titles(view, "Grid.Item") == ["Потерянный"]
        session, _ = port.open("calculate-time")
        assert titles(port.search(session, "lost"), "Grid.Item") == ["Потерянный"], "Choices are remembered"


# ---- Discogs ----

def discogs(host, path, query, headers):
    assert host == "api.discogs.com" and "token" not in query
    if headers.get("authorization") != "Discogs token=good":
        return 401, {"message": "x"}
    if path == "/releases/249504":
        return 200, {"title": "Never Gonna", "artists": [{"name": "Рик"}], "year": 1987, "labels": [{"name": "RCA", "catno": "PB 41447"}],
                     "identifiers": [{"type": "Barcode", "value": "5 012394 144777"}], "tracklist": [{"position": "A", "title": "Song", "duration": "3:32"}]}
    assert path == "/database/search" and query["per_page"] == "50"
    if "nothing" in query.values():
        return 200, {"results": [], "pagination": {"pages": 1}}
    number = 249504 if query["page"] == "1" else 2
    return 200, {"pagination": {"pages": 2}, "results": [
        {"id": number, "type": "release", "title": f"Рик - Song {number}", "year": "1987", "catno": "PB 41447", "format": ["Vinyl", '7"'],
         "country": "UK", "uri": f"/release/{number}-x", "thumb": "https://i.discogs.com/x.jpg", "user_data": {"in_collection": True}}]}


def test_discogs_searches_and_details(data):
    with extension("discogs", data, discogs) as (port, seen, down):
        for command, expected in [("index", {"q": "x 1", "format": "Vinyl"}), ("search-text", {"q": "x 1", "type": "release"}),
                                  ("search-catno", {"catno": "x 1", "type": "release"}), ("search-barcode", {"barcode": "x 1", "type": "release"})]:
            session, view = port.open(command)
            assert "Discogs token" in said(view) and action(view, "Open Settings")
            session, view = port.open(command, preferences={"token": "good"})
            view = port.search(session, "x 1")
            asked = {k: v[0] for k, v in parse_qs(seen[-1][3]).items()}
            assert expected.items() <= asked.items(), asked
            assert titles(view) == ["Рик - Song 249504"] and items(view)[0]["accessories"] == [{"text": "In collection"}]
        assert titles(more(port, session)) == ["Рик - Song 249504", "Рик - Song 2"]
        view = port.search(session, "x 1")
        press(port, session, view, "Copy Release ID")
        assert port.calls[-1][1]["text"] == "249504"
        press(port, session, view, "Open in Browser")
        assert port.calls[-1][1]["target"] == "https://www.discogs.com/release/249504-x"
        page = press(port, session, view, "Show Details")
        assert "Barcodes" in titles(page) and "Song" in " ".join(titles(page))
        press(port, session, page, "Copy Barcodes")
        assert port.calls[-1][1]["text"] == "5012394144777"
        assert titles(back(port, session, page)) == ["Рик - Song 249504"]
        failures_recover(port, session, down, "сбой", "Рик")
        assert "No releases found" in said(port.search(session, "nothing"))
        session, _ = port.open("index", preferences={"token": "wrong-token"})
        view = port.search(session, "x 1")
        assert "rejected the personal access token" in said(view) and "wrong-token" not in json.dumps(view)


def test_discogs_current_track(data):
    """Never talks to a real player: on a Mac a fake osascript answers."""
    if sys.platform != "darwin":
        with extension("discogs", data) as (port, _, _down):
            port.open("search-current-track", error="Apple Music on a Mac")
            assert not port.calls
        return
    tools = FakeTools(data / "bin", osascript="")
    for body, error in [("print('Кино\\nGroup & Blood')", None), ("print()", "Nothing is playing"), ("sys.exit(1)", "Automation")]:
        tools.put("osascript", body)
        with extension("discogs", data / "store", env=tools.env) as (port, _, _down):
            port.open("search-current-track", error=error)
            opened = [call[1]["target"] for call in port.calls]
            assert [unquote(link) for link in opened] == ([] if error else ["https://www.discogs.com/search/?q=Кино Group Blood"])


# ---- Spanish TV Guide ----

def test_spanish_tv_guide(data):
    now = datetime.now(timezone.utc)

    def at(hours, name):
        return {"name": name, "url": f"https://www.example.es/{hours}", "startTime": (now + timedelta(hours=hours)).isoformat()}

    def routes(host, path, query, _headers):
        assert host == "spanish-tv-guide-api.vercel.app"
        if path == "/api/guide/program":
            assert query["url"] == "https://www.example.es/-1"
            return 200, {"imageUrl": "https://www.example.es/a.jpg", "headline": "x", "description": "Las *noticias*"}
        assert path == "/api/guide/channels"
        shows = [at(-4, "Antiguo"), at(-3, "Mañana"), at(-2, "Cocina"), at(-1, "Telediario"), at(1, "Película")]
        many = [{"name": f"Canal {n}", "icon": "", "schedule": []} for n in range(80)]
        return 200, [{"name": "La 1", "icon": "https://www.example.es/i.png", "url": "", "schedule": shows}, *many]

    with extension("spanish-tv-guide", data, routes) as (port, seen, down):
        down[:] = [(500, "x")]
        session, view = port.open("index")
        assert "HTTP 500" in said(view)
        down[:] = [(200, {"error": 1})]
        view = press(port, session, view, "Refresh")
        assert "cannot be read" in said(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        assert len(items(view)) == 60 and items(view)[0]["subtitle"] == "Telediario"
        shown = [n["title"] for n in items(view, "List.Item.Detail.Metadata.Label")]
        assert shown == ["Mañana", "Cocina", "Telediario", "Película"]
        assert len(items(more(port, session))) == 81
        assert titles(port.search(session, "telediario")) == ["La 1"]
        assert "No channels found" in said(port.search(session, "🎬"))
        view = press(port, session, port.search(session, "la 1"), "Show Schedule")
        live = next(i for i in items(view) if "Telediario" in i["title"])
        assert live["accessories"] == [{"text": "On now"}]
        page = press(port, session, view, "Show Programme", live)
        assert "Las \\*noticias\\*" in markdown(page) and facts(page)["Channel"] == "La 1"
        press(port, session, page, "Open in Browser")
        assert port.calls[-1][1]["target"] == "https://www.example.es/-1"
        assert len(items(back(port, session, page))) == 4 and len(seen) == 4


# ---- Metacritic ----

def test_metacritic(data):
    def routes(host, path, query, _headers):
        assert host == "backend.metacritic.com" and path.startswith("/finder/metacritic/search/") and path.endswith("/web")
        if "nothing" in path:
            return 200, {"data": {"items": [], "totalResults": 0}}
        second = query["offset"] == "32"
        return 200, {"data": {"totalResults": 40, "items": [
            {"type": "game-title", "title": "Zelda 2" if second else "Зельда", "slug": "zelda", "criticScoreSummary": {"score": 96, "url": "/game/zelda/critic-reviews/"},
             "releaseDate": "2017-03-03", "genres": [{"name": "RPG"}], "platforms": [{"name": "Switch"}], "description": "A [game]", "mustPlay": True},
            {"type": "person", "title": "Someone"}]}}

    with extension("metacritic", data, routes) as (port, _, down):
        session, view = port.open("search-metacritic")
        assert "Search Metacritic" in said(view)
        failures_recover(port, session, down, "зельда/?#", "Зельда")
        assert "Nothing found" in said(port.search(session, "nothing"))
        view = port.search(session, "zelda")
        assert titles(view, "Grid.Item") == ["Зельда"] and items(view, "Grid.Item")[0]["subtitle"] == "🟢 96 · Game · 2017"
        press(port, session, view, "Copy Title and Score")
        assert port.calls[-1][1]["text"] == "Зельда (96)"
        press(port, session, view, "Open on Metacritic")
        assert port.calls[-1][1]["target"] == "https://www.metacritic.com/game/zelda/critic-reviews/"
        view = more(port, session)
        assert titles(view, "Grid.Item") == ["Зельда", "Zelda 2"] and not view["root"]["props"]["pagination"]["hasMore"]
        view = choose(port, session, view, "6")
        assert view["root"]["props"]["columns"] == 6
        page = press(port, session, view, "Show Details")
        assert "Must-play" in markdown(page) and "A \\[game\\]" in markdown(page) and facts(page)["Platforms"] == "Switch"
        assert len(titles(back(port, session, page), "Grid.Item")) == 2


# ---- NeoDB ----

def neodb(host, path, query, headers):
    assert host == "neodb.social", host
    if path.startswith("/api/me/"):
        if headers["authorization"] != "Bearer good":
            return 401, {"message": "Unauthorized"}
        if path == "/api/me/review/":
            return 200, {"pages": 1, "data": [{"url": "/review/1", "visibility": 0, "created_time": "2026-01-02T10:00:00Z", "title": "Отзыв",
                                               "item": {"display_title": "Dune"}}]}
        assert path == "/api/me/collection/"
        return 200, {"pages": 2, "data": [{"url": f"https://neodb.social/collection/{query['page']}", "visibility": 2, "title": f"List {query['page']}",
                                           "brief": "b", "created_time": "2026-01-02T10:00:00Z", "cover": "/m/c.jpg"}]}
    if path == "/api/book/1":
        return 200, {"author": ["Herbert"], "pages": 632, "description": "A *desert*", "language": ["en"]}
    assert path == "/api/catalog/search"
    if query["query"] == "nothing":
        return 200, {"data": [], "pages": 0, "count": 0}
    item = {"category": "book", "url": "/book/1", "api_url": "/api/book/1", "display_title": f"Dune {query['page']}", "rating": 8.5, "rating_count": 1650,
            "localized_title": [{"lang": "zh-cn", "text": "沙丘"}], "cover_image_url": "https://neodb.social/m/x.jpg"}
    return 200, {"pages": 2, "data": [item, {"category": "unknown"}, {**item, "category": "movie", "api_url": "https://evil.example/x"}]}


def test_neodb_search(data):
    with extension("neodb", data, neodb) as (port, seen, down):
        session, view = port.open("search")
        failures_recover(port, session, down, "дюна", "Dune")
        assert "Nothing found" in said(port.search(session, "nothing"))
        view = port.search(session, "dune")
        assert titles(view, "Grid.Section") == ["Books", "Movies", "Other"]
        assert titles(more(port, session), "Grid.Item") == ["Dune 1", "Dune 2"] * 2 + ["Untitled"] * 2
        view = port.search(session, "dune")
        page = press(port, session, view, "Show Details", items(view, "Grid.Item")[0])
        assert "A \\*desert\\*" in markdown(page) and facts(page)["Author"] == "Herbert"
        press(port, session, page, "Open in NeoDB")
        assert port.calls[-1][1]["target"] == "https://neodb.social/book/1"
        view, count = back(port, session, page), len(seen)
        page = press(port, session, view, "Show Details", items(view, "Grid.Item")[1])
        assert "no details" in said(page) and len(seen) == count, "Only NeoDB is asked for details"
        session, _ = port.open("search", preferences={"lang": "zh-cn"})
        assert titles(port.search(session, "dune"), "Grid.Item") == ["沙丘", "沙丘", "Untitled"]


def test_neodb_account(data):
    with extension("neodb", data, neodb) as (port, seen, down):
        session, view = port.open("account")
        assert "NeoDB token" in said(view) and action(view, "Open Settings") and not seen
        session, view = port.open("account", preferences={"token": "secret-bad"})
        assert "rejected the access token" in said(view) and "secret-bad" not in json.dumps(view)
        down[:] = [(503, "x")]
        session, view = port.open("account", preferences={"token": "good"})
        assert "HTTP 503" in said(view)
        down.clear()
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["List 1"] and items(view)[0]["accessories"][0] == {"text": "Mentioned only"}
        view = more(port, session)
        assert titles(view) == ["List 1", "List 2"]
        view = choose(port, session, view, "review")
        assert titles(view) == ["Dune"] and items(view)[0]["subtitle"] == "Отзыв"
        press(port, session, view, "Copy Link")
        assert port.calls[-1][1]["text"] == "https://neodb.social/review/1"


if __name__ == "__main__":
    run(globals())
