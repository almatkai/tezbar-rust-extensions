"""Protocol tests for the media-services lane. Run through tools/verify.py.

Every host effect is synthetic: nothing is heard, opened, copied or shown on this computer.
"""
from hashlib import md5
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
KEY, SECRET, TOKEN = "synthetic-key-1", "synthetic-secret-2", "synthetic-token-3"


class Host(Port):
    """The test host with every effect this lane uses, and a watch on secrets."""

    def __init__(self, data, slug, origin=None, *, features=("audio.local.v1",), secrets=(KEY, SECRET, TOKEN)):
        self.features, self.secrets, self.seen_replies = list(features), secrets, []
        self.confirm, self.selection, self.clipboard, self.played, self.tray = True, "", "", [], None
        super().__init__(BINS, LANE, slug, data, {
            "host.shell.open": True,
            "host.clipboard.write": True,
            "host.settings.open": True,
            "host.window.visibility": True,
            "host.window.launchCommand": {"status": "accepted"},
            "host.dialog.confirm": lambda _: self.confirm,
            "host.selection.read": lambda _: self.selection,
            "host.clipboard.read": lambda _: self.clipboard,
            "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
            "host.background.release": lambda p: {"retained": False, "key": p["key"]},
            "host.tray.set": self._tray_set,
            "host.tray.remove": self._tray_remove,
            "host.audio.play": self._audio,
            "host.audio.stop": {"status": "accepted"},
        }, origin)

    def _tray_set(self, spec):
        ids = [entry["id"] for entry in spec["items"]]
        assert len(ids) == len(set(ids)) <= 128, ids
        assert all(entry["title"] for entry in spec["items"]), spec
        assert all(c.isascii() and (c.isalnum() or c in "-_.:") for key in ids for c in key), ids
        self.tray = spec
        return True

    def _tray_remove(self, _):
        self.tray = None
        return True

    def _audio(self, spec):
        """The app's own rules for a sound."""
        path = Path(spec["path"])
        assert path.parent.resolve() == self.data.resolve() and path.suffix == ".mp3", path
        sound = path.read_bytes()
        assert 0 < len(sound) <= 8 * 1024 * 1024 and sound[0] == 0xFF and sound[1] & 0xE0 == 0xE0
        self.played.append(sound)
        return {"status": "accepted"}

    def request(self, method, *, error=None, **params):
        if method == "initialize":
            params["hostFeatures"] = self.features
        reply = super().request(method, error=error, **params)
        self.seen_replies.append(json.dumps(reply))
        return reply

    def __exit__(self, failed, *rest):
        super().__exit__(failed, *rest)
        if failed is None:
            for secret in self.secrets:
                assert not any(secret in reply for reply in self.seen_replies), f"{secret} is in a reply"
                shown = [c for c in self.calls if c[0] != "host.shell.open"]
                assert secret not in json.dumps(shown), f"{secret} is in a host call"
                for file in self.data.rglob("*"):
                    assert not file.is_file() or secret.encode() not in file.read_bytes(), f"{secret} is in {file}"

    def did(self, method):
        return [params for name, params in self.calls if name == method]

    def opened(self):
        return [params["target"] for params in self.did("host.shell.open")]

    def press(self, session, view, title, item=None, /, **values):
        return self.act(session, action(view, title, item), **values)

    def more(self, session):
        return self.request("session.call", sessionId=session, operation="extension:load-more", payload={})

    def menu(self, action_id):
        assert self.request("background.event", resourceId=self.tray["resourceId"], actionId=action_id) is True

    def tray_titles(self):
        return [entry["title"] for entry in self.tray["items"]]


def empty_view(view):
    return next(n["props"] for n in nodes(view["root"]) if n["type"].endswith(".EmptyView"))


def header(headers, name):
    return next(value for key, value in headers.items() if key.lower() == name.lower())


def args(query):
    return {key: values[0] for key, values in parse_qs(query).items()}


def dropdown(view, value):
    """The action id behind the search bar's dropdown, after checking its choice exists."""
    bar = view["root"]["props"]["searchBarAccessory"]
    assert value in [child["props"]["value"] for child in bar["children"]]
    return bar["props"]["actionId"]


def expect_setup(port, command, title, **options):
    session, view = port.open(command, **options)
    assert empty_view(view)["title"] == title, view
    port.press(session, view, "Open Settings")
    assert port.did("host.settings.open")[-1] == {"section": "extensions"}


BROKEN = [
    ((429, {}), "rate limiting"),
    ((500, "oops"), "HTTP 500"),
    ((404, ""), "could not find"),
    ((200, "<html>"), "invalid JSON"),
    ((200, {"surprise": 1}), "unknown format"),
]


# YouTube

def youtube_api(mode):
    """`mode["reply"]`, when set, is sent instead of an answer."""

    def video(key):
        number = int(key.lstrip("vlpu") or 0)
        live = key.startswith("l")
        return {"id": key, "snippet": {
            "title": f"Видео & *{key}* \U0001F3B5", "description": "Line one\n# not a heading", "publishedAt": "2024-01-02T03:04:05Z",
            "channelId": "UC1", "channelTitle": "Канал", "liveBroadcastContent": "live" if live else "none",
            "thumbnails": {"medium": {"url": f"https://i.ytimg.com/vi/{key}/mq.jpg"}}},
            "statistics": {"viewCount": str(number * 1000), "likeCount": "12"},
            "liveStreamingDetails": {"concurrentViewers": "4321"} if live else {},
            "contentDetails": {"duration": "PT3M5S"}}

    def channel(key):
        return {"id": key, "snippet": {"title": f"Channel {key}", "description": "About", "publishedAt": "2010-01-01T00:00:00Z",
                                       "thumbnails": {"default": {"url": "https://yt3.ggpht.com/a.jpg"}}},
                "statistics": {"subscriberCount": "1500000", "videoCount": "42", "viewCount": "7"},
                "contentDetails": {"relatedPlaylists": {"uploads": "UU" + key[2:]}}}

    def routes(method, host, path, query, headers, body):
        if host == "suggestqueries.google.com":
            if mode.get("suggest"):
                return mode["suggest"]
            text = args(query)["q"]
            return 200, [text, [text + " live", "https://www.youtube.com/@cats"], ["", "Cats channel"], [],
                         {"google:suggesttype": ["QUERY", "NAVIGATION"]}]
        assert (method, host) == ("GET", "www.googleapis.com")
        assert KEY not in query and header(headers, "X-Goog-Api-Key") == KEY
        if mode.get("reply"):
            return mode["reply"]
        q, resource = args(query), path.removeprefix("/youtube/v3/")
        if resource == "search":
            if q["type"] == "channel":
                return 200, {"items": [{"id": {"channelId": key}} for key in ("UC1", "UC2")]}
            letter = "l" if q.get("eventType") == "live" else "u" if "channelId" in q else "v"
            first = 3 if "pageToken" in q else 1
            found = {"items": [{"id": {"videoId": f"{letter}{n}"}} for n in (first, first + 1)]}
            return 200, found if "pageToken" in q else {**found, "nextPageToken": "PAGE2"}
        if resource == "playlistItems":
            assert q["playlistId"] == "UU1"
            return 200, {"items": [{"contentDetails": {"videoId": "u9"}}]}
        if resource == "videos":
            return 200, {"items": [video(key) for key in (["p1", "p2"] if "chart" in q else reversed(q["id"].split(",")))]}
        if resource == "channels":
            return 200, {"items": [channel(key) for key in q["id"].split(",")]}
        raise AssertionError(path)

    return routes


