"""Protocol tests for the media-03 lane. Run through tools/verify.py.

Every request goes to a local server, and every link, copy, question, sound and menu to this file.
The home folder, zoxide and the macOS programs are stand-ins in the folder of the test.
"""
import base64
from contextlib import contextmanager
import json
import os
from pathlib import Path
import shutil
import sys
import time
from urllib.parse import parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, check_view, items, mac_only, nodes, run, titles, web  # noqa: E402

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
        if answer is None:
            answer = next((a for k, a in self.table.items() if k.endswith("*") and key.startswith(k[:-1])), None)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, key):
        """The calls to exactly this place, or below it with a "*"."""
        return [c for c in self.calls if c[0] == key or key.endswith("*") and c[0].startswith(key[:-1])]


@contextmanager
def drive(data, slug, site=None, secrets=(), effects=None, env=None, features=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may be
    in a view, a host call other than a copy, or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.selection.read": [],
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    env = {"TEZBAR_W17_HOME": str(data / "home"), **(env or {})}
    with web(site or Site({})) as (origin, _):
        port = Recorder(BINS, LANE, slug, data / "store", host, origin, env)
        if features is not None:
            port.features = features
        with port:
            port.say, replies, inner = say, [], port.request

            def request(method, **params):
                reply = inner(method, **params)
                replies.append(port.last)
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
    return port.act(session, action(view, title, row and item(view, row, kind)), **values)


def fails(port, session, view, title, words, row=None, kind="List.Item", /, **values):
    """Presses an action that must fail with `words`, and gives the view that came with the notice."""
    press(port, session, view, title, row, kind, error=words, **values)
    return check_view(port.last) if port.last.get("mode") == "view" else view


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def facts(view, row):
    root = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)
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


def fields(view):
    """What the fields of a form start with."""
    return {n["props"]["id"]: n["props"].get("defaultValue") for n in nodes(view["root"]) if n["props"].get("id")}


def offers(view):
    return [a["title"] for a in view["actions"]]


def notes(view, row, kind="List.Item"):
    return [a["text"] for a in item(view, row, kind)["accessories"]]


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


