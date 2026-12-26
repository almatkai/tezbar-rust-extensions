"""Protocol tests for the documentation-03 lane. Run through tools/verify.py.

Everything happens in temporary folders. All services are a local server with invented answers.
"""
from base64 import b64decode, b64encode
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import re
import sys
import time
from urllib.parse import parse_qsl, quote, unquote, urlsplit
from zipfile import ZipFile

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OPEN, COPY, ASK, LEAVE = "host.shell.open", "host.clipboard.write", "host.dialog.confirm", "host.navigation.popToRoot"
SETTINGS, SELECTION, CLIPBOARD, PASTE = "host.settings.open", "host.selection.read", "host.clipboard.read", "host.clipboard.pasteText"
SET, REMOVE, RETAIN, RELEASE = "host.tray.set", "host.tray.remove", "host.background.retain", "host.background.release"


class Site:
    """Canned answers by "METHOD host/path". An answer is text or JSON data, a finished
    (status, body[, headers]), or a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        kind = headers.get("content-type", "")
        if "urlencoded" in kind:
            body = dict(parse_qsl(body.decode(), keep_blank_values=True))
        elif "json" in kind:
            body = json.loads(body) if body else None
        elif not body:
            body = None
        self.calls.append((key, query, body, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, body, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(slug, data, site=None, effects=None, secrets=()):
    """A running extension. Afterwards no secret may be in a view, a host call or a file."""
    data = Path(data).resolve()
    home, store = data / "home", data / "store"
    home.mkdir(parents=True, exist_ok=True)
    say = {"response": 1}
    host = {name: True for name in (OPEN, COPY, LEAVE, SETTINGS)} | {ASK: lambda _: dict(say)} | (effects or {})
    with web(site or Site({})) as (origin, _):
        port = Port(BINS, LANE, slug, store, host)
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin}
        port.say, replies, inner = say, [], port.request

        def request(method, **params):
            replies.append(inner(method, **params))
            return replies[-1]
        port.request = request
        with port:
            yield port
    for secret in secrets:
        assert secret not in json.dumps([replies, port.calls], ensure_ascii=False), f"{secret} was shown"
        for file in store.rglob("*"):
            assert not file.is_file() or secret.encode() not in file.read_bytes(), f"{secret} is in {file.name}"


def item(view, title):
    found = [props for props in items(view) if props["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, *, error=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), error=error, **values)


def offers(view, row=None):
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in item(view, row)["actionIds"]] if row else list(names.values())


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def menu(view):
    """The menu beside the search field, where the app looks for it."""
    return view["root"]["props"]["searchBarAccessory"]


def choices(view):
    return {n["props"]["title"]: n["props"]["value"] for n in nodes(menu(view)) if n["type"] == "List.Dropdown.Item"}


def choose(port, session, view, title):
    return port.act(session, menu(view)["props"]["actionId"], value=choices(view)[title])


def field(view, name):
    found = [n["props"] for n in nodes(view["root"]) if n["props"].get("id") == name]
    assert found, f"No field {name}"
    return found[0]


def fields(view):
    return [n["props"]["id"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")]


def entries(view, name):
    """The (value, title) pairs that a field offers."""
    node = next(n for n in nodes(view["root"]) if n["props"].get("id") == name)
    return [(n["props"]["value"], n["props"]["title"]) for n in nodes(node) if n["type"].endswith((".Item"))]


def change(port, session, view, name, value, error=None):
    """A field that calls back when it changes."""
    return port.act(session, field(view, name)["actionId"], value=value, error=error)


def extras(view, row):
    return [extra["text"] for extra in item(view, row)["accessories"]]


def sections(view):
    return titles(view, "List.Section")


def says(view):
    """The text of an empty list, an error page or a Detail."""
    empty = [f"{p['title']} {p.get('description')}" for p in items(view, "List.EmptyView")]
    return " ".join([view["root"]["props"].get("markdown") or "", *empty]).replace("\\", "")


def text(reply):
    return json.dumps(reply, ensure_ascii=False)


def facts(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def links(root):
    return {n["props"]["title"]: (n["props"]["text"], n["props"]["target"]) for n in nodes(root) if n["type"].endswith("Metadata.Link")}


def tags(root):
    return [n["props"]["text"] for n in nodes(root) if n["type"].endswith("TagList.Item")]


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, COPY)[-1]["text"]


def opened(port):
    return called(port, OPEN)[-1]["target"]


def leaves(port, reply, words):
    """The command finished: it said so and went back to the start of the app."""
    assert reply["mode"] == "no-view" and words in text(reply), reply
    assert called(port, LEAVE)


BROKEN, BUSY, WEB_PAGE = ((500, "<h1>oops</h1>"), "has problems"), ((429, {}), "limits how often"), ((200, "<h1>login</h1>"), "cannot read")
TROUBLES = [BROKEN, BUSY, ((404, "x"), "does not know this"), WEB_PAGE]


def recovers(port, site, command, query=None, troubles=TROUBLES, **given):
    """Uses a command while its service is broken in several ways, then when it works again."""
    site.down = troubles[0][0]
    session, view = port.open(command, **given)
    if query:
        view = port.search(session, query)
    for down, words in troubles:
        site.down = down
        view = press(port, session, view, "Refresh")
        assert words in says(view) and not items(view), (words, says(view), items(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def searches_oddly(port, session):
    """Cyrillic, emoji, control characters, nothing and very long texts."""
    for odd in ("Привет мир", "👋🏽", "a\u0000b\n('", " ", "ы" * 20_000, ""):
        view = port.search(session, odd)
        assert view["root"]["type"] == "List"
    return view


def breaks(*_):
    """The service takes the request and hangs up without an answer."""
    raise ConnectionError


# --- scrapbox-search ---------------------------------------------------------------------------

COOKIE = "s%3Acookie-for-tests.sig"
PAGES = "GET scrapbox.io/api/pages/help-jp"


def test_scrapbox_search(data):
    found = {"мост": [{"title": "Мост / план?", "lines": ["Первая строка 👋", "x"]}, {"title": "Empty", "lines": []}]}

    def allowed(answer):
        return lambda query, _, headers: {"pages": answer(query)} if headers.get("cookie") == f"connect.sid={COOKIE}" else (401, {"name": "NotLoggedInError"})
    site = Site({PAGES: allowed(lambda _: [{"title": "Дом и сад"}, {"title": "Plan B"}, {"title": ""}, 7]), f"{PAGES}/search/query": allowed(lambda query: found.get(query["q"], []))})
    mine = {"preferences": {"projectName": "help-jp", "token": f"connect.sid={COOKIE}", "defaultPage": "Welcome page"}}
    with drive("scrapbox-search", data, site, secrets=[COOKIE]) as port:
        _, view = port.open("index")
        assert "Project Name Needed" in says(view) and not site.calls
        session, view = port.open("index", preferences={"projectName": "help-jp"})
        assert "No Access to This Project" in says(view) and "cookie" not in site.calls[-1][3]
        press(port, session, view, "Open Settings")
        assert called(port, SETTINGS)
        session, view = recovers(port, site, "index", troubles=[BROKEN, BUSY, ((404, {}), "Project Not Found"), WEB_PAGE], **mine)
        assert sections(view) == ["Open Default Page", "Recent Titles"] and titles(view) == ["help-jp/Welcome page", "Дом и сад", "Plan B"]
        assert site.calls[-1][1] == {"sort": "accessed", "limit": "1000"}
        press(port, session, view, "Open in Browser", "help-jp/Welcome page")
        assert opened(port) == "https://scrapbox.io/help-jp/Welcome_page"
        view = port.search(session, "мост")
        assert sections(view) == ["Search", "Recent Titles"] and titles(view)[:2] == ["Мост / план?", "Empty"]
        assert item(view, "Мост / план?")["subtitle"] == "Первая строка 👋"
        press(port, session, view, "Copy Link", "Мост / план?")
        assert copied(port) == "https://scrapbox.io/help-jp/" + quote("Мост_/_план?", safe="")
        view = port.search(session, "САД")
        assert sections(view) == ["Create New Page", "Recent Titles"] and titles(view) == ["САД", "Дом и сад"]
        press(port, session, view, "Open in Browser", "САД")
        assert opened(port) == "https://scrapbox.io/help-jp/" + quote("САД")
        assert len(titles(searches_oddly(port, session))) == 3
        # Without the service the titles of last time are still there.
        site.down = (503, "x")
        session, view = port.open("index", **mine)
        assert titles(view) == ["help-jp/Welcome page", "Дом и сад", "Plan B"]
        assert "has problems" in says(port.search(session, "мост"))
        site.down = None
        assert "Мост / план?" in titles(port.search(session, "мост"))
        # The cookie is not sent on to another host, and it is never in an address.
        site.table[f"{PAGES}/search/query"] = (302, "", {"Location": "/other.example/x"})
        assert "Request Refused" in says(port.search(session, "дом"))
        assert not site.sent("other.example") and COOKIE not in json.dumps([call[:2] for call in site.calls])


# --- twitch-logs -------------------------------------------------------------------------------

def test_twitch_logs(data):
    year = datetime.now().year
    key = f"GET logs.ivr.fi/channel/канал/user/so/me?one/{year}/3"
    line = f"[{year}-03-08 21:34:28] #канал some"
    log = f"{line}: привет 👋 https://a.example/x.PNG\n{line} has been timed out\n{line}:\r\n"
    site = Site({key: log})
    mine = {"arguments": {"channel": "#Канал", "user": " @So/Me?One ", "month": "3"}}
    with drive("twitch-logs", data, site) as port:
        for given, words in [({"channel": "", "user": "x"}, "Names Needed"), ({"channel": "a", "user": "b", "month": "13"}, "No Such Month")]:
            assert words in says(port.open("index", arguments=given)[1]) and not site.calls
        troubles = [BROKEN, BUSY, WEB_PAGE, ((403, "x"), "does not want"), ((400, "x"), "does not accept")]
        session, view = recovers(port, site, "index", troubles=troubles, **mine)
        assert titles(view) == ["привет 👋 https://a.example/x.PNG", "(no text)"] and site.calls[-1][1] == {"reverse": "1"}, titles(view)
        assert sections(view) == [f"Messages of so/me?one in канал's chat, {year}/3"]
        press(port, session, view, "Copy Message", titles(view)[0])
        assert copied(port) == "привет 👋 https://a.example/x.PNG"
        assert len(titles(port.search(session, "ПРИВЕТ"))) == 1 and "No message has these words" in says(port.search(session, "нет такого"))
        view = searches_oddly(port, session)
        site.table[key] = "".join(f"{line}: message {n}\n" for n in range(5200))
        view = press(port, session, view, "Refresh")
        assert "the newest 5000" in sections(view)[0] and len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert len(titles(view)) == 200
        site.table[key] = None
        view = press(port, session, view, "Refresh")
        assert "Nothing is kept for" in says(view)


# --- mailboxlayer ------------------------------------------------------------------------------

def test_mailboxlayer(data):
    key = "mailbox-key-for-tests"
    result = {"email": "имя+a@exmaple.org", "did_you_mean": "имя+a@example.org", "user": "имя+a", "domain": "exmaple.org", "format_valid": True, "mx_found": True,
              "smtp_check": False, "catch_all": None, "role": False, "disposable": False, "free": True, "score": 0.48}

    def refused(code):
        return {"success": False, "error": {"code": code, "type": "some_type", "info": f"key {key} is wrong"}}
    site = Site({"GET apilayer.net/api/check": lambda query, *_: result if query["access_key"] == key else (401, refused(101))})
    mine = {"preferences": {"access_key": key}, "arguments": {"email": " имя+a@exmaple.org "}}
    with drive("mailboxlayer", data, site, secrets=[key]) as port:
        _, view = port.open("validate-email-address", arguments={"email": "a@b.example"})
        assert "Access Key Needed" in says(view) and "Open mailboxlayer" in offers(view)
        _, view = port.open("validate-email-address", preferences={"access_key": key})
        assert "Email Address Needed" in says(view) and not site.calls
        _, view = port.open("validate-email-address", preferences={"access_key": "other"}, arguments={"email": "a@b.example"})
        assert "Access Key Not Accepted" in says(view) and "Open Settings" in offers(view)
        troubles = [BROKEN, WEB_PAGE, ((200, {}), "cannot read"), ((200, refused(104)), "Monthly Limit"), ((200, refused(105)), "Not in Your Plan"),
                    ((200, refused(106)), "Too Many"), ((200, refused(211)), "Not an Email Address"), ((200, refused(999)), "Took Too Long"), ((200, refused(1)), "error 1 (some_type)")]
        session, view = recovers(port, site, "validate-email-address", troubles=troubles, **mine)
        assert "Did you mean **имя+a@example.org**" in says(view) and "probably not arrive" in says(view) and "48 of 100" in says(view)
        shown = facts(view["root"])
        assert (shown["User"], shown["Disposable"], shown["Free"]) == ("имя+a", "✗ No", "✓ Yes")
        assert tags(view["root"]) == ["✗ SMTP check", "✓ MX records", "Catch-all: not checked"]
        assert site.calls[-1][1] == {"access_key": key, "email": "имя+a@exmaple.org", "smtp": "1"}
        press(port, session, view, "Copy Suggested Address")
        assert copied(port) == "имя+a@example.org"
        press(port, session, view, "Copy Email Address")
        assert copied(port) == "имя+a@exmaple.org"
        before = len(site.calls)
        press(port, session, view, "Check Again")
        assert len(site.calls) == before + 1
        result.update(smtp_check=None, did_you_mean="")
        _, view = port.open("validate-email-address", preferences={"access_key": key, "smtp_check": False}, arguments={"email": "ы" * 100 + "👋"})
        assert site.calls[-1][1]["smtp"] == "0" and "Nothing speaks against" in says(view) and "Copy Suggested Address" not in offers(view)
        assert all(call[0].startswith("GET apilayer.net/") for call in site.calls)


# --- farcaster ---------------------------------------------------------------------------------

NEYNAR = "GET api.neynar.com/v2/farcaster/"


def cast(number, words, author="li"):
    return {"hash": f"0x{number:08x}{'0' * 32}", "text": words, "timestamp": "2026-01-02T03:04:05Z", "author": {"username": author, "fid": 7, "power_badge": True},
            "reactions": {"likes_count": 5, "recasts_count": 6}, "replies": {"count": 7}, "embeds": [{"url": "https://i.imgur.com/a.png"}]}


def test_farcaster(data):
    key = "neynar-key-for-tests"
    person = {"username": "li", "display_name": "Лиса 🦊", "fid": 7, "pfp_url": "https://i.example/a.png", "profile": {"bio": {"text": "Привет # https://a.example"}}, "follower_count": 12, "following_count": 0,
              "custody_address": "0x52908400098527886E0F7030069857D2E4169EE7", "verified_addresses": {"eth_addresses": ["0x1234"], "sol_addresses": ["7EcDhSYGxXyscszYEp35KHN8vvw3svAuLKTzXwCFLtV"]}}

    def guarded(answer):
        return lambda query, _, headers: answer(query) if headers.get("x-api-key") == key else (401, {"message": "no"})

    def trending(query):
        if query.get("cursor") == "c2":
            return {"casts": [cast(1, "again"), cast(3, "Третий")], "next": {"cursor": None}}
        return {"casts": [cast(1, "Привет # мир 👋 https://a.example/(b)"), cast(2, "", "bo"), {"text": "no hash"}], "next": {"cursor": "c2"}}
    site = Site({
        NEYNAR + "feed/trending/": guarded(trending), NEYNAR + "feed/": guarded(lambda _: {"casts": [cast(4, "Свой"), cast(5, "Чужой", "bo")]}),
        NEYNAR + "user/search/": guarded(lambda query: {"result": {"users": [person] if "лиса" in query["q"].lower() else []}}),
        NEYNAR + "user/bulk/": guarded(lambda query: {"users": [person]} if query["fids"] == "3,5" else None)})
    mine = {"preferences": {"apiKey": key}}
    with drive("farcaster", data, site, secrets=[key]) as port:
        _, view = port.open("search-trending-casts")
        assert "API Key Needed" in says(view) and "Open Neynar" in offers(view) and not site.calls
        assert "API Key Not Accepted" in says(port.open("search-trending-casts", preferences={"apiKey": "other"})[1])
        session, view = recovers(port, site, "search-trending-casts", troubles=[*TROUBLES, ((402, {}), "Not in Your Plan")], **mine)
        assert titles(view) == ["Привет # мир 👋 https://a.example/(b)", "(no text)"] and sections(view) == ["Recent Casts (2)"]
        assert site.calls[-1][1] == {"limit": "10", "time_window": "24h"} and extras(view, "(no text)")[-1] == "@bo"
        view = more(port, session)
        assert titles(view)[2:] == ["Третий"] and not view["root"]["props"]["pagination"]["hasMore"], "a cast that comes twice is shown once"
        assert titles(port.search(session, "ТРЕТИЙ")) == ["Третий"]
        view = searches_oddly(port, session)
        view = choose(port, session, view, "Last hour")
        assert site.calls[-1][1] == {"limit": "10", "time_window": "1h"} and len(titles(view)) == 2
        first = titles(view)[0]
        press(port, session, view, "View Cast in Browser", first)
        press(port, session, view, "Copy Link", first)
        assert opened(port) == copied(port) == "https://farcaster.xyz/li/0x00000001"
        page = press(port, session, view, "View Cast", first)
        assert "\\# мир" in page["root"]["props"]["markdown"] and "https://i.imgur.com/a.png" in says(page)
        assert [facts(page["root"])[name] for name in ("Likes", "Recasts", "Replies", "Author")] == ["5", "6", "7", "@li"]
        assert titles(back(port, session, page))[0] == first

        session, view = port.open("search-profiles", **mine)
        before = len(site.calls)
        assert "Search by username or FID" in says(view)
        view = port.search(session, "@Лиса")
        assert titles(view) == ["Лиса 🦊"] and site.calls[-1][1] == {"q": "Лиса", "limit": "10"} and len(site.calls) == before + 1
        assert facts(view["root"])["Followers"] == "12" and facts(view["root"])["Following"] == "0" and tags(view["root"]) == ["7"]
        assert links(view["root"])["Custody Address"] == ("0x5290…9EE7", "https://etherscan.io/address/0x52908400098527886E0F7030069857D2E4169EE7")
        assert links(view["root"])["Solana Address"][1] == "https://solscan.io/account/7EcDhSYGxXyscszYEp35KHN8vvw3svAuLKTzXwCFLtV"
        press(port, session, view, "Copy FID", "Лиса 🦊")
        press(port, session, view, "View Profile in Browser", "Лиса 🦊")
        assert (copied(port), opened(port)) == ("7", "https://farcaster.xyz/li")
        casts = press(port, session, view, "View Casts", "Лиса 🦊")
        assert site.calls[-1][1] == {"limit": "25", "feed_type": "filter", "filter_type": "fids", "fids": "7"}
        assert titles(casts) == ["Свой", "Чужой"] and "Recast" in extras(casts, "Чужой") and "Recast" not in extras(casts, "Свой")
        casts = choose(port, session, casts, "Casts Only")
        assert titles(casts) == ["Свой"]
        assert titles(back(port, session, casts)) == ["Лиса 🦊"]
        assert titles(port.search(session, "3, 5")) == ["Лиса 🦊"] and site.calls[-1][1] == {"fids": "3,5"}
        assert "Nobody was found" in says(port.search(session, "9"))
        searches_oddly(port, session)
        site.table[NEYNAR + "user/search/"] = (400, {"message": "bad"})
        assert "Request Not Accepted" in says(port.search(session, "лиса"))
        site.table[NEYNAR + "user/search/"] = {"users": [person]}
        troubles = [BROKEN, BUSY, WEB_PAGE]
        session, view = recovers(port, site, "search-profiles", "лиса", troubles, preferences={"apiKey": key, "walletAddressClient": "zapper"})
        assert links(view["root"])["Ethereum Address"] == ("0x1234", "https://zapper.xyz/account/0x1234")


# --- whisper -----------------------------------------------------------------------------------

W = "whisper.quentinvedrenne.com"
UID = "0b9d7e5c-1111-4222-8333-0123456789ab"
# Made with WebCrypto of Node.js, as the web page of Whisper does it: text, key and payload.
PLAIN = ("Пароль: 🔐 s3cret\nline two", "AQgPFh0kKzI5QEdOVVxjanF4f4aNlJuiqbC3vsXM09o", "ZXJ_jJmms8DN2uf0S2axMKZfpy551Ho_-ksTOwvliF8qba6rgE2QXv_7b7ugk1PXIFUYIuxpQj7_0VGfa8M")
SEVERAL = ('{"zulu":"1","alpha":"два","db":{"user":"admin","pass":"p\\"w"}}', "Bw4VHCMqMTg_Rk1UW2JpcHd-hYyTmqGor7a9xMvS2eA",
           "N0RRXmt4hZKfrLnGf_nO8Y5PWSYRWyH0aPEescbMfkY0Y4qYvzS1FvWBghc98K9NfS8VD_O-y4QXWbXjEgqRrM0j8sWqU0xUVs47GKwbv8_sdlmnmxGB-RYkNZm_")


class Vault(Site):
    """A Whisper server. A secret for one view is gone after it was fetched."""

    def __init__(self):
        super().__init__({f"POST {W}/v1/ephemeral": self.keep})
        self.count = 0

    def keep(self, query, body, _):
        assert query == {"source": "raycast"} and set(body) == {"payload", "expiration", "self_destruct"}
        self.count += 1
        uid = f"0b9d7e5c-1111-4222-8333-{self.count:012d}"
        self.put(uid, body["payload"], body["self_destruct"])
        return 201, {"id": uid}

    def put(self, uid, payload, once=True, sealed=True):
        place = f"GET {W}/secret/{uid}"

        def fetch(query, *_):
            assert query == {"source": "raycast"}
            if once:
                self.table[place], self.table[f"{place}/meta"] = None, (404, {"exists": False})
            return {"secret": payload, "self_destruct": once, "client_encrypted": sealed}
        self.table[place], self.table[f"{place}/meta"] = fetch, {"exists": True, "self_destruct": once, "client_encrypted": sealed}

    def fetched(self, uid=UID):
        return len([call for call in self.calls if call[0] == f"GET {W}/secret/{uid}"])


def share_link(uid=UID, key=PLAIN[1]):
    return f"https://{W}/get_secret?shared_secret_id={uid}#k={key}"


def test_whisper_shares_text(data):
    secret, site = "Пароль 👋 pa55-for-tests\nline two", Vault()
    with drive("whisper", data, site, {SELECTION: secret, CLIPBOARD: {"text": "from the clipboard"}}, secrets=["pa55-for-tests"]) as port:
        _, reply = port.open("whisper", arguments={"secret": secret})
        assert reply["mode"] == "no-view" and "Link copied. It expires in 1 hour and works only once." in text(reply)
        link, key = copied(port), copied(port).split("#k=")[1]
        assert link == share_link("0b9d7e5c-1111-4222-8333-000000000001", key) and len(key) == 43
        body = site.sent("v1/ephemeral")[0][2]
        assert body["self_destruct"] is True and abs(body["expiration"] - time.time() - 3600) < 60
        assert len(b64decode(body["payload"] + "=" * (-len(body["payload"]) % 4), "-_")) == len(secret.encode()) + 28
        _, reply = port.open("whisper-selection", preferences={"defaultDuration": "7d", "defaultSelfDestruct": False})
        assert "7 days and can be opened more than once" in text(reply)
        other = site.sent("v1/ephemeral")[1][2]
        assert other["self_destruct"] is False and abs(other["expiration"] - time.time() - 604_800) < 60
        assert other["payload"][:16] != body["payload"][:16] and copied(port).split("#k=")[1] != key, "a key and a nonce are used once"
        assert key not in json.dumps(site.calls) and "pa55" not in json.dumps(site.calls), "the server sees neither the key nor the text"
        # Without a selection the clipboard is used.
        port.effects[SELECTION] = RuntimeError("nothing selected")
        port.open("whisper-selection")
        assert len(site.sent("v1/ephemeral")) == 3 and called(port, CLIPBOARD)
        port.effects[CLIPBOARD] = " "
        port.open("whisper-selection", error="Nothing to share")
        for odd, words in [("  ", "Nothing to Share"), ("ы" * 40_000, "Secret Too Large")]:
            port.open("whisper", arguments={"secret": odd}, error=words)
        assert len(site.sent("v1/ephemeral")) == 3
        for down, words in [((404, "404 page"), "Server Too Old"), ((500, "<h1>x</h1>"), "has problems"), ((413, "Payload too large"), "Payload too large"), ((201, {}), "cannot read")]:
            site.down = down
            before = len(site.calls)
            port.open("whisper", arguments={"secret": secret}, error=words)
            assert len(site.calls) == before + 1, "a secret is sent once"
        site.down = None
        port.open("whisper", arguments={"secret": secret})
        port.effects[COPY] = False
        port.open("whisper", arguments={"secret": secret}, error="clipboard could not be written")
        port.effects[COPY] = True
        # A server of one's own, below a path.
        site.table["POST w.example/base/v1/ephemeral"] = site.keep
        port.open("whisper", arguments={"secret": secret}, preferences={"serverUrl": "http://w.example/base/"})
        assert copied(port).startswith("http://w.example/base/get_secret?shared_secret_id=")
        port.open("whisper", arguments={"secret": secret}, preferences={"serverUrl": "javascript:1"}, error="Server Address Not Usable")


def test_whisper_form(data):
    site = Vault()
    with drive("whisper", data, site, {CLIPBOARD: ""}) as port:
        session, view = port.open("whisper-form", preferences={"defaultDuration": "24h"})
        assert (field(view, "duration")["defaultValue"], field(view, "selfDestruct")["defaultValue"]) == ("24h", True) and "secret" in fields(view)
        press(port, session, view, "Create Secret", secret=" ", duration="24h", error="Nothing to Share")
        view = change(port, session, view, "mode", "multivalue")
        assert "row-0-key" in fields(view) and "secret" not in fields(view)
        for title in ("Add Entry", "Add Section", "Add Entry to Last Section", "Add Section", "Remove Last Section"):
            view = press(port, session, view, title)
        assert [name for name in fields(view) if name.startswith(("row", "s"))] == ["row-0-key", "row-0-value", "row-1-key", "row-1-value", "section-0-name", "s0-r0-key", "s0-r0-value", "s0-r1-key", "s0-r1-value", "selfDestruct"]
        given = {"mode": "multivalue", "duration": "30m", "selfDestruct": False, "row-0-key": "zulu", "row-0-value": "1", "row-1-key": "zulu", "row-1-value": " два ", "section-0-name": "db",
                 "s0-r0-key": "user", "s0-r0-value": "admin", "s0-r1-key": "pass", "s0-r1-value": 'p"w'}
        view = press(port, session, view, "Create Secret", error="is there twice", **given)
        assert not site.calls
        given["row-1-key"] = "alpha"
        port.effects[COPY] = False
        page = press(port, session, view, "Create Secret", **given)
        assert f"https://{W}/get_secret?shared_secret_id=" in says(page), "the link is not lost when it cannot be copied"
        port.effects[COPY] = True
        press(port, session, page, "Copy Link")
        link = copied(port)
        reply = press(port, session, back(port, session, page), "Create Secret", **given)
        leaves(port, reply, "It expires in 30 minutes and can be opened more than once")
        # The same extension reads what it made, with the values in their order.
        session, view = port.open("retrieve-secret")
        view = press(port, session, view, "Retrieve Secret", link=link)
        assert titles(view) == ["zulu", "alpha", "db › user", "db › pass"] and not called(port, ASK), "a link that goes on working needs no question"
        press(port, session, view, "Copy Value", "alpha")
        assert copied(port) == " два "
        press(port, session, view, "Copy All as JSON")
        assert copied(port) == '{"zulu":"1","alpha":" два ","db":{"user":"admin","pass":"p\\"w"}}'


def test_whisper_retrieves_once(data):
    site = Vault()
    site.put(UID, PLAIN[2])
    with drive("whisper", data, site, {CLIPBOARD: share_link(), PASTE: True}) as port:
        session, view = port.open("retrieve-secret")
        assert field(view, "link")["defaultValue"] == share_link() and not site.calls
        port.effects[CLIPBOARD] = "my password"
        assert field(port.open("retrieve-secret")[1], "link")["defaultValue"] == ""
        for bad in ("", "привет 👋", "https://w.example/", f"http://{W}/get_secret?shared_secret_id={UID}#k=abc", "x" * 20_000):
            view = press(port, session, view, "Retrieve Secret", link=bad, error="Check the Link")
        assert not site.calls
        view = press(port, session, view, "Retrieve Secret", link=share_link().split("#")[0], error="Key Missing")
        port.say["response"] = 0
        press(port, session, view, "Retrieve Secret", link=share_link())
        assert called(port, ASK)[-1]["title"] == "Reveal this secret?" and site.fetched() == 0
        port.say["response"] = 1
        site.down = (500, "<h1>x</h1>")
        view = press(port, session, view, "Retrieve Secret", link=share_link(), error="Service Trouble")
        assert site.fetched() == 0
        site.down = None
        page = press(port, session, view, "Retrieve Secret", link=share_link())
        assert site.fetched() == 1 and "••••" in says(page) and "s3cret" not in text(page) and tags(page["root"]) == ["End-to-end, decrypted here"]
        page = press(port, session, page, "Show Secret")
        assert PLAIN[0] in says(page)
        port.effects[COPY] = False
        press(port, session, page, "Copy Secret", error="could not write")
        port.effects[COPY] = True
        press(port, session, page, "Copy Secret")
        assert copied(port) == PLAIN[0]
        press(port, session, page, "Paste Secret")
        assert called(port, PASTE)[-1]["text"] == PLAIN[0]
        port.effects[PASTE] = RuntimeError("no window")
        page = press(port, session, page, "Paste Secret", error="Not Pasted")
        assert PLAIN[0] in says(page), "the secret stays on the screen"
        assert site.fetched() == 1
        view = press(port, session, back(port, session, page), "Retrieve Secret", link=share_link(), error="Link Not Available")
        assert PLAIN[1] not in json.dumps(site.calls), "the key is not sent"

        # The wrong key: the server has deleted the secret, so the encrypted text is kept.
        site.put(UID, SEVERAL[2])
        page = press(port, session, view, "Retrieve Secret", link=share_link())
        assert "does not belong to this secret" in text(page) and page["root"]["type"] == "Form"
        page = press(port, session, page, "Decrypt", key="ключ", error="Still Encrypted")
        page = press(port, session, page, "Decrypt", key=share_link(key=SEVERAL[1]))
        assert titles(page) == ["zulu", "alpha", "db › user", "db › pass"] and site.fetched() == 2 and "admin" not in text(page)
        assert item(press(port, session, page, "Show Values"), "db › user")["subtitle"] == "admin"
        assert titles(port.search(session, "DB")) == ["db › user", "db › pass"]
        searches_oddly(port, session)

        # Servers of old versions: one that cannot say what it has, and a secret it encrypted itself.
        site.put(UID, "old way", once=False, sealed=False)
        site.table[f"GET {W}/secret/{UID}/meta"] = (404, "")
        session, view = port.open("retrieve-secret")
        asked = len(called(port, ASK))
        page = press(port, session, view, "Retrieve Secret", link=share_link())
        assert len(called(port, ASK)) == asked + 1 and tags(page["root"]) == ["By the server (old kind)"]


# --- awork -------------------------------------------------------------------------------------

def gid(number):
    return f"00000000-0000-4000-8000-{number:012x}"


A = "api.awork.com/api/v1/"
AWORK = {"clientId": "client-1", "clientSecret": "awork-secret-9"}
AWORK_SECRETS = ["awork-secret-9", "awork-code-1", "awork-token-1", "awork-token-2", "awork-refresh-1", "awork-refresh-2"]
P, Q, WORK, DESIGN, TODO, DONE, SPRINT = gid(1), gid(2), gid(0x21), gid(0x22), gid(0x31), gid(0x32), gid(0x41)
ANNA, LI, ME, BRIDGE, TEA, PART = gid(0x51), gid(0x52), gid(0x99), gid(0x101), gid(0x102), gid(0x103)


class Awork(Site):
    """The service with one valid token. Everything except the sign-in needs it."""

    def __init__(self):
        self.good, self.refuses = "awork-token-1", None
        project = {"name": "Мост", "isBillableByDefault": True}
        bridge = {"id": BRIDGE, "name": "Строить 👋", "taskIdentifier": "MST-1", "projectId": P, "project": project, "typeOfWorkId": DESIGN, "taskStatus": {"type": "progress"}, "baseType": "projecttask"}
        tea = {"id": TEA, "name": "Купить чай", "projectId": None, "typeOfWorkId": WORK, "taskStatus": {"type": "todo"}, "baseType": "private"}
        part = {"id": PART, "name": "Часть", "taskIdentifier": "MST-2", "projectId": P, "project": project, "parentId": BRIDGE, "typeOfWorkId": WORK, "taskStatus": {"type": "todo"}}
        full = {**bridge, "taskStatusId": TODO, "description": "Старое", "isPrio": False, "startOn": "2026-12-30T00:00:00Z", "dueOn": None, "plannedDuration": 5400,
                "lists": [{"id": SPRINT, "isPrimary": True}], "assignees": [{"userId": ANNA, "firstName": "Анна"}]}
        super().__init__({f"POST {A}accounts/token": self.token} | {f"{method} {A}{path}": self.guarded(answer) for (method, path), answer in {
            ("GET", "users/me"): {"id": ME, "workspace": {"url": "https://team.awork.example/"}},
            ("GET", "projects"): self.projects, ("GET", "typeofwork"): [{"id": WORK, "name": "Работа"}, {"id": DESIGN, "name": "Design"}, {"id": "bad", "name": "Odd"}],
            ("GET", "me/allavailabletasks"): [bridge, tea, part], ("GET", "me/assignedtasks"): [bridge], ("GET", "me/privatetasks"): [tea],
            ("GET", f"projects/{P}/projecttasks"): [bridge, part], ("GET", f"projects/{Q}/projecttasks"): [],
            ("GET", f"tasks/{BRIDGE}"): full, ("GET", "me/privatetasks/taskstatuses"): [{"id": TODO, "name": "Open"}],
            ("GET", f"projects/{P}/taskstatuses"): [{"id": DONE, "name": "Done", "order": 2}, {"id": TODO, "name": "To do", "order": 1}],
            ("GET", f"projects/{Q}/taskstatuses"): [{"id": TODO, "name": "To do"}], ("GET", f"projects/{Q}/tasklists"): [], ("GET", f"projects/{Q}/members"): (403, {}),
            ("GET", f"projects/{P}/tasklists"): [{"id": SPRINT, "name": "Sprint"}, {"id": gid(0x42), "name": "Old", "isArchived": True}],
            ("GET", f"projects/{P}/members"): [{"userId": LI, "firstName": "Li"}, {"userId": ANNA, "firstName": "Анна"}],
            ("POST", "tasks"): (201, {"id": gid(0x110), "name": "x", "taskIdentifier": "MST-10"}), ("POST", f"tasks/{gid(0x110)}/setassignees"): (204, ""),
            ("PUT", f"tasks/{BRIDGE}"): full, ("POST", "tasks/changestatuses"): (204, ""), ("POST", "timeentries"): (201, {"id": gid(0x200)}),
        }.items()})

    def guarded(self, answer):
        return lambda query, body, headers: (401, "") if headers.get("authorization") != f"Bearer {self.good}" else answer(query) if callable(answer) else answer

    def projects(self, query):
        if query.get("page") == "2":
            return [{"id": gid(3), "name": "Page two"}]
        rows = [{"id": P, "name": "Мост", "projectKey": "MST", "company": {"name": "Студия"}, "projectStatus": {"type": "progress"}, "isBillableByDefault": True}, {"id": Q, "name": "Дом", "isBillableByDefault": False}, {"id": "../x"}]
        return 200, rows, {"aw-totalitems": "150" if query["pageSize"] == "100" else "2"}

    def token(self, _, form, headers):
        assert headers["authorization"] == "Basic " + b64encode(b"client-1:awork-secret-9").decode()
        if self.refuses:
            return self.refuses
        if form["grant_type"] == "authorization_code":
            assert (form["client_id"], form["redirect_uri"], form["code"], len(form["code_verifier"])) == ("client-1", "http://localhost/awork", "awork-code-1", 64), form
            return {"access_token": "awork-token-1", "refresh_token": "awork-refresh-1", "expires_in": 86400}
        assert form == {"grant_type": "refresh_token", "refresh_token": "awork-refresh-1"}
        return {"access_token": "awork-token-2", "refresh_token": "awork-refresh-2", "expires_in": 86400}

    def changes(self):
        return [(key.replace(A, ""), body) for key, _, body, _ in self.calls if not key.startswith("GET") and not key.endswith("accounts/token")]


def awork_sign_in(port, command="projects"):
    session, view = port.open(command, preferences=AWORK)
    view = press(port, session, view, "Open Sign-In Page")
    state = dict(parse_qsl(urlsplit(opened(port)).query))["state"]
    return session, press(port, session, view, "Finish Sign-In", codeSecret=f"http://localhost/awork?code=awork-code-1&state={state}")


def test_awork_signs_in(data):
    site = Awork()
    with drive("awork", data, site, secrets=AWORK_SECRETS) as port:
        _, view = port.open("projects", preferences={"clientId": "client-1"})
        assert "Client Secret Needed" in says(view) and "Open Settings" in offers(view)
        _, view = port.open("projects", preferences={**AWORK, "redirectUrl": "javascript:1"})
        assert "Redirect Address Needed" in says(view)
        port.open("newAiThread", preferences=AWORK, error="Not Signed In")
        session, view = port.open("projects", preferences=AWORK)
        assert "Sign in to awork" in says(view) and not site.calls
        view = press(port, session, view, "Open Sign-In Page")
        page, asked = opened(port).split("?")[0], dict(parse_qsl(urlsplit(opened(port)).query))
        assert page == "https://api.awork.com/api/v1/accounts/authorize" and (asked["client_id"], asked["redirect_uri"], asked["scope"], asked["code_challenge_method"]) == ("client-1", "http://localhost/awork", "offline_access", "S256")
        assert "client_secret" not in asked, "the secret is not put into the address"
        for bad, words in [("привет", "whole address"), ("http://localhost/awork?code=awork-code-1&state=other", "does not belong"), (f"http://localhost/awork?error=access_denied&state={asked['state']}", "refused")]:
            view = press(port, session, view, "Finish Sign-In", codeSecret=bad, error="Check the Form")
            assert words in field(view, "codeSecret")["error"]
        site.refuses = (400, {"error": "invalid_grant"})
        address = f"http://localhost/awork?code=awork-code-1&state={asked['state']}"
        press(port, session, view, "Finish Sign-In", codeSecret=address, error="Refused the Sign-In")
        site.refuses = None
        # The window may close while the browser is in front.
        session, view = port.open("projects", preferences=AWORK)
        view = press(port, session, view, "Finish Sign-In", codeSecret=address)
        assert titles(view) == ["Мост", "Дом"] and extras(view, "Мост") == ["MST"] and item(view, "Мост")["subtitle"] == "Студия"
        press(port, session, view, "Open in Browser", "Мост")
        press(port, session, view, "Copy URL to Clipboard", "Дом")
        assert (opened(port), copied(port)) == ("https://team.awork.example/projects/MST", f"https://team.awork.example/projects/{Q}")
        press(port, session, view, "Copy Project Mail Address", "Мост")
        assert copied(port) == f"project-{P}@hello.awork.com"
        assert "projectStatus/type ne 'closed'" == site.sent("v1/projects")[-1][1]["filterby"]
        view = more(port, session)
        assert titles(view) == ["Мост", "Дом", "Page two"]
        port.search(session, "L'été 👋")
        assert "substringof('L''été 👋',name)" in site.calls[-1][1]["filterby"]
        view = searches_oddly(port, session)
        # A token that ended early is replaced once, for all requests of a page together.
        site.good, before = "awork-token-2", len(site.sent("accounts/token"))
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Мост", "Дом"] and len(site.sent("accounts/token")) == before + 1
        port.open("newAiThread", preferences=AWORK, arguments={"prompt": "Что дальше? 👋"})
        assert opened(port) == "https://team.awork.example/ai?prompt=" + quote("Что дальше? 👋")
        port.open("newAiThread", preferences=AWORK)
        assert opened(port) == "https://team.awork.example/ai"
        # A renewal that is turned down leads back to the sign-in.
        site.good, site.refuses = "other", (400, {"error": "invalid_grant"})
        view = press(port, session, view, "Refresh")
        assert "Signed Out" in says(view)
        view = press(port, session, view, "Refresh")
        assert "Sign in to awork" in says(view)
        site.good, site.refuses = "awork-token-1", None
        session, view = awork_sign_in(port)
        view = press(port, session, view, "Sign Out", "Мост")
        assert "Sign in to awork" in says(view)
    assert not list((data / "store").glob("*.protected"))


def test_awork_tasks(data):
    site = Awork()
    with drive("awork", data, site, secrets=AWORK_SECRETS) as port:
        awork_sign_in(port)
        session, view = recovers(port, site, "tasks", preferences=AWORK)
        assert titles(view) == ["Строить 👋", "Купить чай", "Часть"] and list(choices(view)) == ["All", "New Tasks", "My Tasks", "Private Tasks", "Мост (MST)", "Дом"]
        assert "Create Subtask" in offers(view, "Строить 👋") and "Create Subtask" not in offers(view, "Часть") + offers(view, "Купить чай")
        assert item(view, "Купить чай")["subtitle"] == "Private task" and extras(view, "Часть") == ["MST-2"]
        press(port, session, view, "Copy Task ID", "Строить 👋")
        press(port, session, view, "Open in Browser", "Купить чай")
        assert (copied(port), opened(port)) == ("MST-1", f"https://team.awork.example/tasks/{TEA}")
        view = choose(port, session, view, "Мост (MST)")
        assert titles(view) == ["Строить 👋", "Часть"] and site.sent(f"projects/{P}/projecttasks")
        view = choose(port, session, view, "Дом")
        assert "No Tasks Found" in says(view)
        view = choose(port, session, view, "Private Tasks")
        assert titles(view) == ["Купить чай"]
        searches_oddly(port, session)
        for command, path, wanted in [("newTasks", "me/assignedtasks", ["Строить 👋"]), ("myTasks", "me/assignedtasks", ["Строить 👋"]), ("privateTasks", "me/privatetasks", ["Купить чай"])]:
            _, view = port.open(command, preferences=AWORK)
            assert titles(view) == wanted and site.sent(path)[-1][1]["filterby"].startswith("taskStatus/type ne 'done'")
            assert ("assignedOnFrom" in site.sent(path)[-1][1]) == (command == "newTasks")
        port.open("tasks", preferences={**AWORK, "showDoneTasks": True})
        assert "filterby" not in site.sent("me/allavailabletasks")[-1][1]
        session, view = port.open("projects", preferences=AWORK)
        view = press(port, session, view, "Show Project Tasks", "Мост")
        assert titles(view) == ["Строить 👋", "Часть"]
        assert titles(back(port, session, view)) == ["Мост", "Дом"]


NEW_TASK = {"name": " Новая 👋 ", "notes": "Детали", f"status-{P}": TODO, f"list-{P}": SPRINT, f"people-{P}": ["Li", "Анна"], "start": "2026-12-30", "due": "2026-12-30", "effort": "1h", "prio": True}


def test_awork_creates_a_task(data):
    site = Awork()
    with drive("awork", data, site, secrets=AWORK_SECRETS) as port:
        awork_sign_in(port)
        session, view = recovers(port, site, "createTask", preferences=AWORK)
        assert "list-" not in fields(view) and entries(view, "status-") == [(TODO, "Open")] and [title for _, title in entries(view, "project")] == ["No project (private task)", "Мост (MST)", "Дом"]
        view = press(port, session, view, "Create Task", error="Check the Form", name=" ", effort="soon", **{"status-": TODO})
        assert "name" in field(view, "name")["error"] and "1h 30m" in field(view, "effort")["error"] and not site.changes()
        reply = press(port, session, view, "Create Task", name="Чай", **{"status-": TODO})
        leaves(port, reply, "Created MST-10")
        assert site.changes() == [("POST tasks", {"name": "Чай", "isPrio": False, "baseType": "private", "typeOfWorkId": WORK, "taskStatusId": TODO})]

        site.calls.clear()
        session, view = port.open("createTask", preferences=AWORK)
        view = change(port, session, view, "project", Q)
        assert "project-master-data:read" in text(view) and f"people-{Q}" in fields(view), "a missing permission is named and the form goes on"
        site.table[f"GET {A}projects/{P}/taskstatuses"], kept = (503, "x"), site.table[f"GET {A}projects/{P}/taskstatuses"]
        view = change(port, session, view, "project", P, error="Service Trouble")
        assert field(view, "project")["value"] == Q
        site.table[f"GET {A}projects/{P}/taskstatuses"] = kept
        view = change(port, session, view, "project", P)
        assert entries(view, f"status-{P}") == [(TODO, "To do"), (DONE, "Done")] and entries(view, f"list-{P}")[1:] == [(SPRINT, "Sprint")]
        assert [name for name, _ in entries(view, f"people-{P}")] == ["Li", "Анна"] and entries(view, "parent")[1:] == [(BRIDGE, "Строить 👋 (MST-1)")]
        view = change(port, session, view, "parent", BRIDGE)
        assert field(view, "type")["value"] == DESIGN, "the type of work follows the parent"
        view = change(port, session, view, "start", "2026-12-30")
        assert field(view, "due")["value"] == "2026-12-30"
        view = change(port, session, view, "due", "2026-12-31")
        assert "value" not in field(view, "due"), "the day is suggested once"
        # An answer that never comes: nobody knows whether the task exists, so it is not sent again.
        post, site.table[f"POST {A}tasks"] = site.table[f"POST {A}tasks"], breaks
        view = press(port, session, view, "Create and Open in Browser", error="No Answer", **NEW_TASK)
        assert len(site.changes()) == 1 and field(view, "name")["defaultValue"] == NEW_TASK["name"]
        site.table[f"POST {A}tasks"] = (400, {"description": "The list is full 👋"})
        view = press(port, session, view, "Create and Open in Browser", error="The list is full 👋", **NEW_TASK)
        site.table[f"POST {A}tasks"] = post
        site.calls.clear()
        reply = press(port, session, view, "Create and Open in Browser", **NEW_TASK)
        assert reply["mode"] == "no-view" and opened(port) == "https://team.awork.example/tasks/MST-10"
        assert site.changes() == [("POST tasks", {"name": "Новая 👋", "description": "Детали", "isPrio": True, "startOn": "2026-12-30T00:00:00Z", "dueOn": "2026-12-30T00:00:00Z", "plannedDuration": 3600,
                                                  "baseType": "projecttask", "typeOfWorkId": DESIGN, "taskStatusId": TODO, "entityId": P, "parentId": BRIDGE, "lists": [{"id": SPRINT}]}),
                                  (f"POST tasks/{gid(0x110)}/setassignees", [ANNA, LI])]
        # The task exists even when the people could not be added.
        site.table[f"POST {A}tasks/{gid(0x110)}/setassignees"] = (403, {})
        session, view = port.open("projects", preferences=AWORK)
        view = press(port, session, view, "Create Task", "Мост")
        assert field(view, "project")["value"] == P
        view = press(port, session, view, "Create Task", **NEW_TASK)
        assert "without assignees" in text(view) and titles(view) == ["Мост", "Дом"], "back in the list it came from"


def test_awork_edits_a_task(data):
    site = Awork()
    with drive("awork", data, site, secrets=AWORK_SECRETS) as port:
        session, view = awork_sign_in(port, "tasks")
        form = press(port, session, view, "Edit Task", "Строить 👋")
        shown = {name: field(form, name)["defaultValue"] for name in ("name", "notes", "start", "due", "effort", "prio", f"status-{P}", f"list-{P}", f"people-{P}")}
        assert shown == {"name": "Строить 👋", "notes": "Старое", "start": "2026-12-30", "due": "", "effort": "1h 30m", "prio": False, f"status-{P}": TODO, f"list-{P}": SPRINT, f"people-{P}": ["Анна"]}
        view = press(port, session, form, "Save Task", **shown)
        assert not site.changes() and titles(view)[0] == "Строить 👋", "nothing changed, so nothing is sent"
        form = press(port, session, view, "Edit Task", "Строить 👋")
        kept, site.table[f"POST {A}tasks/changestatuses"] = site.table[f"POST {A}tasks/changestatuses"], (400, {"description": "Not allowed"})
        wanted = {**shown, "name": "Мост два", f"status-{P}": DONE}
        form = press(port, session, form, "Save Task", error="Your other changes up to this one are saved", **wanted)
        assert [key for key, _ in site.changes()] == [f"PUT tasks/{BRIDGE}", "POST tasks/changestatuses"]
        site.table[f"POST {A}tasks/changestatuses"] = kept
        site.calls.clear()
        view = press(port, session, form, "Save and Open in Browser", **wanted)
        assert site.changes() == [("POST tasks/changestatuses", [{"taskId": BRIDGE, "statusId": DONE}])], "only what was missing is sent"
        assert "Task saved" in text(view) and titles(view)[0] == "Строить 👋" and opened(port).endswith("/tasks/MST-1")


def test_awork_logs_time(data):
    site = Awork()
    with drive("awork", data, site, secrets=AWORK_SECRETS) as port:
        awork_sign_in(port)
        session, view = recovers(port, site, "logTime", preferences=AWORK)
        given = {"note": "Привет 👋", "date": "2026-12-24", "startTime": "9:05", "duration": "1,5h"}
        view = press(port, session, view, "Log Time", error="Check the Form", **{**given, "duration": "long", "startTime": "25:00"})
        assert field(view, "project")["error"] and field(view, "duration")["error"] and field(view, "startTime")["error"] and not site.changes()
        view = change(port, session, view, "task", BRIDGE)
        assert (field(view, "project")["value"], field(view, "type")["value"], field(view, "billable")["value"]) == (P, DESIGN, True)
        assert [value for value, _ in entries(view, "task")] == ["", BRIDGE, PART]
        view = change(port, session, view, "billable", False)
        kept, site.table[f"POST {A}timeentries"] = site.table[f"POST {A}timeentries"], (500, "<h1>x</h1>")
        view = press(port, session, view, "Log Time", error="Service Trouble", **given)
        site.table[f"POST {A}timeentries"] = kept
        site.calls.clear()
        leaves(port, press(port, session, view, "Log Time", **given), "Time logged")
        (key, body), = site.changes()
        assert key == "POST timeentries" and body.pop("timezone")
        assert body == {"note": "Привет 👋", "typeOfWorkId": DESIGN, "projectId": P, "taskId": BRIDGE, "StartDateLocal": "2026-12-24", "StartTimeLocal": "9:05", "Duration": 5400, "isBillable": False, "userId": ME}
        session, view = port.open("tasks", preferences=AWORK)
        view = press(port, session, view, "Log Time", "Купить чай")
        assert (field(view, "task")["value"], field(view, "project")["value"], field(view, "billable")["value"]) == (TEA, "", False)
        view = change(port, session, view, "project", Q)
        assert field(view, "task")["value"] == "" and entries(view, "task") == [("", "No task")]
        view = press(port, session, view, "Log Time", **given)
        assert "Time logged" in text(view) and len(titles(view)) == 3 and "taskId" not in site.changes()[-1][1]


# --- zeabur ------------------------------------------------------------------------------------

TOKEN, MAIL_KEY = "zeabur-token-for-tests", "zs_mail-key-for-tests"
ZEABUR = {"zeaburToken": TOKEN}
GRAPH = "POST api.zeabur.com/graphql"


class Cloud(Site):
    def __init__(self):
        self.tokens, self.result, self.changes = {TOKEN}, True, []
        super().__init__({GRAPH: self.graph})
        region = {"id": "hkg1", "country": "Hong Kong", "city": "Kowloon", "providerInfo": {"code": "AWS"}}
        self.projects = [{"_id": "65b2", "name": "Alpha", "iconURL": "javascript:1", "region": {"id": "server-s1", "providerInfo": {"code": "GENERIC"}}, "environments": [{"_id": "env2"}]},
                         {"_id": "65a1", "name": "Яблоко 🍎", "iconURL": None, "region": region, "environments": [{"_id": "env1"}]}, {"_id": "65c3", "name": "No environment", "environments": []}]

    def deployment(self, number, status, minutes):
        return {"node": {"_id": f"d{number}", "status": status, "commitMessage": f"Правка {number}", "createdAt": (datetime.now(timezone.utc) - timedelta(minutes=minutes, seconds=5)).isoformat()}}

    def graph(self, _, body, headers):
        query, given = body["query"], body["variables"]
        if "templates" in query:
            assert "authorization" not in headers, "the token is not sent where nobody asks for it"
            return {"data": {"templates": {"edges": [{"node": {"code": "ABC1", "name": "Блог", "description": "Write\nthings", "iconURL": "https://i.example/a.png", "deploymentCnt": 42, "services": [{"name": "a"}, {"name": "b"}]}}, {"node": None}]}}}
        if headers.get("authorization") not in {f"Bearer {token}" for token in self.tokens}:
            return {"data": None, "errors": [{"message": "no", "extensions": {"code": "UNAUTHORIZED"}}]}
        if query.startswith("mutation"):
            name = re.search(r"\{ (\w+)\(", query)[1]
            self.changes.append((name, given))
            return self.result if isinstance(self.result, (dict, tuple)) else {"data": {name: self.result}}
        if "projectUsage" in query:
            return {"data": {"projectUsage": {"usages": [{"usage": 1.25}, {"usage": 0.25}, {}]}}}
        if "servers {" in query:
            return {"data": {"servers": [{"_id": "s1", "name": "Сервер", "ip": "192.0.2.7", "country": "Japan", "city": "Tokyo"}, {"_id": "s2", "name": "Quiet"}]}}
        if "server(_id" in query:
            return {"data": {"server": {"status": {"isOnline": True, "totalCPU": 2000, "usedCPU": 150.4, "totalMemory": 4096, "usedMemory": 1024}}}} if given["server"] == "s1" else {"data": {"server": None}, "errors": [{"message": "x"}]}
        if "deployments(" in query:
            recent = {"edges": [self.deployment(2, "FAILED", 5), self.deployment(1, "RUNNING", 130)] if given["service"] == "svc1" else []}
            return {"data": {"recent": recent, "running": {"edges": recent["edges"][1:]}} if "running:" in query else {"recent": recent}}
        if "project(_id" in query:
            services = [{"_id": "svc1", "name": "web", "status": "RUNNING", "domains": [{"domain": "web.example.org"}]}, {"_id": "svc2", "name": "база", "status": "SUSPENDED", "domains": []}]
            return {"data": {"project": {"groups": [{"name": "data", "serviceIDs": ["svc2"]}], "services": services}}} if given["project"] != "65b2" else {"data": {"project": {"groups": [], "services": []}}}
        return {"data": {"projects": {"edges": [{"node": project} for project in self.projects]}}}


def test_zeabur_projects(data):
    site = Cloud()
    with drive("zeabur", data, site, secrets=[TOKEN]) as port:
        _, view = port.open("manage-projects")
        assert "Zeabur Token Needed" in says(view) and "Open Zeabur Settings" in offers(view) and not site.calls
        assert "Zeabur Token Not Accepted" in says(port.open("manage-projects", preferences={"zeaburToken": "other"})[1])
        gone = {"data": {"projects": None}, "errors": [{"message": "Too\nbusy"}]}
        session, view = recovers(port, site, "manage-projects", troubles=[*TROUBLES, ((200, gone), "Zeabur Refused This Too busy"), ((403, ""), "Not Accepted")], preferences=ZEABUR)
        assert titles(view) == ["Яблоко 🍎", "Alpha", "No environment"] and extras(view, "Яблоко 🍎") == ["$1.50", "AWS", "Hong Kong", "Kowloon"] and extras(view, "Alpha") == ["Free", "GENERIC"]
        assert "javascript" not in text(view) and "View Services" not in offers(view, "No environment")
        view = choose(port, session, view, "Project Name")
        assert titles(view) == ["Alpha", "No environment", "Яблоко 🍎"]
        assert titles(port.open("manage-projects", preferences=ZEABUR)[1])[0] == "Alpha", "the order is remembered"
        assert titles(port.search(session, "kowloon ЯБЛ")) == ["Яблоко 🍎"]
        view = searches_oddly(port, session)
        press(port, session, view, "Open Project Page", "Яблоко 🍎")
        press(port, session, view, "Copy Project Link", "Яблоко 🍎")
        assert opened(port) == copied(port) == "https://zeabur.com/projects/65a1"

        services = press(port, session, view, "View Services", "Яблоко 🍎")
        assert titles(services) == ["база", "web"] and extras(services, "база") == ["data", "SUSPENDED"] and "Open Service Domain" not in offers(services, "база")
        press(port, session, services, "Open Service Domain", "web")
        assert opened(port) == "https://web.example.org/" or opened(port) == "https://web.example.org"
        press(port, session, services, "Open Service Page", "web")
        assert opened(port) == "https://zeabur.com/projects/65a1/services/svc1?envID=env1"
        page = press(port, session, services, "View Deployments", "web")
        assert sections(page) == ["Latest Running Deployment", "History"] and titles(page) == ["RUNNING", "FAILED", "RUNNING"] and extras(page, "FAILED") == ["5 min ago"]
        press(port, session, page, "Open Deployment Page", "FAILED")
        assert opened(port) == "https://zeabur.com/projects/65a1/services/svc1/deployments/d2?envID=env1"
        assert titles(port.search(session, "правка 2")) == ["FAILED"]
        services = back(port, session, port.search(session, ""))

        # Every change asks first and is sent once.
        port.say["response"] = 0
        for title in ("Suspend Service", "Redeploy Service", "Restart Service", "Delete Service"):
            services = press(port, session, services, title, "web")
            assert title in called(port, ASK)[-1]["title"] and "web" in called(port, ASK)[-1]["title"]
        assert not site.changes
        port.say["response"] = 1
        ids = {"serviceID": "svc1", "environmentID": "env1"}
        for title, name, given in [("Suspend Service", "suspendService", ids), ("Redeploy Service", "redeployService", ids), ("Restart Service", "restartService", ids), ("Delete Service", "deleteService", {"id": "svc1"})]:
            services = press(port, session, services, title, "web")
            assert site.changes[-1] == (name, given), site.changes
        assert len(site.changes) == 4 and "The service was deleted" in text(services)
        for result, words in [(False, "Not Done"), ({"data": None, "errors": [{"message": "Locked 👋"}]}, "Locked 👋"), ((500, "x"), "Service Trouble")]:
            site.result, before = result, len(site.changes)
            services = press(port, session, services, "Restart Service", "web", error=words)
            assert len(site.changes) == before + 1
        site.result = True
        view = back(port, session, services)
        port.say["response"] = 0
        view = press(port, session, view, "Delete Project", "Alpha")
        before = len(site.changes)
        assert "Alpha" in called(port, ASK)[-1]["title"]
        port.say["response"] = 1
        view = press(port, session, view, "Delete Project", "Alpha")
        assert site.changes[before:] == [("deleteProject", {"id": "65b2"})] and "The project was deleted" in text(view)
        site.projects = []
        assert "No Projects Found" in says(press(port, session, view, "Refresh"))


def test_zeabur_servers(data):
    site = Cloud()
    with drive("zeabur", data, site, secrets=[TOKEN]) as port:
        session, view = recovers(port, site, "manage-servers", preferences=ZEABUR)
        assert titles(view) == ["Сервер", "Quiet"] and extras(view, "Сервер") == ["Online", "192.0.2.7", "Tokyo, Japan", "CPU 150 / 2000m", "Memory 1024 / 4096 MB"] and extras(view, "Quiet") == []
        press(port, session, view, "Copy IP Address", "Сервер")
        press(port, session, view, "Open Server Page", "Сервер")
        assert (copied(port), opened(port)) == ("192.0.2.7", "https://zeabur.com/servers/s1")
        press(port, session, view, "Buy Server", "Quiet")
        assert opened(port) == "https://zeabur.com/servers/buy"
        page = press(port, session, view, "View Server Projects", "Сервер")
        assert titles(page) == ["Alpha"]
        assert "No Projects Found" in says(press(port, session, back(port, session, page), "View Server Projects", "Quiet"))


DOCS = "GET raw.githubusercontent.com/ridemountainpig/raycast-zeabur-docs-api/main/"


def test_zeabur_templates_and_documentation(data):
    site = Cloud()
    pages = {"en-US": {"Start": {"Zebra": "https://zeabur.com/docs/zebra", "Apple": "https://zeabur.com/docs/apple"}, "Bad": {"x": "javascript:1", "y": 5}}, "zh-TW": {"入門": {"介紹": "https://zeabur.com/docs/zh-TW"}}}
    site.table |= {DOCS + "zeabur-docs-language.json": [{"locale": "en-US", "name": "English"}, {"locale": "zh-TW", "name": "繁體中文"}, 3], DOCS + "zeabur-docs.json": json.dumps(pages, ensure_ascii=False)}
    with drive("zeabur", data, site) as port:
        session, view = recovers(port, site, "search-templates")
        assert titles(view) == ["Блог"] and item(view, "Блог")["subtitle"] == "Write things" and extras(view, "Блог") == ["2 services", "⇩ 42"]
        press(port, session, view, "Deploy Template", "Блог")
        press(port, session, view, "Copy Template URL", "Блог")
        assert (opened(port), copied(port)) == ("https://zeabur.com/templates/ABC1/deploy", "https://zeabur.com/templates/ABC1")
        searches_oddly(port, session)
        session, view = recovers(port, site, "search-documentation")
        assert titles(view) == ["Zebra", "Apple"] and sections(view) == ["Start"], "the order of the documentation is kept"
        assert titles(port.search(session, "start app")) == ["Apple"]
        view = searches_oddly(port, session)
        view = choose(port, session, view, "繁體中文")
        assert titles(view) == ["介紹"]
        press(port, session, view, "Open in Browser", "介紹")
        press(port, session, view, "Copy Documentation URL", "介紹")
        assert opened(port) == copied(port) == "https://zeabur.com/docs/zh-TW"
        assert titles(port.open("search-documentation")[1]) == ["介紹"], "the language is remembered"


def test_zeabur_sends_email(data):
    site, mail = Cloud(), "POST api.zeabur.com/api/v1/zsend/emails"
    site.table |= {mail: {"id": "1", "status": "pending"}, f"{mail}/schedule": {"id": "2"}}
    mine = {"preferences": {**ZEABUR, "zeaburEmailApiKey": MAIL_KEY}}
    file = data / "Отчёт.txt"
    file.write_text("привет", encoding="utf-8")
    form = {"from": "me@my.example", "to": "a@b.example, имя@домен.example", "subject": "Привет 👋", "html": "", "text": "Line\nTwo", "cc": "c@b.example", "bcc": "", "replyTo": "", "enableSchedule": False,
            "attachments": [str(file)], "tags": "campaign:news"}
    with drive("zeabur", data, site, secrets=[TOKEN, MAIL_KEY]) as port:
        assert "Email API Key Needed" in says(port.open("send-email", preferences=ZEABUR)[1])
        session, view = port.open("send-email", **mine)
        view = press(port, session, view, "Send Email", error="Check the Form", **{**form, "to": "nobody", "subject": ""})
        assert "nobody" in field(view, "to")["error"] and field(view, "subject")["error"] and field(view, "text")["defaultValue"] == "Line\nTwo"
        view = press(port, session, view, "Send Email", error="Check the Form", **{**form, "attachments": [str(data / "none")]})
        assert field(view, "attachments")["error"]
        port.say["response"] = 0
        view = press(port, session, view, "Send Email", **form)
        question = called(port, ASK)[-1]["message"]
        assert all(part in question for part in ("me@my.example", "имя@домен.example", "CC: c@b.example", "Отчёт.txt", "Привет 👋")) and not site.sent("zsend")
        port.say["response"] = 1
        site.table[mail], kept = breaks, site.table[mail]
        view = press(port, session, view, "Send Email", error="not certain whether the email was sent", **form)
        assert len(site.sent("zsend")) == 1, "it is not sent again by itself"
        for answer, words in [((401, {}), "Key Not Accepted"), ((429, {}), "Limit Reached"), ((422, {"message": "Domain is not verified"}), "Domain is not verified"), ((500, "<h1>x</h1>"), "HTTP 500")]:
            site.table[mail] = answer
            view = press(port, session, view, "Send Email", error=words, **form)
        site.table[mail] = kept
        leaves(port, press(port, session, view, "Send Email", **form), "Email sent (status: pending)")
        _, _, body, headers = site.sent("zsend")[-1]
        assert headers["authorization"] == f"Bearer {MAIL_KEY}" and body == {
            "from": "me@my.example", "to": ["a@b.example", "имя@домен.example"], "cc": ["c@b.example"], "subject": "Привет 👋", "text": "Line\nTwo", "tags": {"campaign": "news"},
            "attachments": [{"filename": "Отчёт.txt", "content": b64encode("привет".encode()).decode(), "content_type": "text/plain"}]}
        session, view = port.open("send-email", **mine)
        view = change(port, session, view, "enableSchedule", True)
        later = {**form, "attachments": [], "enableSchedule": True}
        view = press(port, session, view, "Schedule Email", error="Check the Form", **later, scheduledAt="2020-01-01 10:00")
        assert "future" in field(view, "scheduledAt")["error"]
        leaves(port, press(port, session, view, "Schedule Email", **later, scheduledAt="2999-01-02T03:04:05Z"), "Email scheduled")
        assert site.calls[-1][0] == f"{mail}/schedule" and site.calls[-1][2]["scheduled_at"] == "2999-01-02T03:04:05.000Z"


def test_zeabur_uploads_a_folder(data):
    folder, outside = data / "Мой проект", data / "outside"
    for name, body in {"index.js": "console.log(1)", "src/Привет 👋.txt": "hi", ".env": "KEY=1", "node_modules/a.js": "x", ".git/config": "x", "dist/out.js": "x", ".gitignore": "dist/\n", "../outside/secret.txt": "top secret"}.items():
        (folder / name).parent.mkdir(parents=True, exist_ok=True)
        (folder / name).write_text(body, encoding="utf-8")
    try:
        (folder / "linked").symlink_to(outside, target_is_directory=True)
        linked = True
    except OSError:  # Windows asks for a right that the test user may not have
        linked = False
    site, storage, archives = Cloud(), "PUT storage.example.net/bucket/x", []

    def begin(_, body, headers):
        assert "authorization" not in headers and body["content_hash_algorithm"] == "sha256"
        archives.append(body)
        return {"presign_url": "https://storage.example.net/bucket/x?sig=presigned-for-tests", "upload_id": "up/1", "presign_header": {"Content-Type": ["application/zip"], "x-amz-meta": "1", "Host": "x"}, "presign_method": "PUT"}

    def store(query, body, headers):
        assert query == {"sig": "presigned-for-tests"} and headers["content-type"] == "application/zip" and headers["x-amz-meta"] == "1" and "authorization" not in headers
        assert b64encode(sha256(body).digest()).decode() == archives[-1]["content_hash"] and len(body) == archives[-1]["content_length"]
        archives.append(body)
        return 200, ""
    prepare = "POST api.zeabur.com/v2/upload/up/1/prepare"
    site.table |= {"POST api.zeabur.com/v2/upload": begin, storage: store, prepare: {"url": "https://zeabur.com/uploads/up1"}}
    with drive("zeabur", data / "run", site, {SELECTION: [str(folder)]}, secrets=["presigned-for-tests"]) as port:
        session, view = port.open("deploy-project")
        assert Path(field(view, "folders")["defaultValue"][0]).name == "Мой проект"
        port.effects[SELECTION] = RuntimeError("nothing selected")
        assert field(port.open("deploy-project")[1], "folders")["defaultValue"] == []
        for bad in ([], [str(data / "none")], [str(folder / "index.js")], [Path(folder).anchor]):
            view = press(port, session, view, "Look at the Files", folders=bad, error="Cannot Send This Folder")
        plan = press(port, session, view, "Look at the Files", folders=[str(folder)])
        names = [".env", ".gitignore", "index.js", "src/Привет 👋.txt"]
        assert all(name in says(plan) for name in names) and "may hold passwords or keys" in says(plan) and "node_modules" not in says(plan) and "secret.txt" not in says(plan)
        shown = facts(plan["root"])
        assert (shown["Files"], shown["Links Not Followed"]) == ("4", "1" if linked else "0") and shown["Folder"].endswith("Мой проект") and not site.calls
        port.say["response"] = 0
        plan = press(port, session, plan, "Upload to Zeabur")
        assert "4 files" in called(port, ASK)[-1]["message"] and not site.calls
        port.say["response"] = 1
        (folder / "new.txt").write_text("new", encoding="utf-8")
        plan = press(port, session, plan, "Upload to Zeabur", error="Nothing Was Sent")
        assert not site.calls, "nothing is sent that was not on the list"
        plan = press(port, session, back(port, session, plan), "Look at the Files", folders=[str(folder)])
        site.table[storage] = (403, "<Error/>")
        plan = press(port, session, plan, "Upload to Zeabur", error="Upload Refused")
        assert not site.sent("prepare")
        site.table[storage], site.table[prepare] = store, {"url": "https://zeabur.com.evil.example/x"}
        plan = press(port, session, plan, "Upload to Zeabur", error="Unreadable Answer")
        assert not called(port, OPEN)
        site.table[prepare] = {"url": "https://zeabur.com/uploads/up1"}
        port.effects[OPEN], before = False, len(site.calls)
        page = press(port, session, plan, "Upload to Zeabur", error="could not open")
        assert len(site.calls) == before + 3 and site.calls[-1][2] == {"upload_type": "new_project"} and "The files are at Zeabur" in says(page), "the upload is not lost"
        port.effects[OPEN] = True
        press(port, session, page, "Continue on Zeabur")
        assert opened(port) == "https://zeabur.com/uploads/up1"
        with ZipFile(BytesIO(archives[-1])) as made:
            assert sorted(made.namelist()) == sorted([*names, "new.txt"]) and made.read("src/Привет 👋.txt") == b"hi"


def tray(port, key):
    """The newest menu of an item."""
    return [params for params in called(port, SET) if params["resourceId"] == key][-1]["items"]


def click(port, key, title, error=None):
    def every(rows):
        for row in rows:
            yield row
            yield from every(row.get("items") or [])
    entry = next(row for row in every(tray(port, key)) if row["title"] == title)
    return port.request("background.event", resourceId=key, actionId=entry["id"], error=error)


def until(port, key, ready):
    """Serves the background work until `ready()`."""
    end = time.time() + 15
    while not ready():
        assert time.time() < end, f"nothing happened: {port.calls[-3:]}"
        port.request("background.event", resourceId=key, actionId="old", error="no longer available")
        time.sleep(0.05)


def named(rows):
    return [row["title"] for row in rows]


def test_zeabur_menu_bar(data):
    site, other = Cloud(), "second-token-for-tests"
    effects = {SET: True, REMOVE: True, RETAIN: {"retained": True}, RELEASE: {"retained": False}}
    first, second = "menu-bar-projects", "menu-bar-deployment"
    with drive("zeabur", data, site, effects, [TOKEN, other]) as port:
        port.open("menu-bar-projects", error="Zeabur Token Needed")
        assert not called(port, SET)
        port.open("menu-bar-projects", preferences=ZEABUR)
        rows = tray(port, first)
        assert named(rows) == ["Open Dashboard", "-", "Projects", "Alpha", "Яблоко 🍎", "No environment", "-", "Refresh Now", "Open Settings", "Remove This Item"], named(rows)
        assert named(rows[4]["items"]) == ["Open Project", "-", "web", "база"] and named(rows[3]["items"])[-1] == "No services"
        assert called(port, RETAIN)[0]["key"] == first and called(port, RETAIN)[0]["durable"] is True
        click(port, first, "web")
        assert opened(port) == "https://zeabur.com/projects/65a1/services/svc1?envID=env1"
        port.open("menu-bar-deployment", preferences=ZEABUR)
        rows = named(tray(port, second))
        assert rows[0] == "Recent Deployments" and "web" in rows[1] and "Яблоко 🍎" in rows[1] and rows[1].endswith("failed") and rows[2].endswith("running"), rows
        click(port, second, rows[1])
        assert opened(port).endswith("/services/svc1/deployments/d2?envID=env1")
        site.down = (503, "x")
        for key in (first, second):
            click(port, key, "Refresh Now")
            assert "has problems" in tray(port, key)[0]["title"]
        site.down = None
        click(port, first, "Refresh Now")
        assert "Alpha" in named(tray(port, first))
        click(port, second, "Open Settings")
        assert called(port, SETTINGS)
        # A new token reaches the items when a command with a window opens.
        site.tokens, site.projects = {other}, site.projects[:1]
        port.open("manage-projects", preferences={"zeaburToken": other})
        until(port, first, lambda: "Яблоко 🍎" not in named(tray(port, first)) and "Alpha" in named(tray(port, first)))
    # The app starts again and hands the item back.
    with drive("zeabur", data, site, effects, [TOKEN, other]) as port:
        port.request("background.activate", key=first, data={})
        until(port, first, lambda: called(port, SET))
        assert "Alpha" in named(tray(port, first))
        click(port, first, "Remove This Item")
        assert called(port, REMOVE)[-1]["resourceId"] == first and called(port, RELEASE)[-1]["key"] == first
        port.request("background.activate", key=second, data={})
        until(port, second, lambda: any(params["resourceId"] == second for params in called(port, SET)))
        click(port, second, "Remove This Item")
    assert not list((data / "store").glob("*.protected"))


if __name__ == "__main__":
    run(globals())