def test_youtube_searches_videos_pages_sorts_and_keeps_favourites(data):
    prefs = {"apikey": KEY, "view": "list"}
    with web(youtube_api({})) as (origin, seen), Host(data, "youtube", origin) as port:
        session, view = port.open("search-videos", preferences=prefs)
        assert empty_view(view)["title"] == "Search YouTube" and not seen
        view = port.search(session, "  кот &\n\U0001F431 ")
        asked = args(seen[0][3])
        assert (asked["q"], asked["order"], asked["maxResults"]) == ("кот & \U0001F431", "relevance", "50"), asked
        assert [row["id"] for row in items(view)] == ["result-v1", "result-v2"]
        first = items(view)[0]
        assert first["title"] == "Видео & *v1* \U0001F3B5" and first["subtitle"] == "Канал"
        assert [part["text"] for part in first["accessories"]][0] == "1K views"
        assert first["accessories"][-1]["text"] == "3:05"

        assert view["root"]["props"]["pagination"] == {"hasMore": True}
        view = port.more(session)
        assert len(items(view)) == 4 and "pagination" not in view["root"]["props"]
        assert args(seen[-2][3])["pageToken"] == "PAGE2"
        assert port.more(session)["mode"] == "unchanged"

        # A repeated search costs the user nothing.
        spent = len(seen)
        port.search(session, "")
        view = port.search(session, "кот & \U0001F431")
        assert len(items(view)) == 2 and len(seen) == spent
        view = port.act(session, dropdown(view, "viewCount"), value="viewCount")
        assert titles(view)[0].startswith("Видео & *v2*")

        shown = port.press(session, view, "Show Details", items(view)[0])
        assert shown["root"]["type"] == "Detail"
        text = shown["root"]["props"]["markdown"]
        assert "\\*v2\\*" in text and "\\# not a heading" in text and "![](https://i.ytimg.com/vi/v2/mq.jpg)" in text
        facts = {n["props"]["title"]: n["props"]["text"] for n in nodes(shown["root"]) if n["type"] == "Detail.Metadata.Label"}
        assert facts["Views"] == "2,000" and facts["Channel"] == "Канал" and facts["Length"] == "3:05"
        view = port.act(session, shown["root"]["props"]["backActionId"])
        assert len(items(view)) == 2

        port.press(session, view, "Open Video in Browser", items(view)[1])
        assert port.opened() == ["https://www.youtube.com/watch?v=v1"]
        assert port.press(session, view, "Copy Video URL", items(view)[1])["message"] == "Copied"
        assert port.did("host.clipboard.write") == [{"text": "https://www.youtube.com/watch?v=v1"}]
        view = port.press(session, view, "Pin", items(view)[0])
        action(view, "Unpin", items(view)[0])

    # Pins, recents and the sort order are still there after a restart.
    with web(youtube_api({})) as (origin, seen), Host(data, "youtube", origin) as port:
        session, view = port.open("search-videos", preferences=prefs)
        assert [row["id"] for row in items(view)] == ["pinned-v2", "recent-v1", "recent-v2"]
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "viewCount"
        view = port.press(session, view, "Unpin", items(view)[0])
        view = port.press(session, view, "Remove from Recents", items(view)[0])
        assert [row["id"] for row in items(view)] == ["recent-v2"]
        port.confirm = False
        assert port.press(session, view, "Clear Recents")["mode"] == "unchanged"
        port.confirm = True
        view = port.press(session, view, "Clear Recents")
        assert not items(view) and len(port.did("host.dialog.confirm")) == 2
        hidden = port.open("search-videos", preferences={**prefs, "showRecentVideos": False})[1]
        assert not items(hidden) and not seen


def test_youtube_channels_live_and_popular(data):
    prefs = {"apikey": KEY}
    with web(youtube_api({})) as (origin, seen), Host(data, "youtube", origin) as port:
        session, view = port.open("search-channel", preferences=prefs, arguments={"query": "cats"})
        assert args(seen[0][3])["type"] == "channel"
        rows = items(view, "Grid.Item")
        assert [row["title"] for row in rows] == ["Channel UC1", "Channel UC2"]
        assert rows[0]["subtitle"].startswith("1.5M subscribers"), rows[0]
        assert view["root"]["props"]["columns"] == 5
        view = port.press(session, view, "Browse Channel Videos", rows[0])
        assert [row["id"] for row in items(view, "Grid.Item")] == ["result-u9"]
        view = port.search(session, "dogs")
        assert args(seen[-2][3])["channelId"] == "UC1" and items(view, "Grid.Item")[0]["id"] == "result-u1"
        view = port.act(session, view["root"]["props"]["backActionId"])
        view = port.press(session, view, "Show Details", items(view, "Grid.Item")[1])
        port.press(session, view, "Open Channel in Browser")
        assert port.opened() == ["https://www.youtube.com/channel/UC2"]

        session, view = port.open("search-live", preferences={**prefs, "primaryaction": "browser"}, arguments={"query": "news"})
        row = items(view, "Grid.Item")[0]
        assert "4.3K watching" in row["subtitle"]
        assert row["actionIds"][0] == action(view, "Open Video in Browser", row)
        view = port.press(session, view, "Show Channel", row)
        assert view["title"] == "Channel UC1"

        session, view = port.open("popular-videos", preferences={**prefs, "view": "list", "griditemsize": "4"})
        assert [row["id"] for row in items(view)] == ["result-p1", "result-p2"]
        assert args(seen[-1][3])["chart"] == "mostPopular"


