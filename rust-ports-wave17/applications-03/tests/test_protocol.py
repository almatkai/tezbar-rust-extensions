"""Protocol tests for the applications-03 lane. Run through tools/verify.py.

Every request goes to a local server and every link, file, copy and question to this file, so nothing
here can reach an account, an installed program, a browser or the clipboard.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import functools
import json
from pathlib import Path
import re
import sys
import time
import traceback
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(LANE.parent / "tools"), str(LANE / "tests")]
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402
import tl  # noqa: E402

BINS = sys.argv[1]
TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD path". An answer is JSON data, a finished (status, body), or a
    function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key, query = f"{method} {host}{unquote(path)}", parse_qsl(query, keep_blank_values=True)
        headers = {name.lower(): value for name, value in headers.items()}
        sent = json.loads(body) if body else None
        self.calls.append((key, query, sent, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(dict(query), sent, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]

    def bodies(self, part):
        return [call[2] for call in self.sent(part)]


@contextmanager
def drive(data, slug, site, secrets=(), effects=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a readable file."""
    say = {"response": 1}
    host = {"host.shell.open": True, "host.shell.reveal": True, "host.clipboard.write": True, "host.settings.open": True,
            "host.dialog.confirm": lambda _: dict(say), **(effects or {})}
    with web(site) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
        port.say, replies, inner, current = say, [], port.request, {}

        def request(method, **params):
            session, pressed = params.get("sessionId"), (params.get("payload") or {}).get("actionId")
            # The extension ignores buttons of a view that was replaced, so a test must not press them.
            assert not pressed or f'"{pressed}"' in current[session], "this view was already replaced"
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and reply.get("root"):
                current[session] = json.dumps(reply)
            return reply
        port.request = request
        # The view a session shows now.
        port.now = lambda session: json.loads(current[session])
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


def offers(view, title, row=None):
    ids = item(view, row)["actionIds"] if row else [a["id"] for a in view["actions"]]
    return any(a["title"] == title and a["id"] in ids for a in view["actions"])


def told(reply):
    """The whole notice. The kit puts title and message into one line."""
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def notice(reply):
    return told(reply).split(": ")[0]


def extras(row):
    return [extra["text"] if "text" in extra else extra["tag"]["value"] for extra in row.get("accessories") or []]


def facts(view, row=None):
    """Metadata of a Detail, or of the side panel of the row called `row`: labels, links and tags."""
    found, root = {}, view["root"]
    if row:
        root = next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == row)
    for node in nodes(root):
        if node["type"].endswith(("Metadata.Label", "Metadata.Link")):
            found[node["props"]["title"]] = node["props"].get("target") or node["props"]["text"]
        elif node["type"].endswith("Metadata.TagList"):
            found[node["props"]["title"]] = [tag["props"]["text"] for tag in node["children"]]
    return found


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"] == "List.Section"}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    kind = "Grid.EmptyView" if root["type"] == "Grid" else "List.EmptyView"
    return " ".join(f"{e['title']} {e['description']}" for e in items(view, kind))


