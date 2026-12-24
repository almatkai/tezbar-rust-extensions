"""Protocol tests for the news-b lane. Run through tools/verify.py."""
from base64 import b64encode
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from html import escape
from pathlib import Path
import json
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
PLAIN = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True}
TRAY = {**PLAIN, "host.tray.set": True, "host.tray.remove": True, "host.background.retain": {"retained": True},
        "host.background.release": {"retained": False}}
YES, NO = {"host.dialog.confirm": {"response": 1}}, {"host.dialog.confirm": {"response": 0}}
NOW = datetime.now(timezone.utc)
RECENT = NOW - timedelta(hours=3, minutes=5)
LONG = "Очень длинный текст 🎉 " * 400


class Watched(Port):
    """Fails when a secret shows up in an answer, in a call to the app other than a copy, or in a file."""
    secrets = ()

    def request(self, method, **params):
        before = len(self.calls)
        reply = super().request(method, **params)
        said = json.dumps([reply, [c for c in self.calls[before:] if c[0] != "host.clipboard.write"]], ensure_ascii=False)
        for secret in self.secrets:
            assert secret not in said, f"{secret} is visible after {method}"
        return reply

    def __exit__(self, *problem):
        super().__exit__(*problem)
        for file in self.data.rglob("*"):
            for secret in self.secrets if file.is_file() else ():
                assert secret.encode() not in file.read_bytes(), f"{secret} is readable in {file.name}"


@contextmanager
def port(slug, folder, routes, effects=None, secrets=()):
    """An extension whose web requests go to `routes`. Yields (port, requests seen)."""
    with web(routes) as (origin, seen):
        app = Watched(BINS, LANE, slug, folder, effects or PLAIN, origin)
        app.secrets = secrets
        with app:
            yield app, seen


def rss(*entries, extra=""):
    """Entries are (title, link, description)."""
    body = "".join(
        f"<item><title>{escape(title)}</title><link>{escape(link)}</link>"
        f"<pubDate>{(RECENT - timedelta(minutes=n)).strftime('%a, %d %b %Y %H:%M:%S GMT')}</pubDate>"
        f"<description>{escape(text)}</description>{extra}</item>"
        for n, (title, link, text) in enumerate(entries))
    return f'<?xml version="1.0"?><rss version="2.0"><channel><title>Feed</title>{body}</channel></rss>'


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def options(view):
    return {n["props"]["value"]: n["props"]["title"] for n in nodes(menu(view)) if n["type"] == "List.Dropdown.Item"}


def choose(app, session, view, value):
    return app.act(session, menu(view)["props"]["actionId"], value=value)


def back(app, session, view):
    return app.act(session, view["root"]["props"]["backActionId"])


def actions(view, row):
    known = {a["id"]: a["title"] for a in view["actions"]}
    return [known[i] for i in next(i for i in items(view) if i["title"] == row)["actionIds"]]


def do(app, session, view, title, row=None, error=None, **more):
    """Runs the action `title`, of the row called `row` when given."""
    item = next(i for i in items(view) if i["title"] == row) if row else None
    return app.act(session, action(view, title, item), error=error, **more)


def message(view):
    props = items(view, "List.EmptyView")[0]
    return f"{props['title']} {props['description']}"


def markdown(view):
    return view["root"]["props"]["markdown"]


def pane(view, index=0):
    return items(view, "List.Item.Detail")[index]["markdown"]


def facts(view):
    return {n["props"]["title"]: n["props"].get("text") for n in nodes(view["root"]) if n["type"].endswith("Metadata.Label")}


def tags(node):
    return [n["props"]["text"] for n in nodes(node) if n["type"].endswith("TagList.Item")]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["type"].startswith("Form.") and n["props"].get("id")}


def notice(reply):
    return " ".join(e.get("title") or "" for e in reply.get("effects") or [])


def more(app, session):
    return app.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def query(request):
    return {name: values[0] for name, values in parse_qs(request[3]).items()}


def recovers(slug, folder, command, good, failed_title, expect, preferences=None, refused="refused", secrets=()):
    """Every kind of failure gives a readable screen, and Refresh recovers. A failure after that
    keeps the rows and is only a notice."""
    answer = {"now": None}
    with port(slug, folder, lambda *call: answer["now"] or good(*call), secrets=secrets) as (app, _):
        for status, body, text in [
            (500, "oops", "HTTP 500"), (404, "gone", ""), (401, "", refused), (403, "", "refused"),
            (429, "", "rate limiting"), (200, "<not json or a feed", ""), (200, "", ""), (200, "{}", ""),
        ]:
            answer["now"] = (status, body)
            session, view = app.open(command, preferences=preferences)
            assert failed_title in message(view) and text in message(view), (status, message(view))
            answer["now"] = None
            view = do(app, session, view, "Refresh")
            assert expect in titles(view), titles(view)
            answer["now"] = (503, "")
            app.act(session, action(view, "Refresh"), error="503")
            answer["now"] = None
            assert expect in titles(do(app, session, view, "Refresh"))
            app.dispose(session)


def needs_setup(slug, folder, commands, link):
    """Without its key a command says what to set and asks no service."""
    with port(slug, folder, lambda *_: (500, "")) as (app, seen):
        for command in commands:
            session, view = app.open(command)
            assert "Set up" in message(view) and "settings" in message(view)
            do(app, session, view, "Open Settings")
            assert app.calls[-1] == ("host.settings.open", {"section": "extensions"})
            do(app, session, view, next(a["title"] for a in view["actions"] if a["title"] != "Open Settings"))
            assert app.calls[-1] == ("host.shell.open", {"target": link}), app.calls[-1]
        assert not seen


def pump(app, count):
    """Serves host calls of background work until the menu was drawn `count` times."""
    while len(menus(app)) < count:
        frame = app._frame(20)
        if frame["type"] == "request":
            app._serve(frame)


def menus(app):
    return [params for method, params in app.calls if method == "host.tray.set"]


def entries(entry_list):
    for entry in entry_list:
        yield entry
        yield from entries(entry.get("items") or [])


def lines(app):
    return [i["title"] for i in entries(menus(app)[-1]["items"])]


def click(app, title, inside=None):
    last = menus(app)[-1]
    rows = next(i for i in last["items"] if i["title"] == inside)["items"] if inside else last["items"]
    entry = next(i for i in rows if i["title"] == title)
    app.request("background.event", resourceId=last["resourceId"], actionId=entry["id"])


# ---------------------------------------------------------------------------------- simple boards

BOARDS = [
    ("macrumors", "macrumors", "/feeds.macrumors.com/MacRumors-All", "Could not load MacRumors"),
    ("techcrunch", "index", "/techcrunch.com/feed/", "Could not load TechCrunch"),
    ("the-verge", "the-verge", "/www.theverge.com/rss/index.xml", "Could not load The Verge"),
]


def test_boards_show_open_and_copy(folder):
    feed = rss(("Привет & мир 🎉", "https://e.org/1", "<p>Ein <b>Text</b> [x](javascript:y)</p><script>no</script>"),
               ("Kein Link", "javascript:alert(1)", ""), extra="<category>AI</category><category>Apple</category>")
    for slug, command, address, _ in BOARDS:
        with port(slug, folder / slug, lambda *_: (200, feed)) as (app, seen):
            session, view = app.open(command)
            assert f"/{seen[0][1]}{seen[0][2]}" == address, seen[0][:3]
            assert not {"authorization", "cookie"} & {name.lower() for name in seen[0][4]}
            assert titles(view) == ["Привет & мир 🎉", "Kein Link"], titles(view)
            assert "Ein **Text** \\[x\\]\\(javascript:y\\)" in pane(view) and "no" not in pane(view), pane(view)
            assert "no summary" in pane(view, 1) and "AI" in tags(view["root"])
            assert items(view)[0]["accessories"][0]["text"] == "3h"
            do(app, session, view, "Open in Browser", "Привет & мир 🎉")
            assert app.calls[-1] == ("host.shell.open", {"target": "https://e.org/1"})
            assert notice(do(app, session, view, "Copy Link", "Привет & мир 🎉")) == "Copied"
            assert app.calls[-1] == ("host.clipboard.write", {"text": "https://e.org/1"})
            assert actions(view, "Kein Link") == ["Refresh"]