def test_youtube_explains_a_missing_key_and_a_spent_quota(data):
    quota = 403, {"error": {"code": 403, "message": f"quota for {KEY}", "errors": [{"reason": "quotaExceeded"}]}}
    invalid = 400, {"error": {"errors": [{"reason": "badRequest"}], "details": [{"reason": "API_KEY_INVALID"}]}}
    mode = {}
    with web(youtube_api(mode)) as (origin, seen), Host(data, "youtube", origin) as port:
        for command in ("search-videos", "search-channel", "search-live", "popular-videos"):
            expect_setup(port, command, "Add your YouTube API key", arguments={"query": "x"})
        assert not seen
        session, view = port.open("search-videos", preferences={"apikey": KEY})
        mode["reply"] = quota
        view = port.search(session, "cats")
        assert empty_view(view)["title"] == "Today's YouTube quota is used up"
        assert "midnight Pacific" in empty_view(view)["description"]
        for reply, text in BROKEN:
            mode["reply"] = reply
            view = port.press(session, view, "Refresh")
            assert text in empty_view(view)["description"], (reply, empty_view(view))
        mode["reply"] = invalid
        view = port.press(session, view, "Refresh")
        assert empty_view(view)["title"] == "The API key does not work"
        action(view, "Open Settings")
        mode["reply"] = None
        view = port.press(session, view, "Refresh")
        assert len(items(view, "Grid.Item")) == 2

        # A failure on a later page keeps what is already there.
        mode["reply"] = quota
        view = port.more(session)
        assert len(items(view, "Grid.Item")) == 3 and items(view, "Grid.Item")[0]["title"].startswith("Today's")
        assert port.press(session, view, "Show Channel")["message"].startswith("Today's YouTube quota is used up")
        mode["reply"] = 200, {"items": []}
        assert empty_view(port.search(session, "zzz"))["title"] == "Nothing found"
        # Very long text is cut before it is sent.
        port.search(session, "я" * 5000)
        assert len(args(seen[-1][3])["q"].encode()) <= 500


def test_youtube_quick_search_works_without_a_key(data):
    mode = {"suggest": (500, "")}
    with web(youtube_api(mode)) as (origin, seen), Host(data, "youtube", origin) as port:
        session, view = port.open("quick-search")
        assert empty_view(view)["title"] == "Search YouTube"
        view = port.search(session, "рок & ролл")
        assert titles(view) == ["рок & ролл"] and not seen, "Typed text left the computer without permission"
        port.press(session, view, "Search YouTube")
        assert unquote(port.opened()[-1]) == "https://www.youtube.com/results?search_query=рок & ролл"
        assert port.did("host.window.visibility") == [{"visible": False}]
        assert not (data / "library").exists(), "History was saved without permission"

        prefs = {"showSuggestions": True, "rememberSearchHistory": True}
        session, view = port.open("quick-search", preferences=prefs, arguments={"query": "cats"})
        assert titles(view) == ["cats"] and seen[-1][1] == "suggestqueries.google.com"
        mode["suggest"] = None
        view = port.press(session, view, "Refresh")
        assert titles(view) == ["cats", "cats live", "Cats channel"]
        port.press(session, view, "Open in Browser", items(view)[2])
        assert port.opened()[-1] == "https://www.youtube.com/@cats"
        port.press(session, view, "Search YouTube", items(view)[1])
        port.press(session, view, "Use as Search Text", items(view)[1])
        assert port.did("host.window.launchCommand") == [
            {"commandName": "quick-search", "launchContext": {"searchText": "cats live"}}]
        port.press(session, view, "Search YouTube", items(view)[0])

        view = port.search(session, "")
        assert titles(view)[:2] == ["cats", "cats live"]
        view = port.press(session, view, "Remove from History", items(view)[0])
        assert titles(view)[0] == "cats live"
        port.confirm = False
        assert port.press(session, view, "Clear Search History")["mode"] == "unchanged"
        port.confirm = True
        assert not items(port.press(session, view, "Clear Search History"))


def test_youtube_searches_selected_text(data):
    with Host(data, "youtube") as port:
        _, reply = port.open("search-selected-text")
        assert reply["message"] == "No text is selected" and not port.did("host.clipboard.read")
        port.clipboard = "from the clipboard"
        port.open("search-selected-text", preferences={"useClipboardFallback": True})
        assert port.opened()[-1].endswith("from%20the%20clipboard")
        port.selection = "выделено \U0001F3B5"
        _, reply = port.open("search-selected-text", preferences={"useClipboardFallback": True, "rememberSearchHistory": True})
        assert reply["mode"] == "no-view" and unquote(port.opened()[-1]).endswith("=выделено \U0001F3B5")
        assert titles(port.open("quick-search", preferences={"rememberSearchHistory": True})[1]) == ["выделено \U0001F3B5"]


# Twitch

TWITCH = {"clientId": "client-1", "authorization": f"Bearer {TOKEN}"}


def twitch_api(mode, followed=130):
    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "api.twitch.tv")
        assert header(headers, "Client-Id") == "client-1" and header(headers, "Authorization") == f"Bearer {TOKEN}"
        if mode.get("reply"):
            return mode["reply"]
        q, resource = args(query), path.removeprefix("/helix/")
        if resource == "search/channels":
            assert q["live_only"] == "true"
            last = "after" in q
            return 200, {"data": [{"id": "9" if last else "1", "broadcaster_login": "late" if last else "one", "display_name": "Стример",
                                   "game_name": "Chess", "title": "Игра \U0001F3AE", "is_live": True, "tags": ["Russian"],
                                   "started_at": "2024-01-01T00:00:00Z", "thumbnail_url": "https://static-cdn.jtvnw.net/a.png"},
                                  {"id": "2", "broadcaster_login": "../bad", "display_name": "Bad"}],
                         "pagination": {} if last else {"cursor": "NEXT"}}
        if resource == "search/categories":
            return 200, {"data": [{"id": "33", "name": "Chess & More", "box_art_url": "https://static-cdn.jtvnw.net/x-52x72.jpg"}]}
        if resource == "users":
            return 200, {"data": [{"id": "77"}]}
        if resource == "streams/followed":
            assert q["user_id"] == "77"
            return 200, {"data": mode.get("live", [stream("5", "five", 1200), stream("6", "six", 9000)])}
        if resource == "channels/followed":
            start = int(q.get("after", 0))
            page = [{"broadcaster_id": str(n), "broadcaster_login": f"user{n}", "broadcaster_name": f"User {n:03}"}
                    for n in range(5 + start, min(5 + start + 100, 5 + followed))]
            return 200, {"data": page, "pagination": {"cursor": "100"} if start == 0 and followed > 100 else {}}
        if resource == "channels":
            wanted = parse_qs(query)["broadcaster_id"]
            assert len(wanted) <= 100
            return 200, {"data": [{"broadcaster_id": key, "title": f"Last {key}", "game_name": "Go"} for key in wanted]}
        if resource == "videos":
            rows = [{"id": "111", "title": "Past", "type": "archive", "duration": "3h8m33s", "view_count": 5,
                     "created_at": "2024-01-01T00:00:00Z", "thumbnail_url": "https://a.tv/%{width}x%{height}.jpg"},
                    {"id": "222", "title": "Best bits", "type": "highlight", "duration": "9s", "view_count": 7,
                     "created_at": "2024-01-02T00:00:00Z", "thumbnail_url": ""}]
            return 200, {"data": [row for row in rows if q["type"] in ("all", row["type"])], "pagination": {}}
        raise AssertionError(path)

    return routes