def survives(port, site, start, denied=(401, "", "did not accept")):
    """`start()` opens a view while the service is broken. Then it is broken in other ways, and at
    last it works. Each time "Refresh" asks again."""
    session = view = None
    broken = [(503, "<h1>down</h1>", "HTTP 503"), (200, "no data", "could not be read"), (200, 7, "could not be read"),
              (404, "", "HTTP 404"), denied]
    for status, body, words in broken:
        site.down = (status, body)
        if session is None:
            session, view = start()
        else:
            view = press(port, session, view, "Refresh")
        assert words.lower() in says(view).lower() and not titles(view) and not titles(view, "Grid.Item"), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = (429, "", {"Retry-After": "60"})
    view = press(port, session, view, "Refresh")
    assert "limits" in says(view).lower(), says(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def ago(days):
    return time.strftime("%Y-%m-%dT%H:%M:%S+0000", time.gmtime(time.time() - days * 86400))


# --- Re-mind ----------------------------------------------------------------------------------

def links():
    return Site({"GET re-mind.danilocampos.cc/api/remindapi": {"bookmarks": [
        {"id": "1", "title": "Шрифты 🎨", "category": "Fonts", "url": "https://fonts.example/a", "imageurl": "https://img.example/a.png"},
        {"id": "2", "title": "Apple tree", "category": "Color", "url": "https://color.example/"},
        {"id": 3, "title": "Bad", "category": "Color", "url": "javascript:alert(1)"},
        {"id": 4, "title": "z" * 5000, "category": "Fonts", "url": "https://long.example/"}]}})


def test_re_mind_links_can_be_filtered_opened_and_copied(data):
    with drive(data, "re-mind", links()) as port:
        session, view = port.open("view-re-mind")
        assert titles(view, "Grid.Item") == ["Apple tree", "z" * 300, "Шрифты 🎨"]
        press(port, session, view, "Open in Browser", "Шрифты 🎨", "Grid.Item")
        assert opened(port) == ["https://fonts.example/a"]
        assert "Copied" in notice(press(port, session, view, "Copy URL", "Apple tree", "Grid.Item"))
        assert copied(port) == "https://color.example/"
        view = choose(port, session, view, "Color")
        assert titles(view, "Grid.Item") == ["Apple tree"]
        assert len(titles(choose(port, session, view, ""), "Grid.Item")) == 3


def test_re_mind_recovers(data):
    site = links()
    with drive(data, "re-mind", site) as port:
        session, view = survives(port, site, lambda: port.open("view-re-mind"), (401, "", "refused"))
        assert len(titles(view, "Grid.Item")) == 3
        site.table["GET re-mind.danilocampos.cc/api/remindapi"] = {"bookmarks": []}
        assert "No Links" in says(press(port, session, view, "Refresh"))


# --- Freesound --------------------------------------------------------------------------------

SOUND = {"id": 7, "name": "Дождь 🌧", "username": "rain maker", "url": "https://freesound.org/people/x/sounds/7/", "description": "Rain *outside*\nsecond line",
         "license": "https://creativecommons.org/publicdomain/zero/1.0/", "num_downloads": 419817, "type": "wav", "avg_rating": 4.5, "num_ratings": 12, "duration": 61.5,
         "previews": {"preview-hq-mp3": "https://cdn.freesound.org/previews/7-hq.mp3"}, "images": {"waveform_l": "https://cdn.freesound.org/w.png"},
         "bitrate": 1411, "bitdepth": 16, "samplerate": 44100, "channels": 2, "tags": ["rain", "дом"]}
API = "GET freesound.org/apiv2"


def sounds():
    def search(query, _, headers):
        assert headers["authorization"] == f"Token {KEY}", headers
        if query["query"] == "нет":
            return {"results": [], "next": None}
        if query["page"] == "1":
            return {"results": [SOUND, {"id": 8, "name": "short", "duration": 0.2, "previews": {"preview-hq-mp3": "https://cdn.freesound.org/previews/8-hq.mp3"}}, None], "next": "https://freesound.org/x"}
        return {"results": [{"id": 9, "name": "third", "previews": {"preview-hq-mp3": "https://cdn.freesound.org/previews/9-hq.mp3"}}], "next": None}
    person = {"username": "rain maker", "url": "https://freesound.org/people/x/", "about": "<p>Hi &amp; <a href=\"https://a.example/\">me</a><script>x", "date_joined": "2020-02-03T00:00:00", "num_sounds": 1200}
    return Site({f"{API}/search/": search, f"{API}/users/rain maker/": person, "GET cdn.freesound.org/previews/7-hq.mp3": b"ID3 sound 7",
                 "GET cdn.freesound.org/previews/8-hq.mp3": b"ID3 sound 8", "GET cdn.freesound.org/previews/9-hq.mp3": "<html>"})


def player(heard):
    def play(params):
        heard.append(Path(params["path"]).read_bytes())
        return {"status": "accepted"}
    return {"host.audio.play": play, "host.audio.stop": True}


def test_freesound_sounds_are_found_and_described(data):
    site = sounds()
    with drive(data, "freesound", site, [KEY]) as port:
        session, view = port.open("search-sound", preferences={"apiKey": KEY})
        assert "Search Sounds" in says(view) and not site.calls
        view = port.search(session, "дождь & rain")
        assert site.calls[0][1]["query"] == "дождь & rain" and titles(view) == ["Дождь 🌧", "short"]
        assert item(view, "Дождь 🌧")["subtitle"] == "(61.5s) Rain *outside*" and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert titles(view) == ["Дождь 🌧", "short", "third"] and not view["root"]["props"]["pagination"]["hasMore"]
        view = press(port, session, view, "Toggle Details", "Дождь 🌧")
        known = facts(view, "Дождь 🌧")
        assert (known["Rating"], known["Channels"], known["Samplerate"], known["Downloads"]) == ("4.5 (12)", "Stereo", "44.1 kHz", "419,817"), known
        assert "w.png" in about(view, "Дождь 🌧")
        press(port, session, view, "Open in Browser", "Дождь 🌧")
        view = press(port, session, view, "User Details", "Дождь 🌧")
        assert "Hi & [me](https://a.example/)" in says(view) and "script" not in says(view)
        press(port, session, view, "Open Profile in Browser")
        assert opened(port) == ["https://freesound.org/people/x/sounds/7/", "https://freesound.org/people/x/"]
        assert len(titles(back(port, session, view))) == 3
        assert "No Sounds Found" in says(port.search(session, "нет"))


def test_freesound_previews_play_and_stop(data):
    site, heard = sounds(), []
    with drive(data, "freesound", site, [KEY], player(heard)) as port:
        session, _ = port.open("search-sound", preferences={"apiKey": KEY})
        port.search(session, "rain")
        view = more(port, session)
        view = press(port, session, view, "Play Preview (HQ)", "Дождь 🌧")
        assert heard == [b"ID3 sound 7"] and notes(view, "Дождь 🌧") == ["Playing"]
        view = press(port, session, view, "Stop", "Дождь 🌧")
        assert len(used(port, "host.audio.stop")) == 1 and "Stop" not in offers(view)
        view = press(port, session, view, "Play Preview (HQ)", "Дождь 🌧")
        assert len(heard) == 2 and len(site.sent("GET cdn.freesound.org/previews/7-hq.mp3")) == 1
        # A short sound ends by itself.
        view = press(port, session, view, "Play Preview (HQ)", "short")
        assert notes(view, "short") == ["Playing"]
        view = until("the end of the sound", lambda: (lambda v: v if v.get("root") else None)(port.refresh(session)))
        assert "Stop" not in offers(view)
        fails(port, session, view, "Play Preview (HQ)", "No Preview", "third")
        assert len(heard) == 3
        assert [f.name for f in (data / "store").rglob("sound-*")] == []


def test_freesound_says_when_the_app_cannot_play(data):
    with drive(data, "freesound", sounds(), [KEY], features=[]) as port:
        session, _ = port.open("search-sound", preferences={"apiKey": KEY})
        fails(port, session, port.search(session, "rain"), "Play Preview (HQ)", "Cannot Play Sounds", "short")


def test_freesound_recovers(data):
    site = sounds()
    with drive(data, "freesound", site, [KEY]) as port:
        def start():
            session, _ = port.open("search-sound", preferences={"apiKey": KEY})
            return session, port.search(session, "rain")
        session, view = survives(port, site, start)
        assert len(titles(view)) == 2
        session, view = port.open("search-sound")
        assert "API Key Needed" in says(view)
        press(port, session, view, "Get an API Key")
        press(port, session, view, "Open Settings")
        assert opened(port) == ["https://freesound.org/apiv2/apply/"] and used(port, "host.settings.open")


# --- Radarr -----------------------------------------------------------------------------------

MAIN = {"primaryInstanceName": "Main", "primaryInstanceUrl": "http://nas.local:7878/", "primaryInstanceApiKey": KEY}
BOTH = {**MAIN, "enableSecondaryInstance": True, "secondaryInstanceName": "Дача", "secondaryInstanceUrl": "https://second.example", "secondaryInstanceApiKey": KEY}
NAS = "nas.local/api/v3"


def day(days):
    return time.strftime("%Y-%m-%dT00:00:00Z", time.gmtime(time.time() + days * 86400))


def film(number, title, **more):
    return {"id": number, "title": title, "sortTitle": title.lower(), "year": 2020, "tmdbId": 100 + number, "imdbId": f"tt{number:07}", "monitored": True, "hasFile": False,
            "images": [{"coverType": "poster", "remoteUrl": f"https://img.example/{number}.jpg"}], **more}


def movies():
    return [film(1, "Дом 🏠", hasFile=True, movieFile={"path": "/films/Дом/film.mkv"}, inCinemas=day(-900)), film(2, "Beta", inCinemas=day(-30)),
            film(3, "Alpha", monitored=False, year=0, imdbId=None), film(4, "Soon", inCinemas=day(-3), digitalRelease=day(20))]


def radarr():
    queue = {"records": [{"id": 31, "title": "Beta.2020.1080p", "status": "downloading", "size": 2048, "sizeleft": 512, "timeleft": "00:10:00", "protocol": "torrent",
                          "downloadClient": "qBit", "movie": movies()[1], "statusMessages": [{"messages": ["Slow *peers*"]}]}, {"id": "x"}]}

    def keyed(answer):
        def check(query, sent, headers):
            assert headers["x-api-key"] == KEY
            return answer(query, sent, headers) if callable(answer) else answer
        return check
    found = {**film(9, "Находка"), "id": 0, "overview": "Long *story* " * 40, "ratings": {"imdb": {"value": 7.25}}, "runtime": 95, "studio": "S"}
    table = {f"GET {NAS}/movie": movies(), f"GET {NAS}/calendar": movies(), f"GET {NAS}/wanted/missing": {"records": movies()[1:]},
             f"GET {NAS}/movie/lookup": [found, movies()[1], {"title": "no id"}], f"GET {NAS}/queue": queue, f"DELETE {NAS}/queue/31": {},
             f"GET {NAS}/qualityprofile": [{"id": 1, "name": "Any"}, {"id": 4, "name": "HD-1080p"}], f"GET {NAS}/rootfolder": [{"path": "/films"}, {"path": "/кино"}],
             f"POST {NAS}/movie": (201, {"id": 9}), f"GET {NAS}/system/status": {"version": "5"}, f"GET {NAS}/health": [{"type": "warning", "message": "Update *now*", "source": "UpdateCheck"}],
             "GET second.example/api/v3/movie": [film(50, "Вторая")]}
    return Site({key: keyed(answer) for key, answer in table.items()})


def tiles(view):
    return titles(view, "Grid.Item")


def test_radarr_library_can_be_filtered_and_opened(data):
    with drive(data, "radarr", radarr(), [KEY]) as port:
        session, view = port.open("movie-library", preferences=MAIN)
        assert tiles(view) == ["Alpha", "Beta", "Soon", "Дом 🏠"]
        assert item(view, "Дом 🏠", "Grid.Item")["subtitle"] == "2020 • 🟢 Available" and item(view, "Alpha", "Grid.Item")["subtitle"] == "🔴 Missing"
        for title in ["Open in Radarr", "Open in IMDb", "Open in TMDB"]:
            press(port, session, view, title, "Дом 🏠", "Grid.Item")
        assert opened(port) == ["http://nas.local:7878/movie/101", "https://imdb.com/title/tt0000001", "https://themoviedb.org/movie/101"]
        press(port, session, view, "Copy File Path", "Дом 🏠", "Grid.Item")
        assert copied(port) == "/films/Дом/film.mkv"
        view = choose(port, session, view, "missing")
        assert tiles(view) == ["Alpha", "Beta", "Soon"]
        assert tiles(port.search(session, "ALP")) == ["Alpha"]
        assert "No Matching Movies" in says(port.search(session, "нет 🎬"))


def test_radarr_long_libraries_come_in_parts(data):
    site = radarr()
    site.table[f"GET {NAS}/movie"] = [film(n, f"Film {n:03}") for n in range(1, 131)]
    with drive(data, "radarr", site) as port:
        session, view = port.open("movie-library", preferences=MAIN)
        assert len(tiles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert len(tiles(view)) == 130 and not view["root"]["props"]["pagination"]["hasMore"]
        site.table[f"GET {NAS}/movie"] = []
        assert "This Radarr library is empty" in says(press(port, session, view, "Refresh"))


def test_radarr_upcoming_missing_and_unmonitored(data):
    site = radarr()
    with drive(data, "radarr", site, [KEY]) as port:
        session, view = port.open("upcoming-releases", preferences=MAIN)
        assert tiles(view) == ["Beta", "Soon", "Alpha"], tiles(view)
        assert "TBA" in item(view, "Alpha", "Grid.Item")["subtitle"]
        assert site.sent(f"GET {NAS}/calendar")[0][1]["unmonitored"] == "true"
        assert tiles(choose(port, session, view, "unmonitored")) == ["Alpha"]
        session, view = port.open("missing-movies", preferences=MAIN)
        assert tiles(view) == ["Soon", "Beta", "Alpha"] and "🔴 Missing" in item(view, "Beta", "Grid.Item")["subtitle"]
        press(port, session, view, "Search for Movie", "Beta", "Grid.Item")
        assert opened(port) == ["http://nas.local:7878/movie/102#search"]
        assert tiles(choose(port, session, view, "not-released")) == ["Alpha"]
        _, view = port.open("unmonitored-movies", preferences=MAIN)
        assert tiles(view) == ["Alpha"]


def test_radarr_a_movie_is_added_once_with_the_chosen_options(data):
    site = radarr()
    with drive(data, "radarr", site, [KEY]) as port:
        session, view = port.open("search-movies", preferences=MAIN, arguments={"query": "Находка"})
        assert site.sent(f"GET {NAS}/movie/lookup")[0][1]["term"] == "Находка"
        assert titles(view) == ["Находка (2020)", "Beta (2020)"] and notes(view, "Beta (2020)") == ["In library"]
        text = next(n["props"]["markdown"] for n in nodes(view["root"]) if n["type"] == "List.Item.Detail").replace("\\", "")
        assert "IMDb: 7.2/10" in text and "95 minutes" in text and "…" in text, text
        press(port, session, view, "Search in TVDB", "Находка (2020)")
        assert opened(port)[-1].startswith("https://www.thetvdb.com/search?query=%D0%9D")
        form = press(port, session, view, "Configure & Add", "Находка (2020)")
        assert fields(form) == {"qualityProfileId": "1", "rootFolderPath": "/films", "monitored": True, "searchOnAdd": True}
        view = press(port, session, form, "Cancel")
        form = press(port, session, view, "Configure & Add", "Находка (2020)")
        chosen = {"qualityProfileId": "4", "rootFolderPath": "/кино", "monitored": True, "searchOnAdd": False}
        good = site.table[f"POST {NAS}/movie"]
        site.table[f"POST {NAS}/movie"] = (400, [{"errorMessage": "This movie has already been added"}])
        form = fails(port, session, form, "Add Movie", "Not Added: This movie has already been added", **chosen)
        assert fields(form) == chosen
        fails(port, session, form, "Add Movie", "Choose a root folder", **{**chosen, "rootFolderPath": "/etc"})
        site.table[f"POST {NAS}/movie"] = good
        library = [*movies(), film(9, "Находка")]
        site.table[f"GET {NAS}/movie"] = library
        view = press(port, session, check_view(port.last), "Add Movie", **chosen)
        assert "Added Находка (2020)" in notice(view) and notes(view, "Находка (2020)") == ["In library"]
        posts = site.sent(f"POST {NAS}/movie")
        assert len(posts) == 2
        body = posts[-1][2]
        assert (body["tmdbId"], body["qualityProfileId"], body["rootFolderPath"], body["monitored"], body["addOptions"]) == (109, 4, "/кино", True, {"searchForMovie": False})
        # The choices are remembered.
        site.table[f"GET {NAS}/movie"] = []
        session, view = port.open("search-movies", preferences=MAIN, arguments={"query": "x"})
        saved = fields(press(port, session, view, "Configure & Add", "Beta (2020)"))
        assert saved["qualityProfileId"] == "4" and saved["searchOnAdd"] is False
        site.table[f"GET {NAS}/rootfolder"] = []
        session, view = port.open("search-movies", preferences=MAIN, arguments={"query": "x"})
        assert "no root folder" in says(press(port, session, view, "Configure & Add", "Beta (2020)"))


def test_radarr_a_download_is_removed_only_after_a_yes(data):
    site = radarr()
    with drive(data, "radarr", site, [KEY]) as port:
        session, view = port.open("download-queue", preferences=MAIN)
        assert notes(view, "Beta.2020.1080p") == ["1.5 KB / 2.0 KB (75%)", "00:10:00", "75%"]
        assert "Slow *peers*" in about(view, "Beta.2020.1080p")
        # A running download is followed.
        before = len(site.calls)
        view = port.refresh(session)
        assert len(site.calls) == before + 1
        port.say["response"] = 0
        view = press(port, session, view, "Remove from Queue", "Beta.2020.1080p")
        question = used(port, "host.dialog.confirm")[-1]
        assert "deletes the files" in question["message"] and "qBit" in question["message"] and "stay" in question["message"]
        assert not site.sent(f"DELETE {NAS}/queue/31")
        port.say["response"] = 1
        site.table[f"DELETE {NAS}/queue/31"] = (500, {"message": "Client is offline"})
        view = fails(port, session, view, "Remove from Queue", "Not Removed: Client is offline", "Beta.2020.1080p")
        site.table[f"DELETE {NAS}/queue/31"] = {}
        site.table[f"GET {NAS}/queue"] = {"records": []}
        view = press(port, session, view, "Remove from Queue", "Beta.2020.1080p")
        calls = site.sent(f"DELETE {NAS}/queue/31")
        assert len(calls) == 2 and calls[-1][1] == {"removeFromClient": "true", "blocklist": "false"}
        assert "Removed from the Queue" in notice(view) and "The Queue Is Empty" in says(view)
        before = len(site.calls)
        port.refresh(session)
        assert len(site.calls) == before


def test_radarr_two_servers(data):
    site = radarr()
    with drive(data, "radarr", site, [KEY]) as port:
        session, view = port.open("instance-status", preferences=BOTH)
        assert sections(view) == {"Main": ["Main", "Health Status", "Update *now*"], "Дача": ["Дача"]}
        assert notes(view, "Main") == ["Connected", "Selected"] and notes(view, "Дача") == ["Failed"]
        assert "Connected" in notice(press(port, session, view, "Test Connection", "Main"))
        view = check_view(port.last)
        view = fails(port, session, view, "Test Connection", "Connection Failed", "Дача")
        for title, row in [("Open in Browser", "Дача"), ("View Movie Library", "Main"), ("View Queue", "Main"), ("View Calendar", "Main"), ("Open System Status", "Health Status")]:
            press(port, session, view, title, row)
        nas = "http://nas.local:7878"
        assert opened(port) == ["https://second.example/", f"{nas}/movie", f"{nas}/activity/queue", f"{nas}/calendar", f"{nas}/system/status"]
        session, view = port.open("movie-library", preferences=BOTH)
        view = press(port, session, view, "Switch to Дача")
        assert tiles(view) == ["Вторая"] and "Switch to Main" in offers(view)
        _, view = port.open("movie-library", preferences={**BOTH, "activeInstance": "secondary"})
        assert tiles(view) == ["Вторая"]


def test_radarr_recovers(data):
    site = radarr()
    with drive(data, "radarr", site, [KEY]) as port:
        _, view = survives(port, site, lambda: port.open("movie-library", preferences=MAIN))
        assert len(tiles(view)) == 4
        site.down = (302, "", {"Location": "https://elsewhere.example/"})
        for command in ["movie-library", "search-movies", "download-queue"]:
            _, view = port.open(command, preferences=MAIN, arguments={"query": "x"} if command == "search-movies" else None)
            assert "Wrong Address" in says(view)
        _, view = port.open("upcoming-releases", preferences={"primaryInstanceUrl": "nas"})
        assert "Set Up Your Radarr Server" in says(view) and "Open Settings" in offers(view)


# --- Prowlarr ---------------------------------------------------------------------------------

PROWLARR = {"apiKey": KEY}
SERVER = "localhost/api/v1"


def prowlarr():
    results = [{"guid": "g1", "indexerId": 2, "title": "Linux Mint 🐧", "indexer": "Рутрекер", "size": 3 << 30, "seeders": 5, "leechers": 1, "categories": [{"name": "Movies/HD"}],
                "infoUrl": "https://tracker.example/1", "magnetUrl": f"http://localhost:9696/1/download?apikey={KEY}", "downloadUrl": "https://tracker.example/1.torrent"},
               {"guid": "g2", "indexerId": 2, "title": "Small", "indexer": "Рутрекер", "size": 1 << 20, "seeders": 90}]
    return Site({f"GET {SERVER}/indexer": [{"id": 1, "name": "Alpha", "enable": True}, {"id": 2, "name": "Рутрекер", "enable": True}, {"id": 3, "name": "Off", "enable": False}],
                 f"GET {SERVER}/indexer/categories": [{"id": 2000, "name": "Movies", "subCategories": [{"id": 2040, "name": "Movies/HD"}]}],
                 f"GET {SERVER}/search": results, f"POST {SERVER}/search": {}})


def test_prowlarr_results_can_be_searched_copied_and_sent(data):
    site = prowlarr()
    with drive(data, "prowlarr", site, [KEY]) as port:
        session, form = port.open("search", preferences=PROWLARR)
        assert fields(form) == {"search": "", "sort": "SeedsDesc", "allIndexers": False, "indexerIds": [], "categoryIds": []}
        tags = [n["props"]["value"] for n in nodes(form["root"]) if n["type"] == "Form.TagPicker.Item"]
        assert tags == ["Alpha", "Рутрекер", "Movies", "Movies/HD"]
        form = fails(port, session, form, "Search", "Enter what to search for", search=" ")
        view = press(port, session, form, "Search", search="Linux Mint", sort="SizeAsc", allIndexers=False, indexerIds=["Рутрекер"], categoryIds=["Movies/HD"])
        _, query, _, headers = site.sent(f"GET {SERVER}/search")[0]
        assert query == {"query": "Linux Mint", "indexerIds": "2", "categories": "2040"} and headers["x-api-key"] == KEY
        assert titles(view) == ["Small", "Linux Mint 🐧"] and notes(view, "Linux Mint 🐧") == ["Рутрекер | 3.0 GB | 5/1 | Movies/HD"]
        assert "Added to the Download Client" in notice(press(port, session, view, "Add to Download Client", "Linux Mint 🐧"))
        view = check_view(port.last)
        assert [call[2] for call in site.sent(f"POST {SERVER}/search")] == [{"guid": "g1", "indexerId": 2}]
        site.table[f"POST {SERVER}/search"] = (500, {"message": f"No download client for {KEY}"})
        view = fails(port, session, view, "Add to Download Client", "Not Added: No download client for …", "Small")
        view = press(port, session, view, "Toggle Details")
        assert facts(view, "Linux Mint 🐧")["Seeders / Leechers"] == "5 / 1"
        view = press(port, session, view, "Copy Magnet URL", "Linux Mint 🐧")
        assert copied(port).endswith(KEY)
        press(port, session, view, "Copy Download URL", "Linux Mint 🐧")
        assert copied(port) == "https://tracker.example/1.torrent"
        view = check_view(port.last)
        assert back(port, session, view)["root"]["type"] == "Form"
        # The indexers are kept, the categories only when the setting says so.
        _, form = port.open("search", preferences=PROWLARR)
        assert (fields(form)["indexerIds"], fields(form)["categoryIds"], fields(form)["sort"]) == (["Рутрекер"], [], "SizeAsc")
        _, form = port.open("search", preferences={**PROWLARR, "keepCategorySelection": True, "keepIndexerSelection": False})
        assert (fields(form)["indexerIds"], fields(form)["categoryIds"]) == ([], ["Movies/HD"])


def test_prowlarr_recovers(data):
    site = prowlarr()
    with drive(data, "prowlarr", site, [KEY]) as port:
        def results():
            session, form = port.open("search", preferences={**PROWLARR, "maxSearchResultsCount": "130"})
            site.down = broken
            return session, press(port, session, form, "Search", search="x")
        broken, site.down = (503, "<h1>down</h1>"), None
        session, view = survives(port, site, lambda: (setattr(site, "down", None), results())[1])
        assert len(titles(view)) == 2
        site.table[f"GET {SERVER}/search"] = [{"guid": str(n), "title": f"R {n}", "indexerId": 1} for n in range(150)]
        broken = None
        session, view = results()
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        assert len(titles(more(port, session))) == 130
        site.table[f"GET {SERVER}/search"] = []
        assert "No Results" in says(results()[1])
        _, view = port.open("search")
        assert "API Key Needed" in says(view)
        _, view = port.open("search", preferences={**PROWLARR, "host": "a b"})
        assert "Server Address Needed" in says(view)
    # The form itself needs the server too.
    site.down = (401, "")
    with drive(data, "prowlarr", site, [KEY]) as port:
        session, view = port.open("search", preferences=PROWLARR)
        assert "did not accept" in says(view) and "Open Settings" in offers(view)
        site.down = None
        assert press(port, session, view, "Refresh")["root"]["type"] == "Form"


# --- Meta Music -------------------------------------------------------------------------------

def song(**frames):
    """A few silent MPEG frames with an ID3v2.4 tag."""
    body = b"".join(name.encode() + bytes([0, 0, 0, len(text.encode()) + 1]) + b"\0\0\x03" + text.encode() for name, text in frames.items())
    size = bytes([0, 0, len(body) >> 7 & 127, len(body) & 127])
    return b"ID3\x04\0\0" + size + body + (b"\xff\xfb\x90\0" + bytes(413)) * 4


def music(data):
    folder = data / "home" / "Music"
    (folder / "Альбом").mkdir(parents=True)
    (folder / "Песня 🎵.mp3").write_bytes(song(TIT2="Старое", TPE1="Аня", TRCK="3/12"))
    (folder / "b.mp3").write_bytes(song(TIT2="Bee"))
    (folder / "broken.mp3").write_bytes(b"not music at all")
    (folder / "cover.jpg").write_bytes(b"x")
    (folder / "Альбом" / "c.mp3").write_bytes(song(TIT2="Sea"))
    return folder


def test_meta_music_folders_are_browsed_and_searched(data):
    folder = music(data)
    with drive(data, "meta-music") as port:
        session, view = port.open("manage-id3-tags")
        assert titles(view) == ["Альбом", "1. b.mp3", "2. broken.mp3", "3. Песня 🎵.mp3"]
        known = facts(view, "3. Песня 🎵.mp3")
        assert (known["Title"], known["Artist"], known["Track Number"]) == ("Старое", "Аня", "3 of 12")
        assert "not an audio file" in facts(view, "2. broken.mp3")["Tags"]
        assert titles(port.search(session, "ПЕСН")) == ["1. Песня 🎵.mp3"]
        assert "Nothing Found" in says(port.search(session, "нет такого"))
        view = port.search(session, "")
        view = press(port, session, view, "Toggle Detail View")
        assert not view["root"]["props"]["isShowingDetail"]
        view = press(port, session, view, "Open Directory", "Альбом")
        assert titles(view) == ["1. c.mp3"]
        view = press(port, session, view, "Open Parent Directory")
        view = press(port, session, view, "Open Parent Directory")
        assert titles(view) == ["Music"] and "Open Parent Directory" not in offers(view)
        session, view = port.open("manage-id3-tags", preferences={"musicDir": str(folder)})
        assert "Tags Could Not Be Read" in says(press(port, session, view, "Edit Tags", "2. broken.mp3"))
        (folder / "Альбом" / "c.mp3").unlink()
        _, view = port.open("manage-id3-tags", preferences={"musicDir": str(folder / "Альбом")})
        assert titles(view) == ["No audio files found"]
        for number in range(70):
            (folder / "Альбом" / f"{number:02}.mp3").write_bytes(song(TIT2=str(number)))
        session, view = port.open("manage-id3-tags", preferences={"musicDir": str(folder / "Альбом")})
        assert len(titles(view)) == 60 and view["root"]["props"]["pagination"]["hasMore"]
        assert facts(more(port, session), "70. 69.mp3")["Title"] == "69"


def test_meta_music_tags_are_changed(data):
    folder = music(data)
    with drive(data, "meta-music") as port:
        session, view = port.open("manage-id3-tags")
        form = press(port, session, view, "Edit Tags", "3. Песня 🎵.mp3")
        values = fields(form)
        assert (values["title"], values["artist"], values["trackNumber"], values["trackTotal"], values["genre"]) == ("Старое", "Аня", "3", "12", "")
        before = (folder / "Песня 🎵.mp3").read_bytes()
        form = fails(port, session, form, "Update Tags", "Enter a positive whole number", **{**values, "year": "about 2020", "title": "Новое"})
        assert fields(form)["title"] == "Новое" and (folder / "Песня 🎵.mp3").read_bytes() == before
        view = press(port, session, form, "Update Tags", **{**values, "title": "Новое 🌙", "genre": "Рок; Folk", "year": "2020"})
        assert "Tags Updated" in notice(view)
        known = facts(view, "3. Песня 🎵.mp3")
        assert (known["Title"], known["Artist"], known["Genre"], known["Year"], known["Track Number"]) == ("Новое 🌙", "Аня", "Рок; Folk", "2020", "3 of 12"), known
        assert (folder / "Песня 🎵.mp3").read_bytes().endswith(before[-1600:])
        assert sorted(f.name for f in folder.iterdir()) == sorted(["Альбом", "b.mp3", "broken.mp3", "cover.jpg", "Песня 🎵.mp3"])
        changed = (folder / "Песня 🎵.mp3").read_bytes()
        form = press(port, session, view, "Edit Tags", "3. Песня 🎵.mp3")
        view = press(port, session, form, "Update Tags", **fields(form))
        assert "Nothing Changed" in notice(view) and (folder / "Песня 🎵.mp3").read_bytes() == changed


def test_meta_music_starts_with_the_selection(data):
    folder = music(data)
    chosen = {}
    with drive(data, "meta-music", effects={"host.selection.read": lambda _: chosen["now"]}) as port:
        chosen["now"] = [str(folder / "b.mp3")]
        session, form = port.open("manage-id3-tags")
        assert fields(form)["title"] == "Bee"
        assert len(titles(back(port, session, form))) == 4
        chosen["now"] = [str(folder / "Альбом")]
        assert titles(port.open("manage-id3-tags")[1]) == ["1. c.mp3"]
        for other in [[str(folder / "cover.jpg")], [], None, RuntimeError("no selection")]:
            chosen["now"] = other
            assert len(titles(port.open("manage-id3-tags")[1])) == 4
        chosen["now"] = [str(folder / "b.mp3")]
        asked = len(port.calls)
        assert len(titles(port.open("manage-id3-tags", preferences={"useFinderSelection": False})[1])) == 4 and len(port.calls) == asked
        session, view = port.open("manage-id3-tags", preferences={"musicDir": str(data / "gone"), "useFinderSelection": False})
        assert "Folder Not Found" in says(view)
        press(port, session, view, "Open Settings")
        (data / "gone").mkdir()
        assert titles(press(port, session, view, "Refresh")) == ["No audio files found"]


# --- Zoxide Git Projects ----------------------------------------------------------------------

def zoxide(data, answer="print_folders"):
    """A zoxide on a test PATH that prints the file "folders"."""
    tools = data / "bin"
    tools.mkdir(exist_ok=True)
    source = (f"#!{sys.executable} -IB\nimport sys\nfrom pathlib import Path\nroot = Path({str(data)!r})\nassert sys.argv[1:] == ['query', '-l'], sys.argv\n"
              "problem = root / 'problem'\nif problem.exists():\n    sys.exit(problem.read_text())\nsys.stdout.buffer.write((root / 'folders').read_bytes())\n")
    script = tools / ("zoxide.py" if os.name == "nt" else "zoxide")
    script.write_text(source, encoding="utf-8")
    script.chmod(0o755)
    if os.name == "nt":
        (tools / "zoxide.cmd").write_text(f'@"{sys.executable}" -IB "%~dp0zoxide.py" %*\r\n', encoding="utf-8")
    return {"PATH": str(tools)}


def projects(data):
    places = [data / "work" / name for name in ["Тезбар 🚀", "plain", "tools"]]
    for place in places:
        place.mkdir(parents=True)
    (places[0] / ".git").mkdir()
    (places[2] / ".git").mkdir()
    (data / "folders").write_bytes("\n".join(map(str, [*places, data / "gone", ""])).encode())
    return places


APPS = [{"name": "Code Editor", "path": "/apps/editor"}, {"name": "Терминал", "path": "/apps/terminal"}]


def test_zoxide_projects_are_found_and_opened(data):
    places = projects(data)
    effects = {"host.apps.list": APPS, "host.shell.openWithApp": True}
    with drive(data, "zoxide-git-projects", effects=effects, env=zoxide(data)) as port:
        chosen = {"application": "Code Editor", "alternativeApplication": {"name": "Терминал"}}
        session, view = port.open("find", preferences=chosen)
        assert titles(view) == ["Тезбар 🚀", "tools"]
        assert "Opened Тезбар 🚀" in notice(press(port, session, view, "Open Project", "Тезбар 🚀"))
        view = check_view(port.last)
        press(port, session, view, "Open in Alternative Application", "tools")
        assert used(port, "host.shell.openWithApp") == [{"path": str(places[0]), "appPath": "/apps/editor"}, {"path": str(places[2]), "appPath": "/apps/terminal"}]
        view = check_view(port.last)
        press(port, session, view, "Copy Path", "tools")
        assert copied(port) == str(places[2])
        press(port, session, view, "Copy Repository Name", "Тезбар 🚀")
        assert copied(port) == "Тезбар 🚀"
        view = port.search(session, "тзб")
        assert titles(view) == ["Тезбар 🚀"]
        assert "No Matching Project" in says(port.search(session, "щщщ"))
        view = port.search(session, "")
        shutil.rmtree(places[2])
        fails(port, session, view, "Open Project", "Folder Not Found", "tools")
        # No application, or one that is gone.
        session, view = port.open("find")
        assert "Open in Alternative Application" not in offers(view)
        fails(port, session, view, "Open Project", "No Application Chosen", "Тезбар 🚀")
        session, view = port.open("find", preferences={"application": "Gone"})
        fails(port, session, view, "Open Project", "Application Not Found", "Тезбар 🚀")
        assert len(used(port, "host.shell.openWithApp")) == 2


def test_zoxide_problems_are_explained(data):
    projects(data)
    (data / "empty").mkdir()
    with drive(data, "zoxide-git-projects", env={"PATH": str(data / "empty")}) as port:
        session, view = port.open("find")
        assert "zoxide Is Not Installed" in says(view)
        press(port, session, view, "Installation Guide")
        assert opened(port)[0].startswith("https://github.com/ajeetdsouza/zoxide")
    with drive(data, "zoxide-git-projects", env=zoxide(data)) as port:
        (data / "problem").write_text("zoxide: database is damaged")
        session, view = port.open("find")
        assert "database is damaged" in says(view)
        (data / "problem").write_text("zoxide: no match found")
        view = press(port, session, view, "Refresh")
        assert "No Projects Yet" in says(view)
        (data / "problem").unlink()
        assert len(titles(press(port, session, view, "Refresh"))) == 2


# --- Canva ------------------------------------------------------------------------------------

CANVA = {"oauthClientId": "own-client", "oauthClientSecret": "own-secret-value"}
DESIGNS, TOKEN_PAGE = "GET api.canva.com/rest/v1/designs", "POST api.canva.com/rest/v1/oauth/token"
CANVA_SECRETS = ["own-secret-value", "access-one", "access-two", "refresh-one", "refresh-two", "code-from-page"]


def canva():
    state = {"good": "access-one", "refresh": "refresh-one"}

    def token(_, sent, headers):
        assert base64.b64decode(headers["authorization"].removeprefix("Basic ")) == b"own-client:own-secret-value"
        if sent["grant_type"] == "authorization_code":
            assert sent["redirect_uri"] == "http://127.0.0.1:3917/canva" and len(sent["code_verifier"]) == 64
            return {"access_token": "access-one", "refresh_token": "refresh-one", "expires_in": 14400} if sent["code"] == "code-from-page" else (400, {"error": "invalid_grant"})
        if sent["refresh_token"] != state["refresh"]:
            return 400, {"error": "invalid_grant"}
        state.update(good="access-two", refresh="refresh-two")
        return {"access_token": "access-two", "refresh_token": "refresh-two", "expires_in": 14400}

    def designs(query, _, headers):
        if headers["authorization"] != f"Bearer {state['good']}":
            return 401, {"code": "invalid_access_token"}
        if "continuation" in query:
            return {"items": [{"id": "D3", "title": "Third", "urls": {}}]}
        return {"items": [{"id": "D1", "title": "Открытка 🎂", "thumbnail": {"url": "https://img.example/1.png"},
                           "urls": {"view_url": "https://www.canva.com/d/view1", "edit_url": "https://www.canva.com/d/edit1"}}, {"id": "D2"}], "continuation": "next-page"}
    site = Site({TOKEN_PAGE: token, DESIGNS: designs})
    site.state = state
    return site


def sign_in(port, session, view):
    form = press(port, session, view, "Sign In with Canva")
    page = urlsplit(opened(port)[-1])
    asked = dict(parse_qsl(page.query))
    assert page.netloc == "www.canva.com" and asked["client_id"] == "own-client" and asked["scope"] == "design:meta:read" and asked["code_challenge_method"] == "s256"
    return form, f"http://127.0.0.1:3917/canva?code=code-from-page&state={asked['state']}"


def test_canva_sign_in_shows_the_designs(data):
    site = canva()
    with drive(data, "canva", site, CANVA_SECRETS) as port:
        session, view = port.open("designs")
        assert "Set Up Your Canva Integration" in says(view) and "http://127.0.0.1:3917/canva" in says(view)
        press(port, session, view, "Open Canva Integrations")
        session, view = port.open("designs", preferences=CANVA)
        assert "Sign In to See Your Designs" in says(view) and not site.calls
        form, address = sign_in(port, session, view)
        # The window may close while the browser is in front.
        session, view = port.open("designs", preferences=CANVA)
        form = press(port, session, view, "Enter the Address from the Browser")
        form = fails(port, session, form, "Connect", "Paste the address", codeSecret="")
        form = fails(port, session, form, "Connect", "belongs to another sign-in", codeSecret=address + "x")
        form = fails(port, session, form, "Connect", "Canva refused the sign-in: access_denied", codeSecret="http://127.0.0.1:3917/canva?error=access_denied")
        form = fails(port, session, form, "Connect", "Canva Refused the Sign-In", codeSecret=address.replace("code-from-page", "old"))
        view = press(port, session, form, "Connect", codeSecret=address)
        assert "Connected to Canva" in notice(view) and tiles(view) == ["Открытка 🎂", "Untitled design"]
        press(port, session, view, "Open View URL", "Открытка 🎂", "Grid.Item")
        press(port, session, view, "Open Edit URL", "Открытка 🎂", "Grid.Item")
        assert opened(port)[-2:] == ["https://www.canva.com/d/view1", "https://www.canva.com/d/edit1"]
        view = more(port, session)
        assert len(tiles(view)) == 3 and not view["root"]["props"]["pagination"]["hasMore"]


def test_canva_the_sign_in_is_renewed_and_removed(data):
    site = canva()
    with drive(data, "canva", site, CANVA_SECRETS) as port:
        session, view = port.open("designs", preferences=CANVA)
        form, address = sign_in(port, session, view)
        press(port, session, form, "Connect", codeSecret=address)
    with drive(data, "canva", site, CANVA_SECRETS) as port:
        site.state["good"] = "something else"
        session, view = port.open("designs", preferences=CANVA)
        assert len(tiles(view)) == 2 and len(site.sent(TOKEN_PAGE)) == 2
        session, view = survives(port, site, lambda: port.open("designs", preferences=CANVA), (403, "", "design:meta:read"))
        assert len(tiles(view)) == 2
        # Another integration does not get this sign-in.
        _, other = port.open("designs", preferences={**CANVA, "oauthClientId": "other"})
        assert "Sign In to See Your Designs" in says(other)
        view = press(port, session, view, "Sign Out")
        assert "Signed Out" in notice(view) and "Sign In to See Your Designs" in says(view)
        assert not list((data / "store").rglob("canva-account*"))
        form, address = sign_in(port, session, view)
        press(port, session, form, "Connect", codeSecret=address)
        site.state.update(good="revoked", refresh="revoked")
        session, view = port.open("designs", preferences=CANVA)
        assert "Sign In to See Your Designs" in says(view)


# --- GHPic ------------------------------------------------------------------------------------

GITHUB = {"githubToken": KEY, "owner": "octo-example", "repo": "pics", "email": "pics@example.com", "path": "мои/gh-pic"}
PNG = b"\x89PNG\r\n\x1a\n" + bytes(3000)
UPLOAD = "PUT api.github.com/repos/octo-example/pics/contents/*"


def clipboard(holds):
    return {"host.clipboard.read": lambda params: holds.get(params["format"], {})}


def test_gh_pic_uploads_once_after_a_yes(data):
    site = Site({UPLOAD: (201, {"content": {}})})
    with drive(data, "gh-pic", site, [KEY], clipboard({"image": {"data": base64.b64encode(PNG).decode()}})) as port:
        port.say["response"] = 0
        session, view = port.open("index", preferences=GITHUB)
        question = used(port, "host.dialog.confirm")[0]["message"]
        assert "octo-example/pics" in question and "everybody can see it" in question and "мои/gh-pic/" in question and "2.9 KB" in question
        assert "Not Uploaded" in says(view) and not site.calls
        port.say["response"] = 1
        view = press(port, session, view, "Upload Picture")
        [(key, _, body, headers)] = site.calls
        assert key.startswith(UPLOAD[:-1] + "мои/gh-pic/2") and key.endswith(".png") and headers["authorization"] == f"Bearer {KEY}"
        assert base64.b64decode(body["content"]) == PNG and body["committer"] == {"name": "octo-example", "email": "pics@example.com"}
        public = item(view, "Copy URL")["subtitle"]
        assert public.startswith("https://cdn.jsdelivr.net/gh/octo-example/pics/%D0%BC")
        press(port, session, view, "Copy as Markdown", "Copy as markdown")
        assert copied(port) == f"![]({public})"
        press(port, session, view, "Copy URL", "Copy URL")
        press(port, session, view, "Open in Browser", "Copy URL")
        assert copied(port) == public and opened(port) == [public]
        port.refresh(session)
        port.search(session, "x")
        assert len(site.calls) == 1


def test_gh_pic_takes_a_copied_file(data):
    picture, other = data / "Снимок 📷.jpg", data / "notes.txt"
    picture.write_bytes(b"\xff\xd8\xff picture")
    other.write_text("text")
    chosen = {"now": [str(picture)]}
    effects = {**clipboard({"content": {"hasFiles": True}}), "host.selection.read": lambda _: chosen["now"]}
    site = Site({UPLOAD: (201, {})})
    with drive(data, "gh-pic", site, [KEY], effects) as port:
        _, view = port.open("index", preferences=GITHUB)
        assert "Снимок 📷.jpg" in used(port, "host.dialog.confirm")[0]["message"] and site.calls[0][0].endswith(".jpg")
        for now, words in [([str(other)], "not a picture"), ([], "only file selected"), ([str(picture), str(other)], "only file selected")]:
            chosen["now"] = now
            _, view = port.open("index", preferences=GITHUB)
            assert words in says(view)
        assert len(site.calls) == 1


def test_gh_pic_problems_are_explained(data):
    holds = {}
    site = Site({UPLOAD: (201, {})})
    with drive(data, "gh-pic", site, [KEY], clipboard(holds)) as port:
        session, view = port.open("index")
        assert "GitHub Token Needed" in says(view)
        press(port, session, view, "Create a Token")
        _, view = port.open("index", preferences={**GITHUB, "owner": "a/b"})
        assert "Settings Are Incomplete" in says(view) and "Open Settings" in offers(view)
        session, view = port.open("index", preferences=GITHUB)
        assert "No Picture on the Clipboard" in says(view) and not used(port, "host.dialog.confirm")
        holds["image"] = {"data": base64.b64encode(PNG).decode()}
        for status, words in [(401, "Token Not Accepted"), (403, "Not Allowed"), (404, "Repository Not Found"), (409, "Not Uploaded"), (429, "limits"), (503, "HTTP 503")]:
            site.down = (status, "<h1>no</h1>")
            before = len(site.calls)
            view = press(port, session, view, "Refresh")
            assert words in says(view) and len(site.calls) == before + 1, says(view)
        site.down = None
        assert len(titles(press(port, session, view, "Refresh"))) == 2


# --- Threads: pages and posts -----------------------------------------------------------------

THREADS = "https://www.threads.com"


def test_threads_commands_open_their_pages(data):
    with drive(data, "threads") as port:
        for command, arguments, page in [
                ("feed", {"feed": "saved"}, "/saved"), ("feed", {}, "/"), ("activity", {"page": "quotes"}, "/activity/quotes"),
                ("search", {"query": "Дом & #x", "sort": "recent"}, "/search?q=%D0%94%D0%BE%D0%BC%20%26%20%23x&filter=recent"),
                ("view-insights", {"period": "7"}, "/insights?days=7"), ("view-profile", {"username": "@a.b_c"}, "/@a.b_c"),
                ("quick-follow", {"username": "@ann"}, "/intent/follow?username=ann")]:
            before = len(opened(port))
            port.open(command, arguments=arguments)
            assert opened(port)[before:] == [THREADS + page]
        before = len(port.calls)
        port.open("search", error="Enter what to search for")
        port.open("view-profile", arguments={"username": "@"}, error="Enter the username")
        assert len(port.calls) == before


def test_threads_a_quick_post_is_shown_before_it_leaves(data):
    with drive(data, "threads") as port:
        post = {"text": "Привет 👋\nмир", "attachment": "example.com/a"}
        port.say["response"] = 0
        _, reply = port.open("quick-thread", arguments=post)
        question = used(port, "host.dialog.confirm")[0]["message"]
        assert "Привет 👋\nмир" in question and "https://example.com/a" in question
        assert "Nothing was opened" in json.dumps(reply) and not opened(port)
        port.say["response"] = 1
        port.open("quick-thread", arguments=post)
        assert opened(port) == [THREADS + "/intent/post?url=https%3A%2F%2Fexample.com%2Fa&text=%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82%20%F0%9F%91%8B%0A%D0%BC%D0%B8%D1%80"]
        for arguments, words in [({"text": " "}, "Enter the text"), ({"text": "я" * 5000}, "too long"), ({"text": "x", "attachment": "nothing"}, "full web address")]:
            port.open("quick-thread", arguments=arguments, error=words)
        assert len(opened(port)) == 1 and len(used(port, "host.dialog.confirm")) == 2


def test_threads_a_new_thread_is_written_in_a_form(data):
    with drive(data, "threads") as port:
        session, form = port.open("new-thread")
        form = fails(port, session, form, "Post in Browser", "Write something first", content=" ", attachment="")
        form = fails(port, session, form, "Post in Browser", "full web address", content="Текст 🎬", attachment="a b")
        assert fields(form) == {"content": "Текст 🎬", "attachment": "a b"}
        port.say["response"] = 0
        form = press(port, session, form, "Post in Browser", content="Текст 🎬", attachment="")
        assert fields(form)["content"] == "Текст 🎬" and not opened(port)
        port.say["response"] = 1
        form = press(port, session, form, "Post in Browser", content="Текст 🎬", attachment="")
        # The form is empty again, so nothing is handed over twice by accident.
        assert "Opened Threads" in notice(form) and fields(form)["content"] == "" and len(opened(port)) == 1
        port.effects["host.shell.open"] = False
        fails(port, session, form, "Post in Browser", "Tezbar could not open", content="x")


# --- Threads: media ---------------------------------------------------------------------------

def page(*slides):
    post = {"code": "AbC_1", "carousel_media": list(slides)}
    return "<html><script type=\"application/json\">" + json.dumps({"x": [{"code": "Other"}, post]}) + "</script></html>"


def picture(name):
    return {"image_versions2": {"candidates": [{"url": f"https://cdn.example/{name}?sign=private", "width": 9, "height": 9}]}}


def gallery():
    film = {"video_versions": [{"url": "https://cdn.example/film?sign=private"}], **picture("poster")}
    return Site({"GET www.threads.com/share/x1": (302, "", {"Location": "https://www.threads.com/@ann/post/AbC_1?slof=1"}), "GET www.threads.com/@ann/post/AbC_1": page(picture("one"), film),
                 "GET cdn.example/one": (200, b"\xff\xd8\xff one", {"Content-Type": "image/jpeg"}), "GET cdn.example/film": (200, b"film", {"Content-Type": "video/mp4"}),
                 "GET www.threads.com/@ann/post/Text": '<script>{"code":"Text","image_versions2":{"candidates":[]}}</script>',
                 "GET www.threads.com/share/gone": (302, "", {"Location": "https://www.threads.com/?error=invalid_post"}), "GET www.threads.com/": "<html>",
                 "GET www.threads.com/share/away": (302, "", {"Location": "https://evil.example/"})})


def test_threads_media_is_saved_without_replacing(data):
    site, folder = gallery(), data / "home" / "Downloads"
    folder.mkdir(parents=True)
    with drive(data, "threads", site, ["sign=private"]) as port:
        get = lambda link, **options: port.open("download-thread-media", arguments={"threadsUrl": link}, **options)[1]  # noqa: E731
        assert "Saved 2 files to" in json.dumps(get("www.threads.com/share/x1"))
        assert "Googlebot" in site.calls[0][3]["user-agent"] and "Googlebot" not in site.calls[-1][3]["user-agent"]
        names = lambda: sorted(f.name for f in folder.iterdir())  # noqa: E731
        assert names() == ["AbC_1-1.jpg", "AbC_1-2.mp4"] and (folder / "AbC_1-2.mp4").read_bytes() == b"film"
        site.table["GET cdn.example/one"] = (200, "<html>", {"Content-Type": "text/html"})
        get(f"{THREADS}/@ann/post/AbC_1", error="Saved 1 of 2 files")
        assert names() == ["AbC_1-1.jpg", "AbC_1-2 (1).mp4", "AbC_1-2.mp4"]
        for link, words in [("", "Link Needed"), ("https://example.com/@a/post/B", "not a link to Threads"), (f"{THREADS}/@ann/post/Text", "No Media"), (f"{THREADS}/@ann/post/None", "HTTP 404"),
                            (f"{THREADS}/share/gone", "restricted or deleted"), (f"{THREADS}/share/away", "another site"), (f"{THREADS}/@ann", "HTTP 404")]:
            get(link, error=words)
        get("threads.com/@ann/post/AbC_1", preferences={"mediaDownloadPath": str(data / "gone")}, error="Folder Not Found")
        assert len(names()) == 3
        site.down = (503, "")
        get(f"{THREADS}/@ann/post/AbC_1", error="HTTP 503")
        site.down = None
        site.table["GET cdn.example/one"] = (200, b"GIF8", {"Content-Type": "image/gif"})
        own = data / "Мои файлы"
        own.mkdir()
        get(f"{THREADS}/@ann/post/AbC_1", preferences={"mediaDownloadPath": str(own)})
        assert sorted(f.name for f in own.iterdir()) == ["AbC_1-1.gif", "AbC_1-2.mp4"]


@mac_only
def test_threads_pictures_are_converted(data):
    site, folder = gallery(), data / "home" / "Downloads"
    folder.mkdir(parents=True)
    site.table["GET www.threads.com/@ann/post/AbC_1"] = page(picture("one"))
    tools = FakeTools(data, sips="import shutil\nshutil.copy(sys.argv[4], sys.argv[6])")
    with drive(data, "threads", site, env=tools.env) as port:
        def get(form):
            port.open("download-thread-media", arguments={"threadsUrl": f"{THREADS}/@ann/post/AbC_1"}, preferences={"imageFormat": form})
            return sorted(f.name for f in folder.iterdir())
        assert get("png") == ["AbC_1.png"] and tools.calls("sips")[0][1:4] == ["-s", "format", "png"]
        assert get("jpeg") == ["AbC_1.jpg", "AbC_1.png"] and len(tools.calls()) == 1
        tools.put("sips", "sys.exit(1)")
        assert get("png") == ["AbC_1 (1).jpg", "AbC_1.jpg", "AbC_1.png"]


# --- Threads: numbers -------------------------------------------------------------------------

TOKEN, NEXT = "own-token-one", "own-token-two"
GRAPH = "GET graph.threads.net/v1.0"
POST = "Первый пост 🎵"


def numbers():
    def account(query, _, headers):
        if query["metric"] == "followers_count":
            return {"data": [{"name": "followers_count", "total_value": {"value": 12345}}]}
        assert query["period"] == "day" and int(query["since"]) < int(query["until"])
        return {"data": [{"name": "views", "values": [{"value": 1000, "end_time": ago(2)}, {"value": 500, "end_time": ago(1)}]}, {"name": "likes", "total_value": {"value": 1}}]}
    posts = [{"id": "11", "text": f"{POST}\nвторая строка", "timestamp": ago(0.1), "media_type": "TEXT_POST", "permalink": f"{THREADS}/@ann_b/post/AAA"},
             {"id": "12", "timestamp": ago(3), "media_type": "IMAGE", "permalink": f"{THREADS}/@ann_b/post/BBB"},
             {"id": "13", "timestamp": ago(3), "media_type": "REPOST_FACADE"}, {"id": "14", "text": "Old one", "timestamp": ago(20), "media_type": "VIDEO"}]

    def replies(query, _, __):
        def reply(number, user, text, **more):
            return {"id": str(number), "username": user, "text": text, "timestamp": ago(0.05 - number / 100000), "permalink": f"{THREADS}/@{user}/post/R{number}", **more}
        if query.get("after") == "c2":
            return {"data": [reply(5, "bob", "again"), reply(6, None, "private"), reply(7, "eve", "rude", hide_status="HIDDEN")], "paging": {"cursors": {"after": "c3"}}}
        return {"data": [reply(1, "bob", "Хочу 🎁 @amy @eve"), reply(2, "amy", ""), reply(3, "ann_b", "Thanks")], "paging": {"cursors": {"after": "c2"}, "next": "https://graph.threads.net/x"}}
    return Site({f"{GRAPH}/me": {"id": "1", "username": "ann_b", "name": "Анна", "threads_biography": "Bio *x*"}, f"{GRAPH}/me/threads": {"data": posts}, f"{GRAPH}/me/threads_insights": account,
                 f"{GRAPH}/11/insights": {"data": [{"name": "views", "values": [{"value": 1500}]}, {"name": "likes", "values": [{"value": 1}]}]},
                 f"{GRAPH}/12/insights": (400, {"error": {"code": 100, "message": "No numbers for this post"}}), f"{GRAPH}/14/insights": {"data": []}, f"{GRAPH}/11/conversation": replies})


def test_threads_numbers_can_be_read_and_copied(data):
    site = numbers()
    with drive(data, "threads", site, [TOKEN]) as port:
        session, view = port.open("analytics", preferences={"accessToken": TOKEN})
        assert all(call[3]["authorization"] == f"Bearer {TOKEN}" for call in site.calls)
        assert sections(view) == {"Account": ["@ann_b"], "Posts: 3 posts": [POST, "(No text)", "Old one"]}
        known = facts(view, "@ann_b")
        assert (known["Followers"], known["Views"], known["Likes"], known["Posts in Period"]) == ("12,345", "1,500", "1", "3"), known
        assert "Bio *x*" in about(view, "@ann_b") and "| 1,000 |" in about(view, "@ann_b")
        assert facts(view, "(No text)")["Metrics"] == "Not available for this post" and facts(view, POST)["Views"] == "1,500"
        for title, row in [("Open Insights on Threads", "@ann_b"), ("Open Profile", "@ann_b"), ("Open on Threads", POST)]:
            press(port, session, view, title, row)
        assert opened(port) == [f"{THREADS}/insights", f"{THREADS}/@ann_b", f"{THREADS}/@ann_b/post/AAA"]
        for title, row, words in [("Copy Account Metrics", "@ann_b", "Followers: 12,345"), ("Copy Post Metrics", POST, "Views: 1,500"), ("Copy Permalink", POST, "/post/AAA"), ("Copy Post ID", POST, "11")]:
            press(port, session, view, title, row)
            assert words in copied(port)
        # Another period needs the numbers of the account only.
        before = len(site.sent(f"{GRAPH}/me/threads"))
        view = choose(port, session, view, "7")
        assert "Posts: 2 posts" in sections(view) and len(site.sent(f"{GRAPH}/me/threads")) == before
        # What was loaded stays while Threads refuses.
        site.down = (429, "")
        view = press(port, session, view, "Refresh", "@ann_b")
        assert sections(view)["Could Not Refresh"] == ["Threads Limits Requests"] and POST in titles(view)
        site.down = None
        assert "Could Not Refresh" not in sections(press(port, session, view, "Refresh", "@ann_b"))
        _, view = port.open("analytics", preferences={"accessToken": TOKEN})
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "7"


def test_threads_numbers_recover(data):
    site = numbers()
    with drive(data, "threads", site, [TOKEN]) as port:
        expired = (400, {"error": {"code": 190, "message": f"Malformed access token {TOKEN}"}}, "Threads Access Token Expired")
        _, view = survives(port, site, lambda: port.open("analytics", preferences={"accessToken": TOKEN}), expired)
        assert POST in titles(view)
        site.table[f"{GRAPH}/me/threads_insights"] = (403, {"error": {"code": 10, "message": "no"}})
        site.table[f"{GRAPH}/me/threads"] = (403, {"error": {"code": 10, "message": "no"}})
        _, view = port.open("analytics", preferences={"accessToken": TOKEN})
        assert "threads_manage_insights" in says(view) and "Open Settings" in offers(view)
        for command in ["analytics", "giveaway"]:
            session, view = port.open(command)
            assert "Threads Access Token Needed" in says(view)
        press(port, session, view, "How to Get an Access Token")
        press(port, session, view, "Open Settings")
        assert opened(port)[0].startswith("https://developers.facebook.com/docs/threads/") and used(port, "host.settings.open")
        port.open("analytics-menu-bar", error="Threads Access Token Needed")


def test_threads_a_giveaway_is_drawn_from_the_replies(data):
    site = numbers()
    with drive(data, "threads", site, [TOKEN]) as port:
        session, view = port.open("giveaway", preferences={"accessToken": TOKEN})
        assert sections(view) == {"Your Posts: 3 posts": [POST, "(No text)", "Old one"]}
        form = press(port, session, view, "Set Up Giveaway", POST)
        told = " ".join(n["props"]["text"] for n in nodes(form["root"]) if n["type"] == "Form.Description")
        assert "3 replies from 2 accounts; 1 reply from private accounts left out; 1 hidden or blocked reply left out" in told, told
        assert [n["props"]["value"] for n in nodes(form["root"]) if n["type"] == "Form.TagPicker.Item"] == ["amy", "bob"]
        values = {**fields(form), "prize-0-count": "5"}
        form = fails(port, session, form, "Draw Winners", "Give prize 1 a name", **values)
        values["prize-0-name"] = "Книга 📚"
        form = fails(port, session, form, "Draw Winners", "from 1 to 10000", **{**values, "prize-0-count": "many"})
        form = fails(port, session, form, "Draw Winners", "Enter a whole number", **{**values, "mentions": "two"})
        form = fails(port, session, form, "Draw Winners", "Write a date", **{**values, "before": "tomorrow"})
        form = fails(port, session, form, "Draw Winners", "No reply meets the conditions", **{**values, "keywords": "нет такого"})
        form = press(port, session, form, "Add Prize", **values)
        assert fields(form)["prize-1-count"] == "1" and fields(form)["prize-0-name"] == "Книга 📚"
        form = press(port, session, form, "Remove Last Prize", **fields(form))
        assert "prize-1-name" not in fields(form)
        form = press(port, session, form, "Reload Replies", **values)
        view = press(port, session, form, "Draw Winners", **values)
        assert titles(view)[0] == "Drew 2 winners from 2 entries" and sorted(sections(view)["Книга 📚: 2 of 5"]) == ["@amy", "@bob"]
        assert "only 2 of 5 prizes" in about(view, titles(view)[0])
        press(port, session, view, "Copy Results", titles(view)[0])
        assert copied(port) == "🎁 Книга 📚 × 2\n" + "\n".join(f"{n}. {name}" for n, name in enumerate(sections(view)["Книга 📚: 2 of 5"], 1))
        press(port, session, view, "Copy Username", "@bob")
        assert copied(port) == "@bob"
        press(port, session, view, "Open Reply on Threads", "@bob")
        assert opened(port) == [f"{THREADS}/@bob/post/R1"]
        view = press(port, session, view, "Redraw")
        assert "Redrawn" in notice(view)
        form = back(port, session, view)
        assert fields(form)["prize-0-name"] == "Книга 📚"
        for rules, winner in [({"out": ["bob"]}, "@amy"), ({"keywords": "ХОЧУ"}, "@bob"), ({"mentions": "2"}, "@bob"), ({"text": True, "once": False}, "@bob")]:
            view = press(port, session, form, "Draw Winners", **{**values, **rules})
            assert sections(view)["Книга 📚: 1 of 5"] == [winner], rules
            form = back(port, session, view)


def test_threads_no_giveaway_without_all_replies(data):
    site = numbers()
    site.table[f"{GRAPH}/11/conversation"] = {"data": [{"id": "1", "username": "bob", "text": "x", "timestamp": ago(0)}], "paging": {"cursors": {"after": "same"}, "next": "https://graph.threads.net/x"}}
    with drive(data, "threads", site, [TOKEN]) as port:
        session, view = port.open("giveaway", preferences={"accessToken": TOKEN})
        form = press(port, session, view, "Set Up Giveaway", POST)
        fails(port, session, form, "Draw Winners", "Not All Replies Are Loaded", **{**fields(form), "prize-0-name": "x"})
        site.down = (500, "")
        view = press(port, session, check_view(port.last), "Reload Replies")
        assert "HTTP 500" in says(view)
        site.down = None
        assert press(port, session, view, "Refresh")["root"]["type"] == "Form"
        site.table[f"{GRAPH}/me/threads"] = {"data": []}
        assert "No Posts" in says(port.open("giveaway", preferences={"accessToken": TOKEN})[1])


# --- Threads: menu ----------------------------------------------------------------------------

MENU = "analytics-menu-bar"
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True}, "host.background.release": {"retained": False}, "host.window.launchCommand": True}