def test_boards_recover(folder):
    for slug, command, _, failed in BOARDS:
        recovers(slug, folder / slug, command, lambda *_: (200, rss(("Gut", "https://e.org", "x"))), failed, "Gut")


def test_boards_can_be_empty_or_long(folder):
    with port("macrumors", folder, lambda *_: (200, rss())) as (app, _):
        assert "No posts" in message(app.open("macrumors")[1])
    long = rss(*[(f"{n} " + LONG, f"https://e.org/{n}", LONG) for n in range(150)])
    with port("techcrunch", folder, lambda *_: (200, long)) as (app, _):
        assert len(items(app.open("index")[1])) == 100


def test_verge_sections_are_remembered(folder):
    def routes(method, host, path, *_):
        return 200, rss((path, "https://e.org", ""))

    with port("the-verge", folder, routes) as (app, _):
        session, view = app.open("the-verge")
        assert len(options(view)) == 12 and titles(view) == ["/rss/index.xml"]
        view = choose(app, session, view, "science")
        assert titles(view) == ["/rss/science/index.xml"] and menu(view)["props"]["value"] == "science"
        assert titles(choose(app, session, view, "../x")) == ["/rss/science/index.xml"]
    with port("the-verge", folder, routes) as (app, _):
        assert titles(app.open("the-verge")[1]) == ["/rss/science/index.xml"]


# --------------------------------------------------------------------------------------- lobsters

def test_lobsters(folder):
    feed = rss(("Rust в деле 🦀", "https://e.org/a", ""), extra="<guid>https://lobste.rs/s/ab1</guid><author>e.org via gavin_m</author>"
               "<category>rust</category><category>ask</category>")
    with port("lobsters", folder, lambda *_: (200, feed)) as (app, seen):
        session, view = app.open("index")
        assert (seen[0][1], seen[0][2]) == ("lobste.rs", "/rss")
        row = items(view)[0]
        assert (row["title"], row["subtitle"], row["icon"]) == ("Rust в деле 🦀", "rust, ask", "https://lobste.rs/avatars/gavin_m-100.png")
        assert [a["text"] for a in row["accessories"]] == ["e.org via gavin_m", "3h"]
        for title, target in [("Open in Browser", "https://e.org/a"), ("Open Comments in Browser", "https://lobste.rs/s/ab1")]:
            do(app, session, view, title)
            assert app.calls[-1] == ("host.shell.open", {"target": target})
        do(app, session, view, "Copy Link")
        assert app.calls[-1] == ("host.clipboard.write", {"text": "https://e.org/a"})
    recovers("lobsters", folder, "index", lambda *_: (200, feed), "Could not load Lobsters", "Rust в деле 🦀")
    with port("lobsters", folder, lambda *_: (200, rss())) as (app, _):
        assert "No stories" in message(app.open("index")[1])


# ------------------------------------------------------------------------------------ latest news

PLACE = "<html><body><table><tr><td>Country:</td><td><a>Kazakhstan</a></td></tr><tr><td>State:</td><td>Almaty Qalasy</td></tr></table></body></html>"


def bing(method, host, path, search, headers, _):
    if host == "ipaddress.my":
        return 200, PLACE
    assert (host, path) == ("www.bing.com", "/news/search"), host
    assert headers.get("accept-language") == "en"
    word = parse_qs(search)["q"][0]
    if word == "Kazakhstan Almaty Qalasy Crypto" or word.endswith("Planet"):
        return 200, "<html><body>There are no results</body></html>"
    card = ("<div class='news-card' url='https://e.org/{0}'><a class='title'>{1}</a><div class='snippet'>Text [{0}]</div>"
            "<div class='source'><a>{2}</a><span>·</span><span aria-label='x'>{3}</span></div></div>")
    cards = [card.format(1, word, "Старый", "2d"), card.format(2, "Fresh 🎉", "Quick News", "7m")]
    return 200, f"<html><body>{''.join(cards)}</body></html>"


def test_latest_news(folder):
    with port("latest-news", folder, bing) as (app, seen):
        session, view = app.open("index")
        assert view["title"] == "News for Almaty Qalasy, Kazakhstan"
        assert titles(view) == ["Fresh 🎉", "Kazakhstan Almaty Qalasy"]
        assert items(view)[0]["accessories"][0]["text"] == "7m" and facts(view)["Source"]
        assert "Text \\[2\\]" in pane(view)
        do(app, session, view, "Open in Browser", "Fresh 🎉")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://e.org/2"})
        view = choose(app, session, view, "Health")
        assert "Kazakhstan Almaty Qalasy Health" in titles(view)
        assert [r[1] for r in seen] == ["ipaddress.my", "www.bing.com", "www.bing.com"], "the place is looked up once"
        assert "No news" in message(choose(app, session, view, "Planet"))
        view = choose(app, session, app.refresh(session), "Crypto")
        assert "Kazakhstan Crypto" in titles(view) and view["title"] == "News for Kazakhstan", "the country helps out"
        view = do(app, session, view, "Ignore “Quick News”", "Fresh 🎉")
        assert titles(view) == ["Kazakhstan Crypto"]
    with port("latest-news", folder, bing) as (app, _):
        session, view = app.open("index")
        assert titles(view) == ["Kazakhstan Almaty Qalasy"], "ignored sources are remembered"
        view = do(app, session, view, "Ignore “Старый”", "Kazakhstan Almaty Qalasy")
        assert "ignore all of its sources" in message(view)
        view = do(app, session, view, "Show Ignored Sources")
        assert titles(view) == ["Quick News", "Старый"]
        view = do(app, session, view, "Allow This Source", "Quick News")
        assert titles(view) == ["Старый"]
        assert titles(back(app, session, view)) == ["Fresh 🎉"]
        view = do(app, session, app.refresh(session), "Show Ignored Sources")
        view = do(app, session, view, "Allow All Sources")
        assert "No ignored sources" in message(view)
        assert len(titles(back(app, session, view))) == 2
    recovers("latest-news", folder, "index", bing, "Could not load the news", "Fresh 🎉")


# --------------------------------------------------------------------------------- new york times

NYT_KEY = "nyt-secret-0451"
NYT = {"api_key": NYT_KEY}


def nyt(method, host, path, search, *_):
    assert host == "api.nytimes.com", host
    asked = parse_qs(search, keep_blank_values=True)
    if asked["api-key"] != [NYT_KEY]:
        return 401, {"fault": {"faultstring": "Invalid ApiKey"}}
    if path.startswith("/svc/mostpopular/v2/viewed/"):
        return 200, {"results": [{"title": f"Popular {path.rsplit('/', 1)[1]}", "url": "https://n.org/p", "byline": "By Анна",
                                  "published_date": "2026-12-20", "section": "World", "adx_keywords": "Мир;B;C;D", "abstract": "Short *text*",
                                  "media": [{"media-metadata": [{"url": "https://n.org/i.jpg"}]}]}, {"title": "", "url": "x"}]}
    if path.startswith("/svc/topstories/v2/"):
        return 200, {"results": [{"title": f"Top {path.rsplit('/', 1)[1]}", "url": "https://n.org/t", "section": "us", "multimedia": None,
                                  "published_date": RECENT.strftime("%Y-%m-%dT%H:%M:%S+00:00"), "des_facet": ["Law"], "abstract": ""}]}
    page, word = int(asked["page"][0]), asked["q"][0]
    if word == "nothing":
        return 200, {"response": {"docs": None, "metadata": {"hits": 0}}}
    docs = [{"headline": {"main": f"{word} {n}"}, "web_url": f"https://n.org/{n}", "abstract": "A", "lead_paragraph": "B",
             "byline": {"original": None}, "pub_date": "2026-12-20T10:00:26+0000", "section_name": "Books", "keywords": [{"value": "K"}],
             "multimedia": {"thumbnail": {"url": "https://n.org/i.jpg"}}} for n in range(page * 10, min(page * 10 + 10, 13))]
    return 200, {"response": {"docs": docs, "metadata": {"hits": 13}}}