def stream(key, login, viewers):
    return {"user_id": key, "user_login": login, "user_name": login.title(), "game_name": "Chess", "title": f"Stream *{login}*",
            "viewer_count": viewers, "started_at": "2024-01-01T00:00:00Z", "language": "en", "tags": ["Fun"],
            "thumbnail_url": "https://static-cdn.jtvnw.net/live-{width}x{height}.jpg"}


def test_twitch_finds_streams_and_games(data):
    with web(twitch_api({})) as (origin, seen), Host(data, "twitch", origin) as port:
        session, view = port.open("index", preferences=TWITCH)
        assert empty_view(view)["title"] == "Search Twitch" and not seen
        view = port.search(session, "игра & чай")
        assert args(seen[-1][3])["query"] == "игра & чай"
        assert titles(view) == ["Стример"], "A channel with an unusable login was listed"
        row = items(view)[0]
        assert row["subtitle"] == "Chess \u00b7 Игра \U0001F3AE"
        view = port.more(session)
        assert len(items(view)) == 2 and args(seen[-1][3])["after"] == "NEXT"
        row = items(view)[0]
        port.press(session, view, "Open Stream in Browser", row)
        port.press(session, view, "Open Chat", row)
        assert port.opened() == ["https://www.twitch.tv/one", "https://www.twitch.tv/popout/one/chat?popout="]
        assert port.press(session, view, "Copy URL", row)["message"] == "Copied"
        view = port.search(session, "")
        assert [row["id"] for row in items(view)] == ["recent-1"] and not items(view)[0]["accessories"]
        view = port.press(session, view, "Remove from Recents", items(view)[0])
        assert not items(view)

        session, view = port.open("game", preferences=TWITCH)
        view = port.search(session, "chess")
        tile = items(view, "Grid.Item")[0]
        assert tile["content"] == {"source": "https://static-cdn.jtvnw.net/x-285x380.jpg"}
        port.press(session, view, "Open Category in Browser", tile)
        assert port.opened()[-1] == "https://www.twitch.tv/directory/game/Chess%20%26%20More"
        view = port.search(session, "")
        port.confirm = False
        assert port.press(session, view, "Clear Recents")["mode"] == "unchanged"
        port.confirm = True
        assert not items(port.press(session, view, "Clear Recents"), "Grid.Item")


def test_twitch_lists_followed_channels_and_their_videos(data):
    with web(twitch_api({})) as (origin, seen), Host(data, "twitch", origin) as port:
        session, view = port.open("following", preferences=TWITCH)
        rows = items(view)
        assert [row["title"] for row in rows[:3]] == ["Six", "Five", "User 007"], "Live channels come first, by viewers"
        assert len(rows) == 100 and view["root"]["props"]["isShowingDetail"] is True
        detail = next(n for n in nodes(view["root"]) if n["type"] == "List.Item.Detail")
        assert "![](https://static-cdn.jtvnw.net/live-640x360.jpg)" in detail["props"]["markdown"]
        assert "Stream \\*six\\*" in detail["props"]["markdown"]
        facts = [(n["props"]["title"], n["props"]["text"]) for n in nodes(detail) if n["type"].endswith("Label")]
        assert ("Viewers", "9,000") in facts and ("Category", "Chess") in facts and ("Language", "EN") in facts
        assert len(items(port.more(session))) == 130
        spent = len(seen)
        view = port.search(session, "user 134")
        assert titles(view) == ["User 134"] and len(seen) == spent, "Filtering must not ask Twitch"
        assert items(view)[0]["subtitle"] == "Go"
        port.press(session, view, "Open Channel in Browser", items(view)[0])
        assert port.opened() == ["https://www.twitch.tv/user134"]

        view = port.press(session, view, "Show Videos", items(view)[0])
        assert titles(view) == ["Past", "Best bits"] and args(seen[-1][3])["user_id"] == "134"
        assert "3:08:33" in [part["text"] for part in items(view)[0]["accessories"]]
        view = port.act(session, dropdown(view, "highlight"), value="highlight")
        assert titles(view) == ["Best bits"]
        port.press(session, view, "Open Video in Browser", items(view)[0])
        assert port.opened()[-1] == "https://www.twitch.tv/videos/222"
        view = port.act(session, view["root"]["props"]["backActionId"])
        assert titles(view) == ["User 134"]


def test_twitch_failures_are_explained_and_refresh_recovers(data):
    mode = {}
    with web(twitch_api(mode, followed=3)) as (origin, seen), Host(data, "twitch", origin) as port:
        for command in ("index", "game", "following"):
            expect_setup(port, command, "Connect your Twitch account")
        _, reply = port.open("live")
        assert reply["message"].startswith("Connect your Twitch account") and port.tray is None and not seen
        mode["reply"] = 401, {"message": f"Invalid OAuth token {TOKEN}"}
        session, view = port.open("following", preferences=TWITCH)
        assert empty_view(view)["title"] == "Twitch did not accept the sign-in"
        action(view, "Open Settings")
        for reply, text in BROKEN:
            mode["reply"] = reply
            view = port.press(session, view, "Refresh")
            assert text in empty_view(view)["description"], (reply, empty_view(view))
        mode["reply"] = None
        assert len(items(port.press(session, view, "Refresh"))) == 3
        mode["reply"] = 200, {"data": []}
        session, _ = port.open("index", preferences=TWITCH)
        assert empty_view(port.search(session, "zzz"))["title"] == "Nothing found"


