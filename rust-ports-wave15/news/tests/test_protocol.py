"""Protocol tests for the news lane. Run through tools/verify.py."""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from html import escape
from pathlib import Path
import json
import sys
import time
from urllib.error import HTTPError
from urllib.parse import parse_qs, unquote, urlencode, urlparse
from urllib.request import urlopen

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
PLAIN = {"host.shell.open": True, "host.clipboard.write": True}
RECENT = datetime.now(timezone.utc) - timedelta(hours=3)
RFC = "%a, %d %b %Y %H:%M:%S GMT"


@contextmanager
def port(slug, folder, routes, effects=PLAIN):
    """An extension whose web requests go to `routes`. Yields (port, requests seen)."""
    with web(routes) as (origin, seen), Port(BINS, LANE, slug, folder, effects, origin) as app:
        yield app, seen


def rss(*entries):
    """Entries are (title, link, description)."""
    body = "".join(
        f"<item><title>{escape(title)}</title><link>{escape(link)}</link>"
        f"<pubDate>{(RECENT - timedelta(minutes=n)).strftime(RFC)}</pubDate><description>{escape(text)}</description></item>"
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


def do(app, session, view, title, row=None, **more):
    """Runs the action `title`, of the row called `row` when given."""
    item = next(i for i in items(view) if i["title"] == row) if row else None
    return app.act(session, action(view, title, item), **more)


def message(view):
    props = items(view, "List.EmptyView")[0]
    return f"{props['title']} {props['description']}"


def markdown(view):
    return view["root"]["props"]["markdown"]


def pane(view, index=0):
    return items(view, "List.Item.Detail")[index]["markdown"]


def facts(view):
    return {p["title"]: p.get("text") for p in items(view, "Detail.Metadata.Label")}


def notice(reply):
    return " ".join(e.get("title") or "" for e in reply.get("effects") or [])


def more(app, session):
    return app.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def recovers(slug, folder, command, good, failed_title, expect, preferences=None):
    """Every kind of failure gives a readable screen, and Refresh recovers. A failure after that
    keeps the rows and is only a notice."""
    answer = {}
    with port(slug, folder, lambda *call: answer["now"] or good(*call)) as (app, _):
        for status, body, text in [
            (500, "oops", "HTTP 500"), (404, "gone", "404"), (401, "", "refused"), (429, "", "rate limiting"),
            (200, "<not json or a feed", ""), (200, "", ""),
        ]:
            answer["now"] = (status, body)
            session, view = app.open(command, preferences=preferences)
            assert failed_title in message(view) and text in message(view), message(view)
            answer["now"] = None
            view = do(app, session, view, "Refresh")
            assert expect in titles(view), titles(view)
            answer["now"] = (503, "")
            app.act(session, action(view, "Refresh"), error="503")
            answer["now"] = None
            assert expect in titles(do(app, session, view, "Refresh"))
            app.dispose(session)


# ---------------------------------------------------------------------------------- simple boards

BOARDS = [
    ("orbita", "orbita", "/orbita.social.br/feed", "Could not load Órbita"),
    ("consoledev", "tools_list", "/console.dev/tools/rss.xml", "Could not load the tools"),
    ("consoledev", "betas_list", "/console.dev/betas/rss.xml", "Could not load the betas"),
    ("consoledev", "interviews_list", "/feeds.simplecast.com/T80CJwln", "Could not load the interviews"),
    ("tagesschau", "show-latest-news", "/www.tagesschau.de/infoservices/alle-meldungen-100~rss2.xml", "Could not load the headlines"),
]


def test_boards_show_open_and_copy(folder):
    feed = rss(("Привет & мир 🎉", "https://e.org/1", "<p>Ein <b>Text</b> [x](javascript:y)</p><script>no</script>"),
               ("Kein Link", "javascript:alert(1)", ""))
    for slug, command, address, _ in BOARDS:
        with port(slug, folder / command, lambda *_: (200, feed)) as (app, seen):
            session, view = app.open(command)
            assert f"/{seen[0][1]}{seen[0][2]}" == address, seen[0][:3]
            assert not {"authorization", "cookie"} & {name.lower() for name in seen[0][4]}
            assert titles(view) == ["Привет & мир 🎉", "Kein Link"], titles(view)
            assert "Ein **Text** \\[x\\]\\(javascript:y\\)" in pane(view) and "no" not in pane(view), pane(view)
            assert "no summary" in pane(view, 1)
            assert items(view)[0]["accessories"][0]["text"] in ("3h", "2h")
            do(app, session, view, "Open in Browser", "Привет & мир 🎉")
            assert app.calls[-1] == ("host.shell.open", {"target": "https://e.org/1"})
            assert notice(do(app, session, view, "Copy Link", "Привет & мир 🎉")) == "Copied"
            assert app.calls[-1] == ("host.clipboard.write", {"text": "https://e.org/1"})
            assert len(items(view)[1]["actionIds"]) == 1


def test_boards_recover(folder):
    for slug, command, _, failed in BOARDS:
        recovers(slug, folder / command, command, lambda *_: (200, rss(("Gut", "https://e.org", "x"))), failed, "Gut")


def test_boards_can_be_empty_or_long(folder):
    with port("orbita", folder, lambda *_: (200, rss())) as (app, _):
        assert "no posts" in message(app.open("orbita")[1])
    long = rss(*[(f"{n} " + "Очень длинный заголовок 🎉 " * 80, f"https://e.org/{n}", "слово " * 900) for n in range(150)])
    with port("orbita", folder, lambda *_: (200, long)) as (app, _):
        assert len(items(app.open("orbita")[1])) == 100


def test_tagesschau_sections_are_remembered(folder):
    def routes(method, host, path, *_):
        return 200, rss((path, "https://e.org", ""))

    with port("tagesschau", folder, routes) as (app, _):
        session, view = app.open("show-latest-news")
        assert len(options(view)) == 42
        view = choose(app, session, view, "bayern")
        assert titles(view) == ["/inland/regional/bayern/index~rss2.xml"]
        assert menu(view)["props"]["value"] == "bayern"
        choose(app, session, view, "no such section")
    with port("tagesschau", folder, routes) as (app, _):
        assert "bayern" in titles(app.open("show-latest-news")[1])[0]


MUSIC = [
    {"title": "Old song", "url": "https://m.org/1", "publishedAt": "2026-04-17T05:00:00.000Z", "summary": "one", "source": "nme"},
    {"title": "New &amp; loud", "url": "https://m.org/2", "publishedAt": "2026-12-23T05:00:00.000Z", "summary": "two", "source": "rolling-stone"},
]


def test_music_news_by_magazine(folder):
    with port("music-news", folder, lambda *_: (200, MUSIC)) as (app, seen):
        session, view = app.open("index")
        assert (seen[0][1], seen[0][2]) == ("raw.githubusercontent.com", "/agilek/rss-to-json/main/data/feed.json")
        assert titles(view) == ["New & loud", "Old song"]
        assert options(view) == {"all": "All Sources", "NME": "NME", "Rolling Stone": "Rolling Stone"}
        view = choose(app, session, view, "NME")
        assert titles(view) == ["Old song"]
        do(app, session, view, "Open in Browser")
        assert app.calls[-1][1] == {"target": "https://m.org/1"}
        assert titles(do(app, session, view, "Refresh")) == ["Old song"]
    recovers("music-news", folder, "index", lambda *_: (200, MUSIC), "Could not load music news", "Old song")


# ------------------------------------------------------------------------------------- signal 500

SIGNAL = {"sources": [
    {"name": "Second", "domain": "news.b.org", "pillar": "Science", "one_liner": "Labs", "region": "EU", "rank_score": 71.5,
     "feed_url": "https://news.b.org/rss", "measured": False},
    {"name": "First", "domain": "www.a.net", "pillar": "Tech", "one_liner": "Chips", "region": "US", "rank_score": 90, "signal_100": True,
     "feed_url": "https://a.net/rss", "measured": True, "thumb_url": "x", "icon_url": "https://a.net/i.png"},
    {"name": "Bad", "domain": "a b"}, 7]}


def test_signal_500(folder):
    with port("signal-500", folder, lambda *_: (200, SIGNAL)) as (app, _):
        session, view = app.open("search-signal-500")
        assert titles(view) == ["First", "Second"]
        for title, target in [("Open Signal 500 Page", "https://feeds.bar/signal-500/a/"), ("Open Website", "https://www.a.net/"),
                              ("Browse the Full Signal 500", "https://feeds.bar/signal-500/")]:
            do(app, session, view, title, "First")
            assert app.calls[-1] == ("host.shell.open", {"target": target}), app.calls[-1]
        do(app, session, view, "Copy Feed URL", "Second")
        assert app.calls[-1] == ("host.clipboard.write", {"text": "https://news.b.org/rss"})
        assert titles(app.search(session, "eu LABS")) == ["Second"]
        assert "No matching sources" in message(app.search(session, "ничего 🎉"))
        view = app.search(session, "")
        assert titles(choose(app, session, view, "Tech")) == ["First"]
    with port("signal-500", folder, lambda *_: (200, SIGNAL)) as (app, _):
        assert titles(app.open("search-signal-500")[1]) == ["First"], "the topic is remembered"
    many = {"sources": [{"name": f"S{n}", "domain": f"s{n}.org", "rank_score": 500 - n} for n in range(250)]}
    with port("signal-500", folder / "many", lambda *_: (200, many)) as (app, _):
        session, view = app.open("search-signal-500")
        assert len(items(view)) == 100 and view["root"]["props"]["__hasMore"]
        assert len(items(more(app, session))) == 200
        view = more(app, session)
        assert len(items(view)) == 250 and not view["root"]["props"]["__hasMore"]
    recovers("signal-500", folder / "r", "search-signal-500", lambda *_: (200, SIGNAL), "Could not load the Signal 500", "First")


# ------------------------------------------------------------------------------------- newsletter

POSTS = [{"slug": f"post-{n}", "title": f"Issue {n}", "subtitle": "News", "post_date": f"2026-05-{20 - n:02}T03:40:25.119Z",
          "wordcount": 450, "reaction_count": 3} for n in range(12)]


def newsletter(method, host, path, query, *_):
    assert host == "raycastweekly.substack.com", host
    if path == "/api/v1/posts":
        start = int(parse_qs(query).get("cursor", ["0"])[0])
        end = start + 10
        return 200, {"posts": POSTS[start:end], "nextCursor": str(end) if end < len(POSTS) else None}
    slug = path.rsplit("/", 1)[1]
    post = next(p for p in POSTS if p["slug"] == slug)
    return 200, dict(post, body_html="<h2>Hi</h2><p>Read <a href='https://r.org/(a)'>this</a></p><script>x</script>")


def test_newsletter_posts(folder):
    broken = []
    with port("raycast-weekly-newsletter", folder, lambda *call: (500, "") if broken else newsletter(*call)) as (app, _):
        session, view = app.open("browse-posts")
        assert len(items(view)) == 10 and view["root"]["props"]["__hasMore"]
        view = more(app, session)
        assert len(items(view)) == 12 and not view["root"]["props"]["__hasMore"]
        do(app, session, view, "Copy Share Text", "Issue 0")
        assert app.calls[-1][1] == {"text": "Issue 0\nhttps://raycastweekly.substack.com/p/post-0"}
        broken.append(1)
        page = do(app, session, view, "Read Post", "Issue 1")
        assert "Could not load this post" in markdown(page) and "500" in markdown(page)
        broken.clear()
        page = do(app, session, page, "Try Again")
        assert "## Hi" in markdown(page) and "[this](https://r.org/%28a%29)" in markdown(page) and "script" not in markdown(page)
        assert facts(page)["Reading Time"] == "3 min"
        do(app, session, page, "Copy as Markdown")
        assert app.calls[-1][1] == {"text": markdown(page)}
        assert len(items(back(app, session, page))) == 12
    recovers("raycast-weekly-newsletter", folder, "browse-posts", newsletter, "Could not load the newsletter", "Issue 0")


def test_newsletter_subscribe_opens_once(folder):
    with Port(BINS, LANE, "raycast-weekly-newsletter", folder, PLAIN) as app:
        _, reply = app.open("subscribe")
        assert reply["mode"] == "no-view" and len(app.calls) == 1
        assert app.calls[0][1]["target"].startswith("https://raycastweekly.substack.com/?utm_source=raycast")
    with Port(BINS, LANE, "raycast-weekly-newsletter", folder, {"host.shell.open": False}) as app:
        app.open("subscribe", error="could not open")


def test_newsletter_form(folder):
    good = {"name": "Анна", "email": "a@example.org", "content": "An idea 🎉 that is long enough to send\nBye"}
    with Port(BINS, LANE, "raycast-weekly-newsletter", folder, PLAIN) as app:
        session, view = app.open("submit-content")
        view = do(app, session, view, "Write Email", name="", email="nope", content="short")
        problems = [f["props"].get("error") for f in nodes(view["root"]) if f["props"].get("id")]
        assert len(problems) == 3 and all(problems) and not app.calls
        reply = do(app, session, view, "Write Email", **good)
        target = app.calls[-1][1]["target"]
        assert target.startswith("mailto:raycastweekly@substack.com?subject=RW%3A%20Content%20Submission&body=")
        assert unquote(target).endswith(f"Name: Анна\nEmail: a@example.org\n\n{good['content']}"), unquote(target)
        assert "Send it from there" in notice(reply)
        do(app, session, view, "Copy Email Link", **good)
        assert app.calls[-1] == ("host.clipboard.write", {"text": target})
        do(app, session, view, "Copy Message", **good)
        assert app.calls[-1][1]["text"].startswith("Name: Анна\n")
        view = do(app, session, view, "Clear Form")
        ids = [f["props"]["id"] for f in nodes(view["root"]) if f["props"].get("id")]
        assert ids == ["name-1", "email-1", "content-1"]
        do(app, session, view, "Copy Message", **{f"{k}-1": v for k, v in good.items()})
        assert len(app.calls) == 4


# --------------------------------------------------------------------------------------- techmeme

FRONT = """<html><body><div class="clus"><div class="item" id="0i1"><cite>Ann / <a href="http://r.org/">Reuters</a>:</cite>
<span pml="261223p27" twurl="https://x.com/t/1"></span><div class="ii"><strong><a href="https://r.org/a">Big &amp; new</a></strong> &mdash; It happened</div>
<div id="0p1"><div class="drhed">More:</div>%s</div></div>
<div class="item" id="0i2"><cite>CNN:</cite><span pml="261223p30"></span><div class="ii"><strong><a href="https://c.org/">Second</a></strong></div></div></div></body></html>""" % "".join(
    f'<div class="di"><cite>Site {n}:</cite> <a href="https://s.org/{n}">Angle {n}</a></div>' for n in range(8))
RIVER = """<h2>December 23, 2026</h2><table><tr class="ritem"><td>10:50 PM</td><td><div pml="261223p40"></div><cite>Guardian:</cite>
<a href="https://g.org/1">Newest</a></td></tr><tr class="ritem"><td>9:00 PM</td><td><div pml="261223p27"></div><cite>Ann / Reuters:</cite>
<a href="https://r.org/a">Big &amp; new</a></td></tr></table>"""


def techmeme(method, host, path, *_):
    assert host == "www.techmeme.com", host
    return 200, RIVER if path == "/river" else FRONT


def test_techmeme_front_page(folder):
    with port("techmeme", folder, techmeme) as (app, _):
        session, view = app.open("techmeme")
        assert titles(view) == ["Big & new", "Second"]
        assert items(view)[0]["accessories"], "the River adds the time"
        assert "Angle 4" in pane(view) and "Angle 5" not in pane(view) and "3 more" in pane(view)
        do(app, session, view, "Open Techmeme Permalink", "Big & new")
        assert app.calls[-1][1] == {"target": "https://www.techmeme.com/261223/p27#a261223p27"}
        do(app, session, view, "Copy Markdown Link", "Big & new")
        assert app.calls[-1][1] == {"text": "[Big \\& new](https://r.org/a)"}
        story = do(app, session, view, "Show Story Details", "Big & new")
        assert "Angle 7" in markdown(story) and facts(story)["Cluster"] == "2 stories"
        do(app, session, story, "Open Site 7: Angle 7")
        assert app.calls[-1][1] == {"target": "https://s.org/7"}
        do(app, session, story, "Open Techmeme Post on X")
        view = back(app, session, story)
        assert titles(choose(app, session, view, "river")) == ["Newest", "Big & new"]
        view = app.search(session, "angle 7 & кот")
        assert "No matching" in message(view)
        do(app, session, view, 'Search Techmeme for "angle 7 & кот"')
        assert unquote(app.calls[-1][1]["target"]).endswith("search/query?q=angle 7 & кот")
        assert titles(app.search(session, "angle 7")) == ["Big & new"]


def test_techmeme_river(folder):
    with port("techmeme", folder, techmeme) as (app, _):
        _, view = app.open("river")
        assert titles(view) == ["Newest", "Big & new"] and "searchBarAccessory" not in view["root"]["props"]
        assert "It happened" in pane(view, 1), "the front page adds the summary"


def test_techmeme_needs_only_its_own_page(folder):
    down = {"/river"}
    with port("techmeme", folder, lambda *call: (500, "") if call[2] in down else techmeme(*call)) as (app, _):
        session, view = app.open("techmeme")
        assert titles(view) == ["Big & new", "Second"]
        view = choose(app, session, view, "river")
        assert "Could not load Techmeme" in message(view)
        down.clear()
        assert titles(do(app, session, view, "Refresh")) == ["Newest", "Big & new"]
    for command, expect in [("techmeme", "Second"), ("river", "Newest")]:
        recovers("techmeme", folder, command, techmeme, "Could not load Techmeme", expect)


# --------------------------------------------------------------------------- cyber security pulse

ALERTS = [("Zero-day in Linux kernel", "https://s.org/1", "Bad"), ("Ransomware hits a port", "https://s.org/2", "Oh"),
          ("Patch day", "https://s.org/3", "A flaw"), ("Quiet week", "https://s.org/4", ""), ("Crypto thing", "https://s.org/5", "")]
PULSE = {"feeds": "One|https://one.org/rss, https://two.org/rss", "watchlist": "Linux|kernel", "denylist": "crypto"}


def test_cyber_levels(folder):
    entries = [(f"Being exploited {n}", f"https://z.org/{n}", "") for n in range(7)]

    def routes(method, host, *_):
        return (200, rss(*ALERTS, *entries)) if host == "one.org" else (500, "")

    with port("cyber-security-pulse", folder, routes) as (app, _):
        session, view = app.open("latest-news", preferences=PULSE)
        sections = titles(view, "List.Section")
        assert sections == ["⭐ Watched (1)", "🔴 Critical (8)", "More", "Feeds with a problem"], sections
        assert "Crypto thing" not in titles(view)
        assert any("two.org" in title and "500" in title for title in titles(view))
        level = do(app, session, view, "Show All", "Show all 8 in Critical")
        assert len(items(level)) == 8
        view = back(app, session, level)
        assert titles(do(app, session, view, "Show All", "High")) == ["Ransomware hits a port"]
        view = app.search(session, "ransomware")
        page = do(app, session, view, "Read Preview", "Ransomware hits a port")
        assert facts(page)["Severity"] == "🟠 High" and "Oh" in markdown(page)
        do(app, session, page, "Open in Browser")
        assert app.calls[-1][1] == {"target": "https://s.org/2"}
        view = back(app, session, back(app, session, page))
        app.search(session, "")
        view = choose(app, session, view, "criticality")
        do(app, session, view, "Copy List as Markdown")
        text = app.calls[-1][1]["text"]
        assert "## 🟠 High\n- [Ransomware hits a port](https://s.org/2) (One)" in text and "Crypto" not in text, text


def test_cyber_recovers(folder):
    feeds = {"feeds": "One|https://one.org/rss"}
    recovers("cyber-security-pulse", folder, "latest-news", lambda *_: (200, rss(*ALERTS)), "Could not load the security news",
             "Zero-day in Linux kernel", feeds)
    with port("cyber-security-pulse", folder, lambda *_: (200, rss())) as (app, seen):
        _, view = app.open("latest-news")
        assert "No security news" in message(view) and len(seen) == 6, "six standard feeds"


# -------------------------------------------------------------------------------------- kagi news

STORY = {"title": "Мир & peace", "emoji": "🕊️", "category": "Politics", "short_summary": "Talks began [bbc.com#1].",
         "talking_points": ["Place: Geneva"], "location": "Geneva", "unique_domains": 1, "number_of_titles": 2,
         "articles": [{"title": "Talks", "link": "https://www.bbc.com/1", "domain": "bbc.com"}, {"title": "x", "link": "javascript:x"}]}


def kagi(method, host, path, query, *_):
    assert host == "news.kagi.com" and method == "GET", (method, host)
    if path == "/api/batches":
        day = parse_qs(query)["from"][0][:10]
        found = [] if day == "2026-01-01" else [{"id": "old", "createdAt": f"{day}T12:00:00Z", "totalClusters": 9, "totalArticles": 80}]
        return 200, {"batches": found}
    batch, *rest = path.removeprefix("/api/batches/").split("/")
    if rest == ["categories"]:
        return 200, {"batchId": "b1" if batch == "latest" else batch, "createdAt": "2026-12-23T12:00:00Z", "hasOnThisDay": True, "hasComingUp": True,
                     "categories": [{"id": "u1", "categoryId": "world", "categoryName": "World"}, {"id": "u2", "categoryId": "ai", "categoryName": "AI"}]}
    if rest[0] == "categories":
        assert "limit=50" in query
        return 200, {"stories": [dict(STORY, title=f"{STORY['title']} {batch} {rest[1]}"), dict(STORY, title="Other", short_summary="Кот")]}
    return 200, {
        "onthisday": {"events": [{"type": "event", "year": "1900", "sort_year": 1900, "content": "<b>Something</b> happened"}]},
        "comingup": {"events": [{"title": "Summit", "date": "2027-01-05", "stories": [{"title": "Plan", "url": "/world/1/plan", "category_name": "World"}]}]},
        "chaos": {"chaosIndex": 47, "chaosDescription": "Tension", "drivers": []},
    }[rest[0]]


def test_kagi_daily_news(folder):
    with port("kagi-news", folder, kagi) as (app, _):
        session, view = app.open("kagi-news", preferences={"showLocation": True})
        assert titles(view) == ["Мир & peace b1 u1", "Other"] and menu(view)["props"]["value"] == "world"
        assert set(options(view)) == {"world", "ai", "onthisday", "comingup", "chaos"}
        assert titles(app.search(session, "кот")) == ["Other"]
        view = app.search(session, "")
        page = do(app, session, view, "View Article", "Мир & peace b1 u1")
        assert "Talks began [¹](https://www.bbc.com/1)" in markdown(page) and "## Location\n\nGeneva" in markdown(page)
        assert items(page, "Detail.Metadata.Link")[0]["target"] == "https://www.bbc.com/1"
        do(app, session, page, "Open bbc.com")
        assert app.calls[-1][1] == {"target": "https://www.bbc.com/1"}
        page = do(app, session, page, "Hide Sources")
        assert not items(page, "Detail.Metadata.Link")
        view = back(app, session, page)
        view = do(app, session, view, "Add to Favorites: World")
        assert list(options(view).values())[0] == "★ World"
        view = choose(app, session, view, "ai")
        assert "b1 u2" in titles(view)[0]
        view = choose(app, session, view, "onthisday")
        assert titles(view) == ["Something happened"], view
        view = choose(app, session, view, "comingup")
        page = do(app, session, view, "View Event", "Summit")
        assert "[Plan](https://news.kagi.com/world/1/plan)" in markdown(page)
        view = back(app, session, page)
        view = choose(app, session, view, "chaos")
        assert "47 of 100" in markdown(do(app, session, view, "View Chaos Index"))
    with port("kagi-news", folder, kagi) as (app, _):
        session, view = app.open("kagi-news")
        assert menu(view)["props"]["value"] == "chaos" and list(options(view).values())[0] == "★ World"


def test_kagi_time_travel(folder):
    with port("kagi-news", folder, kagi) as (app, seen):
        session, view = app.open("time-travel")
        assert not seen and view["root"]["type"] == "Form"
        view = do(app, session, view, "Show Editions", date="2020-01-01")
        assert "July 9, 2025" in items(view, "Form.DatePicker")[0]["error"] and not seen
        view = do(app, session, view, "Show Editions", date="2026-01-01")
        assert "no edition of this day" in message(view)
        view = do(app, session, view, "Pick Another Date")
        view = do(app, session, view, "Show Editions", date="2026-03-31")
        assert "from=2026-03-31T00" in seen[-1][3]
        feed = do(app, session, view, "Read Edition")
        assert titles(feed)[0] == "Мир & peace old u1"
        page = do(app, session, feed, "View Article", "Other")
        feed = back(app, session, page)
        assert len(items(back(app, session, feed))) == 1
    down = [1]
    with port("kagi-news", folder, lambda *call: (500, "") if down else kagi(*call)) as (app, _):
        session, view = app.open("time-travel")
        view = do(app, session, view, "Show Editions", date="2026-03-31")
        assert "Could not load the editions" in message(view)
        down.clear()
        assert len(items(do(app, session, view, "Refresh"))) == 1


def test_kagi_recovers(folder):
    recovers("kagi-news", folder, "kagi-news", kagi, "Could not load Kagi News", "Other")


# -------------------------------------------------------------------------------------- inoreader

KEYS = {"clientId": "1001", "clientSecret": "geheim-5"}
STATE = "user/7/state/com.google/"


class Reader:
    """A small Inoreader."""

    def __init__(self):
        self.access, self.refresh, self.count = "acc-0", "ref-0", 0
        self.code, self.lifetime, self.fail, self.posts = "code-1", 3600, None, []
        self.articles = [
            {"id": f"tag:google.com,2005:reader/item/{n}", "title": title, "published": int(RECENT.timestamp()) - n,
             "canonical": [{"href": f"https://{site}/{n}"}], "categories": [],
             "origin": {"streamId": f"feed/https://{site}/rss", "title": name},
             "summary": {"content": f"<p>Body {n} <img src='https://t.org/p.gif'></p>"}}
            for n, (title, site, name) in enumerate([("Один & two", "a.org", "Alpha"), ("Second", "b.org", "Beta"), ("Third", "a.org", "Alpha")], 1)]

    def tagged(self, item, tag):
        return any(name.endswith(tag) for name in item["categories"])

    def __call__(self, method, host, path, query, headers, body):
        query = parse_qs(query)
        form = {k: v[0] for k, v in parse_qs(body.decode()).items()}
        if host in ("a.org", "b.org"):
            return 200, "<html><nav><p>Menu words that are long enough here</p></nav><article><p>The complete story from the website itself.</p></article>", {"Content-Type": "text/html"}
        assert host == "www.inoreader.com", host
        if path == "/oauth2/token":
            assert method == "POST" and (form["client_id"], form["client_secret"]) == ("1001", "geheim-5"), form
            good = form.get("code") == self.code if form["grant_type"] == "authorization_code" else form["refresh_token"] == self.refresh
            if self.fail:
                return self.fail
            if not good:
                return 400, {"error": "invalid_grant"}
            self.count += 1
            self.access, self.refresh = f"acc-{self.count}", f"ref-{self.count}"
            return 200, {"access_token": self.access, "refresh_token": self.refresh, "expires_in": self.lifetime, "token_type": "Bearer"}
        if {k.lower(): v for k, v in headers.items()}.get("authorization") != f"Bearer {self.access}":
            return 401, "Error=AuthRequired"
        if self.fail:
            return self.fail
        path = path.removeprefix("/reader/api/0/")
        if path == "subscription/list":
            return 200, {"subscriptions": [
                {"id": "feed/https://b.org/rss", "title": "Beta", "categories": [], "htmlUrl": "https://b.org"},
                {"id": "feed/https://a.org/rss", "title": "Alpha", "categories": [{"id": "user/7/label/Tech", "label": "Tech"}], "htmlUrl": "https://a.org"}]}
        if method == "POST":
            self.posts.append((path, form))
            for item in self.articles:
                if path == "edit-tag" and item["id"] == form["i"]:
                    item["categories"].append(form["a"].replace("/-/", "/7/"))
                if path == "mark-all-as-read":
                    item["categories"].append(STATE + "read")
            return 200, "OK"
        stream = unquote(path.removeprefix("stream/contents/"))
        found = [a for a in self.articles if stream.startswith("user/") or a["origin"]["streamId"] == stream]
        if stream.endswith("starred"):
            found = [a for a in found if self.tagged(a, "/starred")]
        if query.get("xt") == ["user/-/state/com.google/read"]:
            found = [a for a in found if not self.tagged(a, "/read")]
        start, size = int(query.get("c", ["0"])[0]), int(query["n"][0])
        page = {"items": found[start:start + size]}
        if start + size < len(found):
            page["continuation"] = str(start + size)
        return 200, page


def callback(**fields):
    try:
        with urlopen("http://127.0.0.1:43917/callback?" + urlencode(fields), timeout=10) as answer:
            return answer.status
    except HTTPError as error:
        return error.code


def woken(app, session, before):
    """The view after the sign-in ended. The extension has to ask the app for the refresh itself."""
    limit = time.monotonic() + 15
    while time.monotonic() < limit:
        view = app.refresh(session)
        if view["mode"] == "view":
            app.refresh(session)
            assert len(app.events) > before, "nothing told the app to refresh"
            return view
        time.sleep(0.05)
    raise AssertionError("The sign-in never ended")


INO = dict(PLAIN, **{"host.window.suppressBlur": True, "host.settings.open": True, "host.dialog.confirm": {"response": 1},
                     "host.ai.ask": "Kurz ![x](https://evil.org/p.png) gesagt [1]"})


def connect(app, session, view, title="Connect Inoreader", code="code-1"):
    before = len(app.events)
    waiting = do(app, session, view, title)
    assert "Finish signing in" in message(waiting)
    page = urlparse(app.calls[-1][1]["target"])
    sent = {k: v[0] for k, v in parse_qs(page.query).items()}
    assert (page.netloc, page.path) == ("www.inoreader.com", "/oauth2/auth")
    assert sent["redirect_uri"] == "http://127.0.0.1:43917/callback" and sent["client_id"] == "1001"
    assert callback(code=code, state="wrong") == 400
    assert callback(code=code, state=sent["state"]) == 200
    return woken(app, session, before)


@contextmanager
def reader(folder, effects=None, **preferences):
    """A signed-in Inoreader. Yields (port, server, open command)."""
    server = Reader()
    with port("inoreader", folder, server, dict(INO, **(effects or {}))) as (app, seen):
        session, view = app.open("my-feed", preferences=KEYS)
        connect(app, session, view)
        app.dispose(session)
        app.seen = seen
        yield app, server, lambda command, **more: app.open(command, preferences={**KEYS, **preferences, **more})


def test_inoreader_setup(folder):
    with Port(BINS, LANE, "inoreader", folder, INO) as app:
        for command in ["my-feed", "saved-articles", "sources", "executive-summary"]:
            session, view = app.open(command)
            assert "http://127.0.0.1:43917/callback" in markdown(view)
            do(app, session, view, "Open Settings")
            assert app.calls[-1] == ("host.settings.open", {"section": "extensions"})
            do(app, session, view, "Copy Callback Address")
            assert app.calls[-1][1] == {"text": "http://127.0.0.1:43917/callback"}


def test_inoreader_sign_in(folder):
    server = Reader()
    with port("inoreader", folder, server, INO) as (app, _):
        session, view = app.open("my-feed", preferences=KEYS)
        assert "Connect your Inoreader account" in message(view)
        # Cancelling frees the port and lets the window close again.
        waiting = do(app, session, view, "Connect Inoreader")
        view = do(app, session, waiting, "Cancel Sign-In")
        assert "Connect your" in message(view) and app.calls[-1] == ("host.window.suppressBlur", {"suppress": False})
        # Declined in the browser.
        before = len(app.events)
        do(app, session, view, "Connect Inoreader")
        state = parse_qs(urlparse(app.calls[-1][1]["target"]).query)["state"][0]
        assert callback(error="access_denied", state=state) == 200
        view = woken(app, session, before)
        assert "did not give access" in message(view)
        # A wrong code, a wrong secret, then the right ones.
        assert "did not accept" in message(view := connect(app, session, view, code="old"))
        server.fail = (401, {"error": "invalid_client"})
        assert "client ID and secret" in message(view := connect(app, session, view))
        server.fail = None
        view = connect(app, session, view)
        assert titles(view) == ["Один & two", "Second", "Third"], view
        assert app.calls[-1] == ("host.window.suppressBlur", {"suppress": False})
        for shown in [json.dumps(view), json.dumps(app.events)]:
            assert not any(secret in shown for secret in ["geheim", "acc-", "ref-"])
    for file in folder.rglob("*"):
        if file.is_file():
            assert not any(secret in file.read_bytes() for secret in [b"geheim", b"acc-1", b"ref-1"]), file
    # Another client ID needs its own sign-in; closing the window ends a waiting one.
    with port("inoreader", folder, server, INO) as (app, _):
        session, view = app.open("my-feed", preferences=dict(KEYS, clientId="2002"))
        assert "Connect your" in message(view)
        do(app, session, view, "Connect Inoreader")
        app.dispose(session)
        assert app.calls[-1] == ("host.window.suppressBlur", {"suppress": False})
        session, view = app.open("my-feed", preferences=KEYS)
        assert len(items(view)) == 3
        assert len(items(connect(app, session, view, "Reconnect Inoreader"))) == 3


def test_inoreader_tokens_are_renewed(folder):
    with reader(folder) as (app, server, open_):
        server.access = "revoked"
        session, view = open_("my-feed")
        assert len(items(view)) == 3 and server.count == 2, "one renewal after a 401"
        # A failed renewal keeps the sign-in, an ended one does not.
        server.access = "revoked"
        server.fail = (500, "")
        app.act(session, action(view, "Refresh"), error="500")
        server.fail = None
        view = do(app, session, view, "Refresh")
        assert len(items(view)) == 3 and server.count == 3
        server.access, server.refresh = "revoked", "revoked"
        view = do(app, session, view, "Refresh")
        assert "sign-in has ended" in message(view)
        assert len(items(connect(app, session, view))) == 3


def test_inoreader_feed(folder):
    with reader(folder, showSiteName=True) as (app, server, open_):
        session, view = open_("my-feed")
        assert options(view) == {"user/-/state/com.google/reading-list": "All Followed Feeds",
                                 "feed/https://a.org/rss": "Alpha", "feed/https://b.org/rss": "Beta"}
        assert items(view)[0]["accessories"][0]["text"] == "Alpha"
        do(app, session, view, "Open Article", "Second")
        assert app.calls[-1] == ("host.shell.open", {"target": "https://b.org/2"})
        view = do(app, session, view, "Add Source as VIP", "Second")
        assert titles(view, "List.Section") == ["VIP", "Articles"] and titles(view)[0] == "Second"
        page = do(app, session, view, "Quick Look", "Один & two")
        assert "# Один \\& two" in markdown(page) and "Body 1" in markdown(page) and "p.gif" not in markdown(page)
        view = back(app, session, page)
        reply = do(app, session, view, "Save", "Third")
        assert "saved" in notice(reply) and server.posts[-1] == ("edit-tag", {"i": "tag:google.com,2005:reader/item/3", "a": "user/-/state/com.google/starred"})
        view = do(app, session, reply, "Mark as Read", "Second")
        assert titles(view) == ["Один & two", "Third"] and server.posts[-1][1]["a"].endswith("/read")
        view = choose(app, session, view, "feed/https://a.org/rss")
        assert titles(view) == ["Один & two", "Third"]
        view = do(app, session, view, "Mark All as Read")
        assert "Nothing unread" in message(view) and len(server.posts) == 3
        assert server.posts[-1][1]["s"] == "feed/https://a.org/rss" and abs(int(server.posts[-1][1]["ts"]) - time.time()) < 60
        assert "“Alpha”" in [c for c in app.calls if c[0] == "host.dialog.confirm"][-1][1]["message"]
        # The VIP list is kept.
        _, view = open_("sources")
        assert titles(view, "List.Section") == ["VIP (1)", "Non VIP (1)"]
        # Read articles are shown when the setting allows it.
        assert len(items(open_("my-feed", unreadOnly=False)[1])) == 3


def test_inoreader_confirmation_and_paging(folder):
    with reader(folder, {"host.dialog.confirm": {"response": 0}}, itemsPerPage="2") as (app, server, open_):
        session, view = open_("my-feed")
        assert len(items(view)) == 2 and view["root"]["props"]["__hasMore"]
        view = more(app, session)
        assert len(items(view)) == 3 and not view["root"]["props"]["__hasMore"]
        do(app, session, view, "Mark All as Read")
        assert not server.posts
        server.fail = (403, "")
        app.act(session, action(view, "Mark as Read"), error="refused")
        server.fail = (429, "", {"X-Reader-Limits-Reset-After": "600"})
        app.act(session, action(view, "Refresh"), error="10 minutes")
        server.fail = None
        assert titles(do(app, session, view, "Reload Followed Feeds"))


def test_inoreader_saved_articles(folder):
    with reader(folder) as (app, server, open_):
        _, view = open_("saved-articles")
        assert "No unread saved articles" in message(view)
        server.articles[1]["categories"].append(STATE + "starred")
        session, view = open_("saved-articles")
        assert titles(view) == ["Second"] and "searchBarAccessory" not in view["root"]["props"]
        assert "/stream/contents/user%2F-%2Fstate%2Fcom.google%2Fstarred" in app.seen[-1][2]


def test_inoreader_sources(folder):
    with reader(folder) as (app, server, open_):
        session, view = open_("sources")
        asked = len(app.seen)
        assert titles(view) == ["Alpha", "Beta"] and [i["subtitle"] for i in items(view)] == ["Tech", "No Folder"]
        assert options(view) == {"all": "All Folders", "none": "No Folder", "f:Tech": "Tech"}
        view = choose(app, session, view, "f:Tech")
        assert titles(view) == ["Alpha"]
        view = choose(app, session, view, "all")
        view = do(app, session, view, "Add Source as VIP", "Beta")
        assert titles(view) == ["Beta", "Alpha"]
        view = do(app, session, view, "Remove Source from VIP", "Beta")
        assert titles(app.search(session, "alp")) == ["Alpha"]
        view = app.search(session, "")
        open_("sources")
        assert len(app.seen) == asked, "the list is kept for a while"
        do(app, session, view, "Reload Sources from Inoreader")
        assert len(app.seen) == asked + 1


def test_inoreader_summaries(folder):
    asked = []

    def ai(params):
        asked.append(params["prompt"])
        return RuntimeError("AI is not set up") if len(asked) == 1 else INO["host.ai.ask"]

    with reader(folder, {"host.ai.ask": ai}, aiSummaryLanguage="Русский") as (app, server, open_):
        session, view = open_("my-feed")
        page = do(app, session, view, "AI Summary", "Second")
        assert "No summary" in markdown(page) and "AI is not set up" in markdown(page).replace("\\", "")
        page = do(app, session, page, "Try Again")
        assert "Kurz [x](https://evil.org/p.png) gesagt" in markdown(page) and "![" not in markdown(page)
        assert "complete story from the website" in asked[-1] and "Menu words" not in asked[-1] and "Русский" in asked[-1]
        do(app, session, page, "Copy Summary")
        assert titles(back(app, session, page))[1] == "Second"
        session, page = open_("executive-summary")
        assert "gesagt [1](https://a.org/1)" in markdown(page) and facts(page) == {"Unread articles used": "3"}
        assert "[2] Second" in asked[-1]
        do(app, session, page, "Regenerate Summary")
        assert len(asked) == 4
        for item in server.articles:
            item["categories"].append(STATE + "read")
        assert "Nothing unread" in markdown(open_("executive-summary")[1]) and len(asked) == 4


def test_inoreader_recovers(folder):
    with reader(folder) as (app, server, open_):
        for command in ["my-feed", "saved-articles", "sources", "executive-summary"]:
            for failure in [(500, ""), (200, "<oops"), (200, "{}"), (404, ""), (429, "")]:
                for file in folder.rglob("storage.json"):
                    file.unlink()
                server.fail = failure
                session, view = open_(command)
                text = markdown(view) if view["root"]["type"] == "Detail" else message(view)
                assert "Could not load" in text or "No summary" in text, text
                server.fail = None
                again = "Try Again" if command == "executive-summary" else "Refresh"
                view = do(app, session, view, again)
                assert items(view) or "# Executive Summary" in str(view) or "No unread saved" in message(view), view


if __name__ == "__main__":
    run(globals())