def menu(port):
    return used(port, "host.tray.set")[-1]


def click(port, title, **options):
    entry = next(i for i in menu(port)["items"] if i["title"].startswith(title))
    return port.request("background.event", resourceId=MENU, actionId=entry["id"], **options)


def test_threads_menu_shows_the_numbers(data):
    site = numbers()
    with drive(data, "threads", site, [TOKEN, NEXT], dict(TRAY)) as port:
        _, reply = port.open("analytics-menu-bar", preferences={"accessToken": TOKEN})
        assert "Threads Analytics is now in the" in json.dumps(reply)
        shown = [i["title"] for i in menu(port)["items"]]
        assert menu(port)["title"] == "12.3K" and used(port, "host.background.retain")[0]["key"] == MENU
        for title in ["@ann_b", "Followers: 12,345", "Last 7 Days", "Views: 1,500", "Recent Posts", f"{POST}: 1,500 views · 1 like · 0 replies", "(No text): no numbers available", "Refresh Now"]:
            assert title in shown, (title, shown)
        click(port, "Followers")
        assert used(port, "host.window.launchCommand") == [{"commandName": "analytics"}]
        port.effects["host.window.launchCommand"] = RuntimeError("switched off")
        click(port, "Open Analytics")
        click(port, POST)
        assert opened(port) == [f"{THREADS}/insights", f"{THREADS}/@ann_b/post/AAA"]
        # The last numbers stay beside a problem.
        site.down = (429, "")
        old = menu(port)["items"]
        click(port, "Refresh Now")
        shown = [i["title"] for i in menu(port)["items"]]
        assert shown[0] == "Threads Limits Requests" and "Views: 1,500" in shown
        port.request("background.event", resourceId=MENU, actionId=old[1]["id"], error="no longer available")
        site.down = None
        click(port, "Refresh Now")
        assert "Threads Limits Requests" not in [i["title"] for i in menu(port)["items"]]
        # A new token in the settings also reaches the menu.
        port.open("analytics", preferences={"accessToken": NEXT})
        click(port, "Refresh Now")
        assert site.calls[-1][3]["authorization"] == f"Bearer {NEXT}"
        click(port, "Open Settings")
        assert used(port, "host.settings.open")
        _, reply = port.open("analytics-menu-bar", preferences={"accessToken": TOKEN, "titleMetric": "latestPost", "period": "30"})
        assert menu(port)["title"].startswith("Первый пост 🎵 · 1.5K") and "Last 30 Days" in [i["title"] for i in menu(port)["items"]]


