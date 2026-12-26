"""Protocol tests for the web-02 lane. Run through tools/remote.py.

Every request goes to a local server and every link, copy, paste, AI prompt and question to this
file, so nothing here can reach an account, a browser or the clipboard.
"""
import base64
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import struct
import sys
import time
from urllib.parse import parse_qs, parse_qsl, quote, unquote, urlsplit
import zlib

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "д" * 5000
DOWN = (503, "<h1>down</h1>")


# --- helpers ----------------------------------------------------------------------------------

class Site:
    """Canned answers by "METHOD host/path". An answer is JSON data, a finished (status, body), or
    a function of (query, body, headers) that returns one of these."""

    def __init__(self, table=None):
        self.table, self.down, self.calls = table or {}, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        form = "form-urlencoded" in headers.get("content-type", "")
        sent = None if not body else dict(parse_qsl(body.decode())) if form else json.loads(body)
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

    def changes(self):
        """Everything but reads and sign-ins."""
        return [call for call in self.calls if not call[0].startswith("GET ") and "/oauth2/" not in call[0]]


@contextmanager
def drive(data, slug, site=None, secrets=(), env=None):
    """A running extension. `port.say["response"]` answers its questions. Afterwards no secret may
    be in a view, a host call or a file."""
    say = {"response": 1}
    host = {name: True for name in ["host.shell.open", "host.shell.reveal", "host.clipboard.write", "host.clipboard.pasteText",
                                    "host.settings.open", "host.tray.set", "host.tray.remove"]}
    host |= {"host.background.retain": {"retained": True}, "host.background.release": {"retained": False},
             "host.dialog.confirm": lambda _: dict(say)}
    with web(site or Site()) as (origin, _), Port(BINS, LANE, slug, data, host, origin, env) as port:
        replies, inner = [], port.request

        def request(method, **params):
            reply = inner(method, **params)
            replies.append(reply)
            if isinstance(reply, dict) and "root" in reply:
                port.now[params.get("sessionId")] = reply
            return reply
        port.say, port.request, port.now = say, request, {}
        yield port
        shown = json.dumps([replies, port.calls], ensure_ascii=False)
        for secret in secrets:
            assert secret not in shown, f"{secret} was shown"
    for file in data.rglob("*"):
        for secret in secrets if file.is_file() else ():
            assert secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


def row(view, title, kind="List.Item"):
    found = [i for i in items(view, kind) if i["title"] == title]
    assert found, f"No row {title!r} in {titles(view, kind)}"
    return found[0]


def press(port, session, view, title, at=None, kind="List.Item", **values):
    """Presses an action of the row `at`, or of the whole screen. Every reply with a view replaces
    the one before it, so the action is looked up in what the user sees now, not in `view`."""
    view = port.now[session]
    return port.act(session, action(view, title, at and row(view, at, kind)), **values)


def offered(view, at=None, kind="List.Item"):
    """The titles of the actions of a row, or of the whole screen."""
    ids = row(view, at, kind)["actionIds"] if at else view["root"]["props"]["actionIds"]
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in ids]


def dropdown(view):
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Dropdown")


def choices(view):
    return [n["props"]["title"] for n in dropdown(view)["children"]]