def test_nyt_lists(folder):
    with port("new-york-times", folder, nyt, secrets=[NYT_KEY]) as (app, _):
        session, view = app.open("nyt-popular-posts", preferences=NYT)
        assert titles(view) == ["Popular 1.json"] and tags(view["root"]) == ["Мир", "B", "C"]
        assert facts(view)["Published"] == "Sun, Dec 20, 2026" and facts(view)["Author"] == "By Анна"
        assert "Short \\*text\\*" in pane(view) and items(view)[0]["icon"] == "https://n.org/i.jpg"
        assert titles(choose(app, session, view, "30")) == ["Popular 30.json"]
        session, view = app.open("nyt-top-posts", preferences=NYT)
        assert titles(view) == ["Top politics.json"] and len(options(view)) == 25
        view = choose(app, session, view, "world")
        assert titles(view) == ["Top world.json"] and facts(view)["Section"] == "Us"
        do(app, session, view, "Open in Browser")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://n.org/t"})
    with port("new-york-times", folder, nyt, secrets=[NYT_KEY]) as (app, _):
        assert titles(app.open("nyt-popular-posts", preferences=NYT)[1]) == ["Popular 30.json"]
        assert titles(app.open("nyt-top-posts", preferences=NYT)[1]) == ["Top world.json"]
        session, view = app.open("nyt-top-posts", preferences={"api_key": "wrong"})
        assert "rejected your credentials" in message(view)
        do(app, session, view, "Open Settings")
        assert app.calls[-1][0] == "host.settings.open"


def test_nyt_search(folder):
    with port("new-york-times", folder, nyt, secrets=[NYT_KEY]) as (app, seen):
        session, view = app.open("nyt-search-posts", preferences=NYT)
        assert len(items(view)) == 10 and view["root"]["props"]["filtering"] is False
        view = app.search(session, "книги & 🎉")
        assert titles(view)[0] == "книги & 🎉 0" and "**A**\n\nB" in pane(view)
        assert view["root"]["props"]["__hasMore"]
        count = len(seen)
        app.search(session, " книги  & 🎉 ")
        assert len(seen) == count, "the same words are not asked for twice"
        view = more(app, session)
        assert len(items(view)) == 13 and not view["root"]["props"]["__hasMore"]
        assert "No articles" in message(app.search(session, "nothing"))
    needs_setup("new-york-times", folder, ["nyt-popular-posts", "nyt-search-posts", "nyt-top-posts"], "https://developer.nytimes.com/get-started")
    for command, expect in [("nyt-popular-posts", "Popular 1.json"), ("nyt-search-posts", " 0"), ("nyt-top-posts", "Top politics.json")]:
        recovers("new-york-times", folder / command, command, nyt, "Could not load The New York Times", expect.strip() if command == "nyt-search-posts" else expect,
                 NYT, "rejected your credentials", [NYT_KEY])


# ------------------------------------------------------------------------------------------ v2ex

def v2ex_topic(number, **changes):
    topic = {"id": number, "title": f"Тема {number} 🎉", "url": f"https://www.v2ex.com/t/{number}", "content": "текст", "replies": 45,
             "content_rendered": "<p>Привет <b>мир</b></p>", "created": int(RECENT.timestamp()), "last_modified": int(RECENT.timestamp()),
             "last_touched": int(RECENT.timestamp()), "node": {"title": "程序员", "avatar_mini": "https://cdn.org/n.png"},
             "member": {"username": "livid", "avatar_normal": "https://cdn.org/m.png"}}
    return {**topic, **changes}


def test_v2ex_hot(folder):
    def routes(method, host, path, *_):
        assert (host, path) == ("www.v2ex.com", "/api/topics/hot.json"), (host, path)
        return 200, [v2ex_topic(1), v2ex_topic(2, node=None, member=None, url="javascript:x")]

    with port("v2ex", folder, routes) as (app, _):
        session, view = app.open("hot")
        first, second = items(view)
        assert (first["title"], first["subtitle"], first["icon"]) == ("Тема 1 🎉", "程序员", "https://cdn.org/m.png")
        assert [a["text"] for a in first["accessories"]] == ["💬 45", "3h"] and second["icon"] == "💬"
        do(app, session, view, "Open in Browser", "Тема 1 🎉")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://www.v2ex.com/t/1"})
        do(app, session, view, "Copy Link", "Тема 1 🎉")
        assert app.calls[-1] == ("host.clipboard.write", {"text": "https://www.v2ex.com/t/1"})
    recovers("v2ex", folder, "hot", routes, "Could not load V2EX", "Тема 1 🎉")


def test_v2ex_uses_the_proxy(folder):
    # A client of a proxy sends the whole address in the first line, so the "host" is the scheme.
    asked = []

    def proxy(method, host, path, search, headers, _):
        asked.append((path, headers.get("Proxy-Authorization") or headers.get("proxy-authorization")))
        return (407, "") if len(asked) == 2 else (200, [v2ex_topic(1)])

    with web(proxy) as (address, _), port("v2ex", folder, lambda *_: (500, "")) as (app, direct):
        at = address.removeprefix("http://")
        session, view = app.open("hot", preferences={"proxy": f"http://me:pr0xy@{at}"})
        assert titles(view) == ["Тема 1 🎉"] and not direct
        assert asked[0][0].endswith("/www.v2ex.com/api/topics/hot.json") and asked[0][1] == "Basic " + b64encode(b"me:pr0xy").decode()
        session, view = app.open("hot", preferences={"proxy": at})
        assert "asks for a name" in message(view)
        assert titles(do(app, session, view, "Refresh")) == ["Тема 1 🎉"]
        for bad in ["socks5://127.0.0.1:1", "не адрес", "http://me:pr0xy@x:y"]:
            session, view = app.open("hot", preferences={"proxy": bad})
            assert "not a valid address" in message(view) and "pr0xy" not in json.dumps(view)
            do(app, session, view, "Open Settings")
        session, view = app.open("hot", preferences={"proxy": "http://127.0.0.1:9"})
        assert "through the proxy" in message(view)
        assert not direct, "nothing goes around the proxy"


# ----------------------------------------------------------------------------------- v2ex viewer

V2_TOKEN = "11112222-v2ex-secret-0451"
V2 = {"token": V2_TOKEN, "nodes": "programmer create"}


class Viewer:
    def __init__(self):
        self.notifications = [7, 8]

    def __call__(self, method, host, path, search, headers, _):
        assert host == "www.v2ex.com", host
        if path in ("/api/topics/hot.json", "/api/topics/latest.json"):
            assert "authorization" not in headers
            return 200, [v2ex_topic(1 if "hot" in path else 2)]
        if headers.get("authorization") != f"Bearer {V2_TOKEN}":
            return 401, {"success": False, "message": "Token not found"}
        page = int(parse_qs(search).get("p", ["1"])[0])
        done = lambda result: (200, {"success": True, "message": "", "result": result})  # noqa: E731
        path = path.removeprefix("/api/v2/")
        if path in ("nodes/programmer", "nodes/create"):
            return done({"title": {"programmer": "程序员", "create": "分享创造"}[path[6:]]})
        if path in ("nodes/programmer/topics", "nodes/create/topics"):
            start = 100 if "create" in path else 0
            return done([v2ex_topic(start + n, node=None, member=None) for n in range(page * 20 - 19, page * 20 + 1)] if page < 3 else [])
        if path.endswith("/replies"):
            return done([{"id": n, "content_rendered": f"<p>Ответ <i>{n}</i></p>", "created": 1, "member": {"username": "a_b"}}
                         for n in range(page * 20 - 19, min(page * 20, 45) + 1)])
        if path.startswith("topics/"):
            return done(v2ex_topic(int(path[7:])))
        if path == "notifications":
            return done([{"id": n, "member": {"username": "аня"}, "payload": "Да *", "created": int(RECENT.timestamp()),
                          "text": f'<a href="/member/a">аня</a> 在回复 <a href="/t/{n}#reply3">Тема {n}</a> 时提到了你'}
                         for n in self.notifications] if page == 1 else [])
        if path.startswith("notifications/") and method == "DELETE":
            self.notifications.remove(int(path[14:]))
            return 200, {"success": True, "message": "deleted"}
        if path == "token":
            return done({"token": V2_TOKEN, "scope": "everything", "expiration": 86400, "good_for_days": 1, "total_used": 5, "last_used": 0,
                         "created": 1_700_000_000})
        return 404, ""