def test_threads_menu_comes_back_and_can_be_removed(data):
    site = numbers()
    with drive(data, "threads", site, [TOKEN], dict(TRAY)) as port:
        port.open("analytics-menu-bar", preferences={"accessToken": TOKEN, "titleMetric": "views"})
    with drive(data, "threads", site, [TOKEN], dict(TRAY)) as port:
        port.request("background.activate", key="other", data={}, error="Unknown background key")
        port.request("background.activate", key=MENU, data={})

        def drawn():
            if not used(port, "host.tray.set"):
                port.request("background.event", resourceId=MENU, actionId="none", error="no longer available")
            return used(port, "host.tray.set")
        until("the menu", drawn)
        assert menu(port)["title"] == "1.5K"
        click(port, "Remove This Item")
        assert used(port, "host.background.release") == [{"key": MENU}] and used(port, "host.tray.remove") == [{"resourceId": MENU}]
        assert not list((data / "store").rglob("menu-bar-access*"))
        click(port, "Refresh Now", error="no longer available")
    # An item that cannot be shown leaves nothing behind.
    with drive(data, "threads", site, [TOKEN], {**TRAY, "host.background.retain": {"retained": False}}) as port:
        port.open("analytics-menu-bar", preferences={"accessToken": TOKEN}, error="could not keep the item")
        assert used(port, "host.tray.remove") and not list((data / "store").rglob("menu-bar-access*"))


if __name__ == "__main__":
    run(globals())
