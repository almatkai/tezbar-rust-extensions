"""Protocol tests for the self-hosted-media lane. Run through tools/verify.py.

Every request goes to a local server, so nothing here can reach a real account or server.
"""
from contextlib import contextmanager
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler
import json
from pathlib import Path
import sys
import threading
import time
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
PNG = b"\x89PNG\r\n\x1a\n" + b"synthetic" * 20
# ownCloud searches with this method, which the shared server does not know.
BaseHTTPRequestHandler.do_REPORT = lambda handler: handler._any()


# --- a fake service -------------------------------------------------------------------------

class Site:
    """Answers by "METHOD host/path". An answer is data, (status, body[, headers]) or a function
    of the query, the body and the headers that returns one of these."""

    def __init__(self, table, allowed=lambda key, headers: True):
        self.table, self.allowed = table, allowed
        self.down = None  # one answer for every request
        self.log = []

    def __call__(self, method, host, path, query, headers, body):
        key, query = f"{method} {host}{unquote(path)}", dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        self.log.append((key, query, body))
        if self.down:
            return self.down
        if not self.allowed(key, headers):
            return 401, {"message": "who are you"}
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, body, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, key):
        """The bodies of all requests to `key`, as data where possible."""
        out = []
        for known, _, body in self.log:
            if known == key:
                try:
                    out.append(json.loads(body))
                except ValueError:
                    out.append(body)
        return out

    def queries(self, key):
        return [query for known, query, _ in self.log if known == key]