def test_viewer_topics_by_node(folder):
    with port("v2ex-viewer", folder, Viewer(), secrets=[V2_TOKEN]) as (app, seen):
        session, view = app.open("viewNodeTopics", preferences=V2)
        assert options(view) == {"programmer": "程序员", "create": "分享创造"} and len(items(view)) == 20
        assert len(items(more(app, session))) == 40
        view = more(app, session)
        assert len(items(view)) == 40 and not view["root"]["props"]["__hasMore"]
        view = choose(app, session, view, "create")
        assert titles(view)[0] == "Тема 101 🎉"
        page = do(app, session, view, "Show Topic", "Тема 101 🎉")
        assert "Привет **мир**" in markdown(page) and "**a\\_b** · #1" in markdown(page) and "Ответ *20*" in markdown(page), markdown(page)[:300]
        assert facts(page)["Author"] == "livid", "the author comes from the topic itself"
        page = do(app, session, page, "Load More Replies")
        page = do(app, session, page, "Load More Replies")
        assert "#45" in markdown(page) and "Load More Replies" not in [a["title"] for a in page["actions"]]
        assert len(items(back(app, session, page))) == 20
    with port("v2ex-viewer", folder, Viewer(), secrets=[V2_TOKEN]) as (app, seen):
        _, view = app.open("viewNodeTopics", preferences=V2)
        assert titles(view)[0] == "Тема 101 🎉" and options(view)["create"] == "分享创造"
        assert [r[2] for r in seen] == ["/api/v2/nodes/create/topics"], "names of nodes are kept"
        app.open("viewNodeTopics", preferences={**V2, "nodes": " ../x "}, error="Add at least one node")
    recovers("v2ex-viewer", folder / "r", "viewNodeTopics", Viewer(), "Could not load V2EX", "Тема 1 🎉", V2, "rejected your credentials", [V2_TOKEN])


def test_viewer_public_lists(folder):
    with port("v2ex-viewer", folder, Viewer(), secrets=[V2_TOKEN]) as (app, _):
        session, view = app.open("viewHotTopics")
        assert titles(view) == ["Тема 1 🎉"]
        page = do(app, session, view, "Show Topic")
        assert "Add your V2EX token" in markdown(page) and "Привет" in markdown(page)
        do(app, session, page, "Open Settings")
        assert app.calls[-1][0] == "host.settings.open"
        session, view = app.open("viewLatestTopics", preferences=V2)
        assert titles(view) == ["Тема 2 🎉"] and items(view)[0]["subtitle"] == "程序员"
        do(app, session, view, "Open in Browser")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://www.v2ex.com/t/2"})
    for command, expect in [("viewHotTopics", "Тема 1 🎉"), ("viewLatestTopics", "Тема 2 🎉")]:
        recovers("v2ex-viewer", folder / command, command, Viewer(), "Could not load V2EX", expect, V2)


def test_viewer_notifications(folder):
    site = Viewer()
    deleted = lambda seen: [r[2] for r in seen if r[0] == "DELETE"]  # noqa: E731
    with port("v2ex-viewer", folder, site, {**PLAIN, **NO}, [V2_TOKEN]) as (app, seen):
        session, view = app.open("viewNotifications", preferences=V2)
        assert titles(view) == ["аня 在回复 Тема 7 时提到了你", "аня 在回复 Тема 8 时提到了你"], titles(view)
        assert "Да \\*" in pane(view) and facts(view)["From"] == "аня"
        do(app, session, view, "Open Topic", titles(view)[0])
        assert app.calls[-1] == ("host.shell.open", {"target": "https://www.v2ex.com/t/7#reply3"})
        do(app, session, view, "Delete Notification", titles(view)[0])
        assert app.calls[-1][0] == "host.dialog.confirm" and not deleted(seen)
        app.effects = {**PLAIN, **YES}
        view = do(app, session, view, "Delete Notification", titles(view)[0])
        assert deleted(seen) == ["/api/v2/notifications/7"] and len(items(view)) == 1 and notice(view) == "Notification deleted"
        site.notifications.clear()
        assert "Nothing here" in message(do(app, session, view, "Refresh"))
    recovers("v2ex-viewer", folder, "viewNotifications", Viewer(), "Could not load V2EX", "аня 在回复 Тема 7 时提到了你", V2,
             "rejected your credentials", [V2_TOKEN])


def test_viewer_token(folder):
    answer = [(500, "")]
    site = Viewer()
    with port("v2ex-viewer", folder, lambda *call: answer.pop() if answer else site(*call), secrets=[V2_TOKEN]) as (app, _):
        session, view = app.open("viewToken", preferences=V2)
        assert "HTTP 500" in markdown(view).replace("\\", "") and "0451" in markdown(view)
        view = do(app, session, view, "Refresh")
        assert facts(view)["Used"] == "5 times" and facts(view)["Last Used"] == "Never" and tags(view["root"]) == ["everything"]
        assert "2023" in facts(view)["Expires"]
        do(app, session, view, "Copy Token")
        assert app.calls[-1] == ("host.clipboard.write", {"text": V2_TOKEN})
        do(app, session, view, "Manage Tokens on V2EX")
    needs_setup("v2ex-viewer", folder, ["viewNodeTopics", "viewNotifications", "viewToken"], "https://www.v2ex.com/settings/tokens")


# ----------------------------------------------------------------------------------- y combinator

def yc(method, host, path, search, *_):
    if host == "www.ycombinator.com":
        assert path == "/demoday", path
        day = NOW + timedelta(days=40)
        return 200, f"<html><body><h1>Demo Day</h1><p>The W{day:%y} Demo Day will be held on {day:%A}, {day:%B} {day.day}th.</p></body></html>"
    assert (host, path) == ("api.ycombinator.com", "/v0.1/companies"), host
    asked = {name: values[0] for name, values in parse_qs(search).items()}
    page = int(asked["page"])
    if asked.get("q") == "nothing":
        return 200, {"companies": [], "page": 1, "totalPages": 0}
    companies = [{"id": page * 100 + n, "name": f"{asked.get('q', 'Все')} {asked.get('batch', '-')} {page}.{n}", "website": "https://www.a.org",
                  "url": "https://www.ycombinator.com/companies/a", "oneLiner": "Делает *всё* 🎉", "longDescription": LONG, "teamSize": 5, "batch": "W27",
                  "status": "Active", "industries": ["B2B"], "locations": ["Almaty", "Berlin"], "smallLogoUrl": "https://a.org/i.png"} for n in range(25)]
    reply = {"companies": companies, "page": page, "totalPages": 2}
    return 200, {**reply, "nextPage": "https://api"} if page < 2 else reply


def test_yc_companies(folder):
    with port("y-combinator", folder, yc) as (app, _):
        session, view = app.open("search-companies")
        assert titles(view)[0] == "Все - 1.0" and view["root"]["props"]["__hasMore"]
        assert facts(view)["Location"] == "Almaty; Berlin" and facts(view)["Team Size"] == "5" and tags(view["root"])[0] == "B2B"
        assert options(view)["w06"] == "Winter 2006" and "w05" not in options(view) and "p24" not in options(view)
        view = more(app, session)
        assert len(items(view)) == 50 and not view["root"]["props"]["__hasMore"]
        view = app.search(session, "банк")
        assert titles(view)[0] == "банк - 1.0"
        view = choose(app, session, view, "s05")
        assert titles(view)[0] == "банк s05 1.0"
        for title, target in [("Open in Browser", "https://www.ycombinator.com/companies/a"), ("Open Company Website", "https://www.a.org/")]:
            do(app, session, view, title, titles(view)[0])
            assert app.calls[-1] == ("host.shell.open", {"target": target})
        do(app, session, view, "Copy Company Website", titles(view)[0])
        assert app.calls[-1] == ("host.clipboard.write", {"text": "https://www.a.org/"})
        assert "No companies" in message(app.search(session, "nothing"))
    with port("y-combinator", folder, yc) as (app, _):
        assert titles(app.open("search-companies")[1])[0] == "Все s05 1.0", "the batch is remembered"
    recovers("y-combinator", folder / "r", "search-companies", yc, "Could not load the companies", "Все - 1.0")