def choose(port, session, view, value):
    """Another choice in the menu beside the search field."""
    return port.act(session, dropdown(port.now[session])["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, port.now[session]["root"]["props"]["backActionId"])


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def notice(reply):
    """What the app tells the user besides the view."""
    said = [effect.get("title") or "" for effect in reply.get("effects") or []]
    return " ".join([*said, reply.get("message") or ""]).strip()


def extras(item):
    return [extra["text"] for extra in item.get("accessories") or []]


def part(view, title=None):
    """The view, or its row called `title`."""
    root = view["root"]
    return next(n for n in nodes(root) if n["type"] == "List.Item" and n["props"]["title"] == title) if title else root


def beside(view, title):
    """The text beside a row."""
    return next(n["props"]["markdown"] for n in nodes(part(view, title)) if n["type"] == "List.Item.Detail").replace("\\", "")


def facts(view, title=None):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(part(view, title)) if n["type"].endswith("Metadata.Label")}


def sections(view):
    return {n["props"]["title"]: [c["props"]["title"] for c in n["children"]] for n in nodes(view["root"]) if n["type"].endswith(".Section")}


def says(view):
    """The text of an empty list or of a Detail."""
    root = view["root"]
    if root["type"] == "Detail":
        return root["props"]["markdown"].replace("\\", "")
    return " ".join(f"{e['title']} {e['description']}" for kind in ["List", "Grid"] for e in items(view, f"{kind}.EmptyView"))


def fields(view):
    assert view["root"]["type"] == "Form", view["root"]["type"]
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def field(view, name):
    """The field whose id starts with `name`."""
    return next(props for key, props in fields(view).items() if key.split("-")[0] == name)


def options(view, name):
    node = next(n for n in nodes(view["root"]) if (n["props"].get("id") or "").split("-")[0] == name)
    return [c["props"]["value"] for c in node["children"]]


def submit(port, session, view, title, error=None, **typed):
    """Presses a button of a form as the app does: only a submit sends what is in the fields."""
    view = port.now[session]
    button = next(a for a in view["actions"] if a["title"] == title)
    assert button["kind"] == "submit-form", f"{title} would not send the form"
    values = {key: props.get("value", props.get("defaultValue", "")) for key, props in fields(view).items()}
    for name, value in typed.items():
        values[next(key for key in values if key.split("-")[0] == name)] = value
    return port.act(session, button["id"], error=error, **values)


def told(port, method):
    return [params for name, params in port.calls if name == method]


def opened(port):
    return [params.get("target") or params["url"] for params in told(port, "host.shell.open")]


def copied(port):
    return told(port, "host.clipboard.write")[-1]["text"]


def asked(port):
    return told(port, "host.dialog.confirm")


def until(port, done):
    """Serves the background work of the extension until `done`."""
    while not done():
        frame = port._frame(20)
        if frame["type"] == "request":
            port._serve(frame)


def fails_then_recovers(port, site, command, type_text=None, **options):
    """Opens a command while the service is broken in several ways, then again when it works."""
    session = view = None
    for down, words in [(DOWN, "HTTP 503"), ((200, "no json"), "cannot read"), ((200, "[" * 100_000), "cannot read"), ((404, "[]"), "404"), ((429, {}, {"Retry-After": "60"}), "limits")]:
        site.down = down
        if session is None:
            session, view = port.open(command, **options)
            view = port.search(session, type_text) if type_text else view
        else:
            view = press(port, session, view, "Refresh")
        assert words in says(view), (words, says(view))
        assert "<h1>" not in json.dumps(view)
        assert not type_text or view["root"]["props"]["searchText"] == type_text, "the search field stays"
    site.down = None
    return session, press(port, session, view, "Refresh")


def png(side, rows=None):
    """A red square."""
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    raw = (b"\0" + b"\xff\0\0" * side) * side
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", side, side, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


# --- rateyourmusic-search ---------------------------------------------------------------------

def test_rateyourmusic(data):
    with drive(data, "rateyourmusic-search") as port:
        for query, category, expected in [
            ("Кино & co", "", "search?searchterm=%D0%9A%D0%B8%D0%BD%D0%BE%20%26%20co"), ("a#b", "artist", "search?searchterm=a%23b&searchtype=a"),
            ("👋", "release", "search?searchterm=%F0%9F%91%8B&searchtype=l"), ("../x?y", "genre", "genre/..%2Fx%3Fy"),
        ]:
            _, reply = port.open("rym-search", arguments={"query": query, "category": category})
            assert opened(port)[-1] == f"https://rateyourmusic.com/{expected}" and "Opened" in notice(reply)
        port.open("rym-search", arguments={"query": "  "}, error="Type what to search for")
        port.open("rym-search", arguments={"query": LONG})
        assert len(opened(port)) == 5 and len(opened(port)[-1]) < 4096


# --- lgtmeow ----------------------------------------------------------------------------------

def test_lgtmeow(data):
    pictures = [{"id": 7, "imageUrl": "https://img.example/7.webp"}, {"id": 8, "imageUrl": "http://img.example/8.webp"}, {"id": 9}, None]
    site = Site({"GET lgtmeow.com/api/lgtm-images": lambda *_: list(pictures)})
    with drive(data, "lgtmeow", site) as port:
        session, view = fails_then_recovers(port, site, "choose-lgtm-image")
        assert [(i["title"], i["content"]) for i in items(view, "Grid.Item")] == [("#7", "https://img.example/7.webp")], "only secure pictures"
        press(port, session, view, "Copy URL", "#7", "Grid.Item")
        markdown = "[![LGTMeow](https://img.example/7.webp)](https://lgtmeow.com)"
        assert copied(port) == markdown
        assert "Pasted" in notice(press(port, session, view, "Copy URL & Paste to Frontmost App", "#7", "Grid.Item"))
        assert told(port, "host.clipboard.pasteText") == [{"text": markdown}]
        port.effects["host.clipboard.pasteText"] = {"ok": False}
        press(port, session, view, "Copy URL & Paste to Frontmost App", error="could not paste")
        pictures[:] = []
        assert "No Pictures" in says(press(port, session, view, "Refresh"))


# --- clippyx ----------------------------------------------------------------------------------

def test_clippyx(data):
    here = data / "мои фото"
    here.mkdir()
    picture = here / "кот 1.png"
    picture.write_bytes(png(8))
    program = here / "setup.exe"
    program.write_bytes(b"MZ")
    found = [str(picture), str(program), "C:/gone/x.png", "bad\nname", 7]
    site = Site({f"POST localhost/{route}": lambda *_: list(found) for route in ["clip_text", "ebmed_text", "clip_image"]})
    images = {str(picture): png(900), str(program): b"MZ" * 10}

    def answer(method, host, path, *rest):
        name = unquote(path).removeprefix("/images/")
        if name != unquote(path) and not site.down:
            site.calls.append((f"{method} image", rest[0], None, {}))
            return (200, images[name]) if name in images else (404, {})
        return site(method, host, path, *rest)
    with drive(data / "own", "clippyx", answer) as port:
        session, view = port.open("caption")
        assert "Describe what" in says(view) and not site.calls, "nothing is asked before the user types"
        view = port.search(session, 'red "cat"')
        assert site.calls[0][2] == {"query": 'red "cat', "threshold": "0.2", "top_k": "5"}
        assert titles(view, "Grid.Item") == ["кот 1.png", "setup.exe", "x.png"]
        shown = row(view, "кот 1.png", "Grid.Item")["content"]
        assert shown.startswith("data:image/jpeg;base64,") and len(shown) < 40_000
        press(port, session, view, "Open in Local Viewer", "кот 1.png", "Grid.Item")
        assert opened(port) == [str(picture)]
        reveal = "Show in Explorer" if os.name == "nt" else "Reveal in Finder"
        press(port, session, view, reveal, "setup.exe", "Grid.Item")
        assert told(port, "host.shell.reveal") == [{"path": str(program)}]
        assert offered(view, "setup.exe", "Grid.Item") == [reveal, "Copy Image Path"], "a program is never started"
        press(port, session, view, "Open in Local Viewer", "x.png", "Grid.Item", error="not at this place")
        press(port, session, view, "Copy Image Path", "x.png", "Grid.Item")
        assert copied(port) == "C:/gone/x.png" and len(opened(port)) == 1

        for command, route in [("text", "ebmed_text"), ("similar", "clip_image")]:
            session, view = port.open(command, preferences={"threshold": "0,35", "topK": "2"})
            view = port.search(session, f'"{picture}"')
            assert site.sent(route)[-1][2] == {"query": str(picture), "threshold": "0.35", "top_k": "2"}
            assert len(items(view, "Grid.Item")) == 2
        fails_then_recovers(port, site, "caption", "кот")
        found[:] = []
        session, _ = port.open("caption")
        assert "No Pictures Found" in says(port.search(session, "x"))
        for wrong, words in [({"threshold": "2"}, "from 0 to 1"), ({"topK": "0"}, "from 1 to 99"), ({"serverAddress": "file:///x"}, "has to look like")]:
            session, _ = port.open("caption", preferences=wrong)
            view = port.search(session, "x")
            assert words in says(view)
        press(port, session, view, "Open Settings")
        assert told(port, "host.settings.open")


# --- jetpack-commands -------------------------------------------------------------------------

API = "public-api.wordpress.com"
OWN = {"clientId": "client-1", "clientSecret": "jp-secret-1"}
HOSTING = f"{API}/wpcom/v2/sites/{{}}/hosting"
FIXED = {
    "add-new-site": "https://wordpress.com/start?ref=jetpack-commands", "import-site": "https://wordpress.com/start/import?ref=jetpack-commands",
    "add-jetpack": "https://wordpress.com/jetpack/connect?cta_from=jetpack-commands", "open-reader": "https://wordpress.com/read",
    "open-my-profile": "https://wordpress.com/me", "open-account-settings": "https://wordpress.com/me/account",
    "view-my-purchases": "https://wordpress.com/me/purchases", "view-my-sites": "https://wordpress.com/sites",
    "manage-domains": "https://wordpress.com/me/purchases/domains", "register-domain": "https://wordpress.com/start/domains/domain-only?ref=jetpack-commands",
}
# Command: page on WordPress.com, page in the own admin of a site that is hosted elsewhere, kinds of
# sites the command is for (s: simple, a: with a server of its own at WordPress.com, e: elsewhere).
# "S" is the name of the site; None is the page of the first column behind the admin address. The
# addresses are those of the original extension.
PAGES = {
    "add-new-page": ("/page/S", "/post-new.php?post_type=page", "sae"), "add-new-post": ("/post/S", "/post-new.php", "sae"),
    "add-new-user": ("/people/new/S", "/user-new.php", "sae"), "install-plugin": ("/plugins/S", "/plugin-install.php", "ae"),
    "install-theme": ("/themes/S", "/theme-install.php", "ae"), "manage-comments": ("/comments/S", "/edit-comments.php", "sae"),
    "manage-pages": ("/pages/S", "/edit.php?post_type=page", "sae"), "manage-plugins": ("/plugins/S", "/plugins.php", "sae"),
    "manage-posts": ("/posts/S", "/edit.php", "sae"), "manage-themes": ("/themes/S", "/themes.php", "sae"),
    "manage-users": ("/people/team/S", "/users.php", "sae"), "upload-media": ("/media/S", "/media-new.php", "sae"),
    "view-media-uploads": ("/media/S", "/upload.php", "sae"), "open-general-settings": ("/settings/general/S", "/options-general.php", "sae"),
    "open-site-dashboard": ("/home/S", "", "sae"), "open-stats": ("/stats/day/S", None, "sae"), "open-php-logs": ("/site-monitoring/S/php", None, "sae"),
    "manage-hosting-configuration": ("/hosting-config/S", None, "sa"), "manage-dns-records": ("/domains/manage/S/dns/S", None, "sa"),
    "change-admin-interface-style": ("/hosting-config/S#admin-interface-style", None, "a"), "change-php-version": ("/hosting-config/S#web-server-settings", None, "a"),
    "manage-cache-settings": ("/hosting-config/S#cache", None, "a"), "manage-staging-sites": ("/hosting-config/S#staging-site", None, "a"),
    "open-ssh-credentials": ("/hosting-config/S#sftp-credentials", None, "a"), "open-site-monitoring-metrics": ("/site-monitoring/S", None, "a"),
    "open-web-server-logs": ("/S/web", None, "a"),
    "open-activity-log": ("/activity-log/S", "https://cloud.jetpack.com/activity-log/S", "sae"), "open-backups": ("/backup/S", "https://cloud.jetpack.com/backup/S", "sae"),
    "open-jetpack-social": ("/marketing/connections/S", "https://cloud.jetpack.com/jetpack-social/S", "sae"),
    "open-jetpack-scan": ("", "https://cloud.jetpack.com/scan/S", "e"),
}
DEEDS = ["open-phpmyadmin", "clear-cache", "enable-global-edge-cache", "disable-global-edge-cache", "copy-ssh-connection", "reset-ssh-password"]


def place(number, url, kind="s", **parts):
    return {"ID": number, "URL": url, "name": f"Сайт {number} 🎉", "jetpack": kind != "s", "is_wpcom_atomic": kind == "a", "options": {}, "icon": {"img": f"https://i.example/{number}.png"}, **parts}


def wordpress(sites):
    """WordPress.com. The token `jp-token-1` works until `expire` is set."""
    site = Site()
    site.token, site.edge = "jp-token-1", True

    def signed(answer):
        def check(query, sent, headers):
            if headers.get("authorization") != f"Bearer {site.token}":
                return 400, {"error": "invalid_token"}
            return answer(query, sent, headers) if callable(answer) else answer
        return check

    def token(_, sent, __):
        assert sent["client_secret"] == OWN["clientSecret"]
        return {"access_token": site.token} if sent.get("code") == "right" else (400, {"error": "invalid_grant"})
    site.table = {
        f"POST {API}/oauth2/token": token,
        f"GET {API}/rest/v1.2/me/sites": signed(lambda *_: {"sites": sites}),
    }
    for number in range(1, 10):
        base = HOSTING.format(number)
        site.table |= {
            f"POST {base}/pma/token": signed({"token": "one time/key"}), f"GET {base}/edge-cache/active": signed(lambda *_: site.edge),
            f"POST {base}/edge-cache/active": signed({}), f"POST {base}/edge-cache/purge": signed({}), f"POST {base}/clear-cache": signed({}),
            f"GET {base}/ssh-users": signed({"users": ["blog.example"]}), f"POST {base}/ssh-user/blog.example/reset-password": signed({"password": "new-pass-9"}),
        }
    return site


def sign_in(port, session, view, code="right", error=None):
    """Goes through the sign-in as a user would, with the page of the browser made up here."""
    if view["root"]["type"] == "Detail":
        view = press(port, session, view, "Open Sign-In Page")
    asked = parse_qs(urlsplit(opened(port)[-1]).query)
    address = f"{asked['redirect_uri'][0]}?code={code}&state={asked['state'][0]}"
    return submit(port, session, view, "Finish Sign-In", error=error, codeSecret=address)


def test_jetpack_fixed_pages(data):
    with drive(data, "jetpack-commands") as port:
        for command, page in FIXED.items():
            port.open(command)
            assert opened(port)[-1] == page, command
        assert len(opened(port)) == len(FIXED)


def test_jetpack_sign_in(data):
    site = wordpress([place(1, "https://blog.example")])
    secrets = ["jp-token-1", OWN["clientSecret"], "wrong-code"]
    with drive(data, "jetpack-commands", site, secrets) as port:
        _, view = port.open("open-stats")
        assert "registered applications" in says(view)
        press(port, _, view, "Register an Application")
        assert opened(port) == ["https://developer.wordpress.com/apps/new/"]
        _, view = port.open("open-stats", preferences={"clientId": "client-1"})
        assert "client secret" in says(view) and not site.calls
        session, view = port.open("open-stats", preferences=OWN)
        assert "Sign in to WordPress.com" in says(view)
        view = press(port, session, view, "Open Sign-In Page")
        page = urlsplit(opened(port)[-1])
        asked = parse_qs(page.query)
        assert page.netloc + page.path == f"{API}/oauth2/authorize" and asked["client_id"] == ["client-1"] and asked["redirect_uri"] == ["http://localhost/callback"]
        view = submit(port, session, view, "Finish Sign-In", error="does not belong", codeSecret="http://localhost/callback?code=wrong-code&state=other")
        assert "does not belong" in field(view, "codeSecret")["error"] and not site.calls
        view = sign_in(port, session, view, "wrong-code", "Refused the Sign-In")
        view = sign_in(port, session, view)
        assert titles(view) == ["Сайт 1 🎉 - https://blog.example"] and "Signed in" in notice(view)
        assert row(view, titles(view)[0])["icon"] == {"source": "https://i.example/1.png"}
        # The next command knows the sign-in.
        session, view = port.open("open-stats", preferences=OWN)
        assert titles(view)
        # Another application needs a sign-in of its own.
        _, other = port.open("open-stats", preferences={**OWN, "clientId": "client-2"})
        assert "Sign in" in says(other)
        site.token = "changed"
        view = press(port, session, view, "Refresh")
        assert "no longer accepts" in says(view)
        view = press(port, session, view, "Refresh")
        assert "Sign in to" in says(view)
    site.token = "jp-token-1"
    with drive(data, "jetpack-commands", site, secrets) as port:
        session, view = port.open("open-stats", preferences=OWN)
        view = sign_in(port, session, view)
        view = press(port, session, view, "Sign Out of WordPress.com")
        assert "Sign in to" in says(view) and "Signed out" in notice(view)


def test_jetpack_pages_of_sites(data):
    """Every command opens the address of the original for sites with unusual names."""
    names = ["blog-é.example/дневник", "a.example/it's/(x)~100%25/👋", "xn--e1afmkfd.example:8443/a+b&c=d;e,f@g"]
    sites = [place(1 + index * 3 + step, f"https://{name}", kind) for index, name in enumerate(names) for step, kind in enumerate("sae")]
    evil = ["https://good.example@evil.example", "https://evil.example\\@good.example", "https://evil.example/?x=1", "https://evil.example/#x", "javascript:alert(1)", "//evil.example", "https://evil.example/ x", "https://", "https://evil.example/\tx"]
    site = wordpress([*sites, *(place(100 + n, url, "a") for n, url in enumerate(evil)), None, {"ID": "x"}])
    with drive(data, "jetpack-commands", site, ["jp-token-1"]) as port:
        session, view = port.open("open-stats", preferences=OWN)
        sign_in(port, session, view)
        before = len(opened(port))
        for command, (modern, classic, kinds) in PAGES.items():
            session, view = port.open(command, preferences=OWN)
            wanted = [s for s in sites if ("s" if not s["jetpack"] else "a" if s["is_wpcom_atomic"] else "e") in kinds]
            assert titles(view) == [f"{s['name']} - {s['URL']}" for s in wanted], command
            for one in wanted:
                press(port, session, view, "Open in Browser", f"{one['name']} - {one['URL']}")
                name = one["URL"].removeprefix("https://")
                # What a browser makes of the text the original opens.
                slug = quote(name.replace("/", "::"), safe="/:%'()~+&=;,@!$*")
                page = classic if one["jetpack"] and not one["is_wpcom_atomic"] else modern
                root = "https://wordpress.com"
                if page is classic:
                    host, _, path = name.partition("/")
                    host = "xn--blog--fsa.example" if host.startswith("blog") else host
                    root = f"https://{host}/{quote(path, safe='/:%()~+&=;,@!$*' + chr(39))}/wp-admin"
                    page = modern if classic is None else page
                expected = (page if page.startswith("https:") else root + page).replace("S", slug) if "S" in page else root + page
                got = opened(port)[-1]
                assert got == expected, (command, got, expected)
                assert urlsplit(got).hostname in ["wordpress.com", "cloud.jetpack.com", "xn--blog--fsa.example", "a.example", "xn--e1afmkfd.example"]
                before += 1
        assert len(opened(port)) == before and set(FIXED) | set(PAGES) | set(DEEDS) == {c["name"] for c in port.manifest["commands"]}
        # A site may still use its own admin although it is hosted at WordPress.com.
        sites[1]["options"] = {"wpcom_admin_interface": "wp-admin"}
        sites[1]["URL"] = "https://a.example"
        session, view = port.open("manage-posts", preferences=OWN)
        press(port, session, view, "Open in Browser", f"{sites[1]['name']} - https://a.example")
        assert opened(port)[-1] == "https://a.example/wp-admin/edit.php"


def test_jetpack_list(data):
    sites = [place(n, f"https://s{n}.example") for n in range(1, 131)]
    site = wordpress(sites)
    with drive(data, "jetpack-commands", site) as port:
        session, view = port.open("open-stats", preferences=OWN)
        view = sign_in(port, session, view)
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        view = more(port, session)
        assert len(titles(view)) == 130 and not view["root"]["props"]["pagination"]["hasMore"]
        assert titles(port.search(session, "сайт s77")) == ["Сайт 77 🎉 - https://s77.example"]
        assert "No site has these words" in says(port.search(session, "нет"))
        _, view = port.open("clear-cache", preferences=OWN)
        assert "not available for any" in says(view)
        fails_then_recovers(port, site, "open-stats", preferences=OWN)
        sites[:] = []
        _, view = port.open("open-stats", preferences=OWN)
        assert "no sites" in says(view)


def test_jetpack_deeds(data):
    site = wordpress([place(1, "https://blog.example", "a", options={"wpcom_admin_interface": "wp-admin"}), place(2, "https://b.example", "a", is_private=True), place(3, "http://c.example", "a", options={"wpcom_admin_interface": "wp-admin"})])
    first, base = "Сайт 1 🎉 - https://blog.example", HOSTING.format(1)
    with drive(data, "jetpack-commands", site, ["jp-token-1"]) as port:
        session, view = port.open("open-phpmyadmin", preferences=OWN)
        view = sign_in(port, session, view)
        press(port, session, view, "Open phpMyAdmin", first)
        assert opened(port)[-1] == "https://blog.example/wp-admin/pma-login?token=one%20time%2Fkey"
        press(port, session, view, "Open phpMyAdmin", "Сайт 3 🎉 - http://c.example", error="no https address")
        assert len(site.changes()) == 1

        def run_deed(command, title, words, expected, error=None):
            """Declining sends nothing; agreeing sends it once."""
            session, view = port.open(command, preferences=OWN)
            sent = len(site.changes())
            questions = len(asked(port))
            port.say["response"] = 0
            press(port, session, view, title, first)
            assert len(asked(port)) == questions + 1 and len(site.changes()) == sent, command
            port.say["response"] = 1
            reply = press(port, session, view, title, first, error=error)
            assert words in notice(reply), notice(reply)
            assert [(call[0], call[2]) for call in site.changes()[sent:]] == [expected], command
        run_deed("clear-cache", "Clear Cache", "Cache cleared", (f"POST {base}/edge-cache/purge", {}))
        run_deed("disable-global-edge-cache", "Disable Edge Cache", "cache is off", (f"POST {base}/edge-cache/active", {"active": False}))
        session, view = port.open("enable-global-edge-cache", preferences=OWN)
        assert [t for t in titles(view) if "Сайт 2" in t] == [], "a private site has no edge cache"
        assert "already active" in notice(press(port, session, view, "Enable Edge Cache", first))
        site.edge = False
        run_deed("enable-global-edge-cache", "Enable Edge Cache", "cache is active", (f"POST {base}/edge-cache/active", {"active": True}))
        run_deed("clear-cache", "Clear Cache", "Cache cleared", (f"POST {base}/clear-cache", {"reason": "Manually cleared from Tezbar."}))
        run_deed("reset-ssh-password", "Reset SSH/SFTP Password", "password copied", (f"POST {base}/ssh-user/blog.example/reset-password", {}))
        assert copied(port) == "new-pass-9"
        site.table[f"POST {base}/ssh-user/blog.example/reset-password"] = lambda *_: (500, {})
        run_deed("reset-ssh-password", "Reset SSH/SFTP Password", "HTTP 500", (f"POST {base}/ssh-user/blog.example/reset-password", {}), error="HTTP 500")
        session, view = port.open("copy-ssh-connection", preferences=OWN)
        press(port, session, view, "Copy SSH Connection String", first)
        assert copied(port) == "ssh blog.example@sftp.wp.com"
        site.table[f"GET {base}/ssh-users"] = {"users": ["x; rm -rf ~"]}
        press(port, session, view, "Copy SSH Connection String", first, error="cannot read")
        site.table[f"GET {base}/ssh-users"] = {"users": []}
        press(port, session, view, "Copy SSH Connection String", first, error="no SSH user")


# --- myanimelist-search -----------------------------------------------------------------------

MAL = "api.myanimelist.net/v2"


def anime(number, title, **parts):
    return {"id": number, "title": title, "main_picture": {"medium": f"https://m.example/{number}.jpg", "large": f"https://m.example/{number}l.jpg"}, "mean": 8.5, "num_episodes": 12,
            "synopsis": "Начало *истории* ![x](https://evil.example/a.png)", "start_date": "2026-10-01", "media_type": "tv", "status": "currently_airing", "genres": [{"name": "Drama"}], **parts}


def myanimelist():
    """MyAnimeList with a watchlist in `site.mine`: id → [status, episodes watched]."""
    site = Site()
    site.mine, site.token, site.refreshes = {2: ["watching", 10]}, "mal-token-1", 0
    everything = {1: anime(1, "Мост 🌉", alternative_titles={"en": "The Bridge", "ja": "橋"}), 2: anime(2, "Second"), 3: anime(3, "Endless", num_episodes=0)}

    def with_mine(number):
        state = site.mine.get(number)
        extra = {"my_list_status": {"status": state[0], "num_episodes_watched": state[1]}} if state else {}
        return {**everything[number], **extra}

    def signed(answer, public=False):
        def check(query, sent, headers):
            if public and headers.get("x-mal-client-id") == "mal-id":
                return answer(query, sent)
            if "authorization" not in headers:
                return 400, {"message": "Invalid client id", "error": "bad_request"}
            return answer(query, sent) if headers["authorization"] == f"Bearer {site.token}" else (401, {"error": "invalid_token"})
        return check

    def search(query, _):
        if len(query["q"]) < 3:
            return 400, {"message": "invalid q", "error": "bad_request"}
        return {"data": [{"node": with_mine(n)} for n, one in everything.items() if query["q"].lower() in one["title"].lower()]}

    def mine(query, _):
        site.asked = query
        return {"data": [{"node": with_mine(n)} for n, (status, _) in sorted(site.mine.items()) if status == query["status"]], "paging": {}}

    def token(_, sent, __):
        if sent["grant_type"] == "refresh_token":
            site.refreshes += 1
            assert sent["refresh_token"] == "mal-refresh-1"
            return {"access_token": site.token, "refresh_token": "mal-refresh-2", "expires_in": 3600}
        site.proof = sent["code_verifier"]
        return {"access_token": site.token, "refresh_token": "mal-refresh-1", "expires_in": 3600}

    def change(number):
        def put(_, sent):
            site.mine[number] = [sent["status"], int(sent["num_watched_episodes"])]
            return {}
        return put

    def delete(number):
        def gone(*_):
            site.mine.pop(number)
            return []
        return gone
    now = datetime.now()
    season = ["winter", "spring", "summer", "fall"][(now.month - 1) // 3]
    site.table = {
        "POST myanimelist.net/v1/oauth2/token": token, f"GET {MAL}/anime": signed(search, True),
        f"GET {MAL}/anime/season/{now.year}/{season}": signed(lambda *_: {"data": [{"node": with_mine(3)}]}, True),
        f"GET {MAL}/anime/suggestions": signed(lambda *_: {"data": [{"node": with_mine(1)}, {"node": None}, {}]}),
        f"GET {MAL}/users/@me/animelist": signed(mine),
    }
    for number in everything:
        site.table |= {f"GET {MAL}/anime/{number}": signed(lambda *_, n=number: with_mine(n)), f"PUT {MAL}/anime/{number}/my_list_status": signed(change(number)),
                       f"DELETE {MAL}/anime/{number}/my_list_status": signed(delete(number))}
    return site


def test_myanimelist_search(data):
    site, own = myanimelist(), {"clientId": "mal-id"}
    with drive(data, "myanimelist-search", site) as port:
        session, view = port.open("index")
        assert "registered applications" in says(view) and not site.calls
        press(port, session, view, "Register an Application")
        assert opened(port) == ["https://myanimelist.net/apiconfig"]
        _, view = port.open("index", preferences={"clientId": "wrong"})
        assert "does not know this client ID" in says(view)
        session, view = port.open("index", preferences=own)
        assert titles(view) == ["Endless"] and site.calls[-1][1]["nsfw"] == "false", "this season, without a sign-in"
        assert "three characters" in says(port.search(session, "Мо"))
        view = port.search(session, "Мост")
        assert titles(view) == ["Мост 🌉"] and row(view, "Мост 🌉")["icon"] == {"source": "https://m.example/1.jpg"}
        assert row(view, "Мост 🌉")["subtitle"].startswith("(2026) Начало")
        press(port, session, view, "Copy English Title")
        assert copied(port) == "The Bridge"
        view = press(port, session, view, "Toggle Detailed View")
        assert facts(view, "Мост 🌉")["Episodes"] == "12" and "evil.example" in beside(view, "Мост 🌉")
        raw = next(n["props"]["markdown"] for n in nodes(view["root"]) if n["type"] == "List.Item.Detail")
        assert "![x]" not in raw, "a picture in the text of others is not loaded"
        view = press(port, session, view, "Switch to Grid View")
        assert items(view, "Grid.Item")[0]["content"] == "https://m.example/1l.jpg"
        view = press(port, session, view, "View Full Details")
        assert facts(view)["Type"] == "TV Series"
        press(port, session, view, "Open in Browser")
        assert opened(port)[-1] == "https://myanimelist.net/anime/1"
        view = back(port, session, view)
        # Adding needs a sign-in; afterwards the user is back at the list.
        view = press(port, session, view, "Add to Watchlist")
        assert "Sign in to MyAnimeList" in says(view) and not site.changes()
        assert "No Results" in says(port.search(port.open("index", preferences=own)[0], "ничего нет"))
        fails_then_recovers(port, site, "index", "Мост", preferences=own)
        port.open("index", preferences={**own, "hide_nsfw": False, "view": "grid"})
        assert site.calls[-1][1]["nsfw"] == "true"


def test_myanimelist_watchlist(data):
    site, own = myanimelist(), {"clientId": "mal-id", "clientSecret": "mal-secret"}
    secrets = ["mal-token-1", "mal-token-2", "mal-refresh-1", "mal-refresh-2", "mal-secret"]
    with drive(data, "myanimelist-search", site, secrets) as port:
        session, view = port.open("manage-watchlist", preferences=own)
        view = press(port, session, view, "Open Sign-In Page")
        asked_for = parse_qs(urlsplit(opened(port)[-1]).query)
        assert asked_for["code_challenge_method"] == ["plain"] and asked_for["client_id"] == ["mal-id"]
        view = sign_in(port, session, view)
        assert site.proof == asked_for["code_challenge"][0] and len(site.proof) >= 43
        assert titles(view) == ["Second"] and extras(row(view, "Second")) == ["Watching", "10 / 12"]
        view = press(port, session, view, "Increment Episodes Watched", "Second")
        assert site.mine[2] == ["watching", 11] and "11 episodes" in notice(view)
        view = press(port, session, view, "Set Episodes Watched", "Second")
        assert field(view, "episodes")["defaultValue"] == "11"
        for wrong in ["x", "-1", "13", "9" * 30]:
            view = submit(port, session, view, "Submit", error="Check the Form", episodes=wrong)
            assert field(view, "episodes")["defaultValue"] == wrong
        assert len(site.changes()) == 1
        view = submit(port, session, view, "Submit", episodes=" 4 ")
        assert site.mine[2] == ["watching", 4] and titles(view) == ["Second"]
        site.mine[2] = ["watching", 11]
        view = press(port, session, view, "Increment Episodes Watched", "Second")
        assert site.mine[2] == ["completed", 12] and "Nothing on Your Watchlist" in says(view), "another device had counted on"
        # Adding from the search, with a token that has to be renewed first.
        session, view = port.open("index", preferences=own)
        assert titles(view) == ["Мост 🌉"], "suggestions for the signed-in user"
        site.token = "mal-token-2"
        view = press(port, session, view, "Add to Watchlist")
        assert site.mine[1] == ["plan_to_watch", 0] and site.refreshes == 1
        assert "Added" in notice(view) and "Remove from Watchlist" in offered(view, "Мост 🌉")
        session, view = port.open("manage-watchlist", preferences=own)
        assert titles(port.search(session, "bridge")) == ["Мост 🌉"] and not titles(port.search(session, "zzz"))
        view = port.search(session, "")
        port.say["response"] = 0
        press(port, session, view, "Remove from Watchlist")
        assert 1 in site.mine
        port.say["response"] = 1
        view = press(port, session, view, "Remove from Watchlist")
        assert 1 not in site.mine and len([c for c in site.changes() if c[0].startswith("DELETE")]) == 1
        fails_then_recovers(port, site, "manage-watchlist", preferences=own)
        site.token = "revoked"
        site.table["POST myanimelist.net/v1/oauth2/token"] = (400, {"error": "invalid_grant"})
        session, view = port.open("manage-watchlist", preferences=own)
        assert "no longer accepts" in says(view)
        assert "Sign in to" in says(press(port, session, view, "Refresh"))


# --- skyscanner-flights -----------------------------------------------------------------------

AIRPORTS = "\n".join(f'{n},"{name}","{city}","{country}","{code}","X",1,2' for n, (name, city, country, code) in enumerate([
    ("London Heathrow Airport", "London", "United Kingdom", "LHR"), ("London Gatwick Airport", "London", "United Kingdom", "LGW"),
    ("Almaty Airport", "Alma-ata", "Kazakhstan", "ALA"), ("John F Kennedy International Airport", "New York", "United States", "JFK"),
    ("Astana Airport", "Astana", "Kazakhstan", "NQZ")]))
LIST = "GET raw.githubusercontent.com/jpatokal/openflights/master/data/airports.dat"


def test_skyscanner_form(data):
    site = Site({LIST: (200, AIRPORTS)})
    soon = datetime.now() + timedelta(days=30)
    later = soon + timedelta(days=7)
    with drive(data, "skyscanner-flights", site) as port:
        session, view = port.open("search-flights-manual")
        assert [f["title"] for f in fields(view).values()] == ["Origin", "Destination", "Departure Date", "Return Date (Optional)", "Adults", "Stops"]
        trip = {"origin": "ala", "destination": "Astana", "departureDate": f"{soon:%Y-%m-%d}"}
        view = submit(port, session, view, "Search on Skyscanner", **trip)
        tail = "&preferdirects=false&outboundaltsenabled=false&inboundaltsenabled=false"
        assert opened(port) == [f"https://www.skyscanner.com/transport/flights/ala/nqz/{soon:%y%m%d}/?adultsv2=1&cabinclass=economy&childrenv2=&rtn=0{tail}"]
        # Two airports fit, so the user chooses; the rest of the form stays.
        view = submit(port, session, view, "Search on Skyscanner", origin="London", returnDate=f"{later:%Y-%m-%d}", adults="3", stops="direct")
        assert titles(view) == ["London Heathrow Airport", "London Gatwick Airport"] and len(opened(port)) == 1
        view = back(port, session, view)
        assert field(view, "origin")["value"] == "London"
        view = submit(port, session, view, "Search on Skyscanner")
        view = press(port, session, view, "Choose Airport", "London Gatwick Airport")
        assert opened(port)[-1] == f"https://www.skyscanner.com/transport/flights/lgw/nqz/{soon:%y%m%d}/{later:%y%m%d}/?adultsv2=3&cabinclass=economy&childrenv2=&rtn=1{tail}&stops=!oneStop,!twoPlusStops"
        assert field(view, "origin")["value"] == "LGW"
        for wrong, name, words in [
            ({"origin": "Нигде"}, "origin", "No airport fits"), ({"destination": "LGW"}, "destination", "same place"), ({"departureDate": "2020-01-01"}, "departureDate", "past"),
            ({"returnDate": f"{datetime.now():%Y-%m-%d}"}, "returnDate", "before the departure"), ({"departureDate": None}, "departureDate", "like 2027"),
        ]:
            shown = submit(port, session, view, "Search on Skyscanner", error=words, **wrong)
            assert words in field(shown, name)["error"] and field(shown, "adults")["value"] == "3"
            view = shown
            trip = {"origin": "LGW", "destination": "NQZ", "departureDate": f"{soon:%Y-%m-%d}", "returnDate": f"{later:%Y-%m-%d}"}
            view = submit(port, session, view, "Search on Skyscanner", **trip)
        assert len(site.calls) == 1, "the list of airports is kept"


def test_skyscanner_form_without_a_list(data):
    site = Site()
    site.down = DOWN
    soon = datetime.now() + timedelta(days=3)
    with drive(data, "skyscanner-flights", site) as port:
        session, view = port.open("search-flights-manual")
        view = submit(port, session, view, "Search on Skyscanner", error="three-letter airport code", origin="Almaty", destination="JFK", departureDate=f"{soon:%Y-%m-%d}")
        submit(port, session, view, "Search on Skyscanner", origin="ALA")
        assert "/ala/jfk/" in opened(port)[-1]


def test_skyscanner_sentence(data):
    site = Site({LIST: (200, AIRPORTS)})
    today = datetime.now()
    soon = today + timedelta(days=9)
    with drive(data, "skyscanner-flights", site) as port:
        def answer(value):
            port.effects["host.ai.ask"] = value
        session, view = port.open("search-flights")
        assert list(fields(view)) == ["freeText"]
        view = submit(port, session, view, "Search Flights", error="New York to London", freeText="a")
        view = submit(port, session, view, "Search Flights", freeText="ALA to JFK")
        assert f"/ala/jfk/{today:%y%m%d}/" in opened(port)[-1] and not told(port, "host.ai.ask"), "two codes need no AI"
        trip = {"originLocation": "New York", "destinationLocation": "Astana", "departureDate": f"{soon:%Y-%m-%d}", "returnDate": None, "adults": 2, "stops": "direct"}
        answer({"text": f"```json\n{json.dumps(trip)}\n```"})
        view = submit(port, session, view, "Search Flights", freeText="из Нью-Йорка в Астану, двое")
        assert "nqz" in opened(port)[-1] and "adultsv2=2" in opened(port)[-1] and "!oneStop" in opened(port)[-1]
        assert "из Нью-Йорка в Астану" in told(port, "host.ai.ask")[-1]["prompt"]
        count = len(opened(port))
        # Without an AI the form appears, and the sentence can be tried again.
        answer(RuntimeError("no provider"))
        view = submit(port, session, view, "Search Flights", error="Check that an AI is set up", freeText="Almaty to New York next week")
        assert field(view, "freeText")["value"] == "Almaty to New York next week" and "origin" in fields(view)
        assert not field(view, "origin").get("required"), "an empty form must not stop the sentence"
        answer(json.dumps({**trip, "originLocation": "Almaty", "departureDate": "2020-01-01"}))
        view = submit(port, session, view, "Try the Sentence Again", error="in the past")
        assert field(view, "origin")["value"] == "ALA" and len(opened(port)) == count
        view = submit(port, session, view, "Search on Skyscanner", departureDate=f"{soon:%Y-%m-%d}", destination="LHR")
        assert "/ala/lhr/" in opened(port)[-1]
        for odd in ["no json", "{}", "[]", '{"originLocation": 5}', '{"originLocation": "https://evil.example/#", "destinationLocation": "ALA", "departureDate": "2099-01-01"}']:
            answer(odd)
            view = submit(port, session, view, "Try the Sentence Again", error="Fill In the Form", freeText="something else here")
        assert len(opened(port)) == count + 1


# --- jules-agents -----------------------------------------------------------------------------

JULES = "jules.googleapis.com/v1alpha"
KEY = {"julesApiKey": "jules-key-1"}
DIFF = ("diff --git a/src/мост.rs b/src/мост.rs\nindex 12ab34..56cd78 100644\n--- a/src/мост.rs\n+++ b/src/мост.rs\n@@ -1 +1 @@ fn x()\n-old\n+new ``` `\n"
        "diff --git a/a b.txt b/a b.txt\nnew file mode 100644\n@@ -0,0 +1 @@\n+text\n")
PLAN = {"id": "p1", "steps": [{"id": f"s{n}", "title": f"Шаг {n}", "description": f"Do {n}", **({"index": n - 1} if n > 1 else {})} for n in range(1, 7)]}


def ago(**parts):
    return (datetime.now(timezone.utc) - timedelta(**parts)).isoformat().replace("+00:00", "Z")


def work(number, state, title="", repo="anna/bridge", **parts):
    context = {"sourceContext": {"source": f"sources/github/{repo}"}} if repo else {}
    return {"name": f"sessions/{number}", "id": str(number), "title": title or f"Задача {number}", "prompt": f"Prompt {number}", "state": state, "createTime": ago(seconds=number),
            "url": f"https://jules.google.com/session/{number}", **context, **parts}


def jules(*sessions):
    """Jules. `site.sessions` and `site.activities` can be changed."""
    site = Site()
    site.sessions, site.size = list(sessions), 4
    site.activities = [
        {"name": "x", "id": "1", "createTime": "2026-01-01T10:00:00Z", "userMessaged": {"userMessage": "Please ![p](https://evil.example/a.png) fix"}},
        {"id": "2", "createTime": "2026-01-01T10:01:00Z", "planGenerated": {"plan": PLAN}},
        {"id": "3", "createTime": "2026-01-01T10:02:00Z", "progressUpdated": {"title": "Working", "description": "On it"},
         "artifacts": [{"changeSet": {"source": "sources/github/anna/bridge", "gitPatch": {"unidiffPatch": DIFF, "suggestedCommitMessage": "Fix *the* bridge"}}},
                       {"bashOutput": {"command": "cargo test", "output": "all fine", "exitCode": 0}}]},
        {"id": "4", "createTime": "2026-01-01T10:03:00Z", "progressUpdated": {}, "artifacts": [
            {"media": {"mimeType": "image/png", "data": base64.b64encode(png(700)).decode()}}, {"media": {"mimeType": "video/mp4", "data": "AAAA"}}]},
        {"id": "5", "createTime": "2026-01-01T10:04:00Z", "agentMessaged": {"agentMessage": "Готово 🎉"}},
        {"id": "6", "createTime": "2026-01-01T10:03:30Z", "sessionCompleted": {}},
    ]
    site.sources = [
        {"name": "sources/github/anna/bridge", "id": "1", "githubRepo": {"owner": "anna", "repo": "bridge", "isPrivate": True, "defaultBranch": {"displayName": "trunk"}, "branches": [{"displayName": "dev"}, {"displayName": "trunk"}]}},
        {"name": "sources/github/anna/empty", "id": "2", "githubRepo": {"owner": "anna", "repo": "empty"}}, {"name": "sources/other"},
    ]
    site.answer = lambda: {}

    def signed(answer):
        def check(query, sent, headers):
            if headers.get("x-goog-api-key") != KEY["julesApiKey"]:
                return 400, {"error": {"message": "API key not valid. Please pass a valid API key."}}
            return answer(query, sent)
        return check

    def page(name, size):
        def answer(query, _):
            rows, start = getattr(site, name), int(query.get("pageToken") or 0)
            step = min(size, int(query["pageSize"]))
            following = {"nextPageToken": str(start + step)} if start + step < len(rows) else {}
            return {name: rows[start:start + step], **following}
        return answer

    class Table(dict):
        def get(self, key):
            if key.startswith("GET ") and re.search(r"/sessions/[\w-]+$", key):
                return signed(lambda *_: next((s for s in site.sessions if key.endswith("/" + s["name"])), None))
            if key.startswith("GET ") and key.endswith("/activities"):
                return signed(page("activities", site.size))
            if key.startswith("POST "):
                return signed(lambda *_: site.answer())
            return dict.get(self, key)
    site.table = Table({f"GET {JULES}/sessions": signed(page("sessions", 20)), f"GET {JULES}/sources": signed(page("sources", 2))})
    return site


def test_jules_launch(data):
    site = jules()
    site.answer = lambda: work(77, "QUEUED")
    with drive(data, "jules-agents", site, [KEY["julesApiKey"]]) as port:
        _, view = port.open("launch-session")
        assert "Add your Jules API key" in says(view) and not site.calls
        press(port, _, view, "Get an API Key")
        _, view = port.open("launch-session", preferences={"julesApiKey": "wrong"})
        assert "did not accept the API key" in says(view)
        fails_then_recovers(port, site, "launch-session", preferences=KEY)
        session, view = port.open("launch-session", preferences=KEY)
        assert options(view, "source") == ["NO_REPO", "sources/github/anna/bridge", "sources/github/anna/empty"] and not any(f.startswith("branch") for f in fields(view))
        view = port.act(session, field(view, "source")["actionId"], value="sources/github/anna/bridge")
        assert options(view, "branch") == ["dev", "trunk"] and field(view, "branch")["defaultValue"] == "trunk"
        old = field(view, "branch")["id"]
        view = port.act(session, field(view, "source")["actionId"], value="sources/github/anna/empty")
        assert field(view, "branch")["id"] != old and field(view, "branch")["placeholder"] == "main"
        view = port.act(session, field(view, "source")["actionId"], value="sources/github/anna/bridge")

        port.say["response"] = 0
        submit(port, session, view, "Submit Task", prompt="Почини мост", branch="dev")
        assert "anna/bridge from the branch dev" in asked(port)[-1]["message"] and "Почини мост" in asked(port)[-1]["message"] and not site.changes()
        port.say["response"] = 1
        # Nobody knows whether a request without an answer arrived, so it is never repeated.
        site.answer = lambda: (503, "<h1>")
        submit(port, session, view, "Submit Task", error="may have arrived", prompt="Почини мост", branch="dev")
        site.answer = lambda: (400, {"error": {"message": "Branch dev is gone jules-key-1"}})
        view = submit(port, session, view, "Submit Task", error="Branch dev is gone", prompt="Почини мост", branch="dev")
        assert len(site.changes()) == 2
        site.answer = lambda: work(77, "QUEUED")
        before = field(view, "prompt")["id"]
        view = submit(port, session, view, "Submit Task", prompt=" Почини мост ", branch="dev", automatic=False)
        assert site.changes()[-1][2] == {"prompt": "Почини мост", "sourceContext": {"source": "sources/github/anna/bridge", "githubRepoContext": {"startingBranch": "dev"}},
                                         "requirePlanApproval": True, "automationMode": "AUTOMATION_MODE_UNSPECIFIED"}
        assert len(site.changes()) == 3 and "Launched" in notice(view) and field(view, "prompt")["id"] != before, "the form is empty again"
        press(port, session, view, "Open in Browser")
        assert opened(port)[-1] == "https://jules.google.com/session/77"

        port.effects["host.ai.ask"] = lambda asked: {"text": "Better: " + asked["prompt"].split("\n\n")[-1]}
        view = submit(port, session, view, "Improve Prompt", prompt="fix")
        assert field(view, "prompt")["defaultValue"] == "Better: fix"
        submit(port, session, view, "Improve Prompt", error="Enter a prompt first", prompt=" ")
        submit(port, session, view, "Submit Task", error="Enter a prompt first", prompt=" ")
        # The last repository is remembered, and the settings decide about the boxes.
        session, view = port.open("launch-session", preferences={**KEY, "requirePlanApproval": False, "autoCreatePR": True})
        assert field(view, "source")["defaultValue"] == "sources/github/anna/bridge"
        view = port.act(session, field(view, "source")["actionId"], value="NO_REPO")
        submit(port, session, view, "Submit Task", prompt="x", source="NO_REPO")
        assert site.changes()[-1][2] == {"prompt": "x", "requirePlanApproval": False, "automationMode": "AUTO_CREATE_PR"} and "without asking you" in asked(port)[-1]["message"]
        view = port.request("session.open", sessionId="from-another", commandName="launch-session", argumentValues={}, preferences=KEY, launchContext={"source": "sources/github/anna/empty"})
        assert field(view, "source")["defaultValue"] == "sources/github/anna/empty"


def test_jules_sessions(data):
    pull = [{"changeSet": {}}, {"pullRequest": {"url": "https://github.com/anna/bridge/pull/7"}}]
    site = jules(work(1, "AWAITING_PLAN_APPROVAL"), work(2, "COMPLETED", outputs=pull), work(3, "IN_PROGRESS", repo=None, createTime=ago(days=3)), {"name": "sessions/../x"},
                 *[work(n, "FAILED", createTime=ago(days=60), repo="anna/old") for n in range(4, 30)])
    with drive(data, "jules-agents", site, [KEY["julesApiKey"]]) as port:
        session, view = fails_then_recovers(port, site, "list-sessions", preferences=KEY)
        assert "Задача 1" not in sections(view)["Older"] and "Задача 4" in sections(view)["Older"], sections(view)
        assert row(view, "Задача 3")["subtitle"] == "No Repository" and len(titles(view)) == 19
        assert offered(view, "Задача 2")[:4] == ["View Code Review", "Send Message", "Open in Browser", "Open Pull Request"]
        assert offered(view, "Задача 1")[:4] == ["Send Message", "View Plan", "Approve Plan", "Decline Plan"]
        view = more(port, session)
        assert len(titles(view)) == 29 and not view["root"]["props"]["pagination"]["hasMore"]
        press(port, session, view, "Copy Prompt", "Задача 2")
        assert copied(port) == "Prompt 2"
        press(port, session, view, "Copy PR URL", "Задача 2")
        assert copied(port) == "https://github.com/anna/bridge/pull/7"
        view = press(port, session, view, "Show Details", "Задача 2")
        assert facts(view, "Задача 2") == {"Title": "Задача 2", "State": "Completed", "Repository": "anna/bridge"} and "Prompt 2" in beside(view, "Задача 2")
        assert choices(view)[0] == "All Sources" and {"anna/bridge", "anna/empty", "anna/old"} <= set(choices(view)), choices(view)
        view = choose(port, session, view, "anna/old")
        assert len(titles(view)) == 26
        # Both choices are remembered; the sessions of the repository are on the second page too.
        session, view = port.open("list-sessions", preferences=KEY)
        assert dropdown(view)["props"]["value"] == "anna/old" and view["root"]["props"]["isShowingDetail"]
        site.down = DOWN
        view = press(port, session, view, "Refresh")
        assert dropdown(view)["props"]["value"] == "anna/old", "the filter stays when loading fails"
        site.down = None
        view = choose(port, session, view, "all")
        assert len(titles(view)) == 19
        # The repositories are only for the menu.
        del site.table[f"GET {JULES}/sources"]
        view = press(port, session, view, "Refresh")
        assert "anna/bridge" in choices(view)
        site.sessions = []
        assert "No Sessions Found" in says(press(port, session, view, "Refresh"))


def test_jules_answers(data):
    site = jules(work(1, "AWAITING_PLAN_APPROVAL"))
    first = "Задача 1"
    with drive(data, "jules-agents", site) as port:
        session, view = port.open("list-sessions", preferences=KEY)

        def once(step, expected):
            """`step` sends nothing when the user declines, and exactly one request otherwise."""
            before, questions = len(site.changes()), len(asked(port))
            port.say["response"] = 0
            step()
            assert len(site.changes()) == before and len(asked(port)) == questions + 1
            port.say["response"] = 1
            reply = step()
            assert [(call[0], call[2]) for call in site.changes()[before:]] == [expected]
            return reply
        view = press(port, session, view, "Send Message", first)
        assert "Jules: Готово 🎉" in json.dumps(view, ensure_ascii=False), "the latest activity by time"
        submit(port, session, view, "Send Message", error="Enter a message first", message=" ")
        view = once(lambda: submit(port, session, view, "Send Message", message=" Ещё раз \n"), (f"POST {JULES}/sessions/1:sendMessage", {"prompt": "Ещё раз"}))
        assert "Message sent" in notice(view) and titles(view) == [first]
        view = press(port, session, view, "Decline Plan", first)
        view = once(lambda: submit(port, session, view, "Decline Plan", reason="too big"), (f"POST {JULES}/sessions/1:sendMessage", {"prompt": "I decline the plan. Reason: too big"}))
        view = once(lambda: press(port, session, view, "Approve Plan", first), (f"POST {JULES}/sessions/1:approvePlan", {}))
        assert "Plan approved" in notice(view)

        view = press(port, session, view, "View Plan", first)
        assert titles(view) == [f"Шаг {n}" for n in range(1, 7)] and extras(row(view, "Шаг 1")) == ["#1"]
        assert facts(view, "Шаг 3") == {"Step": "3 of 6", "ID": "s3"} and "Do 3" in beside(view, "Шаг 3")
        press(port, session, view, "Copy Plan as Markdown", "Шаг 1")
        assert copied(port).startswith("1. **Шаг 1**\n   Do 1\n\n2. **Шаг 2**")
        site.answer = lambda: (500, {})
        press(port, session, view, "Approve Plan", "Шаг 1", error="may have arrived")
        site.answer = lambda: {}
        view = once(lambda: press(port, session, view, "Approve Plan", "Шаг 1"), (f"POST {JULES}/sessions/1:approvePlan", {}))
        assert titles(view) == [first], "back at the list"
        site.activities = []
        assert "No Plan Found" in says(press(port, session, view, "View Plan", first))


def test_jules_activities(data):
    site = jules(work(1, "AWAITING_PLAN_APPROVAL"))
    with drive(data, "jules-agents", site) as port:
        session, view = port.open("list-sessions", preferences=KEY)
        view = press(port, session, view, "View Activities")
        assert titles(view) == ["User Message", "Plan Generated", "Working", "Progress Update", "Agent Message", "Session Completed"], "both pages"
        raw = json.dumps(view, ensure_ascii=False)
        assert "![p]" not in raw and "AAAA" not in raw, "no picture of others is loaded"
        assert "...and 2 more steps" in beside(view, "Plan Generated")
        shown = beside(view, "Working")
        assert "````diff\ndiff --git" in shown and "cargo test" in shown and "0 ✅" in shown and "all fine" in shown
        press(port, session, view, "Copy Message", "Agent Message")
        assert copied(port) == "Готово 🎉"
        press(port, session, view, "Copy Activity Log", "Working")
        assert "Готово 🎉" in copied(port) and "+text" in copied(port)
        assert titles(choose(port, session, view, "messages")) == ["User Message", "Agent Message"]
        assert titles(choose(port, session, view, "artifacts")) == ["Working", "Progress Update"]
        session, view = port.open("list-sessions", preferences={**KEY, "defaultActivityFilter": "hide-progress"})
        view = press(port, session, view, "View Activities")
        assert titles(view) == ["User Message", "Plan Generated", "Agent Message", "Session Completed"]
        view = press(port, session, view, "View Plan", "Plan Generated")
        assert "Approve Plan" in offered(view, "Шаг 1")
        view = back(port, session, view)
        # Long texts are cut beside the list and shown on a page of their own; long lists in parts.
        site.activities = [{"id": str(n), "createTime": ago(minutes=500 - n), "agentMessaged": {"agentMessage": f"{n} " + "ы" * 30_000}} for n in range(1, 131)]
        view = press(port, session, view, "Refresh")
        assert list(sections(view)) == ["The First 80 Activities"], "after twenty pages the list is cut, and says so"
        site.size = 50
        view = press(port, session, view, "Refresh")
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        full = press(port, session, view, "View Full Activity")
        assert len(says(full)) > 30_000
        back(port, session, full)
        view = more(port, session)
        assert len(titles(view)) == 130
        site.activities = []
        assert "No Activity Yet" in says(press(port, session, view, "Refresh"))


def test_jules_review(data):
    pull = [{"pullRequest": {"url": "https://github.com/anna/bridge/pull/7"}}]
    site = jules(work(1, "COMPLETED", outputs=pull), work(2, "COMPLETED", outputs=[{"pullRequest": {"url": "https://github.com/anna/bridge/pull/7;rm%20-rf"}}]))
    with drive(data, "jules-agents", site) as port:
        session, view = port.open("list-sessions", preferences=KEY)
        view = press(port, session, view, "View Code Review", "Задача 1")
        shown = says(view)
        assert "Fix *the* bridge" in shown and "## 2 Files Changed" in shown and "### a b.txt [3 lines]" in shown and "@@ -1 +1 @@\nfn x()\n-old" in shown and "index 12ab34" not in shown
        assert offered(view)[:5] == ["Send Message", "Copy All Changes", "Copy Commit Message", "a b.txt", "src/мост.rs"]
        press(port, session, view, "Copy All Changes")
        assert copied(port).startswith("diff --git a/a b.txt") and "index 12ab34..56cd78" in copied(port)
        for title, command in [("Copy Approve Command", "gh pr review --approve"), ("Copy Merge Command", "gh pr merge --squash")]:
            press(port, session, view, title)
            assert copied(port) == f"{command} https://github.com/anna/bridge/pull/7"
        view = press(port, session, view, "src/мост.rs")
        press(port, session, view, "Copy Git Diff Command")
        assert copied(port) == "git diff 12ab34..56cd78 -- 'src/мост.rs'" and "+new ``` `" in says(view)
        view = back(port, session, back(port, session, view))
        view = press(port, session, view, "View Code Review", "Задача 2")
        assert "Copy Merge Command" not in offered(view) and "Open Pull Request" in offered(view), "an odd address never reaches a command line"
        site.activities = []
        view = press(port, session, view, "Refresh")
        assert "No Code Changes" in says(view) and offered(view)[0] == "Send Message"


def test_jules_media(data):
    home = data / "home"
    site = jules(work(1, "COMPLETED"))
    with drive(data / "own", "jules-agents", site, env={"TEZBAR_W17_HOME": str(home)}) as port:
        session, view = port.open("list-sessions", preferences=KEY)
        view = press(port, session, view, "View Media")
        first, second = items(view, "Grid.Item")
        assert first["content"].startswith("data:image/jpeg;base64,") and second["content"]["source"] == "raycast-document"
        view = press(port, session, view, "Save to Downloads", "Artifact 1", "Grid.Item")
        assert "1-1.png" in notice(view) and (home / "Downloads/1-1.png").read_bytes() == png(700)
        view = press(port, session, view, "Save to Downloads", "Artifact 1", "Grid.Item")
        assert sorted(f.name for f in (home / "Downloads").iterdir()) == ["1-1 (1).png", "1-1.png"], "nothing is replaced"
        large = press(port, session, view, "View Large", "Artifact 1", "Grid.Item")
        assert says(large).startswith("![Artifact 1](data:image/jpeg;base64,")
        large = press(port, session, large, "Save to Downloads")
        press(port, session, large, "Show Saved File in Explorer" if os.name == "nt" else "Show Saved File in Finder")
        assert told(port, "host.shell.reveal") == [{"path": str(home / "Downloads" / "1-1 (2).png")}]
        view = back(port, session, large)
        assert "cannot show files of the type video/mp4" in says(press(port, session, view, "View Large", "Artifact 2", "Grid.Item"))
        site.activities = [{"id": "1", "artifacts": [{"media": {"mimeType": "image/png", "data": "%%%"}}]}]
        _, view = port.open("list-sessions", preferences=KEY)
        view = press(port, _, view, "View Media")
        press(port, _, view, "Save to Downloads", error="damaged")
        site.activities = []
        assert "No Media Found" in says(press(port, _, view, "Refresh"))


def test_jules_summary(data):
    site = jules(work(1, "COMPLETED"))
    site.activities[0]["userMessaged"]["userMessage"] = "START " + "ю" * 40_000
    with drive(data, "jules-agents", site) as port:
        session, view = port.open("list-sessions", preferences=KEY)
        port.effects["host.ai.ask"] = RuntimeError("no provider")
        view = press(port, session, view, "Summarize Session")
        assert "Check that an AI is set up" in says(view)
        port.effects["host.ai.ask"] = "Мост **готов** ![x](https://evil.example/x.png)"
        view = press(port, session, view, "Refresh")
        assert "Мост **готов**" in says(view) and "![x]" not in says(view)
        prompt = told(port, "host.ai.ask")[-1]["prompt"]
        assert "START" not in prompt and "Готово 🎉" in prompt and "+text" not in prompt and len(prompt) < 25_500
        press(port, session, view, "Copy Summary")
        assert copied(port).startswith("Мост **готов**")
        site.activities = []
        assert "No Activity to Summarize" in says(press(port, session, view, "Refresh"))


def test_jules_sources(data):
    site = jules()
    with drive(data, "jules-agents", site) as port:
        session, view = fails_then_recovers(port, site, "list-sources", preferences=KEY)
        assert titles(view) == ["anna/bridge", "anna/empty"]
        assert (extras(row(view, "anna/bridge")), extras(row(view, "anna/empty"))) == (["2 branches", "Private"], ["0 branches", "Public"])
        press(port, session, view, "Open in GitHub", "anna/bridge")
        assert opened(port) == ["https://github.com/anna/bridge"]
        press(port, session, view, "Copy Source Name", "anna/empty")
        assert copied(port) == "sources/github/anna/empty"
        view = press(port, session, view, "Launch Session with Source", "anna/empty")
        assert field(view, "source")["defaultValue"] == "sources/github/anna/empty"
        view = back(port, session, view)
        site.sources = []
        assert "No Sources Found" in says(press(port, session, view, "Refresh"))


def trays(port):
    return told(port, "host.tray.set")


def entries(menu):
    """Every entry of a menu bar item with those inside submenus."""
    found = []
    for entry in menu["items"]:
        found += [entry, *entry.get("items", [])]
    return found


def click(port, title):
    menu = trays(port)[-1]
    entry = next(e for e in entries(menu) if e["title"].strip() == title)
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"])


def test_jules_menu_bar(data):
    pull = [{"pullRequest": {"url": "https://github.com/anna/bridge/pull/7"}}]
    site = jules(work(1, "AWAITING_PLAN_APPROVAL"), work(2, "COMPLETED", outputs=pull), work(3, "FAILED", createTime=ago(days=20)))
    with drive(data, "jules-agents", site, [KEY["julesApiKey"]]) as port:
        port.open("menu-bar", error="Add your Jules API key")
        assert not trays(port)
        port.open("menu-bar", preferences={"julesApiKey": "wrong"})
        assert trays(port)[-1]["title"] == "⚠" and "did not accept" in trays(port)[-1]["tooltip"]
        _, reply = port.open("menu-bar", preferences=KEY)
        menu = trays(port)[-1]
        assert "Jules is now in the" in notice(reply) and menu["title"] == "❗ 1" and told(port, "host.background.retain")[-1]["data"] == {}
        names = [e["title"] for e in entries(menu)]
        assert "Задача 1 (6 steps)" in names and "Status: Awaiting Plan Approval" in names and "PR 7 anna/bridge" in names and "Задача 3" not in names
        assert next(e for e in menu["items"] if e["title"] == "View All Sessions")["commandName"] == "list-sessions"
        click(port, "PR 7 anna/bridge")
        until(port, lambda: opened(port))
        assert opened(port) == ["https://github.com/anna/bridge/pull/7"]

        def approvals():
            return [call for call in site.changes() if call[0].endswith(":approvePlan")]

        port.say["response"] = 0
        time.sleep(0.4)
        click(port, "Approve Plan for “Задача 1”")
        until(port, lambda: len(asked(port)) == 1)
        time.sleep(0.4)
        assert not approvals()
        port.say["response"] = 1
        click(port, "Approve Plan")
        until(port, lambda: any("Plan approved" in e["title"] for e in entries(trays(port)[-1])))
        assert len(asked(port)) == 2 and len(approvals()) == 1
        # A failure is told in the menu and does not end the extension.
        site.answer = lambda: (500, {})
        time.sleep(0.4)
        click(port, "Approve Plan")
        until(port, lambda: any("may have arrived" in e["title"] for e in entries(trays(port)[-1])))
        assert len(approvals()) == 2
        port.request("background.event", resourceId="jules-overview", actionId="m0-0")
        site.sessions = [work(1, "IN_PROGRESS"), work(5, "FAILED")]
        time.sleep(0.4)
        click(port, "Refresh Now")
        until(port, lambda: trays(port)[-1]["title"] == "▶ 1")
        site.sessions = [work(6, "COMPLETED"), work(5, "FAILED")]
        click(port, "Refresh Now")
        until(port, lambda: trays(port)[-1]["title"] == "✓ 1")
        site.sessions = [work(n, "AWAITING_PLAN_APPROVAL") for n in range(1, 21)]
        time.sleep(0.4)
        click(port, "Refresh Now")
        until(port, lambda: trays(port)[-1]["title"] == "❗ 20")
        assert len(entries(trays(port)[-1])) <= 128 and trays(port)[-1]["items"][-1]["title"] == "Remove This Item"
    with drive(data, "jules-agents", site, [KEY["julesApiKey"]]) as port:
        port.request("background.activate", key="jules-overview", data={})
        until(port, lambda: trays(port))
        assert trays(port)[-1]["title"] == "❗ 20", "the key is kept"
        # A new key of another command reaches the menu.
        port.open("list-sources", preferences={"julesApiKey": "wrong"})
        until(port, lambda: trays(port)[-1]["title"] == "⚠")
        time.sleep(0.4)
        click(port, "Remove This Item")
        until(port, lambda: told(port, "host.tray.remove"))
        assert told(port, "host.background.release") == [{"key": "jules-overview"}]


if __name__ == "__main__":
    run(globals())