def pump(port, ready, seconds=40):
    """Serves the extension's own host calls until `ready()`."""
    session, _ = port.open("following" if port.slug == "twitch" else "recent")
    limit = time.time() + seconds
    while not ready():
        assert time.time() < limit, "The background work did not happen"
        port.refresh(session)
        time.sleep(0.05)
    port.dispose(session)


def test_twitch_live_menu_updates_opens_restarts_and_stops(data):
    mode = {}
    with web(twitch_api(mode)) as (origin, _), Host(data, "twitch", origin) as port:
        _, reply = port.open("live", preferences=TWITCH)
        assert reply["message"].startswith("2 followed channels are live")
        assert (port.tray["title"], port.tray["tooltip"]) == ("2", "Twitch: 2 followed channels live")
        assert port.tray_titles()[1:3] == ["Six - Chess - 9K", "Five - Chess - 1.2K"]
        assert port.did("host.background.retain") == [{"key": "live", "durable": True, "data": {}}]
        port.menu("watch:five")
        assert port.opened() == ["https://www.twitch.tv/five"]
        port.menu("watch:nobody")
        assert "This channel is no longer live" in port.tray_titles()
        mode["reply"] = 500, ""
        pump(port, lambda: port.tray["title"] == "!")
        mode.update(reply=None, live=[])
        pump(port, lambda: port.tray["title"] == "0")
        assert any(entry.get("commandName") == "following" for entry in port.tray["items"])

    # Tezbar starts again and hands back only the lease: the sign-in comes from the vault.
    mode["live"] = [stream("5", "five", 10)]
    with web(twitch_api(mode)) as (origin, _), Host(data, "twitch", origin) as port:
        assert port.request("background.activate", key="live", data={}) is True
        assert port.tray["title"] == "1"
        port.menu("refresh")
        port.menu("remove")
        assert port.tray is None and port.did("host.background.release") == [{"key": "live"}]
        assert not list(data.glob("live.*"))


def test_twitch_streamlink_gets_plain_arguments(data):
    script, seen_args = data / "player.py", data / "args.json"
    script.write_text(
        "import json, sys, time\n"
        f"open({str(seen_args)!r}, 'w', encoding='utf-8').write(json.dumps(sys.argv[1:]))\n"
        "if 'worst' in sys.argv:\n    print('[cli] Found plugin'); print('error: No playable streams found'); sys.exit(1)\n"
        "time.sleep(16)\n", encoding="utf-8")
    if os.name == "nt":
        program = data / "fake streamlink.cmd"
        program.write_text(f'@"{sys.executable}" "{script}" %*\n', encoding="utf-8")
    else:
        program = data / "fake streamlink"
        program.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{script}" "$@"\n', encoding="utf-8")
        program.chmod(0o755)
    config = data / "my config.txt"
    config.write_text("", encoding="utf-8")
    prefs = {**TWITCH, "primaryaction": "streamlink", "streamlink": str(program), "lowlatency": True, "streamlinkConfig": str(config)}
    with web(twitch_api({})) as (origin, _), Host(data, "twitch", origin) as port:
        session, _ = port.open("index", preferences={**prefs, "quality": "worst"})
        view = port.search(session, "one")
        row = items(view)[0]
        assert row["actionIds"][0] == action(view, "Watch in Streamlink", row)
        reply = port.press(session, view, "Watch in Streamlink", row)
        assert reply["message"] == "Streamlink stopped: error: No playable streams found", reply

        session, _ = port.open("index", preferences={**prefs, "quality": "720p"})
        view = port.search(session, "one")
        assert port.press(session, view, "Watch in Streamlink")["message"] == "Playing in Streamlink"
        assert json.loads(seen_args.read_text(encoding="utf-8")) == [
            "twitch.tv/one", "720p", "--twitch-low-latency", "--config", str(config)]
        port.dispose(session)
        # The lease keeps the extension, and so the player, alive exactly as long as needed.
        pump(port, lambda: port.did("host.background.release"))
        assert port.did("host.background.retain") == [{"key": "player", "durable": False, "data": {}}]

        session, _ = port.open("index", preferences={**prefs, "streamlink": str(data / "missing.exe")})
        view = port.search(session, "one")
        assert "does not exist" in port.press(session, view, "Watch in Streamlink")["message"]


# MeTube

def test_metube_sends_the_clipboard_link(data):
    answer = {"reply": (200, {"status": "ok"})}
    with web(lambda *_: answer["reply"]) as (origin, seen), Host(data, "metube", origin) as port:
        prefs = {"metubeUrl": "http://nas/tools/metube/", "quality": "1080", "format": "mp4"}
        assert port.open("clipboard-to-metube", preferences=prefs)[1]["message"] == "The clipboard has no text"
        for text in ("просто текст", "file:///c:/secret.txt", "javascript:alert(1)", "https://a.com\nhttps://b.com"):
            port.clipboard = text
            assert "web address" in port.open("clipboard-to-metube", preferences=prefs)[1]["message"], text
        assert not seen
        port.clipboard = " https://youtu.be/abc?t=1 "
        assert port.open("clipboard-to-metube", preferences=prefs)[1]["message"] == "Added to MeTube"
        method, host, path, _, _, body = seen[0]
        assert (method, host, path) == ("POST", "nas", "/tools/metube/add") and len(seen) == 1
        assert json.loads(body) == {"url": "https://youtu.be/abc?t=1", "quality": "1080", "format": "mp4"}
        answer["reply"] = 200, {"status": "error", "msg": "Unsupported URL"}
        assert port.open("clipboard-to-metube", preferences=prefs)[1]["message"] == "MeTube could not add this link: Unsupported URL"