def test_yc_demo_day(folder):
    broken = []
    with port("y-combinator", folder, lambda *call: broken.pop() if broken else yc(*call), TRAY) as (app, _):
        _, reply = app.open("demo-day-countdown")
        assert reply["mode"] == "no-view" and "Demo Day Countdown is now in the" in reply["message"]
        shown = menus(app)[-1]
        assert shown["title"] in ("39 days", "40 days", "41 days") and shown["title"] in shown["tooltip"], shown
        assert next(i for i in shown["items"] if i["title"] == "Search Companies")["commandName"] == "search-companies"
        click(app, "Open Bookface")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://bookface.ycombinator.com/"})
        click(app, next(line for line in lines(app) if line.startswith("Demo Day: ")))
        assert app.calls[-1] == ("host.shell.open", {"target": "https://www.ycombinator.com/demoday"})
        click(app, "Open Settings")
        assert app.calls[-1][0] == "host.settings.open"
    lease = next(p for m, p in app.calls if m == "host.background.retain")
    assert lease == {"key": "demo-day-countdown", "durable": True, "data": {"preferences": {"demoDay": "2023-04-05"}}}, lease
    with port("y-combinator", folder, lambda *call: broken.pop() if broken else yc(*call), TRAY) as (app, _):
        broken.append((500, ""))
        app.request("background.activate", key=lease["key"], data=lease["data"])
        pump(app, 1)
        assert any("HTTP 500" in line for line in lines(app)) and menus(app)[-1]["title"] == ""
        click(app, "Refresh Now")
        assert menus(app)[-1]["title"].endswith("days")
        broken.append((200, "<html><body>Soon</body></html>"))
        click(app, "Refresh Now")
        assert "The next Demo Day has not been announced" in lines(app)
        click(app, "Remove This Item")
        assert app.calls[-1] == ("host.tray.remove", {"resourceId": "demo-day-countdown"})


# ------------------------------------------------------------------------------------ cricketcast

SCORES = ('<rss version="2.0"><channel>' + "".join(
    f"<item><title>{title}</title><guid>http://www.cricinfo.com/ci/engine/match/{n}.html</guid></item>"
    for n, title in [(11, "Bengal 424/8 * v Keralam"), (12, "Индия v Pakistan")]) + "</channel></rss>")


def cricket(details):
    def routes(method, host, path, *_):
        if host == "static.cricinfo.com":
            assert path == "/rss/livescores.xml"
            return 200, SCORES
        if path == "/rss/content/story/feeds/0.xml":
            return 200, rss(("Новость 🏏", "http://www.espncricinfo.com/story/1", "Bat & ball"),
                            extra='<coverImages>https://e.org/s.jpg</coverImages><media:content url="http://e.org/l.jpg"/>')
        assert host == "www.espncricinfo.com" and path.startswith("/matches/engine/match/"), path
        if not details:
            return 403, "<h1>Access Denied</h1>"
        return 200, {"match": {"current_summary": "BEN 424/8 (99.1 ov, Анна 50*)" if "11" in path else ""}, "team": [{"team_id": "3", "logo_image_path": "/3.png"}],
                     "live": {"status": "Starts at 09:00", "innings": {"batting_team_id": 3}}}
    return routes


def test_cricket_scores(folder):
    with port("cricketcast", folder, cricket(True)) as (app, _):
        session, view = app.open("index")
        first, second = items(view)
        assert (first["title"], first["subtitle"], first["icon"]) == ("Bengal 424/8* v Keralam", "99.1 ov, Анна 50*", "https://p.imgci.com/3.png")
        assert second["subtitle"] == "Starts at 09:00"
        do(app, session, view, "Open in Browser", first["title"])
        assert app.calls[-1] == ("host.shell.open", {"target": "http://www.cricinfo.com/ci/engine/match/11.html"})
        do(app, session, view, "Copy Link", first["title"])
        assert app.calls[-1][0] == "host.clipboard.write"
    with port("cricketcast", folder, cricket(False)) as (app, seen):
        session, view = app.open("index")
        assert [i["subtitle"] for i in items(view)] == ["Bengal batting", "No score yet"]
        do(app, session, view, "Refresh")
        assert sum("/engine/match/" in r[2] for r in seen) == 1, "a refusal is respected"
    recovers("cricketcast", folder, "index", cricket(False), "Could not load the scores", "Bengal 424/8* v Keralam")
    with port("cricketcast", folder, lambda *_: (200, rss())) as (app, _):
        assert "No matches" in message(app.open("index")[1])


def test_cricket_news(folder):
    with port("cricketcast", folder, cricket(True)) as (app, _):
        session, view = app.open("news")
        assert view["root"]["props"]["isShowingDetail"] is False and items(view)[0]["icon"] == "https://e.org/s.jpg"
        view = do(app, session, view, "Show Details")
        assert view["root"]["props"]["isShowingDetail"] and "https://e.org/l.jpg" in pane(view) and "Bat & ball" in pane(view).replace("\\", "")
    with port("cricketcast", folder, cricket(True)) as (app, _):
        session, view = app.open("news")
        assert view["root"]["props"]["isShowingDetail"], "the choice is remembered"
        assert do(app, session, view, "Hide Details")["root"]["props"]["isShowingDetail"] is False
    recovers("cricketcast", folder, "news", cricket(True), "Could not load the cricket news", "Новость 🏏")


def test_cricket_menu(folder):
    broken = []
    routes = lambda *call: (500, "") if broken else cricket(False)(*call)  # noqa: E731
    with port("cricketcast", folder, routes, TRAY) as (app, _):
        _, reply = app.open("scores-menu-bar")
        assert "Cricket Scores is now in the" in reply["message"]
        assert menus(app)[-1]["tooltip"] == "Bengal 424/8* v Keralam (2 in all)" and "Open Settings" not in lines(app)
        click(app, "Bengal 424/8* v Keralam – Bengal batting")
        assert app.calls[-1] == ("host.shell.open", {"target": "http://www.cricinfo.com/ci/engine/match/11.html"})
        broken.append(1)
        click(app, "Refresh Now")
        assert any("HTTP 500" in line for line in lines(app))
        broken.clear()
        click(app, "Refresh Now")
        assert "Индия v Pakistan – No score yet" in lines(app)
        click(app, "Remove This Item")
        assert app.calls[-1][0] == "host.tray.remove"
    with port("cricketcast", folder, routes, {**TRAY, "host.background.retain": {"retained": False}}) as (app, _):
        app.open("scores-menu-bar", error="could not keep the item running")
        assert app.calls[-1][0] == "host.tray.remove"


# ----------------------------------------------------------------------------------------- feedly

FEEDLY_TOKEN = "feedly-secret-0451"
FEEDLY = {"feedlyAccessToken": FEEDLY_TOKEN}


def feedly(saved, scheme=""):
    feed = lambda name, updated: {"id": f"feed/{name}", "title": name, "updated": updated, "website": "https://e.org", "visualUrl": "https://e.org/i.png"}  # noqa: E731

    def routes(method, host, path, search, headers, body):
        assert host == "cloud.feedly.com", host
        if headers.get("authorization") != scheme + FEEDLY_TOKEN:
            return 401, {"errorCode": 401}
        if path == "/v3/collections":
            return 200, [{"id": "c1", "label": "Техника", "feeds": [feed("Old", 1000), feed("Новое 🎉", 9000)]},
                         {"id": "c2", "label": "News", "feeds": [feed("Old", 1000)]}]
        if path == "/v3/markers":
            saved.append(json.loads(body))
            return 200, ""
        asked = parse_qs(search)
        assert path == "/v3/streams/contents" and asked["streamId"] == ["feed/Новое 🎉"], (path, asked)
        start = 20 if asked.get("continuation") == ["next:1"] else 0
        found = [{"id": f"entry/{n}", "title": f"Статья {n}", "canonicalUrl": f"https://e.org/{n}", "published": int(RECENT.timestamp() * 1000) - n, "unread": n == 0,
                  "summary": {"content": "<h2>Да</h2><script>no</script>"}, "author": "Аня"} for n in range(start, start + 20)]
        return 200, {"items": found, **({} if start else {"continuation": "next:1"})}
    return routes