def fields(view):
    """Form fields by the first part of their id."""
    assert view["root"]["type"] == "Form", (view["root"]["type"], says(view) if view["root"]["type"] in ("List", "Detail") else "")
    return {re.sub(r"-\d+(-\w*)?$", "", n["props"]["id"]): n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def choices(view, name):
    wanted = fields(view)[name]["id"]
    node = next(n for n in nodes(view["root"]) if n["props"].get("id") == wanted)
    return [child["props"]["title"] for child in node["children"]]


def fill(port, session, view, title, **values):
    """Submits a form the way the app does: every field with its default, and the values given."""
    known = fields(view)
    assert not set(values) - set(known), (set(values) - set(known), set(known))
    sent = {props["id"]: values.get(name, props.get("defaultValue", props.get("value"))) for name, props in known.items()}
    return port.act(session, action(view, title), **sent)


def choose(port, session, view, value, field=None):
    """Changes the dropdown next to the search field, or a form field that acts at once."""
    if field:
        return port.act(session, fields(view)[field]["actionId"], value=value)
    return port.act(session, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def asked(port):
    return [params for method, params in port.calls if method == "host.dialog.confirm"]


def opened(port):
    return [params["target"] if "target" in params else params["url"] for method, params in port.calls if method == "host.shell.open"]


def copied(port):
    params = [params for method, params in port.calls if method == "host.clipboard.write"][-1]
    return params["text"] if "text" in params else json.dumps(params, ensure_ascii=False)


def trays(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def pump(port, count):
    """Serves host calls of background work until the menu was drawn `count` times."""
    while len(trays(port)) < count:
        frame = port._frame(20)
        assert frame["type"] == "request", frame
        port._serve(frame)


def ago(**time):
    return (datetime.now(timezone.utc) - timedelta(**time)).isoformat().replace("+00:00", "Z")


# --- Bluesky ----------------------------------------------------------------------------------

SKY = {"accountId": "@me.example", "password": "abcd-efgh-ijkl-mnop"}
SKY_SECRETS = ("abcd-efgh-ijkl-mnop", "access-1", "access-2", "refresh-1")
ANNA = {"did": "did:plc:anna", "handle": "anna.example", "displayName": "Анна 🎉", "avatar": "https://cdn.example/a.jpg", "viewer": {}}
BOB = {"did": "did:plc:bob", "handle": "bob.example", "viewer": {"following": "at://did:plc:me/app.bsky.graph.follow/f1", "muted": True}}


def post(key, words, who=ANNA, **extra):
    record = {"text": words, "createdAt": ago(hours=2), **extra.pop("record", {})}
    return {"uri": f"at://{who['did']}/app.bsky.feed.post/{key}", "cid": f"cid-{key}", "author": who, "record": record,
            "likeCount": 4, "repostCount": 1, "replyCount": 0, "viewer": {}, **extra}


def sky(**methods):
    """A server where `access-1` works. Methods are given by the last part of their name."""
    host = "bsky.social/xrpc/"
    session = {"did": "did:plc:me", "handle": "me.example", "accessJwt": "access-1", "refreshJwt": "refresh-1"}
    names = {
        "getTimeline": "GET app.bsky.feed.", "getAuthorFeed": "GET app.bsky.feed.", "searchPosts": "GET app.bsky.feed.", "getPosts": "GET app.bsky.feed.",
        "getPostThread": "GET app.bsky.feed.", "searchActors": "GET app.bsky.actor.", "getProfile": "GET app.bsky.actor.", "getMutes": "GET app.bsky.graph.",
        "getBlocks": "GET app.bsky.graph.", "muteActor": "POST app.bsky.graph.", "unmuteActor": "POST app.bsky.graph.", "resolveHandle": "GET com.atproto.identity.",
        "listNotifications": "GET app.bsky.notification.", "getUnreadCount": "GET app.bsky.notification.", "updateSeen": "POST app.bsky.notification.",
        "createRecord": "POST com.atproto.repo.", "deleteRecord": "POST com.atproto.repo.", "listRecords": "GET com.atproto.repo.",
        "createSession": "POST com.atproto.server.", "refreshSession": "POST com.atproto.server.",
    }
    methods.setdefault("createSession", session)
    table = {}
    for name, answer in methods.items():
        verb, group = names[name].split(" ")

        def check(query, body, headers, answer=answer, name=name):
            if name not in ("createSession", "refreshSession") and headers.get("authorization") not in ("Bearer access-1", "Bearer access-2"):
                return 401, {"error": "AuthMissing"}
            return answer(query, body, headers) if callable(answer) else answer
        table[f"{verb} {host}{group}{name}"] = check
    return Site(table)


def test_bluesky_needs_settings_for_every_command(data):
    site = sky()
    with drive(data, "bluesky", site) as port:
        for command in ("home", "timeline", "search", "new-post", "notifications", "recent-posts"):
            session, view = port.open(command)
            assert "Account Needed" in says(view), command
            press(port, session, view, "Open Settings")
            assert port.calls[-1][0] == "host.settings.open"
        session, view = port.open("timeline", preferences={**SKY, "password": "my real password"})
        assert "App Password Needed" in says(view) and "real" not in json.dumps(view)
        press(port, session, view, "Create App Password")
        assert opened(port) == ["https://bsky.app/settings/app-passwords"]
        port.open("menu-bar-notifications", error="Account Needed")
    assert not site.calls


def test_bluesky_timeline_reads_and_reacts(data):
    feed = {"feed": [{"post": post("1", "Привет, мир!\nВторая строка")}, {"post": post("1", "again")}, {"post": post("2", "", BOB)}, {"broken": 1}], "cursor": "c2"}
    made = {"uri": "at://did:plc:me/app.bsky.feed.like/k1", "cid": "x"}
    site = sky(getTimeline=lambda q, b, h: feed if "cursor" not in q else {"feed": []}, createRecord=made, deleteRecord={})
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("timeline", preferences=SKY)
        assert titles(view) == ["Привет, мир! Вторая строка", "Post without text"]
        first = titles(view)[0]
        assert item(view, first)["subtitle"] == "Анна 🎉" and "♡ 4" in extras(item(view, first)) and "2h" in extras(item(view, first))
        # Liking needs no question and is sent once.
        view = press(port, session, view, "Like", first)
        assert notice(view) == "Liked" and "♥ 5" in extras(item(view, first)) and not asked(port)
        [like] = site.bodies("createRecord")
        assert (like["collection"], like["repo"], like["record"]["subject"]) == ("app.bsky.feed.like", "did:plc:me", {"uri": feed["feed"][0]["post"]["uri"], "cid": "cid-1"})
        view = press(port, session, view, "Unlike", first)
        assert site.bodies("deleteRecord") == [{"repo": "did:plc:me", "collection": "app.bsky.feed.like", "rkey": "k1"}]
        # A repost is public: it asks first.
        port.say["response"] = 0
        press(port, session, view, "Repost", first)
        assert len(asked(port)) == 1 and len(site.sent("createRecord")) == 1
        port.say["response"] = 1
        view = press(port, session, view, "Repost", first)
        assert notice(view) == "Reposted" and len(site.sent("createRecord")) == 2
        view = press(port, session, view, "Show Details", first)
        assert facts(view, first)["Author"].endswith("@anna.example")
        press(port, session, view, "Copy Link", first)
        assert copied(port) == "https://bsky.app/profile/did:plc:anna/post/1"
        view = press(port, session, view, "Next Page", first)
        assert "No Posts" in says(view)
        view = press(port, session, view, "First Page")
        assert len(titles(view)) == 2
    assert len(site.sent("createSession")) == 1
    # The saved sign-in is used again after a restart.
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        port.open("timeline", preferences=SKY)
    assert len(site.sent("createSession")) == 1


def test_bluesky_renews_its_session(data):
    state = {"good": "access-1", "refresh": (200, {"did": "did:plc:me", "handle": "me.example", "accessJwt": "access-2", "refreshJwt": "refresh-1"})}

    def timeline(query, body, headers):
        return {"feed": []} if headers["authorization"] == f"Bearer {state['good']}" else (400, {"error": "ExpiredToken"})
    site = sky(getTimeline=timeline, refreshSession=lambda q, b, h: state["refresh"])
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("timeline", preferences=SKY)
        state["good"] = "access-2"
        view = press(port, session, view, "Refresh")
        assert "No Posts" in says(view)
        assert [call[3]["authorization"] for call in site.sent("refreshSession")] == ["Bearer refresh-1"]
        # A refused renewal leads to a new sign-in.
        state["good"], state["refresh"] = "access-1", (400, {"error": "ExpiredToken"})
        view = press(port, session, view, "Refresh")
        assert "No Posts" in says(view) and len(site.sent("createSession")) == 2
    site = sky(createSession=(401, {"error": "AuthenticationRequired"}))
    with drive(data / "other", "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("timeline", preferences=SKY)
        assert "Sign-In Failed" in says(view) and offers(view, "Open Settings")


def broken(port, site, command, **options):
    """Opens a command while the service fails in several ways, then again when it works."""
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


def test_bluesky_recovers_from_failures(data):
    site = sky(getTimeline={"feed": [{"post": post("1", "Back")}]}, searchActors={"actors": [ANNA]})
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        _, view = broken(port, site, "timeline", preferences=SKY)
        assert titles(view) == ["Back"]
        session, view = broken(port, site, "search", preferences=SKY, arguments={"searchTerm": "анна"})
        assert titles(view) == ["Анна 🎉"]
        site.down = (503, "")
        view = port.search(session, "боб")
        assert view["root"]["type"] == "List" and view["root"]["props"]["__hasServerSearch"], "the search field must stay"


def test_bluesky_publishes_once_and_only_after_a_yes(data):
    site = sky(createRecord={"uri": "at://did:plc:me/app.bsky.feed.post/n", "cid": "x"}, resolveHandle=lambda q, b, h: {"did": "did:plc:anna"} if q["handle"] == "anna.example" else (400, {"error": "x"}))
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("new-post", preferences=SKY)
        view = fill(port, session, view, "Publish", text="  ")
        assert "error" in fields(view)["text"]
        view = fill(port, session, view, "Publish", text="я" * 301)
        assert "301" in fields(view)["text"]["error"] and fields(view)["text"]["defaultValue"] == "я" * 301
        words = "Привет @anna.example и @no.example: https://a.example/x #мир"
        port.say["response"] = 0
        fill(port, session, view, "Publish", text=words)
        assert not site.sent("createRecord") and words in asked(port)[-1]["message"]
        port.say["response"] = 1
        old = fields(view)["text"]["id"]
        view = fill(port, session, view, "Publish", text=words)
        assert notice(view) == "Published" and fields(view)["text"]["id"] != old and fields(view)["text"]["defaultValue"] == ""
        [sent] = site.bodies("createRecord")
        assert (sent["collection"], sent["record"]["text"]) == ("app.bsky.feed.post", words)
        raw, found = words.encode(), {}
        for facet in sent["record"]["facets"]:
            found[raw[facet["index"]["byteStart"]:facet["index"]["byteEnd"]].decode()] = facet["features"][0]["$type"].split("#")[1]
        assert found == {"@anna.example": "mention", "https://a.example/x": "link", "#мир": "tag"}


def test_bluesky_conversation_reply_and_quote(data):
    root = {"uri": "at://did:plc:bob/app.bsky.feed.post/r", "cid": "cid-r"}
    main = post("1", "Main", record={"reply": {"root": root, "parent": root}})
    thread = {"thread": {"post": main, "parent": {"post": post("r", "Start", BOB)}, "replies": [{"post": post("3", "Answer", BOB)}, {"notFound": True}]}}
    site = sky(getTimeline={"feed": [{"post": main}]}, getPostThread=thread, createRecord={"uri": "at://did:plc:me/app.bsky.feed.post/n", "cid": "x"})
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("home", preferences=SKY)
        assert "Timeline" in titles(view) and "Blocked Accounts" in titles(view)
        view = press(port, session, view, "Open", "Timeline")
        view = press(port, session, view, "Open Conversation", "Main")
        assert sections(view) == {"Post": ["Main"], "Earlier": ["Start"], "Replies": ["Answer"]}
        form = press(port, session, view, "Reply", "Main")
        view = fill(port, session, form, "Publish", text="Да")
        assert notice(view) == "Published" and sections(view)["Post"] == ["Main"]
        reply = site.bodies("createRecord")[-1]["record"]["reply"]
        assert reply == {"root": root, "parent": {"uri": main["uri"], "cid": "cid-1"}}
        form = press(port, session, view, "Quote", "Main")
        fill(port, session, form, "Publish", text="Look")
        assert site.bodies("createRecord")[-1]["record"]["embed"]["record"] == {"uri": main["uri"], "cid": "cid-1"}
        assert len(site.sent("createRecord")) == 2


def test_bluesky_search_people_and_posts(data):
    site = sky(searchActors=lambda q, b, h: {"actors": [ANNA, BOB]} if q["q"] == "а" else {"actors": []}, searchPosts={"posts": [post("5", "Found")]},
               getProfile={**ANNA, "followersCount": 1234, "description": "О *себе*"})
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("search", preferences=SKY)
        assert "Type a name" in says(view) and not site.sent("searchActors")
        view = port.search(session, "а")
        assert titles(view) == ["Анна 🎉", "bob.example"] and extras(item(view, "bob.example")) == ["Muted", "Following"]
        view = press(port, session, view, "Show as Grid", "Анна 🎉")
        assert titles(view, "Grid.Item") == ["Анна 🎉", "bob.example"]
        view = press(port, session, view, "Open Profile", "Анна 🎉", "Grid.Item")
        assert facts(view)["Followers"] == "1,234" and "*себе*" in says(view)
        view = back(port, session, view)
        view = press(port, session, view, "Show as List", "Анна 🎉", "Grid.Item")
        view = choose(port, session, view, "posts")
        assert titles(view) == ["Found"]
        view = choose(port, session, view, "search")
        assert "No account matches" in says(port.search(session, "zzz"))


def test_bluesky_follow_mute_and_block(data):
    site = sky(searchActors={"actors": [ANNA, BOB]}, createRecord={"uri": "at://did:plc:me/app.bsky.graph.block/b1", "cid": "x"}, deleteRecord={}, unmuteActor={}, muteActor={})
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("search", preferences=SKY, arguments={"searchTerm": "a"})
        view = press(port, session, view, "Unfollow bob.example", "bob.example")
        assert site.bodies("deleteRecord")[-1]["rkey"] == "f1"
        view = press(port, session, view, "Unmute bob.example", "bob.example")
        assert site.bodies("unmuteActor") == [{"actor": "did:plc:bob"}] and not asked(port)
        port.say["response"] = 0
        press(port, session, view, "Block Анна 🎉", "Анна 🎉")
        assert not site.sent("createRecord") and "public" in asked(port)[-1]["message"]
        port.say["response"] = 1
        view = press(port, session, view, "Block Анна 🎉", "Анна 🎉")
        assert "Blocked" in extras(item(view, "Анна 🎉")) and len(site.sent("createRecord")) == 1
        view = press(port, session, view, "Unblock Анна 🎉", "Анна 🎉")
        assert site.bodies("deleteRecord")[-1] == {"repo": "did:plc:me", "collection": "app.bsky.graph.block", "rkey": "b1"}


def notification(reason, read, key="1"):
    return {"uri": f"at://did:plc:anna/app.bsky.feed.{reason}/{key}", "reason": reason, "reasonSubject": "at://did:plc:me/app.bsky.feed.post/9", "author": ANNA,
            "record": {}, "isRead": read, "indexedAt": ago(minutes=5)}


def test_bluesky_notifications(data):
    me = {"did": "did:plc:me", "handle": "me.example"}
    found = {"notifications": [notification("like", False), notification("repost", True, "2")]}
    site = sky(listNotifications=found, getPosts={"posts": [post("9", "My post", me)]}, updateSeen={}, getPostThread={"thread": {"post": post("9", "My post", me)}})
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("notifications", preferences=SKY)
        assert sections(view) == {"New": ["Анна 🎉 liked your post"], "Earlier": ["Анна 🎉 reposted your post"]}
        assert items(view)[0]["subtitle"] == "My post"
        view = press(port, session, view, "Mark All as Read")
        assert notice(view) == "Marked as Read" and len(site.sent("updateSeen")) == 1
        view = press(port, session, view, "Open Conversation", "Анна 🎉 liked your post")
        assert sections(view)["Post"] == ["My post"]


def test_bluesky_recent_posts_and_likes(data):
    liked = {"records": [{"value": {"subject": {"uri": "at://did:plc:bob/app.bsky.feed.post/7"}}}, {"value": {}}]}
    site = sky(getAuthorFeed={"feed": [{"post": post("1", "Mine")}]}, listRecords=liked, getPosts={"posts": [post("7", "Liked", BOB)]})
    with drive(data, "bluesky", site, SKY_SECRETS) as port:
        session, view = port.open("recent-posts", preferences=SKY)
        assert titles(view) == ["Mine"] and dict(site.sent("getAuthorFeed")[-1][1])["actor"] == "did:plc:me"
        port.open("recent-posts", preferences=SKY, arguments={"handle": "@Anna.example"})
        assert dict(site.sent("getAuthorFeed")[-1][1])["actor"] == "anna.example"
        view = press(port, session, view, "Posts Liked by Анна 🎉", "Mine")
        assert titles(view) == ["Liked"]


def test_bluesky_menu_bar(data):
    site = sky(getUnreadCount={"count": 2}, listNotifications={"notifications": [notification("like", False), notification("follow", True)]})
    with drive(data, "bluesky", site, SKY_SECRETS, TRAY) as port:
        port.open("menu-bar-notifications", preferences=SKY)
        pump(port, 1)
        while "2" not in trays(port)[-1]["title"]:
            pump(port, len(trays(port)) + 1)
        menu = trays(port)[-1]
        shown = [entry.get("title") for entry in menu["items"]]
        assert "2 new notifications" in shown and "Анна 🎉 liked your post" in shown and not any("followed" in (s or "") for s in shown)
        assert {"home", "timeline", "new-post"} <= {entry.get("commandName") for entry in menu["items"]}
        entry = next(e for e in menu["items"] if e.get("title") == "Анна 🎉 liked your post")
        port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])
        assert opened(port) == ["https://bsky.app/profile/did:plc:me/post/9"]


# --- Anytype ----------------------------------------------------------------------------------

HOST = "127.0.0.1/v1/"
KEY = {"apiKey": "typed-key"}
PAGE_TYPE = {"id": "tp", "key": "page", "name": "Page", "plural_name": "Pages", "layout": "basic", "icon": {"format": "icon", "name": "document", "color": "blue"}, "properties": [
    {"id": "p-due", "key": "due", "name": "Due", "format": "date"}, {"id": "p-stage", "key": "stage", "name": "Stage", "format": "select"},
    {"id": "p-links", "key": "related", "name": "Related", "format": "objects"}, {"id": "p-n", "key": "count", "name": "Count", "format": "number"},
    {"id": "p-made", "key": "created_date", "name": "Created", "format": "date"}, {"id": "p-f", "key": "scan", "name": "Scan", "format": "files"}]}
TASK_TYPE = {"id": "tt", "key": "task", "name": "Task", "layout": "action", "properties": []}
SET_TYPE = {"id": "ts", "key": "collection", "name": "Collection", "layout": "collection", "properties": []}
MARK_TYPE = {"id": "tb", "key": "bookmark", "name": "Bookmark", "layout": "bookmark", "properties": []}
RED = {"id": "tag-red", "key": "red", "name": "Важно", "color": "red"}
LIME = {"id": "tag-lime", "key": "lime", "name": "Later", "color": "lime"}


def thing(key, name, kind=PAGE_TYPE, **extra):
    values = [{"key": "last_modified_date", "format": "date", "date": "2026-05-06T10:00:00Z"}, {"id": "p-tag", "key": "tag", "name": "Tag", "format": "multi_select", "multi_select": [RED]}]
    return {"object": "object", "id": key, "name": name, "layout": kind["layout"], "space_id": "s1", "snippet": "Начало", "icon": {"format": "emoji", "emoji": "🎉"},
            "type": kind, "properties": values + extra.pop("properties", []), **extra}


def pages(*rows, more=False):
    return {"data": list(rows), "pagination": {"total": len(rows), "offset": 0, "limit": 100, "has_more": more}}


def anytype(key="typed-key", **extra):
    """An Anytype app with one channel. `extra` adds or replaces answers; `/` is written as `__`."""
    spaces = [{"object": "anytype.space", "id": "s1", "name": "Дом", "description": "Notes", "icon": None}, {"object": "anytype.chatspace", "id": "s2", "name": "Chat", "icon": None}]
    table = {
        "GET spaces": pages(*spaces), "GET spaces/s1/members": pages({"id": "m1", "name": "Аня", "role": "owner", "status": "active"}, {"id": "m2", "name": "New", "role": "viewer", "status": "joining"}),
        "GET spaces/s1/types": pages(PAGE_TYPE, TASK_TYPE, SET_TYPE, MARK_TYPE), "GET spaces/s2/types": pages(),
        "GET spaces/s1/properties": pages(*PAGE_TYPE["properties"], {"id": "p-tag", "key": "tag", "name": "Tag", "format": "multi_select"}),
        "GET spaces/s1/properties/p-stage/tags": pages({"id": "st1", "name": "Open", "color": "blue"}), "GET spaces/s1/properties/p-tag/tags": pages(RED, LIME),
        "GET spaces/s1/types/tp/templates": pages(thing("tpl", "Letter")), "GET spaces/s1/types/tb/templates": pages(), "GET spaces/s1/types/tt/templates": pages(),
        **{name.replace("__", "/"): answer for name, answer in extra.items()},
    }

    def guard(answer):
        def check(query, body, headers):
            assert headers.get("anytype-version") == "2025-11-08"
            if headers.get("authorization") != f"Bearer {key}":
                return 401, {"message": "bad key"}
            return answer(query, body, headers) if callable(answer) else answer
        return check
    full = {f"{name.split(' ')[0]} {HOST}{name.split(' ')[1]}": answer if "auth/" in name else guard(answer) for name, answer in table.items()}
    return Site(full)


def answers(**by_type):
    """Search results that depend on the types asked for."""
    def search(query, body, headers):
        return by_type.get("_".join(body["types"]) or "all", pages())
    return search


def test_anytype_pairs_once_and_keeps_the_key_private(data):
    def exchange(query, body, headers):
        return {"api_key": "made-key"} if body == {"challenge_id": "c1", "code": "1234"} else (401, {"message": "wrong"})
    site = anytype("made-key", **{"POST auth/challenges": {"challenge_id": "c1"}, "POST auth/api_keys": exchange})
    with drive(data, "anytype", site, ("made-key",)) as port:
        for command in ("create-object", "browse-spaces", "search-anytype", "add-to-list", "create-type"):
            session, view = port.open(command)
            assert "Pair with Anytype" in says(view), command
        assert not site.calls
        view = press(port, session, view, "Get Anytype")
        assert opened(port) == ["https://download.anytype.io/"]
        session, view = port.open("browse-spaces")
        press(port, session, view, "Open Anytype")
        view = press(port, session, view, "Start Pairing")
        view = fill(port, session, view, "Pair", code="12a4")
        assert "four digits" in fields(view)["code"]["error"] and not site.sent("api_keys")
        view = fill(port, session, view, "Pair", code="9999")
        assert "did not accept" in fields(view)["code"]["error"]
        view = fill(port, session, view, "Pair", code="12 34")
        assert titles(view) == ["Дом", "Chat"]
    with drive(data, "anytype", site, ("made-key",)) as port:
        session, view = port.open("browse-spaces")
        assert titles(view) == ["Дом", "Chat"]
        # The user removed the key in Anytype.
        site.down = (401, {"message": "gone"})
        view = press(port, session, view, "Refresh")
        assert "Pair with Anytype" in says(view)
        site.down = None
        calls = len(site.calls)
        port.open("browse-spaces")
        assert len(site.calls) == calls, "a refused key is forgotten"


def test_anytype_key_from_the_settings(data):
    site = anytype("other")
    with drive(data, "anytype", site, ("typed-key",)) as port:
        session, view = port.open("browse-spaces", preferences=KEY)
        assert "Key Refused" in says(view)
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        _, view = port.open("browse-spaces", preferences={"apiUrl": "мир"})
        assert "Check the API URL" in says(view)


def test_anytype_channels(data):
    site = anytype(**{"POST spaces": {"space": {"id": "s3"}}, "PATCH spaces/s1": {"space": {"id": "s1"}}, "GET spaces/s1": {"space": {"object": "anytype.space", "id": "s1", "name": "Дом"}}})
    with drive(data, "anytype", site) as port:
        session, view = port.open("browse-spaces", preferences=KEY)
        assert extras(item(view, "Дом")) == ["2 members"] and item(view, "Дом")["subtitle"] == "Notes"
        assert titles(choose(port, session, view, "chat")) == ["Chat"]
        view = choose(port, session, port.now(session), "all")
        view = press(port, session, view, "Pin", "Chat")
        view = press(port, session, view, "Pin", "Дом")
        assert sections(view) == {"Pinned": ["Chat", "Дом"]}
        view = press(port, session, view, "Move Up", "Дом")
        assert sections(view) == {"Pinned": ["Дом", "Chat"]}
        view = press(port, session, view, "Unpin", "Chat")
        assert sections(view) == {"Pinned": ["Дом"], "Channels": ["Chat"]}
        press(port, session, view, "Open in Anytype", "Дом")
        assert opened(port)[-1] == "anytype://main/object/_blank_/spaceId/s1"
        form = press(port, session, view, "Create Channel", "Дом")
        form = fill(port, session, form, "Create Channel", name=" ")
        assert "error" in fields(form)["name"] and not site.sent("POST")
        view = fill(port, session, form, "Create Channel", name="Работа", description="x")
        assert notice(view) == "Channel Created" and site.bodies("POST") == [{"name": "Работа", "description": "x"}]
        form = press(port, session, view, "Edit Channel", "Дом")
        assert fields(form)["name"]["defaultValue"] == "Дом"
        fill(port, session, form, "Save", name="Дача")
        assert site.bodies("PATCH") == [{"name": "Дача", "description": "Notes"}]


def test_anytype_channel_contents(data):
    def search(query, body, headers):
        if body["query"]:
            return pages(thing("o9", "Found"))
        return pages(thing("o2", "Second")) if query["offset"] == "1" else pages(thing("o1", "Мост"), more=True)
    site = anytype(**{"POST spaces/s1/search": search, "DELETE spaces/s1/types/tt": {}, "POST spaces/s1/properties": {"property": {"id": "x"}}, "POST spaces/s1/properties/p-stage/tags": {"tag": {"id": "x"}},
                      "PATCH spaces/s1/properties/p-due": {"property": {"id": "p-due"}}})
    with drive(data, "anytype", site) as port:
        session, view = port.open("browse-spaces", preferences=KEY)
        view = press(port, session, view, "View Objects", "Дом")
        assert titles(view) == ["Мост"] and extras(item(view, "Мост"))[0] == "Важно" and item(view, "Мост")["subtitle"] == "Page"
        assert site.bodies("s1/search")[0]["sort"] == {"property_key": "last_modified_date", "direction": "desc"}
        view = press(port, session, view, "Next Page", "Мост")
        assert titles(view) == ["Second"]
        view = port.search(session, "что-то")
        assert titles(view) == ["Found"]
        view = port.search(session, "")
        view = choose(port, session, view, "members")
        assert extras(item(view, "New")) == ["Join Request"] and extras(item(view, "Аня")) == ["Owner"]
        view = choose(port, session, view, "types")
        port.say["response"] = 0
        press(port, session, view, "Delete Type", "Task")
        assert not site.sent("DELETE")
        port.say["response"] = 1
        view = press(port, session, view, "Delete Type", "Task")
        assert notice(view) == "Type Deleted" and len(site.sent("DELETE")) == 1
        view = choose(port, session, view, "properties")
        assert not offers(view, "Show Tags", "Due")
        form = press(port, session, view, "Edit Property", "Due")
        view = fill(port, session, form, "Save", name="Срок")
        assert site.bodies("PATCH") == [{"name": "Срок", "key": "due"}]
        form = press(port, session, view, "Create Property", "Due")
        view = fill(port, session, form, "Create Property", name="Цена", format="number")
        assert site.bodies("POST 127.0.0.1/v1/spaces/s1/properties") == [{"name": "Цена", "format": "number"}]
        view = press(port, session, view, "Show Tags", "Stage")
        assert titles(view) == ["Open"]
        form = press(port, session, view, "Create Tag", "Open")
        fill(port, session, form, "Create Tag", name="Done", color="teal")
        assert site.bodies("p-stage/tags")[-2] == {"name": "Done", "color": "teal"}


def test_anytype_object_details(data):
    extra = [{"key": "site", "name": "Site", "format": "url", "url": "https://a.example/x"}, {"key": "related", "name": "Related", "format": "objects", "objects": ["o2", "gone"]},
             {"key": "stage", "name": "Stage", "format": "select", "select": {"id": "st1", "name": "Open", "color": "blue"}}, {"key": "description", "name": "Description", "format": "text", "text": "О мосте"}]
    one = {"object": thing("o1", "Мост", properties=extra, markdown="Текст *курсив*\n\nраз два")}
    site = anytype(**{"POST spaces/s1/search": answers(all=pages(thing("o1", "Мост"))), "GET spaces/s1/objects/o1": one, "GET spaces/s1/objects/o2": {"object": thing("o2", "Second")}, "DELETE spaces/s1/objects/o1": {}})
    with drive(data, "anytype", site) as port:
        session, view = port.open("browse-spaces", preferences={**KEY, "linkDisplay": "link"})
        listed = press(port, session, view, "View Objects", "Дом")
        view = press(port, session, listed, "Show Details", "Мост")
        assert ("format", "md") in site.sent("objects/o1")[0][1]
        shown = facts(view)
        assert (shown["Site"], shown["Related"], shown["Stage"], shown["Tag"]) == ("https://a.example/x", "Second and 1 more", ["Open"], ["Важно"])
        assert (shown["Type"], shown["Words"], shown["Description"]) == ("Page", "4", "О мосте") and "# Мост" in says(view)
        press(port, session, view, "Copy Markdown")
        assert copied(port) == "Текст *курсив*\n\nраз два"
        press(port, session, view, "Open in Anytype")
        assert opened(port)[-1] == "anytype://object?spaceId=s1&objectId=o1"
        linked = press(port, session, view, "Show Linked Objects")
        assert titles(linked) == ["Second"]
        view = back(port, session, linked)
        view = press(port, session, view, "Hide Properties")
        assert not facts(view)
        view = press(port, session, view, "Delete Object")
        assert notice(view) == "Object Deleted" and view["root"]["type"] == "List" and len(site.sent("DELETE")) == 1 and "Мост" in asked(port)[-1]["message"]
        # The other choice for the Return key.
        session, view = port.open("browse-spaces", preferences={**KEY, "primaryAction": "open_object"})
        view = press(port, session, view, "View Objects", "Дом")
        assert item(view, "Мост")["actionIds"][0] == action(view, "Open in Anytype", item(view, "Мост"))


def test_anytype_search_everywhere(data):
    site = anytype(**{"POST search": answers(all=pages(thing("o1", "Мост")), page=pages(thing("o2", "Page")), task=pages(thing("o3", "Task", TASK_TYPE)), collection=pages(thing("o4", "List", SET_TYPE)),
                                             bookmark=pages(thing("o5", "Mark", MARK_TYPE, properties=[{"key": "source", "format": "url", "url": "https://b.example/"}])))})
    with drive(data, "anytype", site) as port:
        session, view = port.open("search-anytype", preferences={**KEY, "sort": "name", "limit": "25"})
        assert titles(view) == ["Мост"] and "Дом" in extras(item(view, "Мост"))
        assert site.bodies("v1/search")[0]["sort"] == {"property_key": "name", "direction": "asc"} and ("limit", "25") in site.sent("v1/search")[0][1]
        for choice, name in [("pages", "Page"), ("tasks", "Task"), ("lists", "List"), ("bookmarks", "Mark")]:
            view = choose(port, session, view, choice)
            assert titles(view) == [name], choice
        press(port, session, view, "Open Bookmark in Browser", "Mark")
        assert opened(port) == ["https://b.example/"]
        port.search(session, "слово 🎉")
        assert site.bodies("v1/search")[-1] == {"query": "слово 🎉", "types": ["bookmark"], "sort": {"property_key": "name", "direction": "asc"}}


def test_anytype_recovers_from_failures(data):
    site = anytype(**{"POST search": answers(all=pages(thing("o1", "Мост")))})
    with drive(data, "anytype", site, ("typed-key",)) as port:
        session, view = broken(port, site, "search-anytype", preferences=KEY)
        assert titles(view) == ["Мост"]
        site.down = (500, "")
        view = port.search(session, "x")
        assert view["root"]["props"]["__hasServerSearch"]
        site.down = (410, "")
        assert "Deleted" in says(press(port, session, view, "Refresh"))
        site.down = None
        broken(port, site, "browse-spaces", preferences=KEY)
    # Nothing listens where the app should be.
    with Port(BINS, LANE, "anytype", data, {"host.shell.open": True}, "http://127.0.0.1:9") as port:
        session, view = port.open("browse-spaces", preferences=KEY)
        assert "Does Not Answer" in says(view)
        press(port, session, view, "Open Anytype")
        assert len(opened(port)) == 1


def test_anytype_creates_objects(data):
    state = {"add": {}}
    site = anytype(**{"POST spaces/s1/search": answers(all=pages(thing("o1", "Мост")), collection=pages(thing("l1", "Books", SET_TYPE))), "POST spaces/s1/objects": {"object": {"id": "new"}},
                      "POST spaces/s1/lists/l1/objects": lambda q, b, h: state["add"]})
    with drive(data, "anytype", site) as port:
        session, view = port.open("create-object", preferences=KEY)
        assert choices(view, "type") == ["Page", "Task", "Collection", "Bookmark"] and choices(view, "stage" if "stage" in fields(view) else "p-stage") == ["None", "Open"]
        assert "p-scan" not in fields(view) and "p-created_date" not in fields(view)
        names = fields(view)
        view = fill(port, session, view, "Create Object", name="", icon="ab", **{"p-count": "много", "p-due": "завтра"})
        assert all("error" in fields(view)[name] for name in ("name", "icon", "p-count", "p-due")) and not site.sent("v1/spaces/s1/objects")
        template = next(name for name in names if name.startswith("template"))
        view = fill(port, session, view, "Create Object", name="Дом 🎉", icon="🎉", body="# Привет", list="l1", **{template: "tpl", "p-count": "2,5", "p-due": "2026-12-31", "p-stage": "st1", "p-related": ["o1"]})
        assert notice(view) == "Object Created and Added to the Collection", (notice(view), told(view))
        [sent] = site.bodies("POST 127.0.0.1/v1/spaces/s1/objects")
        values = {p["key"]: p for p in sent.pop("properties")}
        assert sent == {"name": "Дом 🎉", "icon": {"format": "emoji", "emoji": "🎉"}, "type_key": "page", "template_id": "tpl", "body": "# Привет"}
        assert (values["count"]["number"], values["stage"]["select"], values["related"]["objects"], values["due"]["date"][:10]) == (2.5, "st1", ["o1"], "2026-12-31")
        assert site.bodies("lists/l1/objects") == [{"objects": ["new"]}]
        assert fields(view)["name"]["id"] != names["name"]["id"], "the form is empty again"
        # Another type asks for other things.
        view = choose(port, session, view, "tb", "type")
        assert "source" in fields(view) and "p-count" not in fields(view)
        view = fill(port, session, view, "Create Object", source="nonsense")
        assert "https://" in fields(view)["source"]["error"]
        # The object exists although the second step failed, so the form must not offer it again.
        state["add"], old = (500, ""), fields(view)["source"]["id"]
        view = fill(port, session, view, "Create Object", source="https://c.example", list="l1")
        assert "Not Added" in notice(view) and fields(view)["source"]["id"] != old
        assert site.bodies("POST 127.0.0.1/v1/spaces/s1/objects")[-1]["properties"] == [{"key": "source", "url": "https://c.example/"}]


def test_anytype_edits_only_what_changed(data):
    now = thing("o1", "Мост", markdown="# Старое", properties=[{"key": "count", "name": "Count", "format": "number", "number": 5}, {"key": "related", "name": "Related", "format": "objects", "objects": ["far"]}])
    site = anytype(**{"POST spaces/s1/search": answers(all=pages(thing("o1", "Мост"))), "GET spaces/s1/objects/o1": {"object": now}, "PATCH spaces/s1/objects/o1": {"object": now}})
    with drive(data, "anytype", site) as port:
        session, view = port.open("browse-spaces", preferences=KEY)
        listed = press(port, session, view, "View Objects", "Дом")
        form = press(port, session, listed, "Edit Object", "Мост")
        shown = fields(form)
        assert (shown["name"]["defaultValue"], shown["body"]["defaultValue"], shown["p-count"]["defaultValue"], shown["p-related"]["defaultValue"]) == ("Мост", "# Старое", "5", ["far"])
        view = fill(port, session, form, "Save")
        assert notice(view) == "Nothing to Save" and not site.sent("PATCH")
        form = press(port, session, view, "Edit Object", "Мост")
        view = fill(port, session, form, "Save", body="# Новое", **{"p-count": ""})
        assert notice(view) == "Object Saved" and site.bodies("PATCH") == [{"markdown": "# Новое", "properties": [{"key": "count", "number": None}]}]


def test_anytype_adds_to_a_list_and_removes(data):
    inside = [thing("o2", "Inside")]
    site = anytype(**{"POST spaces/s1/search": answers(all=pages(thing("o1", "Мост"), thing("o2", "Inside"), thing("l1", "Books", SET_TYPE)), collection=pages(thing("l1", "Books", SET_TYPE))),
                      "GET spaces/s1/lists/l1/views": pages({"id": "v1", "name": "All"}, {"id": "v2", "name": "Read"}), "GET spaces/s1/lists/l1/views/v1/objects": lambda q, b, h: pages(*inside),
                      "GET spaces/s1/lists/l1/views/v2/objects": pages(), "POST spaces/s1/lists/l1/objects": lambda q, b, h: inside.append(thing(b["objects"][0], "Мост")) or {}, "DELETE spaces/s1/lists/l1/objects/o2": {}})
    with drive(data, "anytype", site) as port:
        session, view = port.open("add-to-list", preferences=KEY)
        view = press(port, session, view, "Choose Channel", "Дом")
        view = press(port, session, view, "Choose Collection", "Books")
        assert titles(view) == ["Мост"], "neither the list itself nor what it already has"
        view = press(port, session, view, "Add to the Collection", "Мост")
        assert notice(view) == "Added to List" and not titles(view) and site.bodies("lists/l1/objects")[0] == {"objects": ["o1"]}
        # The other way round: from an object to its list.
        session, view = port.open("browse-spaces", preferences=KEY)
        view = press(port, session, view, "View Objects", "Дом")
        chooser = press(port, session, view, "Add to List", "Мост")
        assert titles(chooser) == ["Books"]
        view = press(port, session, chooser, "Add to This List", "Books")
        assert notice(view) == "Added to List" and "Books" in titles(view)
        view = press(port, session, view, "Show List", "Books")
        assert "Inside" in titles(view)
        port.say["response"] = 0
        press(port, session, view, "Remove from List", "Inside")
        assert not site.sent("DELETE")
        port.say["response"] = 1
        view = press(port, session, view, "Remove from List", "Inside")
        assert notice(view) == "Removed from List" and len(site.sent("DELETE")) == 1
        assert "Nothing Found" in says(choose(port, session, view, "v2"))


def test_anytype_types_and_tags(data):
    current = thing("o1", "Мост")
    site = anytype(**{"POST spaces/s1/types": {"type": {"id": "x", "key": "x"}}, "GET spaces/s1/types/tp": {"type": PAGE_TYPE}, "PATCH spaces/s1/types/tp": {"type": PAGE_TYPE}, "GET spaces/s1/objects/o1": {"object": current},
                      "PATCH spaces/s1/objects/o1": {"object": current}, "POST spaces/s1/search": answers(all=pages(current), page=pages(current)), "POST spaces/s1/properties/p-tag/tags": {"tag": {"id": "fresh"}}})
    with drive(data, "anytype", site) as port:
        session, view = port.open("create-type", preferences=KEY)
        assert len(choices(view, "icon")) == 390
        view = fill(port, session, view, "Create Type", name="Книга")
        assert "error" in fields(view)["plural"]
        view = fill(port, session, view, "Create Type", name="Книга", plural="Книги", icon="book", color="red", layout="basic", properties=["due"])
        assert notice(view) == "Type Created"
        assert site.bodies("POST") == [{"name": "Книга", "plural_name": "Книги", "icon": {"format": "icon", "name": "book", "color": "red"}, "layout": "basic", "properties": [{"key": "due", "name": "Due", "format": "date"}]}]
        session, view = port.open("browse-spaces", preferences=KEY)
        view = press(port, session, view, "View Objects", "Дом")
        kinds = choose(port, session, view, "types")
        form = press(port, session, kinds, "Edit Type", "Page")
        assert fields(form)["plural"]["defaultValue"] == "Pages" and "due" in fields(form)["properties"]["defaultValue"]
        kinds = fill(port, session, form, "Save", name="Лист")
        assert site.bodies("PATCH")[-1]["name"] == "Лист" and len(site.bodies("PATCH")[-1]["properties"]) == 6
        view = press(port, session, kinds, "View Objects", "Page")
        assert sections(view) == {"Templates": ["Letter"], "Objects": ["Мост"]}
        tags = press(port, session, view, "Edit Tags", "Мост")
        assert extras(item(tags, "Важно")) == ["Set"]
        tags = press(port, session, tags, "Add Tag", "Later")
        assert site.bodies("PATCH")[-1] == {"properties": [{"key": "tag", "multi_select": ["tag-red", "tag-lime"]}]}
        tags = press(port, session, tags, "Remove Tag", "Важно")
        assert site.bodies("PATCH")[-1] == {"properties": [{"key": "tag", "multi_select": []}]}
        form = press(port, session, tags, "Create Tag", "Later")
        view = fill(port, session, form, "Create Tag", name="Новый")
        assert notice(view) == "Tag Created and Added" and site.bodies("PATCH")[-1]["properties"][0]["multi_select"] == ["tag-red", "fresh"]


# --- Telegram ---------------------------------------------------------------------------------

APP = {"apiId": "12345", "apiHash": "0123456789abcdef0123456789abcdef"}
APP_SECRETS = (APP["apiHash"], base64.b64encode(b"\x02" * 30).decode(), base64.b64encode(b"\x04" * 30).decode(), "мой пароль")
NOW = int(time.time())
JPEG = b"\xff\xd8 picture \xff\xd9"
ME = {"_": "user", "self": True, "id": 1, "access_hash": 5, "first_name": "Мария"}
PAUL = {"_": "user", "id": 2, "access_hash": -7, "first_name": "Павел", "last_name": "🎉", "username": "paul_1", "photo": {"_": "userProfilePhoto", "photo_id": 1, "stripped_thumb": b"\x01\x20\x18abc", "dc_id": 2}}
NEWS = {"_": "channel", "id": 3, "access_hash": 9, "title": "News", "broadcast": True, "photo": {"_": "chatPhotoEmpty"}, "date": 1}
CLUB = {"_": "chat", "id": 4, "title": "Club", "photo": {"_": "chatPhotoEmpty"}, "participants_count": 3, "date": 1, "version": 1}
WITH_PAUL = {"_": "peerUser", "user_id": 2}


def note_(number, words="", peer=WITH_PAUL, age=60, **extra):
    return {"_": "message", "id": number, "peer_id": peer, "date": NOW - age, "message": words, **extra}


class Telegram:
    """Answers by request name: a record, a function of the request, or (status, error name)."""

    def __init__(self, **table):
        dialogs = {"_": "messages.dialogs", "users": [ME, PAUL], "chats": [NEWS, CLUB], "messages": [note_(9, "Последнее"), note_(3, "Old news", {"_": "peerChannel", "channel_id": 3}, 90000)], "dialogs": [
            {"_": "dialog", "peer": {"_": "peerChannel", "channel_id": 3}, "top_message": 3},
            {"_": "dialog", "peer": WITH_PAUL, "top_message": 9, "unread_count": 5},
            {"_": "dialog", "peer": {"_": "peerChat", "chat_id": 4}, "top_message": 1, "pinned": True},
            {"_": "dialog", "peer": {"_": "peerUser", "user_id": 99}, "top_message": 1}]}
        self.table = {"auth.exportLoginToken": {"_": "auth.loginTokenSuccess", "authorization": {"_": "auth.authorization", "user": ME}}, "users.getUsers": [ME], "messages.getDialogs": dialogs, "auth.logOut": {"_": "auth.loggedOut"},
                      "messages.sendMessage": {"_": "updatesTooLong"}, "messages.sendMedia": {"_": "updatesTooLong"}, "upload.saveFilePart": True, "upload.saveBigFilePart": True, **{name.replace("__", "."): answer for name, answer in table.items()}}
        self.down, self.calls = None, []

    def __call__(self, method, host, path, query, headers, body):
        assert (method, host) == ("POST", "telegram.fixture"), (method, host)
        request = tl.unpack(body)
        self.calls.append((int(path[1:]), request))
        answer = self.down or self.table[request["_"]]
        if callable(answer):
            answer = answer(request)
        if isinstance(answer, tuple):
            status, name, *value = answer
            return status, {"name": name, "value": value[0] if value else None} if name else "broken"
        return 200, tl.pack(answer)

    def sent(self, name):
        return [request for _, request in self.calls if request["_"] == name]


def wait(port, session, words, view=None):
    """Follows the sign-in screen until it says `words`."""
    for _ in range(200):
        view = port.refresh(session)
        if view.get("root") and words in json.dumps(view, ensure_ascii=False).replace("\\\\", ""):
            return view
        time.sleep(0.05)
    raise AssertionError(f"never said {words!r}: {json.dumps(view, ensure_ascii=False)[:600]}")


def sign_in(port):
    session, _ = port.open("authenticate", preferences=APP)
    return session, wait(port, session, "Мария")


def test_telegram_needs_settings_for_every_command(data):
    site = Telegram()
    with drive(data, "telegram", site) as port:
        for command in ("authenticate", "browse-chats", "send-message", "view-saved-messages", "send-saved-message"):
            session, view = port.open(command)
            assert "API ID and Hash Needed" in says(view), command
        press(port, session, view, "Get API ID and Hash")
        assert opened(port) == ["https://my.telegram.org/apps"]
        _, view = port.open("authenticate", preferences={"apiId": "abc", "apiHash": "short"})
        assert "Check API ID" in says(view)
        _, view = port.open("browse-chats", preferences=APP)
        assert "Not Signed In" in says(view)
    assert not site.calls


def test_telegram_signs_in_with_a_code_and_out_again(data):
    scanned = []

    def export(request):
        assert (request["api_id"], request["api_hash"]) == (12345, APP["apiHash"])
        if scanned:
            return {"_": "auth.loginTokenSuccess", "authorization": {"_": "auth.authorization", "user": ME}}
        return {"_": "auth.loginToken", "expires": NOW, "token": b"\x01\xff\xfe"}
    site = Telegram(auth__exportLoginToken=export)
    with drive(data, "telegram", site, APP_SECRETS) as port:
        session, view = port.open("browse-chats", preferences=APP)
        press(port, session, view, "Sign In")
        view = wait(port, session, "Scan with Telegram")
        assert "data:image/svg+xml;base64," in says(view)
        press(port, session, view, "Open in Telegram on This Computer")
        assert opened(port) == ["tg://login?token=Af_-"]
        scanned.append(True)
        view = wait(port, session, "Павел 🎉")
        assert sections(view) == {"Pinned": ["Club"], "All Chats": ["Павел 🎉", "News"]}
    # The saved sign-in works after a restart.
    asked_before = len(site.sent("auth.exportLoginToken"))
    with drive(data, "telegram", site, APP_SECRETS) as port:
        session, view = port.open("authenticate", preferences=APP)
        assert "Мария" in says(view) and len(site.sent("auth.exportLoginToken")) == asked_before
        port.say["response"] = 0
        press(port, session, view, "Sign Out")
        assert not site.sent("auth.logOut")
        port.say["response"] = 1
        view = press(port, session, view, "Sign Out")
        assert notice(view) == "Signed Out" and len(site.sent("auth.logOut")) == 1
        _, view = port.open("browse-chats", preferences=APP)
        assert "Not Signed In" in says(view)
    assert not list(data.glob("session.protected"))


def test_telegram_second_password_on_another_server(data):
    vault = tl.Password("мой пароль", "как всегда")
    done = {"_": "auth.authorization", "user": ME}
    site = Telegram(auth__exportLoginToken={"_": "auth.loginTokenMigrateTo", "dc_id": 4, "token": b"move"}, auth__importLoginToken=(401, "SESSION_PASSWORD_NEEDED"),
                    account__getPassword=lambda _: vault.question(), auth__checkPassword=lambda r: done if vault.proves(r["password"]) else (400, "PASSWORD_HASH_INVALID"))
    with drive(data, "telegram", site, APP_SECRETS) as port:
        session, _ = port.open("authenticate", preferences=APP)
        view = wait(port, session, "Two-Step Verification")
        assert "как всегда" in json.dumps(view, ensure_ascii=False)
        assert "root" not in port.refresh(session), "a redraw must not disturb typing"
        reply = port.act(session, action(view, "Sign In"), password="неверно")
        assert notice(reply) == "Wrong Password" and "Two-Step" in json.dumps(reply)
        view = port.act(session, action(reply, "Sign In"), password="мой пароль")
        assert "Мария" in says(view), says(view)
    assert [dc for dc, request in site.calls if request["_"] in ("auth.importLoginToken", "auth.checkPassword", "users.getUsers")] == [4, 4, 4, 4]


def test_telegram_sign_in_problems(data):
    site = Telegram(auth__exportLoginToken=(400, "API_ID_INVALID"))
    with drive(data, "telegram", site, APP_SECRETS) as port:
        session, _ = port.open("authenticate", preferences=APP)
        view = wait(port, session, "does not accept")
        assert offers(view, "Open Settings") and offers(view, "Get API ID and Hash")
        site.table["auth.exportLoginToken"] = (500, "")
        press(port, session, view, "Try Again")
        view = wait(port, session, "No Connection")
        site.table["auth.exportLoginToken"] = Telegram().table["auth.exportLoginToken"]
        press(port, session, view, "Try Again")
        assert "Мария" in says(wait(port, session, "Мария"))


def history(*messages, users=(ME, PAUL)):
    return {"_": "messages.messagesSlice", "count": 100, "messages": list(messages), "users": list(users), "chats": []}


def test_telegram_chats_and_messages(data):
    bold = {"_": "messageEntityBold", "offset": 3, "length": 5}
    link = {"_": "messageEntityTextUrl", "offset": 0, "length": 2, "url": "https://a.example/(x)"}
    first = [note_(9, "🎉 Пункт *один*", entities=[link, bold], from_id=WITH_PAUL), note_(8, "Моё", out=True), {"_": "messageService", "id": 7, "peer_id": WITH_PAUL, "date": NOW, "action": {"_": "messageActionPinMessage"}}]
    first += [note_(n, f"m{n}", age=90000) for n in range(107, 60, -1)]

    def read(request):
        assert request["peer"] == {"_": "inputPeerUser", "user_id": 2, "access_hash": -7} and request["limit"] == 50
        return history(note_(5, "Older")) if request["offset_id"] else history(*first)
    site = Telegram(messages__getHistory=read, messages__search=lambda r: history(note_(4, "Нашлось")) if r["q"] == "слово" else history())
    with drive(data, "telegram", site, APP_SECRETS) as port:
        sign_in(port)
        session, view = port.open("browse-chats", preferences=APP)
        paul = item(view, "Павел 🎉")
        assert paul["subtitle"] == "Последнее" and extras(paul)[:2] == ["5", "Private"]
        picture = base64.b64decode(paul["icon"]["source"].split(",")[1])
        assert picture[:2] == b"\xff\xd8" and (picture[164], picture[166]) == (0x20, 0x18) and picture.endswith(b"abc\xff\xd9")
        assert not offers(view, "Send Message", "News") and offers(view, "Send Message", "Club")
        press(port, session, view, "Open in Telegram", "Павел 🎉")
        assert opened(port) == ["tg://resolve?domain=paul_1"]
        view = press(port, session, view, "Show Messages", "Павел 🎉")
        shown = sections(view)
        assert list(shown) == ["Today", "Yesterday"] or len(shown) >= 2, list(shown)
        assert item(view, "Моё")["subtitle"] == "You" and item(view, "🎉 Пункт *один*")["subtitle"] == "Павел 🎉"
        press(port, session, view, "Copy Link", "🎉 Пункт *один*")
        assert copied(port) == "https://a.example/(x)"
        press(port, session, view, "Copy Message", "🎉 Пункт *один*")
        assert copied(port) == "🎉 Пункт *один*"
        detail = press(port, session, view, "View Message", "🎉 Пункт *один*")
        assert "[🎉](https://a.example/%28x%29) **Пункт** \\*один\\*" in detail["root"]["props"]["markdown"], detail["root"]["props"]["markdown"]
        view = back(port, session, detail)
        older = press(port, session, view, "Older Messages", "Моё")
        assert titles(older) == ["Older"] and site.sent("messages.getHistory")[-1]["offset_id"] == 7
        view = press(port, session, older, "Newest Messages")
        view = port.search(session, "слово")
        assert titles(view) == ["Нашлось"]
        assert "No message contains" in says(port.search(session, "нет"))


def test_telegram_sends_once_and_only_after_a_yes(data):
    site = Telegram()
    with drive(data, "telegram", site, APP_SECRETS) as port:
        sign_in(port)
        session, view = port.open("send-message", preferences=APP)
        assert choices(view, "chat") == ["Club", "Павел 🎉"], "a channel of others cannot be written to"
        assert "error" in fields(fill(port, session, view, "Send", message=" "))["message"]
        view = fill(port, session, port.now(session), "Send", message="🎉" * 2049)
        assert "2 characters too long" in fields(view)["message"]["error"]
        port.say["response"] = 0
        fill(port, session, view, "Send", chat="user:2", message="Привет!")
        assert "Павел" in asked(port)[-1]["title"] and "Привет!" in asked(port)[-1]["message"] and not site.sent("messages.sendMessage")
        port.say["response"] = 1
        # The first answer is a short wait, the second a duplicate: the message went out once.
        replies = [(420, "FLOOD_WAIT", 1), (400, "RANDOM_ID_DUPLICATE")]
        site.table["messages.sendMessage"] = lambda _: replies.pop(0)
        old = fields(view)["message"]["id"]
        view = fill(port, session, view, "Send", chat="user:2", message="Привет!")
        assert notice(view) == "Sent", (notice(view), told(view))
        one, two = site.sent("messages.sendMessage")
        assert one == two and one["message"] == "Привет!" and one["peer"]["user_id"] == 2 and one["random_id"]
        assert fields(view)["message"]["id"] != old and fields(view)["chat"]["defaultValue"] == "user:2"
        site.table["messages.sendMessage"] = (403, "CHAT_WRITE_FORBIDDEN")
        view = fill(port, session, view, "Send", message="Ещё")
        assert notice(view) == "Not Allowed Here" and fields(view)["message"]["defaultValue"] == "Ещё"
        site.table["messages.sendMessage"] = (420, "FLOOD_WAIT", 300)
        assert "5 minutes" in told(fill(port, session, view, "Send", message="Ещё"))


def test_telegram_sends_files(data):
    files = data / "files"
    files.mkdir()
    (files / "фото.jpg").write_bytes(JPEG)
    big = bytes(range(256)) * 45000
    (files / "big.pdf").write_bytes(big)
    (files / "empty.txt").write_bytes(b"")
    site = Telegram()
    with drive(data, "telegram", site, APP_SECRETS) as port:
        sign_in(port)
        session, view = port.open("send-message", preferences=APP)
        view = fill(port, session, view, "Send", files=[str(files / "empty.txt")])
        assert "empty" in fields(view)["files"]["error"]
        view = fill(port, session, view, "Send", files=[str(files / "нет.txt")])
        assert "cannot be read" in fields(view)["files"]["error"]
        view = fill(port, session, view, "Send", message="я" * 1025, files=[str(files / "фото.jpg")])
        assert "with files" in fields(view)["message"]["error"] and not site.sent("upload.saveFilePart")
        view = fill(port, session, view, "Send", message="Подпись", files=[str(files / "фото.jpg"), str(files / "big.pdf")])
        assert notice(view) == "Sent", (notice(view), told(view))
        assert [part["bytes"] for part in site.sent("upload.saveFilePart")] == [JPEG]
        parts = sorted(site.sent("upload.saveBigFilePart"), key=lambda part: part["file_part"])
        assert b"".join(part["bytes"] for part in parts) == big and {part["file_total_parts"] for part in parts} == {len(parts)}
        photo, paper = site.sent("messages.sendMedia")
        assert photo["media"]["_"] == "inputMediaUploadedPhoto" and photo["message"] == "Подпись" and photo["media"]["file"]["name"] == "фото.jpg"
        assert paper["media"]["mime_type"] == "application/pdf" and paper["message"] == "" and paper["media"]["attributes"][0]["file_name"] == "big.pdf"
        # The second of two files fails: the user learns what was sent.
        replies = [{"_": "updatesTooLong"}, (403, "CHAT_SEND_DOCS_FORBIDDEN")]
        site.table["messages.sendMedia"] = lambda _: replies.pop(0)
        view = fill(port, session, view, "Send", files=[str(files / "фото.jpg"), str(files / "big.pdf")])
        assert notice(view) == "Sent 1 of 2 Files" and "фото.jpg" in told(view)


def test_telegram_saved_messages(data):
    page = {"_": "webPage", "id": 1, "url": "https://b.example/", "display_url": "b.example", "title": "Статья"}
    own = {"_": "peerUser", "user_id": 1}
    site = Telegram(messages__getHistory=lambda r: history(note_(2, "", own, media={"_": "messageMediaWebPage", "webpage": page}), note_(1, "Заметка https://a.example.", own)))
    with drive(data, "telegram", site, APP_SECRETS) as port:
        sign_in(port)
        session, view = port.open("view-saved-messages", preferences=APP)
        assert titles(view) == ["Link: Статья", "Заметка https://a.example."] and site.sent("messages.getHistory")[0]["peer"] == {"_": "inputPeerSelf"}
        press(port, session, view, "Open Link", "Link: Статья")
        press(port, session, view, "Open Link", "Заметка https://a.example.")
        assert opened(port) == ["https://b.example/", "https://a.example/"]
        view = press(port, session, view, "Show Details", "Link: Статья")
        assert facts(view, "Link: Статья")["Attachment"] == "Link"
        # Only the user sees Saved Messages, so there is no question.
        session, view = port.open("send-saved-message", preferences=APP)
        view = fill(port, session, view, "Save", message="Купить хлеб")
        assert notice(view) == "Saved" and not asked(port)
        [sent] = site.sent("messages.sendMessage")
        assert sent["peer"] == {"_": "inputPeerSelf"} and sent["message"] == "Купить хлеб"


def test_telegram_attachments(data):
    photo = {"_": "photo", "id": 11, "access_hash": 12, "file_reference": b"ref", "date": 1, "dc_id": 2, "sizes": [
        {"_": "photoStrippedSize", "type": "i", "bytes": b"\x01\x01\x01"}, {"_": "photoSize", "type": "m", "w": 320, "h": 200, "size": len(JPEG)}, {"_": "photoSize", "type": "y", "w": 1280, "h": 800, "size": len(JPEG)}]}
    body = b"MZ" + bytes(600000)
    program = {"_": "document", "id": 21, "access_hash": 22, "file_reference": b"r2", "date": 1, "mime_type": "application/x-msdownload", "size": len(body), "dc_id": 5, "attributes": [{"_": "documentAttributeFilename", "file_name": "../run.exe"}]}
    known = []

    def file(request):
        place = request["location"]
        if place["_"] == "inputPhotoFileLocation":
            return {"_": "upload.file", "type": {"_": "storage.fileJpeg"}, "bytes": JPEG}
        if not known:
            return 401, "AUTH_KEY_UNREGISTERED"
        return {"_": "upload.file", "type": {"_": "storage.fileUnknown"}, "bytes": body[request["offset"]:request["offset"] + request["limit"]]}

    def introduce(request):
        assert request["bytes"] == b"pass"
        known.append(True)
        return {"_": "auth.authorization", "user": ME}
    messages = [note_(3, "Смотри", media={"_": "messageMediaPhoto", "photo": photo}), note_(2, media={"_": "messageMediaDocument", "document": program})]
    site = Telegram(messages__getHistory=lambda _: history(*messages), upload__getFile=file, auth__exportAuthorization={"_": "auth.exportedAuthorization", "id": 8, "bytes": b"pass"}, auth__importAuthorization=introduce)
    with drive(data, "telegram", site, APP_SECRETS) as port:
        sign_in(port)
        session, view = port.open("view-saved-messages", preferences=APP)
        assert "Photo" in extras(item(view, "Смотри"))
        detail = press(port, session, view, "View Message", "Смотри")
        assert base64.b64encode(JPEG).decode() in detail["root"]["props"]["markdown"] and site.sent("upload.getFile")[0]["location"]["thumb_size"] == "m"
        press(port, session, detail, "Open Attachment")
        target = Path(opened(port)[-1])
        assert target.read_bytes() == JPEG and target.name == "3-photo.jpg" and site.sent("upload.getFile")[-1]["location"]["thumb_size"] == "y"
        view = back(port, session, detail)
        # A program is never started, only shown. The other server gets to know the account first.
        press(port, session, view, "Save Attachment and Show in Folder", "File: ../run.exe")
        method, params = port.calls[-1]
        saved = Path(params["path"])
        assert method == "host.shell.reveal" and saved.read_bytes() == body and saved.parent.name == "telegram-files" and saved.name.endswith("run.exe")
        assert {dc for dc, request in site.calls if request["_"] == "upload.getFile" and request["location"]["_"] == "inputDocumentFileLocation"} == {5}
        count = len(site.sent("upload.getFile"))
        press(port, session, view, "Save Attachment and Show in Folder", "File: ../run.exe")
        assert len(site.sent("upload.getFile")) == count, "a finished download is used again"


def test_telegram_failures(data):
    site = Telegram(messages__getHistory=lambda _: history(note_(1, "Here")))
    with drive(data, "telegram", site, APP_SECRETS) as port:
        sign_in(port)
        session = view = None
        for down, words in [((500, ""), "No Connection"), ((420, "FLOOD_WAIT", 90), "2 minutes"), ((400, "SOMETHING_NEW"), "SOMETHING_NEW"), ({"_": "boolTrue"}, "Unreadable Answer")]:
            site.down = down
            if session is None:
                session, view = port.open("browse-chats", preferences=APP)
            else:
                view = press(port, session, view, "Refresh")
            assert words in says(view), (words, says(view))
        site.down = None
        view = press(port, session, view, "Refresh")
        assert "Павел 🎉" in titles(view)
        view = press(port, session, view, "Show Messages", "Павел 🎉")
        site.down = (500, "")
        view = port.search(session, "x")
        assert view["root"]["type"] == "List" and view["root"]["props"]["__hasServerSearch"], "the search field must stay"
        # The session was ended from the phone.
        site.down = (401, "SESSION_REVOKED")
        view = press(port, session, view, "Refresh")
        assert "Not Signed In" in says(view)
        site.down, count = None, len(site.calls)
        _, view = port.open("view-saved-messages", preferences=APP)
        assert "Not Signed In" in says(view) and len(site.calls) == count


def located(test):
    """The same test, whose failure also names the line it failed on."""
    @functools.wraps(test)
    def check(data):
        try:
            test(data)
        except Exception as error:
            frames = [f for f in traceback.extract_tb(error.__traceback__) if f.filename == __file__]
            where = " < ".join(f"{f.lineno} {f.line}"[:160] for f in reversed(frames[1:]))
            raise AssertionError(f"{type(error).__name__} {error} | line {where}") from error
    return check


if __name__ == "__main__":
    run({name: located(test) if name.startswith("test_") else test for name, test in globals().items()})