def test_metube_form_keeps_input_and_recovers(data):
    answer = {}
    with web(lambda *_: answer["reply"]) as (origin, seen), Host(data, "metube", origin) as port:
        session, view = port.open("add-to-metube", preferences={"format": "opus"})

        def values(view):
            return {n["props"]["id"]: n["props"].get("value") for n in nodes(view["root"]) if n["props"].get("id")}

        def note(view):
            return next(p["text"] for p in items(view, "Form.Description"))

        assert values(view) == {"url": "", "quality": "best", "format": "opus"}
        assert "opus" in [option["value"] for option in items(view, "Form.Dropdown.Item")]
        view = port.press(session, view, "Add to MeTube", url="not a link", quality="720", format="mp3")
        assert "full web address" in note(view) and not seen
        assert values(view) == {"url": "not a link", "quality": "720", "format": "mp3"}
        fields = {"url": "https://example.com/видео", "quality": "720", "format": "mp3"}
        for reply, text in [((500, ""), "HTTP 500"), ((404, "x"), "not like MeTube"), ((200, "<html>"), "not like MeTube"),
                            ((401, ""), "sign-in"), ((302, "", {"Location": "/login"}), "redirects"), ((429, {}), "rate limiting")]:
            answer["reply"] = reply
            view = port.press(session, view, "Add to MeTube", **fields)
            assert text in note(view) and values(view)["url"] == fields["url"], (reply, note(view))
        answer["reply"] = 200, {"status": "ok"}
        view = port.press(session, view, "Add to MeTube", **fields)
        assert note(view).startswith("Added to MeTube") and values(view) == {"url": "", "quality": "720", "format": "mp3"}
        assert seen[-1][1] == "localhost" and json.loads(seen[-1][5])["format"] == "mp3"
        port.press(session, view, "Open MeTube")
        assert port.opened() == ["http://localhost:8081/"]
        port.press(session, view, "Open Settings")
        session, view = port.open("add-to-metube", preferences={"metubeUrl": "ftp://nas"})
        assert "not a web address" in note(port.press(session, view, "Add to MeTube", **fields))


def test_metube_says_when_the_server_is_off(data):
    with web(lambda *_: (200, {})) as (origin, _):
        pass
    with Host(data, "metube", origin) as port:
        port.clipboard = "https://example.com/v"
        assert port.open("clipboard-to-metube")[1]["message"].startswith("Could not reach your MeTube server")


# Last.fm

LASTFM = {"apikey": KEY, "username": "тест user", "apiSecret": SECRET, "limit": "3"}


def lastfm_track(name, playing=False, **extra):
    return {"name": name, "artist": {"#text": "Кино"}, "album": {"#text": "Группа крови"},
            "url": f"https://www.last.fm/music/Kino/_/{len(name)}",
            "image": [{"size": "extralarge", "#text": "https://lastfm.freetls.fastly.net/i/u/300x300/a.png"}],
            **({"@attr": {"nowplaying": "true"}} if playing else {"date": {"uts": "1700000000"}}), **extra}


def lastfm_api(mode):
    def routes(method, host, path, query, headers, body):
        assert (host, path) == ("ws.audioscrobbler.com", "/2.0/")
        if mode.get("reply"):
            return mode["reply"]
        q = args(query) if method == "GET" else args(body.decode())
        assert q["api_key"] == KEY and q["format"] == "json"
        name = q["method"]
        if method == "POST":
            signed = "".join(k + q[k] for k in sorted(q) if k not in ("api_sig", "format"))
            assert q["api_sig"] == md5((signed + SECRET).encode()).hexdigest(), "Wrong signature"
            if name == "auth.getToken":
                return 200, {"token": TOKEN}
            if name == "auth.getSession":
                assert q["token"] == TOKEN
                return mode.get("session") or (200, {"session": {"name": "someone", "key": "synthetic-session-4"}})
            assert name in ("track.love", "track.unlove") and q["sk"] == "synthetic-session-4", q
            mode.setdefault("loves", []).append((name, q["artist"], q["track"]))
            return mode.get("love") or (200, {})
        if name == "track.getInfo":
            return 200, {"track": {"userloved": "0", "userplaycount": "12", "listeners": "3456", "duration": "187000",
                                   "toptags": {"tag": [{"name": "rock"}]}}}
        assert q["user"] == "тест user"
        if name == "user.getrecenttracks":
            return 200, {"recenttracks": {"track": mode.get("recent", [lastfm_track("Song (Remastered)", True), lastfm_track("Older")])}}
        assert q["limit"] in ("3", "6")
        plays = {"playcount": "1234", "artist": {"name": "Кино"}}
        kind = {"user.gettoptracks": "track", "user.gettopartists": "artist", "user.gettopalbums": "album"}[name]
        rows = {"track": [lastfm_track("Top", **plays), lastfm_track("Second", **plays)],
                "artist": [{"name": "Кино", "playcount": "5", "url": "https://www.last.fm/music/Kino", "image": []}],
                # One result arrives as an object, not as a list.
                "album": {"name": "Ночь", "url": "https://www.last.fm/music/Kino/Night", "image": [], **plays}}[kind]
        return 200, {f"top{kind}s": {kind: rows}}

    return routes


def test_lastfm_lists_songs_artists_and_albums(data):
    with web(lastfm_api({})) as (origin, seen), Host(data, "lastfm", origin) as port:
        session, view = port.open("songs", preferences=LASTFM)
        assert titles(view, "Grid.Item") == ["1. Top", "2. Second"]
        assert items(view, "Grid.Item")[0]["subtitle"].startswith("Кино \u00b7 1,234 plays")
        assert args(seen[-1][3])["period"] == "7day" and args(seen[-1][3])["limit"] == "3"
        view = port.act(session, dropdown(view, "6month"), value="6month")
        assert args(seen[-1][3])["period"] == "6month"
        row = items(view, "Grid.Item")[0]
        for title in ("Open on Last.fm", "Open Artist", "Open Album"):
            port.press(session, view, title, row)
        assert port.opened() == ["https://www.last.fm/music/Kino/_/3", "https://www.last.fm/music/Kino",
                                 "https://www.last.fm/music/Kino/%D0%93%D1%80%D1%83%D0%BF%D0%BF%D0%B0+%D0%BA%D1%80%D0%BE%D0%B2%D0%B8"]
        assert port.press(session, view, "Copy Name", row)["message"] == "Copied"
        assert port.did("host.clipboard.write") == [{"text": "Кино - Top"}]

        assert titles(port.open("artists", preferences=LASTFM)[1], "Grid.Item") == ["1. Кино"]
        assert titles(port.open("albums", preferences=LASTFM)[1], "Grid.Item") == ["1. Ночь"]
        view = port.open("recent", preferences=LASTFM)[1]
        assert titles(view, "Grid.Item") == ["Song (Remastered)", "Older"]
        assert items(view, "Grid.Item")[0]["subtitle"].endswith("Playing now")
        view = port.open("combined", preferences=LASTFM)[1]
        assert titles(view, "Grid.Section") == ["Top songs", "Recent songs"] and len(items(view, "Grid.Item")) == 4