def test_feedly(folder):
    saved = []
    with port("feedly", folder, feedly(saved), secrets=[FEEDLY_TOKEN]) as (app, _):
        session, view = app.open("feedly", preferences=FEEDLY)
        assert titles(view) == ["Новое 🎉", "Old"], "newest first and every feed once"
        assert options(view) == {"0": "All", "c1": "Техника", "c2": "News"}
        assert titles(choose(app, session, view, "c2")) == ["Old"]
        view = choose(app, session, app.refresh(session), "0")
        do(app, session, view, "Open Website", "Old")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://e.org/"})
        view = do(app, session, view, "Show Articles", "Новое 🎉")
        assert len(items(view)) == 20 and [a["text"] for a in items(view)[0]["accessories"]] == ["Unread", "3h"]
        view = more(app, session)
        assert len(items(view)) == 40 and not view["root"]["props"]["__hasMore"]
        assert notice(do(app, session, view, "Save to Read Later", "Статья 3")) == "Saved to Read Later"
        assert saved == [{"action": "markAsSaved", "type": "entries", "entryIds": ["entry/3"]}]
        page = do(app, session, view, "Read Article", "Статья 1")
        assert "## Да" in markdown(page) and "no" not in markdown(page) and facts(page)["Author"] == "Аня"
        do(app, session, page, "Open in Browser")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://e.org/1"})
        view = back(app, session, page)
        assert len(items(view)) == 40
        assert titles(back(app, session, view)) == ["Новое 🎉", "Old"]
    with port("feedly", folder, feedly(saved, "Bearer "), secrets=[FEEDLY_TOKEN]) as (app, _):
        assert titles(app.open("feedly", preferences=FEEDLY)[1]) == ["Новое 🎉", "Old"], "the other way to send the token"
    needs_setup("feedly", folder, ["feedly"], "https://feedly.com/v3/auth/dev")
    recovers("feedly", folder, "feedly", feedly(saved), "Could not load Feedly", "Old", FEEDLY, "rejected your credentials", [FEEDLY_TOKEN])


def test_feedly_feed_recovers(folder):
    broken = []
    with port("feedly", folder, lambda *call: (500, "") if broken else feedly([])(*call), secrets=[FEEDLY_TOKEN]) as (app, _):
        session, view = app.open("feedly", preferences=FEEDLY)
        broken.append(1)
        view = do(app, session, view, "Show Articles", "Новое 🎉")
        assert "HTTP 500" in message(view)
        broken.clear()
        view = do(app, session, view, "Refresh")
        assert len(items(view)) == 20
        broken.append(1)
        do(app, session, view, "Save to Read Later", "Статья 3", error="HTTP 500")


# ----------------------------------------------------------------------------------------- dev.to

DEV_KEY = "dev-secret-0451"
DEV = {"access-token": DEV_KEY}


class Dev:
    def __init__(self):
        self.sent, self.fail = [], None

    def __call__(self, method, host, path, search, headers, body):
        assert host == "dev.to", host
        if path == "/api/tags":
            assert "api-key" not in headers
            return 200, [{"name": "rust"}, {"name": "tutorial"}]
        if headers.get("api-key") != DEV_KEY:
            return 401, {"error": "unauthorized", "status": 401}
        page = int(parse_qs(search).get("page", ["1"])[0])
        if method in ("POST", "PUT"):
            self.sent.append((method, path, json.loads(body)["article"]))
            return self.fail or (200, {"id": 9, "url": "https://dev.to/me/new-1"})
        if path == "/api/articles/me/all":
            return 200, [{"id": page * 100 + n, "title": f"Статья {page}.{n}", "url": f"https://dev.to/me/{n}", "published": n % 2 == 0, "tag_list": ["rust"],
                          "body_markdown": f"# Текст {n} 🎉", "page_views_count": 3, "published_at": "2026-12-20T10:00:00Z" if n % 2 == 0 else None}
                         for n in range(30 if page == 1 else 4)]
        if path == "/api/readinglist":
            return 200, [{"id": 1, "article": {"id": 5, "title": "Сохранено 🎉", "url": "https://dev.to/a/b", "description": "О *чём*", "tags": "ai, web",
                                               "user": {"name": "Аня"}, "reading_time_minutes": 4, "cover_image": "https://e.org/c.png"}}]
        assert path == "/api/articles/5", path
        return 200, {"id": 5, "body_html": "<h2>Глава</h2><p>Да</p>"}


def dev_form(view, **values):
    """Values under the names the fields have in this form."""
    return {next(name for name in fields(view) if name.startswith(key)): value for key, value in values.items()}


def test_dev_articles(folder):
    with port("dev-to", folder, Dev(), {**PLAIN, "host.clipboard.pasteText": True}, [DEV_KEY]) as (app, _):
        session, view = app.open("search-article", preferences=DEV)
        assert titles(view, "List.Section") == ["Published", "Drafts"] and len(items(view)) == 30
        assert actions(view, "Статья 1.0")[:3] == ["Open in Browser", "Paste Article", "Copy Article"]
        assert "# Текст 0 🎉" in pane(view) and facts(view)["Views"] == "3"
        view = more(app, session)
        assert len(items(view)) == 34 and not view["root"]["props"]["__hasMore"]
        do(app, session, view, "Open in Browser", "Статья 1.1")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://dev.to/me/1/edit"}), "drafts open in the editor"
        do(app, session, view, "Paste Article", "Статья 1.2")
        assert app.calls[-1] == ("host.clipboard.pasteText", {"text": "# Текст 2 🎉"})
        do(app, session, view, "Copy Article", "Статья 1.2")
        assert app.calls[-1] == ("host.clipboard.write", {"text": "# Текст 2 🎉"})
        do(app, session, view, "Copy Link", "Статья 1.2")
        assert app.calls[-1] == ("host.clipboard.write", {"text": "https://dev.to/me/2"})
        view = app.open("search-article", preferences={**DEV, "primary-action": "copy"})[1]
        assert actions(view, "Статья 1.0")[1:3] == ["Copy Article", "Paste Article"]
    needs_setup("dev-to", folder, ["search-article", "create-article", "search-reading-list"], "https://dev.to/settings/extensions")
    for command, expect in [("search-article", "Статья 1.0"), ("search-reading-list", "Сохранено 🎉")]:
        recovers("dev-to", folder / command, command, Dev(), "Could not load DEV", expect, DEV, "rejected your credentials", [DEV_KEY])


def test_dev_create(folder):
    site = Dev()
    with port("dev-to", folder, site, {**PLAIN, **NO}, [DEV_KEY]) as (app, _):
        session, form = app.open("create-article", preferences=DEV)
        options = [n["props"]["value"] for n in nodes(form["root"]) if n["type"] == "Form.TagPicker.Item"]
        assert options == ["tutorial", "rust"] and fields(form)["tags-1"]["defaultValue"] == ["tutorial"]
        filled = dev_form(form, title="Привет 🎉", body="# Мир", tags=["rust"], published="false")
        do(app, session, form, "Save Article", error="Fill in a title", **dev_form(form, title=" ", body="x"))
        do(app, session, form, "Save Article", error="at most 4 tags", **{**filled, "tags-1": list("abcde")})
        assert not site.sent
        # Publishing asks first; a draft does not.
        do(app, session, form, "Save Article", **{**filled, "published-1": "true"})
        assert app.calls[-1][0] == "host.dialog.confirm" and not site.sent
        site.fail = (422, {"error": "Title has already been used", "status": 422})
        do(app, session, form, "Save Article", error="already been used", **filled)
        site.fail = (500, "")
        do(app, session, form, "Save Article", error="HTTP 500", **filled)
        site.sent.clear()
        site.fail = None
        page = do(app, session, form, "Save Article", **filled)
        assert site.sent == [("POST", "/api/articles", {"title": "Привет 🎉", "published": False, "body_markdown": "# Мир", "tags": ["rust"]})]
        assert "draft is saved" in markdown(page)
        do(app, session, page, "Open in Browser")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://dev.to/me/new-1/edit"})
        form = do(app, session, page, "Write Another Article")
        app.effects = {**PLAIN, **YES}
        page = do(app, session, form, "Save Article", **dev_form(form, title="Два", body="x", tags=[], published="true"))
        assert site.sent[-1][2]["published"] is True and len(site.sent) == 2 and "is published" in markdown(page)