@contextmanager
def drive(data, slug, site, secrets, copied=(), effects=None):
    """A running extension. `port.say` answers its questions. Afterwards no secret may be in a
    view, a host call or a file; the ones in `copied` may be in the clipboard."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
        port.say, port.replies, inner = say, [], port.request

        def request(*args, **params):
            reply = inner(*args, **params)
            port.replies.append(reply)
            return reply

        port.request = request
        yield port
        calls = [json.dumps(c, ensure_ascii=False) for c in port.calls]
        shown = json.dumps([port.replies, port.events], ensure_ascii=False)
        stored = b"".join(f.read_bytes() for f in Path(data).rglob("*") if f.is_file())
        for secret in secrets:
            assert secret not in shown, "A secret is visible"
            assert secret.encode() not in stored, "A secret is stored in plain text"
            for call in calls:
                assert secret not in call or (secret in copied and "clipboard.write" in call), "A secret went to the host"


def everything(view):
    return json.dumps(view["root"], ensure_ascii=False).replace("\\\\", "")


def row(view, title, kind=None):
    for name in [kind] if kind else ["List.Item", "Grid.Item"]:
        for props in items(view, name):
            if props["title"] == title:
                return props
    raise AssertionError(f"No {title!r} in {titles(view) + titles(view, 'Grid.Item')}")


def press(port, session, view, title, item=None, /, **values):
    return port.act(session, action(view, title, row(view, item) if item else None), **values)


def offers(view, item):
    ids = row(view, item)["actionIds"]
    return [a["title"] for a in view["actions"] if a["id"] in ids]


def choose(port, session, view, value):
    dropdown = view["root"]["props"]["searchBarAccessory"]
    assert value in [o["props"]["value"] for o in dropdown["children"]], dropdown
    return port.act(session, dropdown["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def said(view, style="success"):
    effect = view["effects"][0]
    assert effect.get("style", "success") == style, effect
    return effect["title"]


def last(port, method):
    """What the extension last asked the host for."""
    found = [json.dumps(params, ensure_ascii=False) for name, params in port.calls if name == method]
    assert found, f"No {method}"
    return found[-1]


def refuses_then_acts(port, site, session, view, title, item, key, **values):
    """Refusing the question sends nothing; agreeing sends exactly one request."""
    port.say["response"] = 0
    before = len(site.sent(key))
    reply = press(port, session, view, title, item, **values)
    assert reply["mode"] == "unchanged" and len(site.sent(key)) == before, reply
    port.say["response"] = 1
    reply = press(port, session, view, title, item, **values)
    assert len(site.sent(key)) == before + 1, site.log[-5:]
    said(reply)
    return reply


def recovers(port, site, command, prefs, good, secret, query=None, **options):
    """Each kind of trouble gives a readable screen, and Refresh brings the content back."""
    troubles = [
        ((500, "<html>oops</html>"), "Is Having Problems"), ((401, {"message": f"bad {secret}"}), ""),
        ((403, {"error": {"message": f"no {secret}"}}), ""), ((404, "gone"), ""),
        ((429, {}, {"Retry-After": "7"}), "Is Limiting Requests"), ((301, "", {"Location": "https://else.example/"}), "Moved the Request"),
        ((200, "<html>Sign in</html>"), "Unexpected Answer"), ((200, ""), ""), ((200, {}), ""),
    ]
    site.down = troubles[0][0]
    session, view = port.open(command, preferences=prefs, **options)
    if query:
        view = port.search(session, query)
    for answer, title in troubles:
        site.down = answer
        view = press(port, session, view, "Refresh")
        (shown,) = items(view, "List.EmptyView")
        assert title in shown["title"] and shown["title"] and len(shown["description"]) > 15, (answer, shown)
    press(port, session, view, "Open Settings")
    assert port.calls[-1][0] == "host.settings.open", port.calls[-1]
    site.down = None
    view = press(port, session, view, "Refresh")
    assert good in everything(view), view
    port.dispose(session)


def needs_settings(port, command, name, **options):
    """Without settings nothing is sent and the way to them is one key press."""
    session, view = port.open(command, preferences={}, **options)
    (shown,) = items(view, "List.EmptyView")
    assert shown["title"] == f"Set Up {name}", shown
    press(port, session, view, "Open Settings")
    port.dispose(session)


# --- jellyfin -------------------------------------------------------------------------------

JELLYFIN = {"jellyfinBase": "https://tv.example/jf/", "jellyfinUserID": "ab12", "jellyfinApiKey": "jf-secret-key"}


def jellyfin_site():
    media = [
        {"Id": "m1", "ServerId": "s1", "Name": "Амели", "Type": "Movie", "ProductionYear": 2001, "UserData": {"Played": True}, "ImageTags": {"Primary": "t1"}},
        {"Id": "s1", "ServerId": "s1", "Name": "Show 🎬", "Type": "Series", "UserData": {"IsFavorite": True}},
        {"Id": "c1", "ServerId": "s1", "Name": "Trilogy", "Type": "BoxSet"},
    ]
    many = [{"Id": f"n{n}", "Name": f"Film {n}", "Type": "Movie", "ImageTags": {"Primary": "x"}} for n in range(150)]

    def find(query, body, headers):
        rows = many if query.get("SearchTerm") == "many" else media
        rows = [r for r in rows if r["Type"] in query["IncludeItemTypes"].split(",")]
        if query.get("SearchTerm") not in (None, "many"):
            rows = [r for r in rows if query["SearchTerm"].lower() in r["Name"].lower()]
        if query.get("ParentId"):
            rows = [media[0]]
        start = int(query["StartIndex"])
        return {"Items": rows[start:start + int(query["Limit"])], "TotalRecordCount": len(rows)}

    now = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.0000000Z")
    tasks = [
        {"Id": "t1", "Name": "Scan Library", "Description": "Finds *new* files", "Category": "Library", "State": "Idle", "LastExecutionResult": {"Status": "Completed", "EndTimeUtc": "2026-01-05T10:00:00Z"}},
        {"Id": "t2", "Name": "Clean Cache", "Category": "Maintenance", "State": "Running", "CurrentProgressPercentage": 41.7},
        {"Id": "t3", "Name": "Hidden", "State": "Idle", "IsHidden": True},
    ]
    sessions = [{"Id": "x1", "UserName": "Аня", "LastActivityDate": now, "Client": "Web", "ApplicationVersion": "10.10", "DeviceName": "TV", "RemoteEndPoint": "10.0.0.7",
                 "NowPlayingItem": {"Name": "Амели"}, "PlayState": {"IsPaused": False}, "SupportedCommands": ["GoHome", "DisplayMessage", "SetVolume", "SetAudioStreamIndex"]}]
    host = "tv.example/jf"
    table = {
        f"GET {host}/Users/ab12/Items": find,
        f"GET {host}/Items/m1/Images/Primary": (200, PNG),
        f"POST {host}/Users/ab12/PlayedItems/m1": {}, f"DELETE {host}/Users/ab12/PlayedItems/m1": {},
        f"POST {host}/Users/ab12/FavoriteItems/m1": {},
        f"GET {host}/ScheduledTasks": tasks, f"POST {host}/ScheduledTasks/Running/t1": (204, ""), f"DELETE {host}/ScheduledTasks/Running/t2": (204, ""),
        f"GET {host}/Sessions": sessions, f"POST {host}/Sessions/x1/Command": (204, ""),
    }
    return Site(table, lambda key, headers: 'Token="jf-secret-key"' in headers.get("authorization", ""))


def test_jellyfin_media(data):
    site = jellyfin_site()
    with drive(data, "jellyfin", site, ["jf-secret-key"], copied=["jf-secret-key"]) as p:
        needs_settings(p, "list-movies-series", "Jellyfin")
        assert not site.log
        session, view = p.open("list-movies-series", preferences={**JELLYFIN, "columns": "9"})
        assert view["root"]["type"] == "Grid" and view["root"]["props"]["columns"] == 7
        assert titles(view, "Grid.Section") == ["Movies", "Shows"]
        assert row(view, "✅ Амели")["content"]["source"].startswith("data:image/png;base64,")
        row(view, "❤️ Show 🎬")
        view = press(p, session, view, "Mark as Unwatched", "✅ Амели")
        assert said(view).startswith("Marked as Unwatched") and site.log[-1][0].startswith("DELETE")
        view = press(p, session, view, "Add to Favorites", "Амели")
        assert "❤️ Амели" in titles(view, "Grid.Item")
        press(p, session, view, "Open in Browser", "❤️ Амели")
        assert "https://tv.example/jf/web/index.html#!/details?id=m1&serverId=s1" in last(p, "host.shell.open")
        reply = press(p, session, view, "Copy Stream URL", "❤️ Амели")
        assert "https://tv.example/jf/Items/m1/Download?ApiKey=jf-secret-key" in last(p, "host.clipboard.write")
        assert "contains your API key" in said(reply)
        assert "Copy Stream URL" not in offers(view, "❤️ Show 🎬")
        view = choose(p, session, view, "Series")
        assert titles(view, "Grid.Item") == ["❤️ Show 🎬"]
        view = choose(p, session, view, "")
        view = p.search(session, "many")
        assert len(items(view, "Grid.Item")) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        view = more(p, session)
        assert len(items(view, "Grid.Item")) == 150 and "pagination" not in view["root"]["props"]
        assert more(p, session)["mode"] == "unchanged"
        view = p.search(session, "нет 🎬 " + "ж" * 5000)
        assert items(view, "Grid.EmptyView")[0]["title"] == "Nothing Found"
        view = p.search(session, "")
        assert len(items(view, "Grid.Item")) == 2
        recovers(p, site, "list-movies-series", JELLYFIN, "Амели", "jf-secret-key")


def test_jellyfin_collections(data):
    site = jellyfin_site()
    with drive(data, "jellyfin", site, ["jf-secret-key"]) as p:
        session, view = p.open("list-collections", preferences=JELLYFIN)
        assert titles(view, "Grid.Item") == ["Trilogy"]
        inside = press(p, session, view, "View Items", "Trilogy")
        assert inside["title"] == "Trilogy" and site.queries("GET tv.example/jf/Users/ab12/Items")[-1]["ParentId"] == "c1"
        inside = press(p, session, inside, "Mark as Unwatched", "✅ Амели")
        view = back(p, session, inside)
        assert view["title"] == "Collections" and titles(view, "Grid.Item") == ["Trilogy"]


def test_jellyfin_tasks(data):
    site = jellyfin_site()
    with drive(data, "jellyfin", site, ["jf-secret-key"]) as p:
        session, view = p.open("scheduled-tasks", preferences=JELLYFIN)
        assert titles(view) == ["Clean Cache", "Scan Library"] and "42%" in everything(view)
        asked = len(site.log)
        view = p.refresh(session)
        assert len(site.log) == asked + 1 and view["mode"] == "view"
        view = press(p, session, view, "Run Task", "Scan Library")
        assert said(view) == "Task Started: Scan Library" and len(site.sent("POST tv.example/jf/ScheduledTasks/Running/t1")) == 1
        refuses_then_acts(p, site, session, view, "Stop Task", "Clean Cache", "DELETE tv.example/jf/ScheduledTasks/Running/t2")
        recovers(p, site, "scheduled-tasks", JELLYFIN, "Scan Library", "jf-secret-key")


def test_jellyfin_sessions(data):
    site, key = jellyfin_site(), "POST tv.example/jf/Sessions/x1/Command"
    with drive(data, "jellyfin", site, ["jf-secret-key"]) as p:
        session, view = p.open("recent-sessions", preferences=JELLYFIN)
        assert row(view, "Аня")["subtitle"] == "Амели" and "Playing" in everything(view)
        view = press(p, session, view, "Show Commands", "Аня")
        assert titles(view) == ["Go Home", "Display Message", "Set Volume"], titles(view)
        assert p.refresh(session)["mode"] == "unchanged"
        view = refuses_then_acts(p, site, session, view, "Send Command", "Go Home", key)
        assert site.sent(key) == [{"Name": "GoHome", "ControllingUserId": "ab12", "Arguments": {}}]
        form = press(p, session, view, "Enter Value", "Set Volume")
        form = press(p, session, form, "Send", value="101")
        assert "0 to 100" in said(form, "failure") and "0 to 100" in everything(form) and len(site.sent(key)) == 1
        view = back(p, session, form)
        form = press(p, session, view, "Enter Value", "Display Message")
        press(p, session, form, "Send", value="Ужин 🍲")
        assert site.sent(key)[-1]["Arguments"]["Text"] == "Ужин 🍲"


# --- immich ---------------------------------------------------------------------------------

IMMICH = {"base_url": "https://photos.example/", "api_key": "im-secret-key"}


def immich_site():
    def asset(n):
        return {"id": f"a{n}", "originalFileName": f"Фото {n}.jpg", "type": "VIDEO" if n == 2 else "IMAGE", "isFavorite": False, "localDateTime": "2025-07-01T10:20:30.000Z",
                "exifInfo": {"description": "A [walk](javascript:x)"}, "tags": [{"name": "Лето"}]}

    def search(query, body, headers):
        page = json.loads(body)["page"]
        return {"assets": {"items": [asset(n) for n in ([1, 2] if page == 1 else [3])], "nextPage": "2" if page == 1 else None}}

    keys = [{"id": "k1", "name": "Frame", "createdAt": "2026-01-01T00:00:00.000Z", "permissions": ["all"]}]

    def create(query, body, headers):
        name = json.loads(body)["name"]
        keys.append({"id": "k2", "name": name, "createdAt": "2026-01-02T00:00:00.000Z", "permissions": ["asset.read"]})
        return 201, {"secret": "im-new-key", "apiKey": {"id": "k2", "name": name}}

    host = "photos.example/api"
    table = {
        f"GET {host}/api-keys": lambda *_: list(keys), f"POST {host}/api-keys": create, f"DELETE {host}/api-keys/k1": lambda *_: (keys.pop(0), (204, ""))[1],
        f"GET {host}/albums": [{"id": "old", "albumName": "Море", "assetCount": 70, "albumThumbnailAssetId": "a1", "endDate": "2024-08-01T00:00:00.000Z"},
                               {"id": "new", "albumName": "Trip", "assetCount": 3, "endDate": "2025-08-01T00:00:00.000Z"}, {"id": "none", "albumName": "Empty", "assetCount": 0}],
        f"GET {host}/albums/old": {"id": "old", "assetCount": 70, "assets": [asset(n) for n in range(70)]},
        f"GET {host}/albums/new": {"id": "new", "assetCount": 3}, f"GET {host}/albums/none": {"id": "none", "assetCount": 0, "assets": []},
        f"POST {host}/search/smart": search, f"POST {host}/search/metadata": search,
        f"GET {host}/assets/a1/original": (200, b"original bytes"), f"PUT {host}/assets/a1": lambda q, body, h: {**asset(1), **json.loads(body)},
    }
    for n in range(70):
        table[f"GET {host}/assets/a{n}"] = asset(n)
        table[f"GET {host}/assets/a{n}/thumbnail"] = (200, PNG)
    return Site(table, lambda key, headers: headers.get("x-api-key") == "im-secret-key")


def test_immich_keys(data):
    site, new = immich_site(), "POST photos.example/api/api-keys"
    with drive(data, "immich", site, ["im-secret-key", "im-new-key"], copied=["im-new-key"]) as p:
        needs_settings(p, "api-keys", "Immich")
        session, view = p.open("api-keys", preferences=IMMICH)
        form = press(p, session, view, "New API Key", "Frame")
        form = press(p, session, form, "Create API Key", name=" ", permissions=[])
        assert "Enter a name" in everything(form) and not site.sent(new)
        view = press(p, session, form, "Create API Key", name="Рамка", permissions=["asset.read", "album.read"])
        assert site.sent(new) == [{"name": "Рамка", "permissions": ["asset.read", "album.read"]}]
        assert "im-new-key" in last(p, "host.clipboard.write") and titles(view) == ["Frame", "Рамка"], said(view)
        view = refuses_then_acts(p, site, session, view, "Delete API Key", "Frame", "DELETE photos.example/api/api-keys/k1")
        assert titles(view) == ["Рамка"]
        recovers(p, site, "api-keys", IMMICH, "Рамка", "im-secret-key")


def test_immich_lost_key_is_a_failure(data):
    with drive(data, "immich", immich_site(), ["im-secret-key"], copied=["im-new-key"], effects={"host.clipboard.write": False}) as p:
        session, view = p.open("api-keys", preferences=IMMICH)
        form = press(p, session, view, "New API Key", "Frame")
        assert "Is Lost" in said(press(p, session, form, "Create API Key", name="x", selectAll=True), "failure")


def test_immich_explore(data):
    site, copied, saved = immich_site(), [], Path(data) / "saved"
    effects = {"host.clipboard.writeFiles": lambda params: copied.append(Path(params["paths"][0]).read_bytes()) or True}
    prefs = {**IMMICH, "download_folder": str(saved)}
    with drive(data / "own", "immich", site, ["im-secret-key"], effects=effects) as p:
        session, view = p.open("explore", preferences=prefs)
        assert items(view, "Grid.EmptyView")[0]["title"] == "Search Your Photos" and not site.log
        view = p.search(session, "собака 🐕")
        assert site.sent("POST photos.example/api/search/smart")[-1]["query"] == "собака 🐕"
        assert titles(view, "Grid.Item") == ["Фото 1.jpg", "Фото 2.jpg", "Next Page"]
        assert row(view, "Фото 1.jpg")["content"]["source"].startswith("data:image/png")
        view = press(p, session, view, "Next Page", "Next Page")
        assert view["title"] == "Explore, Page 2" and titles(view, "Grid.Item") == ["Фото 3.jpg", "Previous Page"]
        view = p.search(session, "кот")
        assert view["title"] == "Explore" and site.sent("POST photos.example/api/search/smart")[-1]["page"] == 1
        view = press(p, session, view, "View Asset", "Фото 1.jpg")
        assert "2025-07-01 10:20" in everything(view) and "\\]\\(" in view["root"]["props"]["markdown"]
        view = press(p, session, view, "Add to Favorites")
        assert site.sent("PUT photos.example/api/assets/a1") == [{"isFavorite": True}]
        assert "Remove from Favorites" in [a["title"] for a in view["actions"]]
        assert said(press(p, session, view, "Copy to Clipboard")) == "File copied" and copied == [b"original bytes"]
        for name in ["Фото 1.jpg", "Фото 1 (1).jpg"]:
            assert name in said(press(p, session, view, "Save to Downloads"))
            assert (saved / name).read_bytes() == b"original bytes"
        press(p, session, view, "Open in Immich")
        assert "https://photos.example/photos/a1" in last(p, "host.shell.open")
        recovers(p, site, "explore", prefs, "Фото 1.jpg", "im-secret-key", query="кот")


def test_immich_library(data):
    site = immich_site()
    with drive(data, "immich", site, ["im-secret-key"]) as p:
        session, view = p.open("library", preferences=IMMICH, arguments={"page": "albums"})
        assert titles(view, "Grid.Section") == ["2025", "2024", "Unknown"] and row(view, "Море")["subtitle"] == "70 items"
        old = press(p, session, view, "View Album", "Море")
        assert len(items(old, "Grid.Item")) == 61 and not site.sent("POST photos.example/api/search/metadata")
        old = press(p, session, old, "Next Page", "Next Page")
        assert len(items(old, "Grid.Item")) == 11 and old["title"] == "Море, Page 2"
        view = back(p, session, old)
        new = press(p, session, view, "View Album", "Trip")
        assert "Фото 1.jpg" in titles(new, "Grid.Item") and site.sent("POST photos.example/api/search/metadata")[0]["albumIds"] == ["new"]
        view = back(p, session, new)
        empty = press(p, session, view, "View Album", "Empty")
        assert items(empty, "Grid.EmptyView")[0]["title"] == "Empty Album"
        recovers(p, site, "library", IMMICH, "Море", "im-secret-key", arguments={"page": "albums"})


# --- umami ----------------------------------------------------------------------------------

UMAMI_CLOUD = {"UMAMI_API_KEY": "um-secret-key"}
UMAMI_OWN = {"UMAMI_API_CLIENT_ENDPOINT": "https://stats.example/api/", "UMAMI_API_CLIENT_USER_ID": "u1", "UMAMI_API_CLIENT_SECRET": "um-app-secret"}


def umami_site(host, own):
    sites = [{"id": "w1", "name": "Блог", "domain": "blog.example"}, {"id": "w2", "name": "Shop", "domain": "https://Shop.example/x"}]

    def add(query, body, headers):
        sites.append({"id": "w3", **json.loads(body)})
        return sites[-1]

    old = {"pageviews": {"value": 12, "prev": 1}, "visitors": {"value": 3}, "visits": {"value": 4}, "bounces": {"value": 1}, "totaltime": {"value": 7500}}
    table = {
        f"GET {host}/me": {"user": {"id": "u1", "username": "аня_[x]", "role": "admin", "createdAt": "2026-01-01T00:00:00Z", "isAdmin": True}},
        f"GET {host}/websites": lambda *_: {"data": list(sites), "count": len(sites), "page": 1, "pageSize": 50},
        f"GET {host}/websites/w1/stats": old, f"GET {host}/websites/w2/stats": (500, "no"),
        f"GET {host}/websites/w3/stats": {"pageviews": 0, "visitors": 0, "visits": 0, "bounces": 0, "totaltime": 0},
        f"POST {host}/websites": add, f"DELETE {host}/websites/w1": lambda *_: (sites.pop(0), {"ok": True})[1],
        f"GET {host}/admin/users": {"data": [{"id": "u2", "username": "Боб", "role": "user", "createdAt": "2026-01-01T00:00:00Z"}], "count": 1},
        f"GET {host}/users/u2/websites": {"data": [sites[0]], "count": 1}, f"POST {host}/me/password": {"ok": True},
    }

    def allowed(key, headers):
        return len(headers.get("authorization", "")) > 200 if own else headers.get("x-umami-api-key") == "um-secret-key"

    return Site(table, allowed)


def test_umami_websites(data):
    host = "api.umami.is/v1"
    site = umami_site(host, own=False)
    with drive(data, "umami", site, ["um-secret-key"]) as p:
        needs_settings(p, "view-websites", "Umami")
        session, view = p.open("view-websites", preferences=UMAMI_CLOUD)
        assert titles(view) == ["Блог", "Shop"] and "2h 5m" in everything(view) and "did not send numbers" in everything(view)
        press(p, session, view, "Open Website", "Shop")
        assert '"https://shop.example/"' in last(p, "host.shell.open"), last(p, "host.shell.open")
        form = press(p, session, view, "Add Website", "Блог")
        form = press(p, session, form, "Add Website", domain="not a domain", name="")
        assert "Enter a domain" in everything(form) and "Enter a name" in everything(form)
        view = press(p, session, form, "Add Website", domain="https://Docs.example/start", name="Docs")
        assert site.sent(f"POST {host}/websites") == [{"name": "Docs", "domain": "docs.example"}] and "Docs" in titles(view)
        view = refuses_then_acts(p, site, session, view, "Delete Website", "Блог", f"DELETE {host}/websites/w1")
        assert titles(view) == ["Shop", "Docs"]
        recovers(p, site, "view-websites", UMAMI_CLOUD, "Shop", "um-secret-key")
        session, view = p.open("view-users", preferences=UMAMI_CLOUD)
        assert "Umami Cloud" in items(view, "List.EmptyView")[0]["title"]


def test_umami_profile_and_users(data):
    host = "stats.example/api"
    site = umami_site(host, own=True)
    with drive(data, "umami", site, ["um-app-secret", "current-pw", "brand-new-pw"]) as p:
        session, view = p.open("show-profile", preferences=UMAMI_OWN)
        assert "\\[x\\]" in view["root"]["props"]["markdown"] and "Administrator" in everything(view)
        press(p, session, view, "Copy User ID")
        assert "u1" in last(p, "host.clipboard.write")
        form = press(p, session, view, "Change My Password")
        form = press(p, session, form, "Change My Password", currentPassword="current-pw", newPassword="")
        assert "Enter a new password" in everything(form)
        view = refuses_then_acts(p, site, session, form, "Change My Password", None, f"POST {host}/me/password", currentPassword="current-pw", newPassword="brand-new-pw")
        assert view["title"] == "Profile" and site.sent(f"POST {host}/me/password") == [{"currentPassword": "current-pw", "newPassword": "brand-new-pw"}]
        session, view = p.open("view-users", preferences=UMAMI_OWN)
        view = press(p, session, view, "View Websites", "Боб")
        assert view["title"] == "Websites of Боб" and "Delete Website" not in offers(view, "Блог")
        recovers(p, site, "view-users", UMAMI_OWN, "Боб", "um-app-secret")


def test_umami_menu(data):
    host, trays, held = "api.umami.is/v1", [], []
    site = umami_site(host, own=False)
    effects = {
        "host.tray.set": lambda params: trays.append(params) or True, "host.tray.remove": lambda params: trays.append(None) or True,
        "host.background.retain": lambda params: held.append(params["key"]) or {"retained": True, "key": params["key"]},
        "host.background.release": lambda params: held.clear() or {"retained": False, "key": params["key"]},
    }

    def event(port, name):
        assert port.request("background.event", resourceId="websites", actionId=name) is True

    def lines():
        return [i["title"] for i in trays[-1]["items"]]

    with drive(data, "umami", site, ["um-secret-key"], effects=effects) as p:
        p.open("view-websites-menu-bar", error="API key")
        assert not trays
        _, reply = p.open("view-websites-menu-bar", preferences=UMAMI_CLOUD)
        assert reply["mode"] == "no-view" and held == ["websites"], reply
        assert "Блог - 12 page views, 3 visitors" in lines() and "Shop - no numbers" in lines()
        asked = len(site.log)
        time.sleep(0.4)
        event(p, "none")
        assert len(site.log) > asked, "The menu must refresh by itself"
        site.down = (503, "down")
        event(p, "refresh")
        assert "Umami Is Having Problems" in lines(), lines()
        site.down = None
        event(p, "refresh")
        assert "Блог - 12 page views, 3 visitors" in lines()
    # Tezbar restarts: the menu comes back without the settings being passed again.
    trays.clear()
    with drive(data, "umami", site, ["um-secret-key"], effects=effects) as p:
        assert p.request("background.activate", key="websites", data={}) is True
        assert "Блог - 12 page views, 3 visitors" in lines()
        event(p, "remove")
        assert trays[-1] is None and not held
        assert not list(Path(data).rglob("*.dpapi"))
        # An update that was already on its way may still finish; after that there is silence.
        for _ in range(40):
            asked = len(site.log)
            time.sleep(0.5)
            if len(site.log) == asked:
                break
        event(p, "refresh")
        assert trays[-1] is None, trays[-1]
        assert len(site.log) == asked, [entry[0] for entry in site.log[asked - 3:]]


def test_umami_menu_keeps_the_newest_answer(data):
    """A slow refresh that began before "Refresh Now" must not replace the newer answer."""
    trays, slow = [], threading.Event()
    site = umami_site("api.umami.is/v1", own=False)
    good = site.table["GET api.umami.is/v1/websites"]

    def websites(*call):
        if slow.is_set():
            slow.clear()
            time.sleep(1)
            return 500, "old answer"
        return good(*call)

    site.table["GET api.umami.is/v1/websites"] = websites
    effects = {"host.tray.set": lambda params: trays.append(params["tooltip"]) or True, "host.background.retain": lambda params: {"retained": True, "key": params["key"]}}
    with drive(data, "umami", site, ["um-secret-key"], effects=effects) as p:
        p.open("view-websites-menu-bar", preferences=UMAMI_CLOUD)
        slow.set()
        while slow.is_set():
            time.sleep(0.01)  # The automatic refresh is waiting for its answer now.
        for name in ["refresh", "none"]:
            assert p.request("background.event", resourceId="websites", actionId=name) is True
        time.sleep(1.5)
        p.request("background.event", resourceId="websites", actionId="none")
        assert set(trays) == {"Umami: 2 websites"}, trays


# --- linkace --------------------------------------------------------------------------------

LINKACE = {"apiUrl": "https://links.example", "apiToken": "la-secret-token", "defaultTags": "a, Б"}


def test_linkace(data):
    key, clip = "POST links.example/api/v2/links", {"text": "https://clip.example/page"}
    site = Site({key: lambda q, body, h: {"id": 5, "title": "Страница"}}, lambda k, headers: headers.get("authorization") == "Bearer la-secret-token")
    with drive(data, "linkace", site, ["la-secret-token"], effects={"host.clipboard.read": lambda _: dict(clip)}) as p:
        needs_settings(p, "add-link-to-linkace", "LinkAce")
        session, view = p.open("add-link-to-linkace", preferences={**LINKACE, "isPrivateByDefault": True})
        assert "a, Б" in everything(view)
        view = press(p, session, view, "Add Link", url="example", title="Мой", tags="x")
        assert "Enter a full address" in everything(view) and "Мой" in everything(view) and not site.log
        view = press(p, session, view, "Paste URL from Clipboard", title="Мой")
        assert "https://clip.example/page" in everything(view) and "Мой" in everything(view)
        values = dict(url="https://clip.example/page", title="Мой 🔗", description="", tags="x, X, y", isPrivate=True)
        for answer, title in [((500, "x"), "Is Having Problems"), ((401, {"message": "la-secret-token"}), "Did Not Accept the Sign-In"), ((422, {"message": "The url has already been taken."}), "already been taken"), ((200, "<html>"), "Unexpected Answer")]:
            site.down = answer
            view = press(p, session, view, "Add Link", **values)
            assert title in said(view, "failure") and "Мой 🔗" in everything(view), view["effects"]
        site.down, before = None, len(site.log)
        view = press(p, session, view, "Add Link", **values)
        assert said(view) == "Link Saved: Страница" and "Мой" not in everything(view) and len(site.log) == before + 1
        assert site.sent(key)[-1] == {"url": "https://clip.example/page", "is_private": 1, "title": "Мой 🔗", "tags": ["x", "y"]}
        clip["text"] = "no address"
        assert "No URL" in said(press(p, session, view, "Paste URL from Clipboard"), "failure")

        p.open("quick-add-link", preferences=LINKACE, error="no web address in the clipboard")
        p.open("quick-add-link", preferences=LINKACE, arguments={"url": "nope"}, error="not a full web address")
        site.down = (500, "x")
        p.open("quick-add-link", preferences=LINKACE, arguments={"url": "https://arg.example/"}, error="Is Having Problems")
        site.down = None
        _, reply = p.open("quick-add-link", preferences=LINKACE, arguments={"url": "https://arg.example/"})
        assert "Страница" in json.dumps(reply, ensure_ascii=False)
        assert site.sent(key)[-1] == {"url": "https://arg.example/", "is_private": 0, "tags": ["a", "Б"]}
        clip["text"] = " https://clip.example/two \n"
        p.open("quick-add-link", preferences=LINKACE)
        assert site.sent(key)[-1]["url"] == "https://clip.example/two"


# --- kutt -----------------------------------------------------------------------------------

KUTT = {"api_key": "ku-secret-key"}


def kutt_site():
    links = [{"id": f"l{n}", "address": f"a{n}", "link": f"https://kutt.to/a{n}", "target": f"https://long.example/{n}", "description": "Описание" if n == 0 else None,
              "visit_count": n, "created_at": "2026-01-01T00:00:00Z", "password": n == 1, "banned": False} for n in range(60)]

    def find(query, body, headers):
        rows = [row for row in links if query.get("search", "") in row["target"]]
        skip = int(query["skip"])
        return {"total": len(rows), "data": rows[skip:skip + int(query["limit"])]}

    def create(query, body, headers):
        sent = json.loads(body)
        links.insert(0, {**links[0], "id": "new", "target": sent["target"], "link": "https://kutt.to/new"})
        return 201, links[0]

    def change(query, body, headers):
        links[0].update(json.loads(body))
        return links[0]

    def drop(query, body, headers):
        links.pop(0)
        return {"message": "ok"}

    host = "kutt.to/api/v2"
    period = {"total": 5, "views": [0, 2, 3], "stats": {"browser": [{"name": "Fire|fox", "value": 5}], "os": [], "country": [], "referrer": []}}
    table = {f"GET {host}/links": find, f"POST {host}/links": create, f"PATCH {host}/links/l0": change, f"DELETE {host}/links/l0": drop,
             f"GET {host}/links/l0/stats": {"lastYear": period, "lastMonth": {**period, "total": 1}, "lastWeek": period, "lastDay": period}}
    return Site(table, lambda key, headers: headers.get("x-api-key") == "ku-secret-key")


def test_kutt_search(data):
    site, host = kutt_site(), "kutt.to/api/v2"
    with drive(data, "kutt", site, ["ku-secret-key", "link-password"]) as p:
        needs_settings(p, "search-links", "Kutt")
        # The default address in the settings is kutt.it, which Kutt has lost.
        session, view = p.open("search-links", preferences=KUTT)
        assert all("kutt.it" not in key for key, _, _ in site.log) and len(items(view)) == 50
        view = more(p, session)
        assert len(items(view)) == 60 and "pagination" not in view["root"]["props"]
        first = "https://long.example/0"
        press(p, session, view, "Copy Short Link", first)
        assert "https://kutt.to/a0" in last(p, "host.clipboard.write")
        press(p, session, view, "Open Target", first)
        assert first in last(p, "host.shell.open")
        stats = press(p, session, view, "View Statistics", first)
        assert "5 views" in titles(stats) and "Fire" in everything(stats)
        asked = len(site.log)
        stats = choose(p, session, stats, "lastMonth")
        assert "1 view" in titles(stats) and len(site.log) == asked
        view = back(p, session, stats)
        form = press(p, session, view, "Edit Link", first)
        view = press(p, session, form, "Save Changes", target=first, customurl="fresh", password="link-password", expire_in="2 days", description="")
        assert site.sent(f"PATCH {host}/links/l0") == [{"target": first, "address": "fresh", "password": "link-password", "expire_in": "2 days"}]
        view = refuses_then_acts(p, site, session, view, "Delete Link", first, f"DELETE {host}/links/l0")
        assert first not in titles(view)
        view = p.search(session, "ничего 🔗")
        assert items(view, "List.EmptyView")[0]["title"] == "Nothing Found"
        recovers(p, site, "search-links", KUTT, "long.example/1", "ku-secret-key")


def test_kutt_create(data):
    site, key = kutt_site(), "POST kutt.to/api/v2/links"
    with drive(data, "kutt", site, ["ku-secret-key", "link-password"]) as p:
        session, view = p.open("create-link", preferences=KUTT)
        view = press(p, session, view, "Create Link", target="", expire_in="soon", password="ab")
        assert all(word in everything(view) for word in ["Enter the address", "3 to 64", "30 minutes"]) and not site.log
        site.down = (400, {"error": "Custom URL is already in use."})
        view = press(p, session, view, "Create Link", target="https://me.example/Путь", customurl="taken", password="link-password")
        assert "already in use" in said(view, "failure") and "https://me.example/Путь" in everything(view)
        site.down = None
        view = press(p, session, view, "Create Link", target="https://me.example/Путь", customurl="", password="")
        assert said(view) == "Link Created and Copied: https://kutt.to/new" and "https://kutt.to/new" in last(p, "host.clipboard.write")
        assert site.sent(key)[-1] == {"target": "https://me.example/Путь"} and "Путь" not in everything(view)


# --- homebox --------------------------------------------------------------------------------

HOMEBOX = {"url": "https://home.example", "username": "anna@home.example", "password": "hb-secret-pw"}


def homebox_site(new):
    """`new` answers like version 0.27, otherwise like the ones before the renaming."""
    host = "home.example/api/v1"
    path, tags, place = ("entities", "tags", "parent") if new else ("items", "labels", "location")
    things = [{"id": "i1", "name": "Дрель", "description": "Blue *drill*", "quantity": 2, "insured": True, "purchasePrice": 99.5, tags: [{"id": "t1", "name": "Tools"}], place: {"id": "p1", "name": "Shed"},
               "entityType": {"isLocation": False}}]
    labels = [{"id": "t1", "name": "Tools", "description": "", "color": "#ff0000"}]
    places = [{"id": "p1", "name": "Shed", "description": "Outside", "itemCount": 1}]

    def login(query, body, headers):
        sent = json.loads(body)
        if sent["password"] != "hb-secret-pw":
            return 401, {"error": "bad"}
        return {"token": "Bearer hb-token"}

    def add(rows):
        def create(query, body, headers):
            rows.append({"id": f"x{len(rows)}", **{k: v for k, v in json.loads(body).items() if k in ("name", "description", "quantity")}})
            return 201, rows[-1]
        return create

    def find(query, body, headers):
        rows = places if "entityTypeIds" in query else [t for t in things if query.get("q", "").lower() in t["name"].lower()]
        return {"items": rows, "total": len(rows)}

    def drop(rows):
        return lambda *_: (rows.pop(0), (204, ""))[1]

    table = {
        f"POST {host}/users/login": login, f"GET {host}/groups/statistics": {"totalItems": 1, "totalLocations": 1, "totalTags" if new else "totalLabels": 7, "totalItemPrice": 199, "totalUsers": 1, "totalWithWarranty": 0},
        f"GET {host}/{path}": find, f"POST {host}/{path}": add(things), f"DELETE {host}/{path}/i1": drop(things), f"GET {host}/{path}/i1": things[0],
        f"GET {host}/{path}/i1/maintenance": [{"name": "Oil", "scheduledDate": "2026-05-01T00:00:00Z", "completedDate": "0001-01-01T00:00:00Z"}],
        f"GET {host}/{tags}": lambda *_: list(labels), f"POST {host}/{tags}": add(labels), f"DELETE {host}/{tags}/t1": drop(labels),
    }
    if new:
        table[f"GET {host}/entity-types"] = [{"id": "e1", "name": "Item", "isLocation": False}, {"id": "e2", "name": "Location", "isLocation": True}]
    else:
        table[f"GET {host}/locations"] = places
        # An old server answers an unknown address with its web page.
        table[f"GET {host}/entities"] = table[f"GET {host}/tags"] = (200, "<!doctype html>")
    site = Site(table, lambda key, headers: key.endswith("/login") or headers.get("authorization") == site.token)
    site.token = "Bearer hb-token"
    return site, path, tags


def homebox_items(data, new):
    site, path, tags = homebox_site(new)
    base = "home.example/api/v1"
    with drive(data, "homebox", site, ["hb-secret-pw", "hb-token"]) as p:
        needs_settings(p, "search-items", "HomeBox")
        session, view = p.open("search-items", preferences=HOMEBOX)
        assert row(view, "Дрель")["subtitle"] == "Shed" and "99.50" in everything(view)
        # The token of the first command is used again, and replaced once it is refused.
        assert len(site.sent(f"POST {base}/users/login")) == 1
        site.token = "Bearer other"
        view = press(p, session, view, "Refresh")
        assert "Sign-In" in items(view, "List.EmptyView")[0]["title"]
        site.token = "Bearer hb-token"
        view = press(p, session, view, "Refresh")
        detail = press(p, session, view, "View Item", "Дрель")
        assert titles(detail) == ["Details", "Maintenance"] and "Tools" in everything(detail) and "| Oil | 2026-05-01 |  |" in everything(detail)
        view = back(p, session, detail)
        form = press(p, session, view, "Create Item", "Дрель")
        form = press(p, session, form, "Create Item", name="", quantity="many")
        assert "Enter a name" in everything(form) and "Enter a number" in everything(form)
        view = press(p, session, form, "Create Item", name="Пила 🪚", quantity="3", description="", locationId="p1", labelIds=["Tools"])
        sent = {"name": "Пила 🪚", "description": "", "quantity": 3}
        sent.update({"tagIds": ["t1"], "parentId": "p1", "entityTypeId": "e1"} if new else {"labelIds": ["t1"], "locationId": "p1"})
        assert site.sent(f"POST {base}/{path}") == [sent] and "Пила 🪚" in titles(view)
        view = refuses_then_acts(p, site, session, view, "Delete Item", "Дрель", f"DELETE {base}/{path}/i1")
        view = p.search(session, "нет")
        assert items(view, "List.EmptyView")[0]["title"] == "Nothing Found"
        recovers(p, site, "search-items", HOMEBOX, "Пила", "hb-secret-pw")

        session, view = p.open("search-labels", preferences=HOMEBOX)
        form = press(p, session, view, "Create Label", "Tools")
        form = press(p, session, form, "Create Label", name="ж" * 51)
        assert "50 characters" in said(form, "failure")
        view = press(p, session, form, "Create Label", name="Kitchen", description="")
        assert site.sent(f"POST {base}/{tags}") == [{"name": "Kitchen", "description": ""}] and titles(view) == ["Tools", "Kitchen"]
        refuses_then_acts(p, site, session, view, "Delete Label", "Tools", f"DELETE {base}/{tags}/t1")

        session, view = p.open("search-locations", preferences=HOMEBOX)
        assert titles(view) == ["Shed"] and "1 item" in everything(view)
        press(p, session, view, "Copy Name", "Shed")
        assert "Shed" in last(p, "host.clipboard.write")

        session, view = p.open("home", preferences=HOMEBOX)
        assert "199.00" in everything(view) and '"text": "7"' in everything(view)
        press(p, session, view, "Open HomeBox")
        assert "https://home.example" in last(p, "host.shell.open")
        recovers(p, site, "home", HOMEBOX, "199.00", "hb-secret-pw")


def test_homebox_new_server(data):
    homebox_items(data, new=True)


def test_homebox_old_server(data):
    homebox_items(data, new=False)


# --- papra ----------------------------------------------------------------------------------

PAPRA = {"api_token": "pa-secret-token"}


def papra_site():
    host = "api.papra.app/api/organizations"
    owners = [{"id": "o1", "name": "Дом"}]
    papers = [{"id": f"d{n}", "name": f"Счёт {n}.pdf", "originalSize": 2048, "createdAt": "2026-01-01T00:00:00Z", "mimeType": "application/pdf",
               "content": "Итого *5*\nLine", "tags": [{"id": "t1", "name": "Bills", "color": "#7AD7FF"}]} for n in range(120)]
    tags = [{"id": "t1", "name": "Bills", "color": "#7AD7FF", "description": "x", "documentsCount": 1, "createdAt": "2026-01-01T00:00:00Z"}]

    def find(query, body, headers):
        rows = [d for d in papers if query.get("searchQuery", "") in d["name"]]
        start = int(query["pageIndex"]) * int(query["pageSize"])
        return {"documents": rows[start:start + int(query["pageSize"])], "documentsCount": len(rows)}

    def add(rows, key):
        return lambda q, body, h: (rows.append({"id": f"n{len(rows)}", **json.loads(body)}), {key: rows[-1]})[1]

    def drop(rows):
        return lambda *_: (rows.pop(0), (204, ""))[1]

    table = {
        f"GET {host}": lambda *_: {"organizations": list(owners)}, f"POST {host}": add(owners, "organization"), f"DELETE {host}/o1": drop(owners),
        f"GET {host}/o1/documents": find, f"GET {host}/o1/documents/d0": {"document": papers[0]}, f"POST {host}/o1/documents": {"document": {"id": "new"}}, f"DELETE {host}/o1/documents/d0": drop(papers),
        f"GET {host}/o1/tags": lambda *_: {"tags": list(tags)}, f"POST {host}/o1/tags": add(tags, "tag"), f"DELETE {host}/o1/tags/t1": drop(tags),
    }
    return Site(table, lambda key, headers: headers.get("authorization") == "Bearer pa-secret-token")


def test_papra(data):
    site, host = papra_site(), "api.papra.app/api/organizations"
    paper = Path(data) / "Чек.txt"
    paper.write_text("содержимое", encoding="utf-8")
    with drive(data / "own", "papra", site, ["pa-secret-token"]) as p:
        needs_settings(p, "organizations", "Papra")
        session, view = p.open("organizations", preferences=PAPRA)
        press(p, session, view, "Open in Papra", "Дом")
        assert "https://dashboard.papra.app/organizations/o1" in last(p, "host.shell.open")

        docs = press(p, session, view, "Documents", "Дом")
        assert len(items(docs)) == 100 and docs["title"] == "Documents of Дом"
        assert len(items(more(p, session))) == 120
        found = p.search(session, "Счёт 11")
        assert len(items(found)) == 11, titles(found)
        docs = p.search(session, "")
        detail = press(p, session, docs, "Show Details", "Счёт 0.pdf")
        assert "application/pdf" in everything(detail) and "Итого *5*" in everything(detail)
        press(p, session, detail, "Copy Text", "Text")
        assert "Итого *5*" in last(p, "host.clipboard.write")
        docs = back(p, session, detail)
        form = press(p, session, docs, "Import Document", "Счёт 0.pdf")
        form = press(p, session, form, "Upload Document", files=[])
        assert "Choose a file" in everything(form)
        form = press(p, session, form, "Upload Document", files=[str(paper.parent / "missing.txt")])
        assert "still there" in said(form, "failure")
        docs = press(p, session, form, "Upload Document", files=[str(paper)])
        (upload,) = site.sent(f"POST {host}/o1/documents")
        assert "содержимое".encode() in upload and b'name="file"' in upload and said(docs) == "Document Uploaded: Чек.txt"
        docs = refuses_then_acts(p, site, session, docs, "Delete Document", "Счёт 0.pdf", f"DELETE {host}/o1/documents/d0")
        view = back(p, session, docs)

        tags = press(p, session, view, "Tags", "Дом")
        form = press(p, session, tags, "Create Tag", "Bills")
        tags = press(p, session, form, "Create Tag", name="Налоги", color="#FF7A7F", description="")
        assert site.sent(f"POST {host}/o1/tags") == [{"name": "Налоги", "color": "#FF7A7F", "description": ""}]
        tags = refuses_then_acts(p, site, session, tags, "Delete Tag", "Bills", f"DELETE {host}/o1/tags/t1")
        assert titles(tags) == ["Налоги"]
        view = back(p, session, tags)

        form = press(p, session, view, "Create Organization", "Дом")
        assert "Enter a name" in said(press(p, session, form, "Create Organization", name=" "), "failure")
        form = p.replies[-1]
        view = press(p, session, form, "Create Organization", name="Work")
        assert titles(view) == ["Дом", "Work"]
        view = refuses_then_acts(p, site, session, view, "Delete Organization", "Дом", f"DELETE {host}/o1")
        assert titles(view) == ["Work"]
        recovers(p, site, "organizations", PAPRA, "Work", "pa-secret-token")


# --- owncloud -------------------------------------------------------------------------------

OWNCLOUD = {"url": "https://cloud.example/oc", "username": "anna b", "password": "oc-secret-pw"}
FOUND = """<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:oc="http://owncloud.org/ns">
<d:response><d:href>/oc/remote.php/dav/files/anna%20b/%D0%94%D0%BE%D0%BC/plan%20%26%20list.txt</d:href><d:propstat><d:prop><oc:fileid>7</oc:fileid><d:resourcetype/><oc:size>1536</oc:size><d:getlastmodified>Tue, 06 Jan 2026 10:00:00 GMT</d:getlastmodified></d:prop></d:propstat></d:response>
<d:response><d:href>/oc/remote.php/dav/files/anna%20b/Docs/</d:href><d:propstat><d:prop><oc:fileid>8</oc:fileid><d:resourcetype><d:collection/></d:resourcetype><oc:size>5</oc:size></d:prop></d:propstat></d:response>
</d:multistatus>"""


def test_owncloud(data):
    key = "REPORT cloud.example/oc/remote.php/dav/files/anna b"

    def find(query, body, headers):
        return 207, FOUND if "план &amp; &lt;x&gt;" in body.decode() else '<d:multistatus xmlns:d="DAV:"/>'

    site = Site({key: find}, lambda k, headers: headers.get("authorization") == "Basic YW5uYSBiOm9jLXNlY3JldC1wdw==")
    with drive(data, "owncloud", site, ["oc-secret-pw", "YW5uYSBiOm9jLXNlY3JldC1wdw=="]) as p:
        needs_settings(p, "search-files", "ownCloud")
        session, view = p.open("search-files", preferences=OWNCLOUD)
        assert items(view, "List.EmptyView")[0]["title"] == "Search Your Files" and not site.log
        view = p.search(session, "план & <x>")
        assert titles(view) == ["plan & list.txt", "Docs"] and "1.5 KB" in everything(view)
        press(p, session, view, "Open File", "plan & list.txt")
        assert "https://cloud.example/oc/index.php/f/7" in last(p, "host.shell.open")
        press(p, session, view, "Open Containing Folder", "plan & list.txt")
        assert "?dir=%2F%D0%94%D0%BE%D0%BC" in last(p, "host.shell.open")
        press(p, session, view, "Open Folder", "Docs")
        assert "?dir=%2FDocs" in last(p, "host.shell.open")
        press(p, session, view, "Copy Path", "Docs")
        assert "/Docs" in last(p, "host.clipboard.write")
        view = p.search(session, "🗂" * 3000)
        assert items(view, "List.EmptyView")[0]["title"] == "Nothing Found"
        site.down = (400, '<d:error xmlns:d="DAV:" xmlns:s="x"><s:message>Search is off</s:message></d:error>')
        view = p.search(session, "x")
        assert "Search is off" in everything(view)
        site.down = None
        recovers(p, site, "search-files", OWNCLOUD, "plan & list.txt", "oc-secret-pw", query="план & <x>")


# --- seafile --------------------------------------------------------------------------------

SEAFILE = {"seafile_url": "https://sea.example/", "username": "anna", "password": "sf-secret-pw"}


def test_seafile(data):
    host, state = "sea.example/api2", {"token": "sf-token-1"}

    def login(query, body, headers):
        return {"token": state["token"]} if json.loads(body)["password"] == "sf-secret-pw" else (400, {"non_field_errors": ["Unable to login"]})

    def find(query, body, headers):
        page = int(query["page"])
        rows = [{"repo_id": "r1", "repo_name": "Мои", "fullpath": f"/docs/файл {page}-{n}.txt", "name": f"файл {page}-{n}.txt", "is_dir": False, "size": 2048, "mtime": 1767600000} for n in range(25)]
        if page == 1:
            rows[0] = {"repo_id": "r1", "repo_name": "Мои", "fullpath": "/docs", "name": "docs", "is_dir": True, "size": 0}
        return {"total": 50, "results": rows if query["q"] == "файл" else [], "has_more": page == 1 and query["q"] == "файл"}

    table = {f"POST {host}/auth-token/": login, f"GET {host}/search/": find,
             f"GET {host}/repos/r1/file/detail/": {"id": "f1", "name": "файл 1-1.txt", "size": 2048, "mtime": 1767600000, "last_modifier_name": "Боб", "permission": "rw", "starred": False},
             f"GET {host}/repos/r1/file/": lambda q, b, h: (200, '"https://sea.example/seafhttp/files/x/a.txt"')}
    site = Site(table, lambda key, headers: "auth-token" in key or headers.get("authorization") == f"Token {state['token']}")
    with drive(data, "seafile", site, ["sf-secret-pw", "sf-token-1", "sf-token-2"]) as p:
        needs_settings(p, "search-files", "Seafile")
        session, view = p.open("search-files", preferences={**SEAFILE, "password": "wrong"})
        view = p.search(session, "x")
        assert "Did Not Accept the Sign-In" in items(view, "List.EmptyView")[0]["title"]
        session, view = p.open("search-files", preferences=SEAFILE)
        view = p.search(session, "файл")
        assert len(items(view)) == 25 and offers(view, "docs") == ["Open in Browser", "Refresh"]
        # The server forgets the token; the extension signs in again by itself.
        state["token"] = "sf-token-2"
        view = more(p, session)
        assert len(items(view)) == 50 and "pagination" not in view["root"]["props"]
        press(p, session, view, "Open in Browser", "docs")
        assert "https://sea.example/library/r1/docs" in last(p, "host.shell.open")
        reply = press(p, session, view, "Download", "файл 1-1.txt")
        assert "seafhttp/files/x/a.txt" in last(p, "host.shell.open") and "browser" in said(reply)
        detail = press(p, session, view, "Show Properties", "файл 1-1.txt")
        assert "Боб" in everything(detail) and site.queries(f"GET {host}/repos/r1/file/detail/") == [{"p": "/docs/файл 1-1.txt"}]
        view = back(p, session, detail)
        view = p.search(session, "ничего 🗂")
        assert items(view, "List.EmptyView")[0]["title"] == "Nothing Found"
        recovers(p, site, "search-files", SEAFILE, "файл 1-1.txt", "sf-secret-pw", query="файл")


# --- freshrss -------------------------------------------------------------------------------

FRESHRSS = {"baseUrl": "https://rss.example/f", "username": "anna", "apiPassword": "fr-secret-pw"}
ITEM = "tag:google.com,2005:reader/item/"


class Rss:
    """A FreshRSS server with 60 articles; article 1 is starred."""

    def __init__(self):
        now = int(time.time())
        self.tags = {n: ({"starred"} if n == 1 else set()) for n in range(1, 61)}
        self.time = {n: now - n for n in self.tags}
        self.token, self.session, self.plain = "fr-token-1", "sess-1", False
        host = "rss.example/f"
        api = f"{host}/api/greader.php"
        self.site = Site({
            f"POST {api}/accounts/ClientLogin": self.login, f"GET {api}/reader/api/0/token": (200, "edit-token"),
            f"POST {api}/reader/api/0/edit-tag": self.edit, f"POST {api}/reader/api/0/stream/items/contents": self.contents,
            f"GET {api}/reader/api/0/unread-count": lambda *_: {"unreadcounts": [{"id": "user/-/state/com.google/reading-list", "count": 59}, {"id": "feed/1", "count": "3"}, {"id": "user/-/label/Новости", "count": 4}]},
            f"GET {api}/reader/api/0/subscription/list": {"subscriptions": [{"id": "feed/1", "title": "Бета &amp; Co", "htmlUrl": "https://news.example/a", "categories": [{"id": "user/-/label/Новости", "label": "Новости"}]}, {"id": "feed/2", "title": "Alpha", "categories": []}]},
            f"GET {host}/i/": self.web, f"POST {host}/i/": self.web,
            **{f"GET {api}/reader/api/0/stream/contents/{stream}": self.stream(stream) for stream in
               ["user/-/state/com.google/reading-list", "user/-/state/com.google/starred", "feed/1", "user/-/label/Новости"]},
        }, lambda key, headers: "ClientLogin" in key or "/i/" in key or headers.get("authorization") == f"GoogleLogin auth={self.token}")

    def article(self, n, full=False):
        body = "<p>Привет <b>мир</b></p><script>alert(1)</script><a href='https://e.example/x'>link</a>" if full else "cut"
        return {"id": f"{ITEM}{n:016x}", "title": f"Статья {n}", "published": self.time[n], "author": "Ann", "alternate": [{"href": f"https://news.example/{n}"}],
                "origin": {"streamId": "feed/1", "title": "Бета"}, "summary": {"content": body},
                "categories": ["user/-/state/com.google/reading-list", "user/-/label/Новости"] + [f"user/-/state/com.google/{t}" for t in self.tags[n]]}

    def login(self, query, body, headers):
        good = dict(parse_qsl(body.decode())) == {"Email": "anna", "Passwd": "fr-secret-pw"}
        return (200, f"SID=x\nLSID=null\nAuth={self.token}\n") if good else (401, "Unauthorized!")

    def stream(self, name):
        def answer(query, body, headers):
            rows = [n for n in self.tags if (not query.get("xt") or "read" not in self.tags[n]) and (not query.get("it") and not name.endswith("starred") or "starred" in self.tags[n])
                    and self.time[n] >= int(query.get("ot", 0)) and n > int(query.get("c", 0))]
            page = rows[:int(query["n"])]
            return {"items": [self.article(n) for n in page], **({"continuation": str(page[-1])} if len(rows) > len(page) else {})}
        return answer

    def contents(self, query, body, headers):
        ids = [value for name, value in parse_qsl(body.decode()) if name == "i"]
        numbers = [int(i.removeprefix(ITEM), 16) if i.startswith(ITEM) else int(i) for i in ids]
        return {"items": [self.article(n, True) for n in sorted(numbers) if n in self.tags]}

    def edit(self, query, body, headers):
        form = dict(parse_qsl(body.decode()))
        assert form["T"] == "edit-token"
        tags = self.tags[int(form["i"].removeprefix(ITEM), 16)]
        if "a" in form:
            tags.add(form["a"].rsplit("/", 1)[1])
        else:
            tags.discard(form["r"].rsplit("/", 1)[1])
        return 200, "OK"

    def web(self, query, body, headers):
        if query.get("a") == "login" and not body:
            return 200, '<form><input type="hidden" name="_csrf" value="csrf&amp;1" /></form>', {"Set-Cookie": "FreshRSS=anon; path=/; HttpOnly"}
        if query.get("a") == "nonce":
            return (404, "none") if self.plain else (200, {"salt1": "$2a$04$abcdefghijklmnopqrstuu", "nonce": "n0nce"})
        if query.get("a") == "login":
            form = dict(parse_qsl(body.decode()))
            proof = form.get("passwordPlain") == "fr-secret-pw" if self.plain else form.get("challenge", "").startswith("$2a$04$")
            if form.get("_csrf") != "csrf&1" or form["username"] != "anna" or "FreshRSS=anon" not in headers.get("cookie", "") or not proof:
                return 403, "no"
            return 302, "", {"Location": "./", "Set-Cookie": f"FreshRSS={self.session}; path=/"}
        if f"FreshRSS={self.session}" not in headers.get("cookie", ""):
            return 302, "", {"Location": "./?c=auth&a=login"}
        found = [n for n in self.tags if query["search"].lower() in f"статья {n}"][int(query["offset"]):][:int(query["nb"])]
        rows = "".join(f'<item><title>x</title><guid isPermaLink="false">{n}</guid></item>' for n in found)
        return 200, f'<?xml version="1.0"?><rss version="2.0"><channel><title>F</title>{rows}</channel></rss>'

    def edits(self):
        return [{k: v.rsplit("/", 1)[1] for k, v in parse_qsl(body.decode()) if k != "T"} for key, _, body in self.site.log if key.endswith("edit-tag")]


FR_SECRETS = ["fr-secret-pw", "fr-token-1", "fr-token-2", "sess-1", "sess-2", "edit-token"]


def test_freshrss_articles(data):
    rss = Rss()
    with drive(data, "freshrss", rss.site, FR_SECRETS) as p:
        needs_settings(p, "index", "FreshRSS")
        session, view = p.open("index", preferences={**FRESHRSS, "apiPassword": "wrong-pw"})
        assert "Did Not Accept the Sign-In" in everything(view) and "Settings, Profile" in everything(view)
        session, view = p.open("index", preferences={**FRESHRSS, "debugLogging": True})
        assert view["title"] == "Articles, 59 unread" and len(items(view)) == 50, view["title"]
        rss.token = "fr-token-2"  # The old token stops working; nobody should notice.
        view = more(p, session)
        assert len(items(view)) == 60
        first = press(p, session, view, "Read Article", "Статья 2")
        text = first["root"]["props"]["markdown"]
        assert "Привет **мир**" in text and "[link](https://e.example/x)" in text and "alert" not in text
        assert rss.edits() == [{"i": f"{2:016x}", "a": "read"}]
        first = press(p, session, first, "Star")
        press(p, session, first, "Copy URL")
        assert "https://news.example/2" in last(p, "host.clipboard.write")
        press(p, session, first, "Open in Browser")
        assert "https://news.example/2" in last(p, "host.shell.open")
        asked = len(rss.site.log)
        view = back(p, session, first)
        assert len(rss.site.log) == asked and "Mark as Unread" in offers(view, "Статья 2") and "Remove Star" in offers(view, "Статья 2")
        view = press(p, session, view, "Mark as Unread", "Статья 2")
        assert rss.edits()[-1] == {"i": f"{2:016x}", "r": "read"} and "Mark as Read" in offers(view, "Статья 2")
        view = choose(p, session, view, "starred:::all_time")
        assert titles(view) == ["Статья 1", "Статья 2"] and view["title"] == "Articles"
        view = choose(p, session, view, "all:::week")
        assert "ot" in rss.site.queries("GET rss.example/f/api/greader.php/reader/api/0/stream/contents/user/-/state/com.google/reading-list")[-1]
        rss.site.down = (503, "x")
        view = press(p, session, view, "Refresh")
        assert "Is Having Problems" in everything(view)
        rss.site.down = None
        recovers(p, rss.site, "index", FRESHRSS, "Статья 1", "fr-secret-pw")


def test_freshrss_search(data):
    rss = Rss()
    with drive(data, "freshrss", rss.site, FR_SECRETS) as p:
        session, view = p.open("index", preferences=FRESHRSS)
        view = p.search(session, "Статья 5")
        assert titles(view) == ["Статья 5"] + [f"Статья {n}" for n in range(50, 60)], titles(view)
        rss.session = "sess-2"  # The website session ends; the extension signs in again.
        view = p.search(session, "статья")
        assert len(items(view)) == 50 and view["root"]["props"]["pagination"]["hasMore"]
        view = more(p, session)
        assert len(items(view)) == 60
        view = choose(p, session, view, "starred:::all_time")
        assert titles(view) == ["Статья 1"]
        view = p.search(session, "ничего 📰")
        assert items(view, "List.EmptyView")[0]["title"] == "Nothing Found"


def test_freshrss_search_on_the_newest_server(data):
    rss = Rss()
    rss.plain = True
    with drive(data, "freshrss", rss.site, FR_SECRETS) as p:
        session, view = p.open("index", preferences=FRESHRSS)
        assert titles(p.search(session, "Статья 60")) == ["Статья 60"]


def test_freshrss_search_needs_the_same_password(data):
    rss = Rss()
    web = rss.web
    for method in ("GET", "POST"):
        rss.site.table[f"{method} rss.example/f/i/"] = lambda q, b, h: (403, "no") if b else web(q, b, h)
    with drive(data, "freshrss", rss.site, FR_SECRETS) as p:
        session, view = p.open("index", preferences=FRESHRSS)
        view = p.search(session, "x")
        assert "same as your normal password" in everything(view)
        assert len(items(p.search(session, ""))) == 50


def test_freshrss_today_starred_feeds_random(data):
    rss = Rss()
    with drive(data, "freshrss", rss.site, FR_SECRETS) as p:
        base = "GET rss.example/f/api/greader.php/reader/api/0/stream/contents"
        session, view = p.open("today", preferences=FRESHRSS)
        query = rss.site.queries(f"{base}/user/-/state/com.google/reading-list")[-1]
        assert view["title"] == "Today" and "ot" in query and "xt" in query
        assert [o["props"]["value"] for o in view["root"]["props"]["searchBarAccessory"]["children"]] == ["unread:::today", "starred:::today", "all:::today"]

        session, view = p.open("starred", preferences=FRESHRSS)
        assert titles(view) == ["Статья 1"]
        view = press(p, session, view, "Remove Star", "Статья 1")
        assert rss.edits()[-1] == {"i": f"{1:016x}", "r": "starred"}

        session, view = p.open("feeds", preferences=FRESHRSS)
        assert titles(view) == ["Новости", "Alpha", "Бета & Co"] and "4 unread" in everything(view) and "3 unread" in everything(view)
        press(p, session, view, "Open Website", "Бета & Co")
        assert "https://news.example/a" in last(p, "host.shell.open")
        feed = press(p, session, view, "Browse Articles", "Бета & Co")
        assert feed["title"] == "Бета & Co, 3 unread" and len(items(feed)) == 50
        view = back(p, session, feed)
        group = press(p, session, view, "Browse Group", "Новости")
        assert group["title"] == "Новости, 4 unread" and rss.site.queries(f"{base}/user/-/label/Новости")
        recovers(p, rss.site, "feeds", FRESHRSS, "Бета", "fr-secret-pw")

        for n in rss.tags:
            rss.tags[n] = {"read"} if n > 2 else set()
        session, view = p.open("random", preferences=FRESHRSS)
        title = view["title"]
        assert title in ("Статья 1", "Статья 2") and "Try Another" in [a["title"] for a in view["actions"]]
        view = press(p, session, view, "Mark as Unread")
        # A refresh keeps the article, and does not mark it as read against the user's wish.
        view = press(p, session, view, "Refresh")
        assert view["title"] == title and "Mark as Read" in [a["title"] for a in view["actions"]]
        view = press(p, session, view, "Mark as Read and Try Another")
        assert view["title"] in ("Статья 1", "Статья 2") and view["title"] != title
        view = press(p, session, view, "Try Another")
        assert items(view, "List.EmptyView")[0]["title"] == "No Unread Articles"


# --- no network -----------------------------------------------------------------------------

def test_a_server_that_is_away(data):
    host = {"host.settings.open": True}
    with Port(BINS, LANE, "jellyfin", data, host, "http://127.0.0.1:9") as p:
        session, view = p.open("scheduled-tasks", preferences=JELLYFIN)
        assert items(view, "List.EmptyView")[0]["title"] == "Could Not Reach Jellyfin", view
        assert "jf-secret-key" not in json.dumps(view)


if __name__ == "__main__":
    run(globals())