def test_lastfm_failures_never_show_the_address(data):
    mode = {}
    with web(lastfm_api(mode)) as (origin, seen), Host(data, "lastfm", origin) as port:
        for command in ("songs", "recent", "artists", "albums", "combined"):
            expect_setup(port, command, "Set up Last.fm")
        assert port.open("menubar")[1]["message"].startswith("Set up Last.fm") and not seen
        session, view = port.open("songs", preferences=LASTFM)
        for reply, title in [((403, {"error": 10, "message": f"Invalid {KEY}"}), "The API key does not work"),
                             ((404, {"error": 6}), "Last.fm does not know this user"), ((400, {"error": 29}), "Too many requests"),
                             ((403, {"error": 17}), "This profile is private")]:
            mode["reply"] = reply
            view = port.press(session, view, "Refresh")
            assert empty_view(view)["title"] == title
        for reply, text in BROKEN:
            mode["reply"] = reply
            view = port.press(session, view, "Refresh")
            assert text in empty_view(view)["description"], (reply, empty_view(view))
        mode["reply"] = None
        assert len(items(port.press(session, view, "Refresh"), "Grid.Item")) == 2
        mode["recent"] = []
        assert empty_view(port.open("recent", preferences=LASTFM)[1])["title"] == "Nothing here yet"
    with Host(data, "lastfm", origin) as port:  # The server is gone now.
        view = port.open("songs", preferences=LASTFM)[1]
        assert "Could not reach" in empty_view(view)["description"]


def test_lastfm_now_playing_connects_and_loves(data):
    mode = {}
    secrets = (KEY, SECRET, TOKEN, "synthetic-session-4")
    with web(lastfm_api(mode)) as (origin, _), Host(data, "lastfm", origin, secrets=secrets) as port:
        session, view = port.open("now-playing", preferences=LASTFM)
        text = view["root"]["props"]["markdown"]
        assert "# Song \\(Remastered\\)" in text and "Кино" in text and "![](https://lastfm" in text
        facts = {n["props"]["title"]: n["props"]["text"] for n in nodes(view["root"]) if n["type"] == "Detail.Metadata.Label"}
        assert (facts["Played"], facts["Your Plays"], facts["Length"], facts["Loved"]) == ("Playing now", "12", "3:07", "No")
        assert port.refresh(session)["mode"] == "unchanged"

        view = port.press(session, view, "Connect Last.fm to Love Tracks")
        assert port.opened()[-1] == f"https://www.last.fm/api/auth/?api_key={KEY}&token={TOKEN}"
        mode["session"] = 403, {"error": 14, "message": "not authorized"}
        view = port.press(session, view, "Finish Connecting")
        assert "Access is not allowed yet" in view["root"]["props"]["markdown"]
        mode["session"] = None
        view = port.press(session, view, "Finish Connecting")
        assert "Last\\.fm is connected" in view["root"]["props"]["markdown"]
        view = port.press(session, view, "Love Track")
        view = port.press(session, view, "Remove Love")
        assert mode["loves"] == [("track.love", "Кино", "Song (Remastered)"), ("track.unlove", "Кино", "Song (Remastered)")]
        mode["love"] = 500, ""
        assert "HTTP 500" in port.press(session, view, "Love Track")["message"]

        # The next song appears by itself; a failed check leaves the screen alone.
        mode["reply"] = 500, ""
        assert port.refresh(session)["mode"] == "unchanged"
        mode.update(reply=None, love=None, recent=lastfm_track("Next", True))
        view = port.refresh(session)
        assert "# Next" in view["root"]["props"]["markdown"]
        port.confirm = False
        assert port.press(session, view, "Disconnect Last.fm")["mode"] == "unchanged"
        port.confirm = True
        view = port.press(session, view, "Disconnect Last.fm")
        action(view, "Connect Last.fm to Love Tracks")
        assert not list(data.glob("account.*"))

        mode["reply"] = 503, ""
        session, view = port.open("now-playing", preferences=LASTFM)
        assert "HTTP 503" in view["root"]["props"]["markdown"]
        mode["reply"] = None
        view = port.press(session, view, "Refresh")
        assert "# Next" in view["root"]["props"]["markdown"]
        view = port.open("now-playing", preferences={**LASTFM, "username": ""})[1]
        assert "Set up Last" in view["root"]["props"]["markdown"]
        action(view, "Open Settings")
        assert "API secret is missing" in port.press(
            *port.open("now-playing", preferences={**LASTFM, "apiSecret": ""}),
            "Connect Last.fm to Love Tracks")["message"]


def test_lastfm_menu_follows_the_music(data):
    mode = {}
    prefs = {**LASTFM, "cleanupSongTitle": True, "nowPlayingLength": "0"}
    with web(lastfm_api(mode)) as (origin, _), Host(data, "lastfm", origin) as port:
        _, reply = port.open("menubar", preferences=prefs)
        assert reply["message"].startswith("Last.fm is in the")
        assert (port.tray["title"], port.tray["tooltip"]) == ("Song - Кино", "Кино - Song (Remastered)")
        assert port.did("host.background.retain") == [{"key": "menubar", "durable": True, "data": {}}]
        port.menu("open:playing")
        port.menu("open:1")
        assert port.opened() == ["https://www.last.fm/music/Kino/_/17", "https://www.last.fm/music/Kino/_/5"]
        mode["reply"] = 200, {"error": 10}
        pump(port, lambda: "The API key does not work" in port.tray_titles())
        mode.update(reply=None, recent=[lastfm_track("Older")])
        pump(port, lambda: "Nothing is playing" in port.tray_titles())
        assert port.tray["title"] == ""
    with web(lastfm_api(mode)) as (origin, _), Host(data, "lastfm", origin) as port:
        mode["recent"] = [lastfm_track("Again", True)]
        assert port.request("background.activate", key="menubar", data={}) is True
        assert port.tray["title"] == "Again - Кино"
        port.menu("remove")
        assert port.tray is None and not list(data.glob("menubar.*"))


# Soundboard

def silent_mp3(frames=8, tag=True):
    """Valid MPEG-1 Layer III frames without any sound in them, about 26 ms each."""
    sound = (b"\xff\xfb\x90\x00" + bytes(413)) * frames
    return (b"ID3\x04\x00\x00\x00\x00\x01\x00" + bytes(128) if tag else b"") + sound


def add_sound(port, session, view, path, **values):
    view = port.press(session, view, "Add Sound")
    fields = {"path": [str(path)], "title": "", "icon": "Bell", "favourite": "0", **values}
    return port.press(session, view, "Add Sound", **fields)