def test_dev_edit_and_reading_list(folder):
    site = Dev()
    with port("dev-to", folder, site, {**PLAIN, **YES}, [DEV_KEY]) as (app, seen):
        session, view = app.open("search-article", preferences=DEV)
        form = do(app, session, view, "Edit Article", "Статья 1.0")
        assert fields(form)["title-1"]["defaultValue"] == "Статья 1.0" and "published-1" not in fields(form)
        page = do(app, session, form, "Update Article", **dev_form(form, title="Новое", body="x", tags=["rust"]))
        assert app.calls[-1][0] == "host.dialog.confirm", "readers see the change at once"
        assert site.sent == [("PUT", "/api/articles/100", {"title": "Новое", "published": True, "body_markdown": "x", "tags": ["rust"]})]
        count = len(seen)
        assert len(items(back(app, session, page))) == 30 and len(seen) == count + 1, "the list is loaded again"
        form = do(app, session, app.refresh(session), "Edit Article", "Статья 1.1")
        assert "published-2" in fields(form)
        assert len(items(back(app, session, form))) == 30
        session, view = app.open("search-reading-list", preferences=DEV)
        assert tags(view["root"]) == ["ai", "web"] and facts(view)["Author"] == "Аня" and "https://e.org/c.png" in pane(view)
        page = do(app, session, view, "Show Details")
        assert "## Глава" in markdown(page) and facts(page)["Reading Time"] == "4 min"
        view = back(app, session, page)
        assert titles(view) == ["Сохранено 🎉"]
        form = do(app, session, view, "New Article")
        assert fields(form)


# ---------------------------------------------------------------------------------------- feedbin

FB_PASSWORD = "fb secret 0451 пароль"
FB = {"email": "me@example.org", "password": FB_PASSWORD}
FB_LOGIN = b64encode(f"me@example.org:{FB_PASSWORD}".encode()).decode()
FB_SECRETS = [FB_PASSWORD, FB_LOGIN]


class Feedbin:
    def __init__(self):
        self.unread, self.starred, self.sent, self.fail = [1, 60], [2], [], None
        self.feeds = {10: "Новости 🎉", 20: "Tech", 30: "Pages"}

    def entry(self, n):
        feed = [10, 20, 30][n % 3]
        return {"id": n, "feed_id": feed, "title": f"Запись {n}" if n != 3 else None, "summary": f"Кратко {n}", "url": f"https://e.org/{n}", "author": "Аня",
                "content": f"<p>Текст <b>{n}</b></p>", "published": (RECENT - timedelta(minutes=n)).strftime("%Y-%m-%dT%H:%M:%S.000000Z")}

    def subscription(self, feed):
        return {"id": feed + 1, "feed_id": feed, "title": self.feeds[feed], "feed_url": f"https://e.org/{feed}.xml",
                "site_url": "http://pages.feedbinusercontent.com" if feed == 30 else f"https://site{feed}.org"}

    def __call__(self, method, host, path, search, headers, body):
        assert host == "api.feedbin.com", host
        if headers.get("authorization") != f"Basic {FB_LOGIN}":
            return 401, "HTTP Basic: Access denied."
        if self.fail:
            return self.fail
        path = path.removeprefix("/v2/")
        if method != "GET":
            return self.change(method, path, json.loads(body) if body else None)
        asked = {name: values[0] for name, values in parse_qs(search).items()}
        if path == "subscriptions.json":
            return 200, [self.subscription(feed) for feed in self.feeds]
        if path in ("unread_entries.json", "starred_entries.json"):
            return 200, self.unread if "unread" in path else self.starred
        assert path.endswith("entries.json"), path
        ids = [n for n in range(1, 71) if self.entry(n)["feed_id"] in self.feeds]
        if path.startswith("feeds/"):
            ids = [n for n in ids if self.entry(n)["feed_id"] == int(path.split("/")[1])]
        if asked.get("starred"):
            ids = [n for n in ids if n in self.starred]
        if asked.get("read") == "false":
            ids = [n for n in ids if n in self.unread]
        size, page = int(asked["per_page"]), int(asked.get("page", 1))
        ids = ids[(page - 1) * size:page * size]
        return (200, [self.entry(n) for n in ids]) if ids or page == 1 else (404, "")

    def change(self, method, path, body):
        self.sent.append((method, path, body))
        if path == "unread_entries.json":
            self.unread = [n for n in self.unread if n not in body["unread_entries"]]
        elif path == "starred_entries.json":
            ids = body["starred_entries"]
            self.starred = self.starred + ids if method == "POST" else [n for n in self.starred if n not in ids]
        elif path == "pages.json":
            return 201, {"id": 99, "title": "Страница 🎉", "url": body["url"]}
        elif method == "POST":
            return {
                "https://one.org/": (201, {"id": 5, "feed_id": 50, "title": "One"}),
                "https://known.org/": (302, "", {"Location": "https://api.feedbin.com/v2/subscriptions/5.json"}),
                "https://many.org/": (300, [{"feed_url": "https://one.org/", "title": "Первый"}, {"feed_url": "https://known.org/", "title": "Second"},
                                            {"feed_url": "https://none.org/", "title": ""}, {"feed_url": "javascript:x", "title": "Bad"}]),
            }.get(body["feed_url"], (404, ""))
        elif method == "PATCH":
            self.feeds[int(path[14:-5]) - 1] = body["title"]
        elif method == "DELETE":
            del self.feeds[int(path[14:-5]) - 1]
            return 204, ""
        return 200, []


def test_feedbin_entries(folder):
    site = Feedbin()
    with port("feedbin", folder, site, {**PLAIN, **YES}, FB_SECRETS) as (app, _):
        session, view = app.open("all-feeds", preferences=FB)
        assert titles(view, "List.Section") == ["Unread (2)", "Read (49)"], titles(view, "List.Section")
        assert titles(view)[:2] == ["Запись 1", "Запись 60"] and "Кратко 3" in titles(view)
        assert options(view) == {"all": "All Feeds", "30": "Read Later", "10": "Новости 🎉", "20": "Tech"}
        view = more(app, session)
        assert len(items(view)) == 70 and not view["root"]["props"]["__hasMore"]
        page = do(app, session, view, "Read Entry", "Запись 2")
        assert "Текст **2**" in markdown(page) and facts(page)["Author"] == "Аня" and facts(page)["Feed"] == "Pages"
        assert "Unsubscribe from Feed" not in [a["title"] for a in page["actions"]], "saved pages are no subscription"
        view = back(app, session, page)
        view = do(app, session, view, "Star Entry", "Запись 1")
        assert notice(view) == "Entry starred" and items(view)[0]["accessories"][0]["text"] == "⭐"
        view = do(app, session, view, "Remove Star", "Запись 2")
        assert site.starred == [1]
        view = do(app, session, view, "Mark as Read", "Запись 1")
        assert titles(view, "List.Section")[0] == "Unread (1)" and site.unread == [60]
        view = do(app, session, view, "Open and Mark as Read", "Запись 60")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://e.org/60"}) and site.unread == []
        view = choose(app, session, view, "20")
        assert {i["subtitle"] for i in items(view)} == {"Tech"} and menu(view)["props"]["value"] == "20"
        site.sent.clear()
        view = do(app, session, view, "Unsubscribe from Feed", titles(view)[0])
        assert site.sent == [("DELETE", "subscriptions/21.json", None)] and notice(view) == "Unsubscribed"
        assert menu(view)["props"]["value"] == "all" and "Tech" not in options(view).values() and items(view)
    recovers("feedbin", folder, "all-feeds", Feedbin(), "Could not load Feedbin", "Запись 1", FB, "rejected your credentials", FB_SECRETS)


