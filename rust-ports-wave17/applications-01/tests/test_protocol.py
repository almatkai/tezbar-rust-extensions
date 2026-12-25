"""Protocol tests for the applications-01 lane. Run through tools/verify.py.

Every request goes to a local server and every link, copy, paste and question to this file, so
nothing here can reach an account, a shop, a meeting, a browser or the clipboard. Tests whose name
starts with `test_encrypted_` save a private value and need the encryption of the system to work.
"""
import base64
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import re
import socket
import struct
import sys
from threading import Thread
from urllib.parse import parse_qs, parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        try:
            sent = json.loads(body) if body else None
        except ValueError:
            sent = dict(parse_qsl(body.decode()))
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(data, slug, site, secrets=(), effects=None, env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True, "host.shell.reveal": True,
            "host.clipboard.read": "", "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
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


def item(view, title):
    found = [i for i in items(view) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), **values)


def choose(port, session, view, value):
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def notice(reply):
    return " ".join(f"{e.get('title') or ''} {e.get('message') or ''}" for e in reply.get("effects") or [])


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def offers(view, row):
    ids = item(view, row)["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def facts(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, "List.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def asked(port):
    return calls(port, "host.dialog.confirm")


def opened(port):
    return [params["target"] for params in calls(port, "host.shell.open")]


def copied(port):
    return calls(port, "host.clipboard.write")[-1]["text"]


def fails_then_recovers(port, site, command, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [((503, "<h1>down</h1>"), "HTTP 503"), ((200, "no json"), "not valid JSON"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view) and not titles(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


# --- small ones -------------------------------------------------------------------------------

def test_clear_clipboard(data):
    with drive(data, "clear-clipboard", Site({})) as port:
        _, reply = port.open("index")
        assert reply["mode"] == "no-view" and [params["text"] for params in calls(port, "host.clipboard.write")] == [""]
        port.effects["host.clipboard.write"] = False
        port.open("index", error="could not clear")


def test_dashlane(data):
    with drive(data, "dashlane", Site({})) as port:
        _, reply = port.open("open-dashlane")
        assert reply["mode"] == "no-view" and opened(port) == ["https://app.dashlane.com/"]
        port.effects["host.shell.open"] = False
        port.open("open-dashlane", error="could not open")


def test_twitter_trendscast(data):
    with drive(data, "twitter-trendscast", Site({})) as port:
        session, view = port.open("twitter-trendscast")
        assert len(titles(view)) == 4
        press(port, session, view, "Open in Browser", "Media from people you follow")
        address = urlsplit(opened(port)[-1])
        assert address.netloc == "x.com" and parse_qs(address.query)["q"] == ["filter:media filter:follows"]
        press(port, session, view, "Copy Link", "Posts from verified accounts")
        assert "filter%3Averified" in copied(port)


def test_microsoft_azure(data):
    with drive(data, "microsoft-azure", Site({})) as port:
        session, view = port.open("console")
        assert len(titles(view)) > 90 and "Compute" in titles(view, "List.Section")
        press(port, session, view, "Open in Azure Portal", "Virtual Machines")
        assert opened(port)[-1] == "https://portal.azure.com/#view/HubsExtension/BrowseResource/resourceType/Microsoft.Compute%2FVirtualMachines"
        press(port, session, view, "Copy Link", "Key Vaults")
        assert copied(port).endswith("Microsoft.KeyVault%2Fvaults")
        press(port, session, view, "Open Azure Portal")
        assert opened(port)[-1] == "https://portal.azure.com/"


def test_typographer(data):
    prefs = {"LANGUAGE": "ru", "HTML_ENTITIES": "default"}
    effects = {"host.selection.read": 'Он сказал: "Привет" - и ушёл...', "host.clipboard.pasteText": True}
    with drive(data, "typographer", Site({}), effects=effects) as port:
        _, reply = port.open("index", preferences=prefs)
        pasted = calls(port, "host.clipboard.pasteText")
        assert reply["mode"] == "no-view" and len(pasted) == 1
        assert pasted[0]["text"].replace("\u00a0", " ") == "Он сказал: «Привет» — и ушёл…"
        port.open("index", preferences={"LANGUAGE": "en-US", "HTML_ENTITIES": "name"})
        assert "&ldquo;" in calls(port, "host.clipboard.pasteText")[-1]["text"]
        port.effects["host.selection.read"] = "слово 👍"
        _, reply = port.open("index", preferences=prefs)
        assert "Nothing" in reply["message"] and len(calls(port, "host.clipboard.pasteText")) == 2
        for empty in ["", " \n", None, RuntimeError("no selection")]:
            port.effects["host.selection.read"] = empty
            port.open("index", preferences=prefs, error="No text is selected")
        port.effects["host.selection.read"] = "я" * 600_000
        port.open("index", preferences=prefs, error="too long")


def test_cursor(data):
    index = "# Docs\n- [Start — Welcome](https://docs.grok.com/build.md): x\n- [Rules — Правила 😀](https://docs.grok.com/build/rules.md)\n- [API](https://docs.grok.com/api.md)\n"
    site = Site({"GET docs.grok.com/llms.txt": lambda *_: (200, index)})
    with drive(data, "cursor", site) as port:
        site.down = (503, "<h1>")
        session, view = port.open("index")
        assert "HTTP 503" in says(view)
        site.down = (200, "nothing here")
        view = press(port, session, view, "Refresh")
        assert "No Pages Found" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Welcome", "Правила 😀"]
        before = len(site.calls)
        view = port.search(session, "ПРАВИЛА")
        assert titles(view) == ["Правила 😀", "Search the documentation for “ПРАВИЛА”"] and len(site.calls) == before
        press(port, session, view, "Open Page", "Правила 😀")
        assert opened(port)[-1] == "https://docs.grok.com/build/rules"
        view = port.search(session, "a & b")
        press(port, session, view, "Search in Browser")
        assert opened(port)[-1] == "https://docs.grok.com/build?q=a%20%26%20b"


# --- X (Twitter) downloads --------------------------------------------------------------------

def pictures():
    video = bytes(range(256)) * 40_000  # more than one part of 8 MiB

    def ranged(query, _, headers):
        first, last = map(int, headers["range"].removeprefix("bytes=").split("-"))
        part = video[first:last + 1]
        return 206, part, {"Content-Type": "video/mp4", "Content-Range": f"bytes {first}-{first + len(part) - 1}/{len(video)}"}

    def image(query, *_):
        assert query == {"format": "png", "name": "orig"}, query
        return 200, b"PNG", {"Content-Type": "image/png"}
    media = [{"type": "image", "url": "https://pbs.twimg.com/media/A.png"}, {"type": "video", "url": "https://video.twimg.com/v/a.mp4?tag=1"}]
    return Site({
        "GET api.vxtwitter.com/jack/status/20": {"media_extended": media, "user_screen_name": "jack", "date_epoch": 1_700_000_000},
        "GET api.vxtwitter.com/i/status/21": {"media_extended": media[:1], "user_screen_name": "Anna_1", "date_epoch": 1_700_000_000},
        "GET api.vxtwitter.com/jack/status/22": {"media_extended": []},
        "GET api.vxtwitter.com/jack/status/23": {"media_extended": [{"type": "image", "url": "https://pbs.twimg.com/media/gone.jpg"}, media[1]]},
        "GET pbs.twimg.com/media/A": image, "GET video.twimg.com/v/a.mp4": ranged,
    }), video


def test_twitter_video_downloader_form(data):
    site, video = pictures()
    folder = data / "Загрузки 😀"
    prefs = {"downloadFolder": str(folder)}
    effects = {"host.clipboard.read": " https://x.com/jack/status/20?s=20 ", "host.clipboard.writeFiles": True}
    with drive(data / "state", "twitter-video-downloader", site, effects=effects) as port:
        session, view = port.open("index", preferences=prefs)
        assert fields(view)["url"]["defaultValue"] == "https://x.com/jack/status/20?s=20" and not site.calls
        view = press(port, session, view, "Download Media", url="https://example.com/x")
        assert fields(view)["url"]["error"] and not site.calls
        site.down = (503, "x")
        view = press(port, session, view, "Download Media", url="x.com/jack/status/20")
        assert "HTTP 503" in notice(view) and fields(view)["url"]["defaultValue"] == "x.com/jack/status/20" and not folder.exists()
        site.down = None
        view = press(port, session, view, "Download Media", url="x.com/jack/status/20")
        assert titles(view) == ["jack_20_1.png", "jack_20_2.mp4"], titles(view)
        assert (folder / "jack_20_1.png").read_bytes() == b"PNG" and (folder / "jack_20_2.mp4").read_bytes() == video
        assert len(site.sent("video.twimg.com")) == 2 and len(list(folder.iterdir())) == 2
        path = str(folder / "jack_20_1.png")
        press(port, session, view, "Open File", "jack_20_1.png")
        assert opened(port)[-1] == path
        press(port, session, view, "Show in Folder", "jack_20_1.png")
        assert calls(port, "host.shell.reveal")[-1]["path"] == path
        view = press(port, session, view, "Copy All Files", "jack_20_1.png")
        assert len(calls(port, "host.clipboard.writeFiles")[-1]["paths"]) == 2
        press(port, session, view, "Open Download Folder", "jack_20_1.png")
        assert opened(port)[-1] == str(folder)
        view = back(port, session, view)
        view = press(port, session, view, "Download Media", url="https://x.com/jack/status/22")
        assert "no pictures or videos" in notice(view)
        view = press(port, session, view, "Download Media", url="https://x.com/jack/status/99")
        assert "Post Not Found" in notice(view)
        view = press(port, session, view, "Download Media", url="https://x.com/jack/status/23")
        assert titles(view)[0] == "jack_23_2.mp4" and "File 1: X answered with HTTP 404" in titles(view)
        assert not [file for file in folder.iterdir() if file.name.startswith(".")]
        # A link typed in the launcher wins over the copied one.
        _, view = port.open("index", preferences=prefs, arguments={"url": "https://x.com/jack/status/22"})
        assert fields(view)["url"]["defaultValue"] == "https://x.com/jack/status/22"


def test_twitter_video_downloader_from_clipboard(data):
    site, _ = pictures()
    folder = data / "media"
    prefs = {"downloadFolder": str(folder), "filenameTemplate": "{date} {username}/{tweetId}"}
    with drive(data / "state", "twitter-video-downloader", site, effects={"host.clipboard.read": {"text": "https://x.com/i/status/21"}}) as port:
        for _ in range(2):
            _, reply = port.open("download-from-clipboard", preferences=prefs)
            assert reply["mode"] == "no-view" and "Saved 1 file" in reply["message"]
        assert sorted(file.name for file in folder.iterdir()) == ["2023-11-14 Anna_1_21 (2).png", "2023-11-14 Anna_1_21.png"]
        port.open("download-from-clipboard", preferences={**prefs, "mediaTypes": "videos"}, error="leave out")
        port.open("download-from-clipboard", preferences={"downloadFolder": "not/full"}, error="not a full path")
        port.effects["host.clipboard.read"] = "привет"
        port.open("download-from-clipboard", preferences=prefs, error="no link of a post")


# --- Jira -------------------------------------------------------------------------------------

JIRA = {"domain": "https://shop.atlassian.net/", "user": "me@shop.example", "token": "jira-secret-token"}
JIRA_KEY = "Basic " + base64.b64encode(f"{JIRA['user']}:{JIRA['token']}".encode()).decode()


def jira():
    def signed(answer):
        def check(query, body, headers):
            if headers.get("authorization") != JIRA_KEY:
                return 401, {}
            return answer(query) if callable(answer) else answer
        return check

    def issues(query):
        if "NOPE" in query["jql"]:
            return 400, {"errorMessages": ["The value 'NOPE' does not exist for the field 'project'."]}
        if query["jql"].startswith("key ="):
            return 400, {"errorMessages": ["An issue with key 'ABC-99' does not exist"]}
        return {"issues": [{"id": "1", "key": "ABC-1", "fields": {"summary": "Ошибка [x] <b> 😀", "issuetype": {"iconUrl": "https://shop.atlassian.net/rest/api/2/universal_avatar/view/type/issuetype/avatar/7?size=medium"},
                                                                  "status": {"name": "Done", "statusCategory": {"key": "done"}}}},
                           {"id": "2", "key": "ABC-2", "fields": {"summary": "Second", "issuetype": {"iconUrl": "https://evil.example/i.png"}, "status": {"name": "To Do"}}}]}
    icon = (200, b"PNGDATA", {"Content-Type": "image/png"})
    root = "GET shop.atlassian.net/rest/"
    return Site({
        root + "api/3/search/jql": signed(issues), root + "api/2/universal_avatar/view/type/issuetype/avatar/7": signed(icon),
        root + "agile/1.0/board": signed({"values": [{"id": 5, "name": "Team", "type": "scrum", "location": {"displayName": "Shop (ABC)"}}]}),
        root + "api/3/filter/search": signed({"values": [{"id": "9", "name": "Mine", "owner": {"displayName": "Анна"}}]}),
        root + "api/3/project/search": signed(lambda query: {"values": [{"id": "3", "key": "ABC", "name": "Shop", "projectTypeKey": "software"}] if query["query"] in "shop" else []}),
    })


def test_jira_issues(data):
    site = jira()
    with drive(data, "jira-search", site, [JIRA["token"], JIRA_KEY]) as port:
        session, view = port.open("issue")
        assert "Connect Jira" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        _, view = port.open("issue", preferences={**JIRA, "token": "wrong"})
        assert "Not Signed In" in says(view) and action(view, "Open Settings")
        session, view = fails_then_recovers(port, site, "issue", preferences=JIRA)
        assert titles(view) == ["Ошибка [x] <b> 😀", "Second"] and extras(item(view, "Second")) == ["To Do"]
        assert item(view, "Second")["icon"]["source"].startswith("raycast-"), "an icon of another site is not loaded"
        assert base64.b64decode(item(view, "Ошибка [x] <b> 😀")["icon"]["source"].split(",")[1]) == b"PNGDATA"
        assert not site.sent("evil.example")
        press(port, session, view, "Open in Browser", "Second")
        assert opened(port)[-1] == "https://shop.atlassian.net/browse/ABC-2"
        press(port, session, view, "Copy Markdown Link", "Ошибка [x] <b> 😀")
        assert copied(port) == "[ABC\\-1: Ошибка \\[x\\] \\<b\\> 😀](https://shop.atlassian.net/browse/ABC-1)"
        press(port, session, view, "Copy HTML Link", "Ошибка [x] <b> 😀")
        assert "&lt;b&gt;" in copied(port)
        view = choose(port, session, view, "myIssues")
        assert "assignee = currentUser()" in site.sent("search/jql")[-1][1]["jql"]
        view = port.search(session, '@ABC #Bug кофе"')
        jql = site.sent("search/jql")[-1][1]["jql"]
        assert 'project IN ("ABC") AND issuetype IN ("Bug") AND text ~ "кофе*" AND assignee = currentUser()' in jql, jql
        assert len(site.sent("universal_avatar")) == 1, "a saved icon is not loaded again"
        view = port.search(session, "@NOPE")
        assert "does not exist for the field" in says(view)
        view = port.search(session, "abc-99")
        assert titles(view) == ["Open issue ABC-99", "An issue with key 'ABC-99' does not exist"]
        press(port, session, view, "Open in Browser")
        assert opened(port)[-1].endswith("/browse/ABC-99")


def test_jira_boards_filters_projects_and_icons(data):
    site = jira()
    with drive(data, "jira-search", site, [JIRA["token"], JIRA_KEY]) as port:
        for command, title, address in [("board", "Team", "/secure/RapidBoard.jspa?rapidView=5"), ("filter", "Mine", "/issues/?filter=9"), ("project", "Shop", "/browse/ABC")]:
            session, view = port.open(command, preferences=JIRA)
            assert titles(view) == [title], command
            press(port, session, view, "Open in Browser")
            assert opened(port)[-1] == "https://shop.atlassian.net" + address
        view = port.search(session, "nothing 😀")
        assert "Nothing Found" in says(view)
        port.open("issue", preferences=JIRA)
        saved = data / "image"
        assert len(list(saved.iterdir())) == 1
        for _ in range(2):
            _, reply = port.open("image", preferences=JIRA)
            assert reply["mode"] == "no-view" and not saved.exists()


# --- Transmission -----------------------------------------------------------------------------

class Transmission(Site):
    def __init__(self):
        super().__init__({"POST localhost/transmission/rpc": self.rpc})
        self.orders = []
        self.torrents = [
            {"hashString": "aa", "name": "Фильм 😀", "status": 4, "percentDone": 0.5, "rateDownload": 1_500_000, "rateUpload": 0, "eta": 125, "totalSize": 3_000_000, "leftUntilDone": 1_500_000,
             "downloadDir": "/data", "addedDate": 1_700_000_000, "magnetLink": "magnet:?xt=aa", "bandwidthPriority": 0, "downloadLimit": 100, "downloadLimited": False, "uploadLimit": 50, "uploadLimited": True},
            {"hashString": "bb", "name": "Done", "status": 0, "percentDone": 1, "leftUntilDone": 0, "totalSize": 10, "downloadDir": "/data", "error": 3, "errorString": "tracker *down*"}]

    def rpc(self, query, body, headers):
        if headers.get("x-transmission-session-id") != "s1":
            return 409, "<h1>409</h1>", {"X-Transmission-Session-Id": "s1"}
        if headers.get("authorization") != "Basic " + base64.b64encode(b"me:tr-secret").decode():
            return 401, "no"
        method, args = body["method"], body["arguments"]
        if method == "torrent-get":
            if "files" in args["fields"]:
                more = [{"hashString": "aa", "files": [{"name": f"file-{n}", "length": 10, "bytesCompleted": 5} for n in range(25)], "pieceCount": 8,
                         "pieces": base64.b64encode(b"\xf0").decode(), "trackers": [{"announce": "https://tracker.example/announce?key=1"}]}]
                return {"result": "success", "arguments": {"torrents": more}}
            return {"result": "success", "arguments": {"torrents": self.torrents}}
        self.orders.append((method, args))
        if method == "torrent-add":
            if args.get("filename", "").endswith("dup"):
                return {"result": "success", "arguments": {"torrent-duplicate": {"name": "Old"}}}
            if args.get("filename", "").endswith("bad"):
                return {"result": "invalid or corrupt torrent file"}
            return {"result": "success", "arguments": {"torrent-added": {"name": "New 😀"}}}
        return {"result": "success", "arguments": {}}


TR = {"host": "localhost", "username": "me", "password": "tr-secret"}


def test_transmission_list(data):
    site = Transmission()
    with drive(data, "transmission", site, ["tr-secret"]) as port:
        _, view = port.open("listTorrents", preferences={**TR, "password": "x"})
        assert "Not Signed In" in says(view) and action(view, "Open Settings")
        session, view = fails_then_recovers(port, site, "listTorrents", preferences=TR)
        assert titles(view) == ["Done", "Фильм 😀"] and extras(item(view, "Фильм 😀")) == ["↓ 1.5 MB/s", "2m", "Downloading", "50%"], extras(item(view, "Фильм 😀"))
        assert view["refreshMs"] == 5000 and titles(port.refresh(session)) == titles(view)
        view = press(port, session, view, "Pause", "Фильм 😀")
        assert site.orders[-1] == ("torrent-stop", {"ids": ["aa"]}) and "Paused" in notice(view)
        view = press(port, session, view, "Resume", "Done")
        assert site.orders[-1] == ("torrent-start", {"ids": ["bb"]})
        press(port, session, view, "Copy Magnet Link", "Фильм 😀")
        assert copied(port) == "magnet:?xt=aa"
        press(port, session, view, "Show in Folder", "Фильм 😀")
        assert re.fullmatch(r"/data.Фильм 😀", calls(port, "host.shell.reveal")[-1]["path"])
        count = len(site.orders)
        port.say["response"] = 0
        for title in ["Remove Torrent", "Remove Torrent and Delete Files", "Pause All"]:
            assert press(port, session, view, title, "Done")["mode"] == "unchanged"
        assert len(site.orders) == count and len(asked(port)) == 3
        port.say["response"] = 1
        view = press(port, session, view, "Remove Torrent and Delete Files", "Done")
        assert site.orders[count:] == [("torrent-remove", {"ids": ["bb"], "delete-local-data": True})]
        view = press(port, session, view, "Remove Torrent", "Done")
        assert site.orders[-1][1]["delete-local-data"] is False
        view = press(port, session, view, "Pause All", "Done")
        assert site.orders[-1] == ("torrent-stop", {})
        view = choose(port, session, view, "downloading")
        assert titles(view) == ["Фильм 😀"]
        _, view = port.open("listTorrents", preferences=TR)
        assert titles(view) == ["Фильм 😀"], "the status is remembered"
        _, view = port.open("listTorrents", preferences={**TR, "rememberStatusFilter": False, "sortBy": "name", "sortDirection": "asc"})
        assert titles(view) == ["Done", "Фильм 😀"]


def test_transmission_details_and_limits(data):
    site = Transmission()
    with drive(data, "transmission", site, ["tr-secret"]) as port:
        session, view = port.open("listTorrents", preferences=TR)
        view = press(port, session, view, "Show Details", "Фильм 😀")
        row = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == "Фильм 😀")
        panel = row["children"][0]
        text = panel["props"]["markdown"].replace("\\", "")
        assert "### Files (25)" in text and "file-19" in text and "file-20" not in text and "5 more files" in text and "data:image/svg" in text
        assert facts(panel)["Trackers"] == "tracker.example" and facts(panel)["Upload Limit"] == "50 kB/s"
        assert "tracker \\*down\\*" in json.dumps(view["root"], ensure_ascii=False).replace("\\\\", "\\")
        view = press(port, session, view, "Hide Details", "Done")
        form = press(port, session, view, "Change Limits and Priority", "Фильм 😀")
        assert fields(form)["upload"]["defaultValue"] == "50" and fields(form)["download"]["defaultValue"] == ""
        form = press(port, session, form, "Save", priority="1", download="many", upload="")
        assert fields(form)["download"]["error"] and not site.orders
        view = press(port, session, form, "Save", priority="1", download="70", upload="")
        assert site.orders == [("torrent-set", {"ids": ["aa"], "bandwidthPriority": 1, "downloadLimited": True, "downloadLimit": 70, "uploadLimited": False})]
        assert "Limits Saved" in notice(view) and len(titles(view)) == 2


def test_transmission_add_and_web(data):
    site = Transmission()
    good, bad = data / "а.torrent", data / "b.torrent"
    data.mkdir(exist_ok=True)
    good.write_bytes(b"d4:infod4:name1:aee")
    bad.write_bytes(b"<html>")
    with drive(data / "state", "transmission", site, ["tr-secret"], {"host.clipboard.read": "magnet:?xt=urn:btih:copied"}) as port:
        session, view = port.open("addNewTorrent", preferences={**TR, "quickPaths": "/films,/music", "defaultDownloadDir": "/std"})
        assert fields(view)["source"]["defaultValue"] == "magnet:?xt=urn:btih:copied"
        assert titles(view, "Form.Dropdown.Item") == ["Folder From the Settings", "/films", "/music"]
        view = press(port, session, view, "Add Torrent", source="", files=[], quick="", folder="")
        assert fields(view)["source"]["error"]
        view = press(port, session, view, "Add Torrent", source="magnet:?xt=a", files=[str(bad)], quick="", folder="")
        assert "not a torrent file" in fields(view)["files"]["error"]
        view = press(port, session, view, "Add Torrent", source="magnet:?xt=a", files=[], quick="", folder="relative")
        assert fields(view)["folder"]["error"] and not site.orders
        view = press(port, session, view, "Add Torrent", source="magnet:?xt=a", files=[str(good)], quick="/films", folder="")
        assert site.orders == [("torrent-add", {"filename": "magnet:?xt=a", "download-dir": "/films"}),
                               ("torrent-add", {"metainfo": base64.b64encode(good.read_bytes()).decode(), "download-dir": "/films"})]
        assert "Torrent Added" in notice(view) and fields(view)["source"]["defaultValue"] == ""
        view = press(port, session, view, "Add Torrent", source="magnet:?xt=dup", files=[], quick="", folder="")
        assert "Already in the List: Old" in notice(view) and site.orders[-1][1]["download-dir"] == "/std"
        view = press(port, session, view, "Add Torrent", source="magnet:?xt=bad", files=[], quick="", folder="")
        assert "invalid or corrupt" in notice(view) and fields(view)["source"]["defaultValue"] == "magnet:?xt=bad"
        port.open("openTransmissionWebInterface", preferences={**TR, "host": "nas", "ssl": True})
        assert opened(port) == ["https://nas:9091/transmission/web/"]
        port.open("openTransmissionWebInterface", preferences={**TR, "port": "x"}, error="not valid")


# --- Slack ------------------------------------------------------------------------------------

SLACK, OTHER = "xoxp-first-secret", "xoxp-other-secret"


class Slack(Site):
    def __init__(self):
        table = {f"{verb} slack.com/api/{name}": self.answer(name) for verb, name in [
            ("GET", "auth.test"), ("GET", "users.profile.get"), ("GET", "dnd.info"), ("POST", "users.profile.set"), ("POST", "dnd.setSnooze"), ("POST", "dnd.endSnooze")]}
        table["GET raw.githubusercontent.com/iamcal/emoji-data/master/emoji.json"] = [{"unified": "1F984", "short_names": ["unicorn_face"]}]
        super().__init__(table)
        self.profile = {token: {"status_text": "", "status_emoji": "", "status_expiration": 0} for token in [SLACK, OTHER]}
        self.snooze, self.broken = {}, {}

    def answer(self, name):
        def reply(query, body, headers):
            token = headers.get("authorization", "").removeprefix("Bearer ")
            if token not in self.profile:
                return {"ok": False, "error": "invalid_auth"}
            if name in self.broken:
                return {"ok": False, "error": self.broken[name]}
            match name:
                case "auth.test":
                    return {"ok": True, "team": "Кофе 😀" if token == SLACK else "Other", "team_id": "T1" if token == SLACK else "T2"}
                case "users.profile.get":
                    return {"ok": True, "profile": self.profile[token]}
                case "users.profile.set":
                    self.profile[token] = body["profile"]
                case "dnd.setSnooze":
                    self.snooze[token] = int(body["num_minutes"])
                case "dnd.endSnooze":
                    self.snooze.pop(token, None)
                case "dnd.info":
                    return {"ok": True, "snooze_enabled": token in self.snooze, "snooze_endtime": 4_000_000_000}
            return {"ok": True}
        return reply


def test_slack_setup_and_presets(data):
    site = Slack()
    with drive(data, "slack-status", site, [SLACK]) as port:
        session, view = port.open("setStatus")
        assert "Connect Slack" in says(view) and not site.calls
        press(port, session, view, "Copy App Manifest and Open Slack")
        assert "users.profile:write" in json.dumps(json.loads(copied(port))) and opened(port)[-1].startswith("https://api.slack.com/apps")
        _, view = port.open("setStatus", preferences={"accessToken": "xoxp-wrong"})
        assert "Not Signed In" in says(view) and action(view, "Open Settings")
        session, view = fails_then_recovers(port, site, "setStatus", preferences={"accessToken": SLACK})
        assert titles(view)[:3] == ["No Status", "Focus Mode", "In a Meeting"] and item(view, "No Status")["subtitle"] == "Кофе 😀"
        view = press(port, session, view, "Set Status", "Focus Mode")
        assert site.profile[SLACK]["status_text"] == "Focus Mode" and site.profile[SLACK]["status_emoji"] == ":technologist:" and site.snooze == {SLACK: 120}
        assert "Status Set" in notice(view) and "Clear Status" in offers(view, titles(view)[0]) and any("Paused" in extra for extra in extras(items(view)[0]))
        view = press(port, session, view, "Clear Status")
        assert site.profile[SLACK] == {"status_text": "", "status_emoji": "", "status_expiration": 0} and not site.snooze and titles(view)[0] == "No Status"
        site.broken = {"dnd.setSnooze": "missing_scope"}
        view = press(port, session, view, "Set Status", "Focus Mode")
        assert "With Problems" in notice(view) and "were not paused" in notice(view)
        site.broken = {"users.profile.set": "ratelimited"}
        view = press(port, session, view, "Set Status", "AFK")
        assert "Too Many Requests" in notice(view)
        site.broken = {}
        times = press(port, session, view, "Set Status for…", "AFK")
        view = press(port, session, times, "Set Status", "2 Hours")
        assert site.profile[SLACK]["status_expiration"] > 0 and view["title"] == "Slack Status"
        port.say["response"] = 0
        assert press(port, session, view, "Delete Preset", "Eating")["mode"] == "unchanged"
        port.say["response"] = 1
        view = press(port, session, view, "Delete Preset", "Eating")
        assert "Eating" not in titles(view)
        form = press(port, session, view, "Edit Preset", "Coffee Break")
        assert fields(form)["emoji"]["defaultValue"] == ":coffee:" and fields(form)["minutes"]["defaultValue"] == "15"
        view = press(port, session, form, "Save Preset", text="Чай 🦄", emoji="🦄", minutes="30", pause=True)
        assert "Coffee Break" not in titles(view) and item(view, "Чай 🦄")["icon"] == "🦄"
        _, view = port.open("setStatus", preferences={"accessToken": SLACK})
        assert "Eating" not in titles(view) and "Чай 🦄" in titles(view)


def test_slack_custom_status_and_ai(data):
    site = Slack()
    effects = {"host.ai.ask": 'Sure: {"text": "На обеде", "emoji": ":hamburger:", "minutes": 60}'}
    with drive(data, "slack-status", site, [SLACK], effects) as port:
        session, view = port.open("setStatus", preferences={"accessToken": SLACK})
        form = press(port, session, view, "Set Custom Status", "Set Custom Status")
        for text, emoji, wrong in [("", "", "text"), ("я" * 101, "", "text"), ("ok", "two words", "emoji")]:
            form = press(port, session, form, "Set Status", text=text, emoji=emoji, minutes="0", pause=False)
            assert fields(form)[wrong]["error"]
        assert not site.sent("profile.set")
        view = press(port, session, form, "Set Status", text="A & B", emoji="Coffee", minutes="0", pause=False)
        assert site.profile[SLACK] == {"status_text": "A & B", "status_emoji": ":coffee:", "status_expiration": 0}
        form = press(port, session, view, "Write Status With AI", "Write Status With AI")
        port.effects["host.ai.ask"], good = "no idea", port.effects["host.ai.ask"]
        form = press(port, session, form, "Write Status", about="обед")
        assert "Unusable Answer" in notice(form)
        port.effects["host.ai.ask"] = good
        form = press(port, session, form, "Write Status", about="обед")
        assert fields(form)["text"]["defaultValue"] == "На обеде" and fields(form)["minutes"]["defaultValue"] == "60"
        assert len(site.sent("profile.set")) == 1, "nothing is sent before the user agrees"
        press(port, session, form, "Set Status", text="На обеде", emoji=":hamburger:", minutes="60", pause=False)
        assert site.profile[SLACK]["status_text"] == "На обеде"


def test_slack_workspace_form(data):
    site = Slack()
    with drive(data, "slack-status", site, [SLACK]) as port:
        session, view = port.open("setStatus", preferences={"accessToken": SLACK})
        view = press(port, session, view, "Manage Workspaces", "Manage Workspaces")
        assert titles(view) == ["Workspace From the Settings", "Add Workspace"]
        view = press(port, session, view, "Skip This Workspace")
        assert "One Must Stay" in notice(view)
        form = press(port, session, view, "Add Workspace", "Add Workspace")
        form = press(port, session, form, "Add Workspace", tokenSecret="xoxb-bot")
        assert fields(form)["tokenSecret"]["error"]
        form = press(port, session, form, "Add Workspace", tokenSecret=SLACK)
        assert "Already Connected" in notice(form)
        form = press(port, session, form, "Add Workspace", tokenSecret="xoxp-unknown")
        assert "Not Signed In" in notice(form) and not fields(form)["tokenSecret"]["defaultValue"]


def test_encrypted_slack_several_workspaces(data):
    site = Slack()
    prefs = {"accessToken": SLACK}
    with drive(data, "slack-status", site, [SLACK, OTHER]) as port:
        session, view = port.open("setStatus", preferences=prefs)
        view = press(port, session, view, "Manage Workspaces", "Manage Workspaces")
        form = press(port, session, view, "Add Workspace", "Add Workspace")
        view = press(port, session, form, "Add Workspace", tokenSecret=OTHER)
        assert "Workspace Added" in notice(view) and titles(view) == ["Workspace From the Settings", "Other", "Add Workspace"]
        view = back(port, session, view)
        view = press(port, session, view, "Set Status", "AFK")
        assert {profile["status_text"] for profile in site.profile.values()} == {"AFK"}
        view = press(port, session, view, "Manage Workspaces", "Manage Workspaces")
        view = press(port, session, view, "Skip This Workspace", "Workspace From the Settings")
        view = back(port, session, view)
        view = press(port, session, view, "Set Status", "Eating")
        assert (site.profile[SLACK]["status_text"], site.profile[OTHER]["status_text"]) == ("AFK", "Eating")
        view = press(port, session, view, "Manage Workspaces", "Manage Workspaces")
        view = press(port, session, view, "Use This Workspace", "Workspace From the Settings")
        view = press(port, session, view, "Remove Workspace", "Other")
        assert "Other" not in titles(view) and asked(port)
    with drive(data, "slack-status", site, [SLACK, OTHER]) as port:
        _, view = port.open("setStatus", preferences=prefs)
        assert item(view, "AFK") and not [row for row in items(view) if row.get("subtitle") == "Other"]


# --- Terminal Shop ----------------------------------------------------------------------------

TERMINAL = "trm-secret-token"


class Coffee(Site):
    def __init__(self):
        api = "api.terminal.shop"
        super().__init__({
            f"GET {api}/product": lambda q, b, h: {"data": self.products if h.get("x-terminal-region") == "na" else []},
            f"GET {api}/cart": self.signed(lambda b: self.cart), f"GET {api}/subscription": self.signed(lambda b: [{"productVariantID": "v3"}]),
            f"GET {api}/address": self.signed(lambda b: self.addresses), f"GET {api}/card": self.signed(lambda b: self.cards),
            f"PUT {api}/cart/item": self.signed(self.put_item), f"PUT {api}/cart/address": self.signed(lambda b: self.cart.update(b)), f"PUT {api}/cart/card": self.signed(lambda b: self.cart.update(b)),
            f"DELETE {api}/cart": self.signed(lambda b: self.cart.update(items=[])), f"POST {api}/address": self.signed(self.post_address),
            f"DELETE {api}/address/s1": self.signed(lambda b: self.addresses.clear()), f"DELETE {api}/card/c1": self.signed(lambda b: self.cards.clear()),
            f"POST {api}/card/collect": self.signed(lambda b: {"url": "https://checkout.terminal.shop/x"}),
            f"POST {api}/cart/convert": self.convert, f"GET {api}/order/o1": self.signed(lambda b: {**self.order, "tracking": {"service": "USPS", "number": "9", "url": "https://track.example/9"}}),
            f"POST {api}/subscription": self.signed(lambda b: "ok"),
        })
        self.products = [{"id": "p1", "name": "Кофе 😀", "description": "Dark *roast*", "subscription": "allowed", "tags": {"featured": True}, "variants": [{"id": "v1", "name": "12oz", "price": 2200}]},
                         {"id": "p3", "name": "Cron", "description": "", "subscription": "required", "tags": {}, "variants": [{"id": "v3", "name": "12oz", "price": 3000}]}]
        self.cart = {"items": [], "subtotal": 0, "amount": {"subtotal": 0}}
        self.addresses = [{"id": "s1", "name": "Анна", "street1": "Main 1", "city": "Oslo", "zip": "0150", "country": "NO"}]
        self.cards = [{"id": "c1", "brand": "visa", "last4": "4242", "expiration": {"month": 3, "year": 2030}}]
        self.order, self.refusal, self.keys = {"id": "o1", "items": [{"productVariantID": "v1", "quantity": 2}], "amount": {"subtotal": 4400, "shipping": 800}}, None, []

    def signed(self, answer):
        def check(query, body, headers):
            if headers.get("authorization") != f"Bearer {TERMINAL}":
                return 401, {}
            return {"data": answer(body)}
        return check

    def put_item(self, body):
        price = body["quantity"] * 2200
        items = [{"id": "i", "productVariantID": body["productVariantID"], "quantity": body["quantity"], "subtotal": price}] if price else []
        self.cart.update(items=items, subtotal=price, amount={"subtotal": price, "shipping": 800})
        return self.cart

    def post_address(self, body):
        self.addresses.append({"id": "s2", **body})
        return "s2"

    def convert(self, query, body, headers):
        self.keys.append(headers["idempotency-key"])
        if self.refusal:
            return self.refusal
        self.cart["items"] = []
        return {"data": self.order}


def test_terminal_shop_order(data):
    site = Coffee()
    prefs = {"accessToken": TERMINAL}
    with drive(data, "terminaldotshop", site, [TERMINAL]) as port:
        session, view = port.open("terminaldotshop")
        assert titles(view)[0] == "Connect your account to order" and "Кофе 😀" in titles(view)
        view = press(port, session, view, "Add to Cart", "Кофе 😀")
        assert "Connect Terminal Shop" in notice(view) and not site.sent("PUT")
        _, view = port.open("terminaldotshop", preferences={"accessToken": "bad"})
        assert "Not Signed In" in says(view) and action(view, "Open Settings")
        session, view = fails_then_recovers(port, site, "terminaldotshop", preferences=prefs)
        assert titles(view, "List.Section") == ["Featured", "Originals"] and extras(item(view, "Cron")) == ["Subscribed", "$30.00"]
        assert "Add to Cart" not in offers(view, "Cron")
        detail = press(port, session, view, "Show Description", "Кофе 😀")
        assert "Dark *roast*" in says(detail) and facts(detail["root"])["12oz"] == "$22.00"
        view = back(port, session, detail)
        view = press(port, session, view, "Add to Cart", "Кофе 😀")
        cart = press(port, session, view, "Open Cart", "Your cart: 1 item")
        cart = press(port, session, cart, "Add One More", "Кофе 😀")
        assert site.cart["items"][0]["quantity"] == 2 and extras(item(cart, "Кофе 😀")) == ["2 ×", "$44.00"]
        view = press(port, session, cart, "Check Out", "Check Out")
        view = press(port, session, view, "Ship to This Address", "Анна")
        view = press(port, session, view, "Pay With This Card", "Visa •••• 4242")
        assert (site.cart["addressID"], site.cart["cardID"]) == ("s1", "c1")
        assert facts(view["root"]) == {"Total": "$52.00, including $8.00 for shipping", "Ship To": "Анна, Main 1, Oslo, 0150, NO", "Card": "Visa •••• 4242"}
        port.say["response"] = 0
        assert press(port, session, view, "Place Order")["mode"] == "unchanged" and not site.keys
        assert "$52.00" in asked(port)[-1]["message"] and asked(port)[-1]["defaultId"] == 0
        port.say["response"] = 1
        site.refusal = (400, {"type": "validation", "message": "Card declined"})
        view = press(port, session, view, "Place Order")
        assert "Card declined" in notice(view)
        site.refusal = (503, "x")
        view = press(port, session, view, "Place Order")
        assert "HTTP 503" in notice(view) and len(site.keys) == 2, "an order is never repeated by itself"
        site.refusal = None
        view = press(port, session, view, "Place Order")
        assert "Your order was placed" in says(view) and len(set(site.keys)) == 1 and len(site.keys[0]) == 32
        press(port, session, view, "Track Package")
        assert opened(port)[-1] == "https://track.example/9" and facts(view["root"])["Tracking"] == "USPS 9"
        view = back(port, session, view)
        assert titles(view)[0] == "Кофе 😀", "the cart is empty again"


def test_terminal_shop_account(data):
    site = Coffee()
    prefs = {"accessToken": TERMINAL}
    with drive(data, "terminaldotshop", site, [TERMINAL]) as port:
        session, view = port.open("terminaldotshop", preferences=prefs)
        lists = press(port, session, view, "Manage Addresses", "Cron")
        assert "Ship to This Address" not in offers(lists, "Анна")
        form = press(port, session, lists, "Add Address", "Add Address")
        form = press(port, session, form, "Save Address", name="Bo", street1="", city="Rome", zip="1", country="Italy")
        assert fields(form)["street1"]["error"] and fields(form)["country"]["error"] and not site.sent("POST")
        lists = press(port, session, form, "Save Address", name="Bo", street1="Via 1", street2="", city="Rome", province="", zip="1", country="it", phone="")
        assert site.sent("POST")[-1][2] == {"name": "Bo", "street1": "Via 1", "city": "Rome", "zip": "1", "country": "IT"} and "Bo" in titles(lists)
        port.say["response"] = 0
        assert press(port, session, lists, "Delete Address", "Анна")["mode"] == "unchanged" and not site.sent("DELETE")
        port.say["response"] = 1
        lists = press(port, session, lists, "Delete Address", "Анна")
        assert titles(lists) == ["Add Address"] and len(site.sent("DELETE")) == 1
        site.addresses.append({"id": "s1", "name": "Анна", "street1": "Main 1"})
        view = back(port, session, lists)
        cards = press(port, session, view, "Manage Cards", "Cron")
        press(port, session, cards, "Add Card in Browser", "Add Card in Browser")
        assert opened(port)[-1] == "https://checkout.terminal.shop/x"
        # A subscription goes the same way and asks before it starts.
        session, view = port.open("terminaldotshop", preferences=prefs)
        view = press(port, session, view, "Subscribe", "Cron")
        view = press(port, session, view, "Ship to This Address", "Анна")
        view = press(port, session, view, "Pay With This Card", "Visa •••• 4242")
        assert not site.sent("PUT"), "the cart is not touched"
        port.say["response"] = 0
        press(port, session, view, "Subscribe")
        assert not site.sent("POST api.terminal.shop/subscription")
        port.say["response"] = 1
        view = press(port, session, view, "Subscribe")
        assert [call[2] for call in site.sent("POST api.terminal.shop/subscription")] == [{"id": "v3", "productVariantID": "v3", "quantity": 1, "cardID": "c1", "addressID": "s1"}]
        assert "subscribed to Cron" in says(view)
        view = back(port, session, view)
        cards = press(port, session, view, "Manage Cards", "Cron")
        cards = press(port, session, cards, "Delete Card", "Visa •••• 4242")
        assert titles(cards) == ["Add Card in Browser"]


# --- Microsoft Teams --------------------------------------------------------------------------

APP = {"clientId": "11111111-2222-3333-4444-555555555555", "tenantId": "shop.example"}
TEAMS_SECRETS = ["access-secret-1", "access-secret-2", "refresh-secret-1", "refresh-secret-2", "code-secret"]


class Graph(Site):
    def __init__(self):
        root = "graph.microsoft.com/v1.0"
        super().__init__({
            "POST login.microsoftonline.com/shop.example/oauth2/v2.0/token": self.token_page,
            f"GET {root}/me": self.signed({"id": "me"}), f"GET {root}/me/chats": self.signed(self.chats), f"GET {root}/users": self.signed(self.users),
            f"GET {root}/me/presence": self.signed(lambda q, b: {"availability": self.presence}),
            f"POST {root}/communications/getPresencesByUserId": self.signed({"value": [{"id": "u1", "availability": "Busy", "activity": "InAMeeting"}]}),
            f"POST {root}/$batch": self.signed({"responses": [{"id": "u1", "status": 200, "headers": {"Content-Type": "image/png"}, "body": "AAAA"}]}),
            **{f"POST {root}/me/presence/{name}": self.signed(self.order(name)) for name in ["setUserPreferredPresence", "clearUserPreferredPresence", "setStatusMessage"]},
        })
        self.token, self.challenge, self.orders, self.presence, self.simple = "access-secret-1", None, [], "Available", False

    def signed(self, answer):
        def check(query, body, headers):
            if headers.get("authorization") != f"Bearer {self.token}":
                return 401, {}
            return answer(query, body) if callable(answer) else answer
        return check

    def token_page(self, query, body, headers):
        assert body["client_id"] == APP["clientId"] and "client_secret" not in body
        if body["grant_type"] == "refresh_token":
            if body["refresh_token"] != "refresh-secret-1":
                return 400, {"error": "invalid_grant"}
            self.token = "access-secret-2"
            return {"access_token": self.token, "refresh_token": "refresh-secret-2", "expires_in": 3600}
        if body["code"] != "code-secret":
            return 400, {"error": "invalid_client", "error_description": "AADSTS7000218: The request body must contain: 'client_assertion'"}
        proof = base64.urlsafe_b64encode(hashlib.sha256(body["code_verifier"].encode()).digest()).decode().rstrip("=")
        assert proof == self.challenge and body["redirect_uri"] == "https://raycast.com/redirect?packageName=Extension"
        return {"access_token": self.token, "refresh_token": "refresh-secret-1", "expires_in": 3600}

    def chats(self, query, body):
        if "$filter" in query and "nobody" in query["$filter"]:
            return {"value": []}
        member = {"userId": "u1", "displayName": "Анна 😀", "email": "anna@shop.example"}
        return {"value": [{"id": "1", "chatType": "oneOnOne", "webUrl": "https://teams.microsoft.com/l/chat/1/0", "createdDateTime": "2026-01-01T00:00:00Z", "members": [{"userId": "me", "displayName": "Me", "email": "me@x"}, member]},
                          {"id": "2", "chatType": "meeting", "topic": "Standup", "webUrl": "https://teams.microsoft.com/l/chat/2/0", "createdDateTime": "2026-01-01T00:00:00Z", "members": [member]}]}

    def users(self, query, body):
        if self.simple and " or " in query["$filter"]:
            return 400, {}
        return {"value": [{"id": "u2", "displayName": "Joanna", "mail": None, "userPrincipalName": "jo@shop.example"}, {"id": "u1", "displayName": "Анна 😀", "mail": "anna@shop.example", "jobTitle": "Barista"}]}

    def order(self, name):
        def take(query, body):
            self.orders.append((name, body))
            if name == "setUserPreferredPresence":
                self.presence = body["availability"]
            return 200, ""
        return take


def sign_in(port, site, command):
    session, view = port.open(command, preferences=APP)
    assert "Sign In" in says(view)
    form = press(port, session, view, "Sign In With Microsoft")
    query = dict(parse_qsl(urlsplit(opened(port)[-1]).query))
    site.challenge = query["code_challenge"]
    assert query["client_id"] == APP["clientId"] and query["code_challenge_method"] == "S256"
    form = press(port, session, form, "Connect", codeSecret="https://raycast.com/redirect?code=x&state=other")
    assert "another sign-in" in fields(form)["codeSecret"]["error"]
    form = press(port, session, form, "Connect", codeSecret="wrong")
    assert "public client flows" in notice(form)
    view = press(port, session, form, "Connect", codeSecret=f"https://raycast.com/redirect?packageName=Extension&code=code-secret&state={query['state']}")
    assert "Microsoft Connected" in notice(view)
    return session, view


def test_microsoft_teams_setup(data):
    site = Site({})
    with drive(data, "microsoft-teams", site) as port:
        for command in ["findChat", "findUser", "setPresence", "setStatus"]:
            session, view = port.open(command)
            assert "Set Up Microsoft Teams" in says(view)
            press(port, session, view, "Open App Registrations")
            assert opened(port)[-1].startswith("https://portal.azure.com/")
            _, view = port.open(command, preferences={**APP, "tenantId": "a/b"})
            assert "Set Up Microsoft Teams" in says(view)
            session, view = port.open(command, preferences=APP)
            assert "Sign In" in says(view) and "Mobile and desktop applications" in says(view)
            press(port, session, view, "Open Settings")
        assert not site.calls


def test_encrypted_teams_chats(data):
    site = Graph()
    with drive(data, "microsoft-teams", site, TEAMS_SECRETS) as port:
        session, view = sign_in(port, site, "findChat")
        assert titles(view) == ["Анна 😀", "Standup"] and item(view, "Анна 😀")["subtitle"] == "In A Meeting"
        assert "Start Audio Call" not in offers(view, "Standup")
        view = press(port, session, view, "Open Chat", "Анна 😀")
        assert opened(port)[-1] == "msteams://teams.microsoft.com/l/chat/1/0"
        press(port, session, view, "Start Video Call", "Анна 😀")
        assert opened(port)[-1].endswith("users=anna%40shop.example&withVideo=true")
        view = port.search(session, "O'Neil")
        assert site.sent("/me/chats")[-1][1]["$filter"].count("O''Neil") == 3
        view = port.search(session, "nobody")
        assert "No Chats Found" in says(view)
        site.token = "access-secret-2"  # the first token is refused from now on
        view = port.search(session, "")
        assert len(titles(view)) == 2
        # The renewed sign-in was saved, and a service in trouble does not end it.
        fails_then_recovers(port, site, "findChat", preferences=APP)
        site.token = "gone"
        _, view = port.open("findChat", preferences=APP)
        assert "Signed Out" in says(view)
        _, view = port.open("findChat", preferences=APP)
        assert "Sign In" in says(view)


def test_encrypted_teams_people(data):
    site = Graph()
    with drive(data, "microsoft-teams", site, TEAMS_SECRETS) as port:
        session, view = sign_in(port, site, "findUser")
        assert "Find People" in says(view) and not site.sent("/users")
        site.simple = True
        view = port.search(session, "анна")
        assert titles(view) == ["Анна 😀", "Joanna"] and len(site.sent("v1.0/users")) == 2
        row = item(view, "Анна 😀")
        assert row["icon"]["source"] == "data:image/png;base64,AAAA" and extras(row) == ["Barista", "In A Meeting"]
        press(port, session, view, "Copy Email Address", "Joanna")
        assert copied(port) == "jo@shop.example"
        view = press(port, session, view, "Start Audio Call", "Joanna")
        assert opened(port)[-1] == "msteams://teams.microsoft.com/l/call/0/0?users=jo%40shop.example"
        assert titles(view, "List.Section") == ["Recently Contacted", "Results"] and titles(view) == ["Joanna", "Анна 😀"]
        session, view = port.open("findUser", preferences={**APP, "urlTarget": "web"})
        assert titles(view) == ["Joanna"]
        view = press(port, session, view, "Open Chat", "Joanna")
        assert opened(port)[-1] == "https://teams.microsoft.com/l/chat/0/0?users=jo%40shop.example"
        view = press(port, session, view, "Sign Out")
        assert "Sign In" in says(view)


def test_encrypted_teams_presence_and_status(data):
    site = Graph()
    with drive(data, "microsoft-teams", site, TEAMS_SECRETS) as port:
        session, view = sign_in(port, site, "setPresence")
        assert extras(item(view, "Available")) == ["Active"]
        view = press(port, session, view, "Set Presence", "Appear Offline")
        assert site.orders == [("setUserPreferredPresence", {"availability": "Offline", "activity": "OffWork"})] and extras(item(view, "Appear Offline")) == ["Active"]
        press(port, session, view, "Clear Presence", "Clear Presence")
        assert site.orders[-1] == ("clearUserPreferredPresence", {})
        site.orders.clear()
        session, form = port.open("setStatus", preferences=APP)
        blank = {"availability": "", "message": "", "pinned": False, "expiry": None, "expireAtEndOfDay": False}
        for change, wrong in [({}, "message"), ({"message": "я" * 281}, "message"), ({"message": "a", "expiry": "2020-01-01 10:00"}, "expiry")]:
            form = press(port, session, form, "Update Status", **{**blank, **change})
            assert fields(form)[wrong]["error"]
        assert not site.orders
        form = press(port, session, form, "Update Status", **{**blank, "message": "Обед 😀", "pinned": True, "availability": "Away", "expiry": "2090-01-05 10:30"})
        assert [name for name, _ in site.orders] == ["setUserPreferredPresence", "setStatusMessage"] and "2090-01-05 at 10:30" in notice(form)
        status = site.orders[-1][1]["statusMessage"]
        assert status["message"]["content"] == "Обед 😀<pinnednote></pinnednote>" and status["expiryDateTime"]["timeZone"] == "UTC"
        press(port, session, form, "Clear Status")
        assert site.orders[-1][1]["statusMessage"]["message"]["content"] is None
        _, form = port.open("setStatus", preferences=APP)
        assert fields(form)["message"]["defaultValue"] == "Обед 😀"


# --- Teams meetings ---------------------------------------------------------------------------

class Meeting:
    """The local interface of Teams: a small WebSocket server."""

    def __init__(self, token="", allow=True, **state):
        self.token, self.allow, self.orders, self.queries = token, allow, [], []
        self.state = {"isMuted": False, "isVideoOn": False, "isHandRaised": False, "isInMeeting": True, "isRecordingOn": False, "isBackgroundBlurred": False, **state}
        self.server = socket.create_server(("127.0.0.1", 0))
        self.env = {"TEZBAR_W17_TEAMS_PORT": str(self.server.getsockname()[1])}
        Thread(target=self._accept, daemon=True).start()

    def _accept(self):
        while True:
            try:
                link, _ = self.server.accept()
            except OSError:
                return
            Thread(target=self._serve, args=(link,), daemon=True).start()

    def _serve(self, link):
        try:
            head = b""
            while not head.endswith(b"\r\n\r\n"):
                head += link.recv(1)
            lines = head.decode().split("\r\n")
            query = dict(parse_qsl(urlsplit(lines[0].split()[1]).query, keep_blank_values=True))
            self.queries.append(query)
            key = next(line.split(": ", 1)[1] for line in lines if line.lower().startswith("sec-websocket-key"))
            accept = base64.b64encode(hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()).decode()
            link.sendall(f"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n".encode())
            paired = bool(self.token) and query["token"] == self.token
            self._update(link, paired)
            while (text := self._read(link)) is not None:
                order = json.loads(text)
                self.orders.append(order)
                if not paired:
                    if not self.allow:
                        continue
                    self.token = self.token or "teams-secret-token"
                    self._send(link, {"tokenRefresh": self.token})
                    paired = True
                self._send(link, {"requestId": order["requestId"], "response": "Success"})
                self._update(link, paired)  # Teams first repeats the old state
                key = {"toggle-mute": "isMuted", "toggle-video": "isVideoOn", "toggle-hand": "isHandRaised", "toggle-background-blur": "isBackgroundBlurred", "leave-call": "isInMeeting"}.get(order["action"])
                if key:
                    self.state[key] = not self.state[key]
                    self._update(link, paired)
        except (OSError, IndexError):
            pass

    def _update(self, link, paired):
        names = ["canToggleMute", "canToggleVideo", "canToggleHand", "canToggleBlur", "canLeave", "canReact"]
        self._send(link, {"meetingUpdate": {"meetingState": self.state, "meetingPermissions": {**{name: paired for name in names}, "canPair": not paired}}})

    @staticmethod
    def _send(link, value):
        raw = json.dumps(value).encode()
        size = bytes([len(raw)]) if len(raw) < 126 else b"\x7e" + struct.pack(">H", len(raw))
        link.sendall(b"\x81" + size + raw)

    @staticmethod
    def _read(link):
        def exact(count):
            raw = b""
            while len(raw) < count:
                part = link.recv(count - len(raw))
                if not part:
                    raise OSError("closed")
                raw += part
            return raw
        first, size = exact(2)
        size &= 0x7F
        size = struct.unpack(">H", exact(2))[0] if size == 126 else size
        mask, raw = exact(4), exact(size)
        return None if first & 0x0F == 8 else bytes(b ^ mask[i % 4] for i, b in enumerate(raw)).decode()


def test_teams_calling_commands(data):
    slug = "microsoft-teams-calling"
    meeting = Meeting()
    with drive(data, slug, Site({}), ["teams-secret-token"], env=meeting.env) as port:
        # The first use asks for permission in Teams; the order is carried out once.
        _, reply = port.open("toggleMute")
        assert reply["mode"] == "no-view" and "Microphone: Muted" in reply["message"], reply
        assert [order["action"] for order in meeting.orders] == ["toggle-mute"] and meeting.queries[0]["protocol-version"] == "2.0.0"
        _, reply = port.open("toggleVideo")
        assert "Camera: On" in reply["message"]
        _, reply = port.open("leaveCall")
        assert "You left the call" in reply["message"] and len(meeting.orders) == 3
        port.open("toggleMute", error="Join a meeting")
        assert len(meeting.orders) == 3
    refused = Meeting(allow=False)
    with drive(data / "b", slug, Site({}), env=refused.env) as port:
        port.open("toggleVideo", error="was not allowed")
        assert len(refused.orders) == 1


def test_teams_calling_controls(data):
    slug = "microsoft-teams-calling"
    with drive(data / "none", slug, Site({})) as port:
        session, view = port.open("controlMeeting")
        assert "Teams Did Not Answer" in says(view) and "Manage API" in says(view)
        assert "Did Not Answer" in says(press(port, session, view, "Refresh"))
        port.open("toggleMute", error="Did Not Answer")
    meeting = Meeting(isInMeeting=False)
    with drive(data, slug, Site({}), ["teams-secret-token"], env=meeting.env) as port:
        session, view = port.open("controlMeeting")
        assert "Not in a Meeting" in says(view) and view["refreshMs"] == 1000
        meeting.state["isInMeeting"] = True
    with drive(data, slug, Site({}), ["teams-secret-token"], env=meeting.env) as port:
        session, view = port.open("controlMeeting")
        assert titles(view)[1:4] == ["Microphone", "Camera", "Background Blur"] and "ask" in titles(view)[0]
        view = press(port, session, view, "Raise Hand", "Hand")
        assert "Hand: Raised" in notice(view) and extras(item(view, "Hand")) == ["Raised"]
        view = press(port, session, view, "Send Reaction", "Applause")
        assert meeting.orders[-1]["parameters"] == {"type": "applause"} and "Reaction sent" in notice(view)
        view = press(port, session, view, "Turn On", "Background Blur")
        assert extras(item(view, "Background Blur")) == ["On"]
        view = press(port, session, port.refresh(session), "Leave Call", "Leave Call")
        assert "Not in a Meeting" in says(view) and len(meeting.orders) == 4 and len(meeting.queries) == 2


def test_encrypted_teams_calling_token(data):
    meeting = Meeting()
    for expected in ["", "teams-secret-token"]:
        with drive(data, "microsoft-teams-calling", Site({}), ["teams-secret-token"], env=meeting.env) as port:
            _, reply = port.open("toggleMute")
            assert "ask again" not in reply["message"], reply
        assert meeting.queries[-1]["token"] == expected


if __name__ == "__main__":
    run(globals())