def test_soundboard_adds_plays_and_arranges_sounds(data):
    folder = data / "мои звуки"
    folder.mkdir()
    for name in ("привет \U0001F3B5.mp3", "two.mp3"):
        (folder / name).write_bytes(silent_mp3(120))
    (folder / "long.mp3").write_bytes(silent_mp3(400, tag=False))
    with Host(data, "soundboard") as port:
        session, view = port.open("index")
        assert empty_view(view)["title"] == "No sounds yet"
        view = add_sound(port, session, view, folder / "привет \U0001F3B5.mp3", favourite="3")
        assert titles(view) == ["привет \U0001F3B5"] and items(view)[0]["accessories"] == [{"text": "Favourite 3"}]
        view = add_sound(port, session, view, folder / "two.mp3", title="Second", favourite="3")
        assert [row["accessories"] for row in items(view)] == [[], [{"text": "Favourite 3"}]]

        view = port.press(session, view, "Play Sound", items(view)[0])
        assert port.played == [silent_mp3(120, tag=False)], "The tag in front is left out"
        assert not list(data.glob("sound-*")), "The temporary copy stayed behind"
        assert items(view)[0]["accessories"][0] == {"text": "Playing"}
        limit = time.time() + 20
        while (view := port.refresh(session))["mode"] == "unchanged" and time.time() < limit:
            time.sleep(0.1)
        assert view["mode"] == "view" and items(view)[0]["accessories"] == []
        time.sleep(1)
        assert port.refresh(session)["mode"] == "unchanged"
        assert any(event["event"] == "session.invalidated" for event in port.events), "The app was not told that the sound ended"

        view = add_sound(port, session, view, folder / "long.mp3")
        view = port.press(session, view, "Play Sound", items(view)[2])
        assert items(view)[2]["actionIds"][0] == action(view, "Stop Sound", items(view)[2])
        view = port.press(session, view, "Stop Sound", items(view)[2])
        assert len(port.did("host.audio.stop")) == 1 and items(view)[2]["accessories"] == []

        view = port.press(session, view, "Move Up", items(view)[2])
        assert titles(view) == ["привет \U0001F3B5", "long", "Second"]
        view = port.press(session, view, "Move Down", items(view)[0])
        edit = port.press(session, view, "Edit Sound", items(view)[1])
        view = port.press(session, edit, "Save Sound", path=[str(folder / "two.mp3")], title="Новое имя", icon="Star", favourite="0")
        assert titles(view) == ["long", "Новое имя", "Second"] and items(view)[1]["icon"] == "Star"

        port.confirm = False
        assert port.press(session, view, "Remove Sound", items(view)[0])["mode"] == "unchanged"
        port.confirm = True
        view = port.press(session, view, "Remove Sound", items(view)[0])
        assert titles(view) == ["Новое имя", "Second"] and (folder / "long.mp3").exists()
        view = port.press(session, view, "Show as Grid")
        assert titles(view, "Grid.Item") == ["Новое имя", "Second"]
        (folder / "two.mp3").unlink()
        view = port.press(session, view, "Refresh")
        assert "File not found" in items(view, "Grid.Item")[0]["subtitle"]
        assert port.press(session, view, "Play Sound")["message"] == "The sound file is no longer there"
    with Host(data, "soundboard") as port:
        assert len(items(port.open("index")[1], "Grid.Item")) == 2
        assert items(port.open("index", preferences={"layout": "grid"})[1], "Grid.Item")


def test_soundboard_refuses_what_the_app_cannot_play(data):
    files = {"a.wav": b"RIFF....WAVEfmt ", "b.mp3": "не звук".encode(), "c.mp3": b"", "d.mp3": silent_mp3(21_000, tag=False)}
    for name, content in files.items():
        (data / name).write_bytes(content)
    with Host(data, "soundboard") as port:
        session, view = port.open("index")
        form = port.press(session, view, "Add Sound")

        def note(path):
            nonlocal form
            form = port.press(session, form, "Add Sound", path=path, title="T", icon="Bell", favourite="2")
            return items(form, "Form.Description")[0]["text"]

        assert "WAV" in note([str(data / "a.wav")])
        assert "Only MP3" in note([str(data / "b.mp3")]) and "Only MP3" in note([str(data / "c.mp3")])
        assert "too long" in note([str(data / "d.mp3")])
        assert "no longer there" in note(str(data / "none.mp3"))
        assert note([]) == "Choose an MP3 file." and note(["relative.mp3"]) == "Choose an MP3 file."
        assert items(form, "Form.TextField")[0]["value"] == "T"
        view = port.act(session, form["root"]["props"]["backActionId"])
        assert empty_view(view)["title"] == "No sounds yet" and not port.played


def test_soundboard_favourites_play_until_the_end(data):
    commands = ["favorite1", "favorite2", "favorite3", "favorite4", "favorite5",
                "favorite6", "favorite7", "favorite8", "favorite9", "favorite10"]
    with Host(data, "soundboard") as port:
        for number, command in enumerate(commands, 1):
            assert port.open(command)[1]["message"] == f"Favourite {number} has no sound yet. Choose one in Sounds."
        session, view = port.open("index")
        for number in range(1, 11):
            path = data / f"s{number}.mp3"
            path.write_bytes(silent_mp3(4 + number))
            view = add_sound(port, session, view, path, title=f"Sound {number}", favourite=str(number))
        for number, command in enumerate(commands, 1):
            began = time.time()
            _, reply = port.open(command, preferences={"closeOnTrigger": number == 10})
            assert reply == {"ok": True, "mode": "no-view", "message": f"Played Sound {number}"}
            assert time.time() - began >= (4 + number) * 0.026, "The command ended before its sound"
            assert port.played[-1] == silent_mp3(4 + number, tag=False)
        assert len(port.played) == 10 and port.did("host.window.visibility") == [{"visible": False}]
        port.effects["host.audio.play"] = RuntimeError("No sound device")
        assert port.open("favorite1")[1]["message"] == "No sound device"


def test_soundboard_says_when_the_app_is_too_old_for_sound(data):
    (data / "s.mp3").write_bytes(silent_mp3())
    with Host(data, "soundboard", features=()) as port:
        session, view = port.open("index")
        view = add_sound(port, session, view, data / "s.mp3")
        assert "Update Tezbar" in port.press(session, view, "Play Sound")["message"] and not port.played


if __name__ == "__main__":
    run(globals())