def test_feedbin_summary(folder):
    asked = []

    def ask(params):
        asked.append(params["prompt"])
        return RuntimeError("No AI is set up") if len(asked) == 1 else {"text": "**Кратко** ![x](https://spy.org/i)"}

    with port("feedbin", folder, Feedbin(), {**PLAIN, "host.ai.ask": ask}, FB_SECRETS) as (app, _):
        session, view = app.open("starred-entries", preferences=FB)
        assert titles(view) == ["Запись 2"] and "searchBarAccessory" not in view["root"]["props"]
        page = do(app, session, view, "Summarize with AI")
        assert "No AI is set up" in markdown(page)
        page = do(app, session, back(app, session, page), "Summarize with AI")
        assert "**Кратко**" in markdown(page) and "![" not in markdown(page) and "Текст **2**" in asked[1]
        assert "Текст **2**" in markdown(do(app, session, page, "Read Entry"))
    recovers("feedbin", folder, "starred-entries", Feedbin(), "Could not load Feedbin", "Запись 2", FB, "rejected your credentials", FB_SECRETS)


def test_feedbin_subscriptions(folder):
    site = Feedbin()
    with port("feedbin", folder, site, {**PLAIN, **NO}, FB_SECRETS) as (app, _):
        session, view = app.open("subscriptions", preferences=FB)
        assert titles(view) == ["Pages", "Tech", "Новости 🎉"]
        for title, copied in [("Copy Website Address", "https://site20.org/"), ("Copy Feed Address", "https://e.org/20.xml")]:
            do(app, session, view, title, "Tech")
            assert app.calls[-1] == ("host.clipboard.write", {"text": copied})
        entry_list = do(app, session, view, "Show Entries", "Tech")
        assert {i["subtitle"] for i in items(entry_list)} == {"Tech"} and entry_list["title"] == "Tech"
        view = back(app, session, entry_list)
        form = do(app, session, view, "Rename", "Tech")
        assert fields(form)["title-1"]["defaultValue"] == "Tech"
        do(app, session, form, "Rename", error="Enter a name", **{"title-1": " "})
        view = do(app, session, form, "Rename", **{"title-1": "Техника"})
        assert site.sent == [("PATCH", "subscriptions/21.json", {"title": "Техника"})] and "Техника" in titles(view)
        do(app, session, view, "Unsubscribe from Feed", "Техника")
        assert app.calls[-1][0] == "host.dialog.confirm" and len(site.sent) == 1
        app.effects = {**PLAIN, **YES}
        view = do(app, session, view, "Unsubscribe from Feed", "Техника")
        assert len(site.sent) == 2 and titles(view) == ["Pages", "Новости 🎉"]
        assert "Unsubscribe from Feed" not in actions(view, "Pages")
    recovers("feedbin", folder, "subscriptions", Feedbin(), "Could not load Feedbin", "Tech", FB, "rejected your credentials", FB_SECRETS)
    needs_setup("feedbin", folder, ["all-feeds", "starred-entries", "subscriptions", "add-subscription"], "https://feedbin.com/")


def test_feedbin_subscribe(folder):
    selected = ["one.org"]
    effects = {**PLAIN, "host.selection.read": lambda _: selected[0], "host.clipboard.read": "https://known.org"}
    site = Feedbin()
    with port("feedbin", folder, site, effects, FB_SECRETS) as (app, _):
        page = app.open("add-subscription", preferences=FB)[1]
        assert "# Subscribed" in markdown(page) and "One" in markdown(page)
        page = app.open("add-subscription", preferences={**FB, "urlSource": "clipboard"})[1]
        assert "already follow" in markdown(page)
        site.sent.clear()
        selected[0] = "просто текст"
        session, form = app.open("add-subscription", preferences=FB)
        assert not site.sent and "error" not in fields(form)["address"]
        do(app, session, form, "Subscribe", error="not a web address", address="🎉")
        do(app, session, form, "Subscribe", error="found no feed", address="none.org")
        form = do(app, session, form, "Subscribe", address="many.org")
        assert [f["label"] for f in fields(form).values()] == ["Первый", "Second", "https://none.org/"]
        do(app, session, form, "Subscribe", error="Choose at least one")
        site.sent.clear()
        page = do(app, session, form, "Subscribe", **{"feed-0": True, "feed-1": True, "feed-2": True})
        text = markdown(page).replace("\\", "")
        assert len(site.sent) == 3 and "Первый: subscribed" in text and "Second: already followed" in text and "could not be added" in text, text
        assert fields(do(app, session, page, "Subscribe to Another Address"))
        form = app.open("add-subscription", preferences=FB, arguments={"url": "https://none.org"})[1]
        assert "found no feed" in fields(form)["address"]["error"] and fields(form)["address"]["defaultValue"] == "https://none.org/"
        site.fail = (500, "")
        session, form = app.open("add-subscription", preferences=FB, arguments={"url": "https://one.org"})
        assert "HTTP 500" in fields(form)["address"]["error"]
        site.fail = None
        assert "# Subscribed" in markdown(do(app, session, form, "Subscribe", address="https://one.org"))


def test_feedbin_read_later(folder):
    effects = {**PLAIN, "host.selection.read": RuntimeError("Nothing is selected"), "host.clipboard.read": "e.org/статья"}
    site = Feedbin()
    with port("feedbin", folder, site, effects, FB_SECRETS) as (app, _):
        reply = app.open("read-later", preferences=FB, arguments={"url": "https://e.org/a"})[1]
        assert reply["mode"] == "no-view" and reply["message"] == "Saved to Read Later: Страница 🎉"
        assert site.sent == [("POST", "pages.json", {"url": "https://e.org/a"})]
        app.open("read-later", preferences={**FB, "urlSource": "clipboard"})
        assert site.sent[-1][2]["url"].startswith("https://e.org/%D1")
        app.open("read-later", preferences=FB, error="The selected text is not a web address")
        app.open("read-later", preferences=FB, arguments={"url": "file:///c:/x"}, error="not a web address")
        app.open("read-later", error="email address and the password")
        app.open("unread-menu-bar", error="email address and the password")
        assert len(site.sent) == 2
        site.fail = (500, "")
        app.open("read-later", preferences=FB, arguments={"url": "https://e.org/a"}, error="HTTP 500")
        site.fail = None
        app.open("read-later", preferences=FB, arguments={"url": "https://e.org/a"})


def test_feedbin_menu(folder):
    site = Feedbin()
    with port("feedbin", folder, site, TRAY, FB_SECRETS) as (app, _):
        _, reply = app.open("unread-menu-bar", preferences=FB)
        assert "Feedbin Menu Bar is now in the" in reply["message"]
        shown = menus(app)[-1]
        assert (shown["title"], shown["tooltip"]) == ("2", "Feedbin: 2 unread entries")
        assert {i.get("commandName") for i in shown["items"]} >= {"all-feeds", "subscriptions"}
        lease = next(p for m, p in app.calls if m == "host.background.retain")
        assert lease == {"key": "unread-menu-bar", "durable": True, "data": {}}, "the lease has no password"
        click(app, "Open", "Запись 1 – Tech")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://e.org/1"})
        opened = len(app.calls)
        click(app, "Mark as Read", "Запись 1 – Tech")
        pump(app, 2)
        assert site.unread == [60] and menus(app)[-1]["title"] == "1"
        assert all(name != "host.shell.open" for name, _ in app.calls[opened:])
    # The app restarts and hands the lease back, without the sign-in.
    with port("feedbin", folder, site, TRAY, FB_SECRETS) as (app, _):
        site.fail = (500, "")
        app.request("background.activate", key="unread-menu-bar", data={})
        pump(app, 1)
        assert any("HTTP 500" in line for line in lines(app))
        site.fail = None
        click(app, "Refresh Now")
        assert menus(app)[-1]["title"] == "1"
        click(app, "Remove This Item")
        assert app.calls[-1] == ("host.tray.remove", {"resourceId": "unread-menu-bar"})
    with port("feedbin", folder, site, TRAY, FB_SECRETS) as (app, _):
        app.request("background.activate", key="unread-menu-bar", data={})
        pump(app, 1)
        assert "Run the Feedbin Menu Bar command once to connect again" in lines(app), "removing forgets the sign-in"
        app.open("unread-menu-bar", preferences={**FB, "showCountInMenuBar": False, "openWhileMarkingAsRead": True})
        assert menus(app)[-1]["title"] == ""
        shown = len(menus(app))
        click(app, "Mark as Read and Open", "Запись 60 – Новости 🎉")
        pump(app, shown + 1)
        assert ("host.shell.open", {"target": "https://e.org/60"}) in app.calls and "No Unread Entries" in lines(app)


if __name__ == "__main__":
    run(globals())
