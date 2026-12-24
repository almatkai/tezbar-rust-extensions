"""Protocol tests for the web-checks lane. Run through tools/verify.py."""
import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
ANY = {"host.shell.open": True, "host.clipboard.write": True}


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def choose(port, session, view, value):
    """Uses the menu next to the search field."""
    accessory = view["root"]["props"]["searchBarAccessory"]["props"]
    return port.act(session, accessory["actionId"], value=value)


def options(view):
    menu = view["root"]["props"]["searchBarAccessory"]
    return {item["props"]["value"]: item["props"]["title"] for item in menu["children"]}


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def notes(props):
    return [entry["text"] for entry in props["accessories"]]


def facts(node):
    """Titles and texts of a metadata panel."""
    return {row["props"]["title"]: row["props"].get("text")
            for row in node["metadata"]["children"] if row["props"].get("title")}


def rows(view):
    """Rows as nodes, for their detail panels."""
    return [n for top in view["root"]["children"] for n in ([top] if top["type"] == "List.Item" else top["children"])]


def message(view):
    empty = items(view, "List.EmptyView")
    assert empty, view
    return f"{empty[0]['title']}: {empty[0]['description']}"


def markdown(view):
    return view["root"]["props"]["markdown"]


def names(view):
    return [a["title"] for a in view["actions"]]


def said(reply):
    return " ".join(e["title"] for e in reply.get("effects") or [])


def sent(port):
    """The last host call as (short name, its text or target)."""
    method, params = port.calls[-1]
    return method.removeprefix("host."), params.get("target") or params.get("text")


def own_search(view):
    """The field keeps its text on a new screen, so the app may not filter the rows itself."""
    props = view["root"]["props"]
    assert props["__hasServerSearch"] is True and props["filtering"] is False, props


def answers(*replies):
    """Confirmation dialogs answered in turn: True presses the button."""
    left = list(replies)
    return lambda _: {"response": 1 if left.pop(0) else 0}


# ---- grokipedia ----

ARTICLE = {"found": True, "page": {
    "title": "Привет 😀", "slug": "Hello_(x)", "stats": {"totalViews": "12345"},
    "content": "# Привет\n\nSee [Moon](/page/Moon).[](https://a.example/one_(1)) End.",
    "citations": [{"title": "One", "url": "https://a.example/one_(1)"}, {"title": "", "url": "https://b.example/two"},
                  {"title": "Bad", "url": "javascript:alert(1)"}]}}


def grok_routes(method, host, path, query, headers, body):
    assert (method, host) == ("GET", "grokipedia.com"), (method, host)
    asked = {key: value[0] for key, value in parse_qs(query).items()}
    if path == "/api/page-preview":
        return 200, ARTICLE if asked["slug"] == "Hello_(x)" else {"found": False}
    assert path == "/api/full-text-search" and asked["offset"] == "0", path
    if asked["query"] == "nothing":
        return 200, {"results": []}
    many = [{"slug": "Hello_(x)", "title": "Привет 😀", "snippet": "A <em>greeting</em> " + "ж" * 300, "viewCount": "1234"}]
    many += [{"slug": f"n{n}", "title": f"Number {n}", "snippet": ""} for n in range(60)]
    return 200, {"results": many[:int(asked["limit"])]}


def test_grokipedia_finds_and_reads_an_article(data):
    with web(grok_routes) as (origin, seen):
        with Port(BINS, LANE, "grokipedia", data, dict(ANY), origin) as port:
            session, view = port.open("search-grokipedia")
            assert "Type a topic" in message(view) and not seen
            view = port.search(session, "привет & x")
            own_search(view)
            assert parse_qs(seen[-1][3])["query"] == ["привет & x"], seen[-1]
            first = items(view)[0]
            assert first["title"] == "Привет 😀" and notes(first) == ["1,234 views"], first
            assert first["subtitle"].startswith("A greeting ж") and len(first["subtitle"]) <= 60, first
            assert len(items(view)) == 12 and view["root"]["props"]["pagination"]["hasMore"]
            assert len(items(more(port, session))) == 24
            view = port.search(session, "other")
            assert len(items(view)) == 12, "a new search starts with one page"
            port.act(session, action(view, "Copy Page Link", items(view)[0]))
            assert sent(port) == ("clipboard.write", "https://grokipedia.com/page/Hello_%28x%29") or \
                sent(port) == ("clipboard.write", "https://grokipedia.com/page/Hello_(x)"), port.calls

            view = port.act(session, action(view, "View Article", items(view)[0]))
            text = markdown(view)
            assert "[Moon](https://grokipedia.com/page/Moon)" in text and "[\\[1\\]](https://a.example/one_%281%29)" in text, text
            assert facts(view["root"])["Views"] == "12,345" and facts(view["root"])["Citations"] == "2", view
            port.act(session, action(view, "Copy All Citations"))
            assert sent(port)[1] == "https://a.example/one_(1)\nhttps://b.example/two"
            port.act(session, action(view, "Copy Content"))
            assert "Привет" in sent(port)[1]
            view = port.act(session, action(view, "Browse Citations"))
            assert titles(view) == ["1. One", "2. https://b.example/two"], view
            own_search(view)
            view = port.search(session, "TWO")
            assert titles(view) == ["2. https://b.example/two"], view
            port.act(session, action(view, "Open Source"))
            assert sent(port) == ("shell.open", "https://b.example/two")
            view = back(port, session, back(port, session, view))
            assert len(items(view)) == 12, view
            assert "No articles found" in message(port.search(session, "nothing"))


def test_grokipedia_recovers_after_failures(data):
    broken = [(503, "down"), (200, "no json"), (429, "slow"), (403, "no")]
    with web(lambda *call: broken.pop(0) if broken else grok_routes(*call)) as (origin, _):
        with Port(BINS, LANE, "grokipedia", data, dict(ANY), origin) as port:
            session, _ = port.open("search-grokipedia")
            view = port.search(session, "x")
            for _ in range(3):
                assert "Could not search" in message(view), view
                view = port.act(session, action(view, "Refresh"))
            assert "refused" in message(view), view
            view = port.act(session, action(view, "Refresh"))
            assert "Number 0" in titles(view), view
            view = port.act(session, action(view, "View Article", items(view)[1]))
            assert "not on Grokipedia" in message(view), view
            assert "Number 0" in titles(back(port, session, view))


# ---- downdetector ----

def dd_page(name, level, numbers=True):
    points = [{"timestampUtc": f"2026-12-24T{n:02}:00:00+00:00", "reportsValue": n * 10, "baselineValue": 5} for n in range(12)]
    embedded = json.dumps({"chartData": {"dataPoints": points if numbers else []}}).replace('"', '\\"')
    return (f"<html><h1>{name} <b>status</b></h1><p class='x signal-{level}'></p>"
            f"<input type=hidden name=csrfmiddlewaretoken value=abc123><script>push(\"{embedded}\")</script></html>")


RESULTS = """<a href="/status/github/"><h5>GitHub &amp; Co</h5><i class="status-danger"></i></a>
<a href="/status/gitlab/"><span class="status-ok">GitLab</span></a><a href="/about/">About</a>"""
CHECK = (403, "Enable JavaScript and cookies to continue", {"cf-mitigated": "challenge"})


def dd_routes(method, host, path, query, headers, body):
    if method == "POST":
        return 302, "", {"Location": "/thanks/"}
    if path == "/search/":
        return 200, RESULTS if "git" in query else "<html></html>"
    if path == "/status/github/":
        return 200, dd_page("GitHub", "danger"), {"Set-Cookie": "csrftoken=cookie1; Path=/; Secure"}
    if path == "/status/gitlab/":
        return 200, dd_page("GitLab", "ok", False)
    return 404, "not here"


def test_downdetector_shows_status_and_keeps_a_history(data):
    effects = {**ANY, "host.dialog.confirm": answers(False, True, True)}
    with web(dd_routes) as (origin, seen):
        with Port(BINS, LANE, "downdetector", data, effects, origin) as port:
            session, view = port.open("search-service")
            assert "Search a service" in message(view), view
            view = port.search(session, "git")
            own_search(view)
            assert [(r["title"], notes(r)) for r in items(view)] == [
                ("GitHub & Co", ["Problems reported"]), ("GitLab", ["No problems reported"])], view
            assert not any("Mozilla" in value for value in seen[0][4].values()), "the port names itself"
            view = port.act(session, action(view, "View Details", items(view)[0]))
            text, known = markdown(view), facts(view["root"])
            assert "Problems reported" in text and "data:image/svg+xml;base64," in text, text
            assert known["Reports in the chart"] == "660" and known["Most at once"].startswith("110 at "), known
            view = back(port, session, view)
            view = port.act(session, action(view, "View Details", items(view)[1]))
            assert "no numbers" in markdown(view), view
            view = port.search(session, "")
            assert view["mode"] == "unchanged", view

            session, view = port.open("search-service")
            assert titles(view) == ["GitLab", "GitHub & Co"], view
            port.act(session, action(view, "Open on Downdetector", items(view)[0]))
            assert sent(port) == ("shell.open", "https://downdetector.com/status/gitlab/")
            remove = action(view, "Remove from History", items(view)[0])
            assert port.act(session, remove)["mode"] == "unchanged"
            view = port.act(session, remove)
            assert titles(view) == ["GitHub & Co"], view
            view = port.act(session, action(view, "Clear History"))
            assert "Search a service" in message(view), view


def test_downdetector_reports_once_and_only_when_confirmed(data):
    asked = []

    def confirm(params):
        asked.append(params)
        return {"response": 0 if len(asked) == 1 else 1}

    refuse = []

    def routes(method, *rest):
        return CHECK if method == "POST" and refuse else dd_routes(method, *rest)

    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "downdetector", data, {**ANY, "host.dialog.confirm": confirm}, origin) as port:
            session, _ = port.open("search-service")
            view = port.search(session, "git")
            view = port.act(session, action(view, "View Details", items(view)[0]))
            view = port.act(session, action(view, "Report a Problem"))
            assert len(items(view)) == 5, view
            send = action(view, "Send Report", next(r for r in items(view) if r["title"] == "Total outage"))
            posts = lambda: [call for call in seen if call[0] == "POST"]  # noqa: E731
            port.act(session, send)
            assert "Total outage" in asked[0]["detail"] and not posts(), asked
            reply = port.act(session, send)
            assert "Report sent" in said(reply), reply
            assert len(posts()) == 1, posts()
            method, host, path, _, headers, body = posts()[0]
            headers = {key.lower(): value for key, value in headers.items()}
            assert (host, path) == ("downdetector.com", "/status/github/report/"), path
            assert parse_qs(body.decode()) == {"csrfmiddlewaretoken": ["abc123"], "problem_type": ["2"]}, body
            assert headers["cookie"] == "csrftoken=cookie1" and headers["x-csrftoken"] == "abc123", headers
            refuse.append(True)
            port.act(session, send, error="The report was not sent")
            assert len(posts()) == 2, "no second try on its own"
            port.act(session, action(view, "Report in Browser"))
            assert sent(port) == ("shell.open", "https://downdetector.com/status/github/")


def test_downdetector_leads_to_the_browser_when_refused_and_recovers(data):
    refused = [True]
    with web(lambda *call: CHECK if refused else dd_routes(*call)) as (origin, seen):
        with Port(BINS, LANE, "downdetector", data, dict(ANY), origin) as port:
            session, _ = port.open("search-service")
            view = port.search(session, "Git Hub")
            assert "Search Downdetector" in titles(view)[0] and notes(items(view)[1]) == ["/git-hub"], view
            port.act(session, action(view, "Search in Browser", items(view)[0]))
            assert sent(port) == ("shell.open", "https://downdetector.com/search/?q=Git+Hub"), port.calls
            port.act(session, action(view, "Open Status Page", items(view)[1]))
            assert sent(port) == ("shell.open", "https://downdetector.com/status/git-hub/")
            count = len(seen)
            view = port.search(session, "git")
            assert len(seen) == count, "typing does not ask a site again that refused"
            refused.clear()
            view = port.act(session, action(view, "Try Again"))
            assert titles(view) == ["GitHub & Co", "GitLab"], view
            refused.append(True)
            view = port.act(session, action(view, "View Details", items(view)[0]))
            assert "browser check" in message(view), view
            refused.clear()
            view = port.act(session, action(view, "Try Again"))
            assert "Problems reported" in markdown(view), view


def test_downdetector_recovers_after_failures_and_follows_exact_names(data):
    broken = [(503, "down"), (500, "")]

    def routes(method, host, path, query, headers, body):
        assert host == "downdetector.fr", host
        if broken:
            return broken.pop(0)
        if path == "/recherche/":
            return 302, "", {"Location": "/statut/orange/"}
        assert path == "/statut/orange/", path
        return 200, dd_page("Orange", "warning")

    with web(routes) as (origin, _):
        with Port(BINS, LANE, "downdetector", data, dict(ANY), origin) as port:
            session, _ = port.open("search-service", preferences={"locale": "fr"})
            view = port.search(session, "orange")
            for _ in range(2):
                assert "Could not search" in message(view), view
                view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["Orange status"] and notes(items(view)[0]) == ["Possible problems"], view


# ---- similarweb ----

SNAPSHOT = {"Domain": "example.com", "Title": "Пример", "GlobalRank": {"Rank": 1234},
            "Engagments": {"BounceRate": 0.5, "TimeOnSite": 65}, "EstimatedMonthlyVisits": {"2026-01-01": 1500000}}


def test_similarweb_explains_that_lookups_ended(data):
    with Port(BINS, LANE, "similarweb", data, {"host.settings.open": True}) as port:
        session, view = port.open("show-website-data")
        assert "ended" in markdown(view), view
        port.act(session, action(view, "Open Settings"))
        assert port.calls[-1][0] == "host.settings.open"
        view = port.act(session, action(view, "Open History"))
        assert "No saved snapshots" in message(view), view
        assert "ended" in markdown(back(port, session, view))


def test_similarweb_history_adds_copies_and_deletes(data):
    clipboard = ["not json"]
    effects = {**ANY, "host.clipboard.read": lambda _: clipboard[0], "host.dialog.confirm": answers(False, True, False, True, True)}
    with Port(BINS, LANE, "similarweb", data, effects) as port:
        session, view = port.open("history")
        add = action(view, "Add Snapshot from Clipboard")
        port.act(session, add, error="Copy the stored JSON")
        clipboard[0] = json.dumps(SNAPSHOT)
        view = port.act(session, add)
        assert titles(view) == ["example.com"] and "Added" in said(view), view
        own_search(view)
        detail = rows(view)[0]["children"][0]["props"]["markdown"]
        assert "1.50M" in detail and "#1,234" in detail and "1m 5s" in detail and "Пример" in detail, detail
        port.act(session, action(view, "Copy Stored JSON"))
        assert json.loads(sent(port)[1]) == SNAPSHOT
        port.act(session, action(view, "Open Website"))
        assert sent(port) == ("shell.open", "https://example.com/"), port.calls
        view = port.act(session, action(view, "Hide Details"))
        assert notes(items(view)[0])[:2] == ["#1,234", "1.50M visits"], view
        clipboard[0] = json.dumps({**SNAPSHOT, "GlobalRank": {"Rank": 9}})
        add = action(view, "Add Snapshot from Clipboard")
        assert port.act(session, add)["mode"] == "unchanged"
        view = port.act(session, add)
        assert titles(view) == ["example.com"] and notes(items(view)[0])[0] == "#9", view
        assert "No snapshots found" in message(port.search(session, "zzz"))
        view = port.search(session, "EXAM")
        delete = action(view, "Delete Snapshot")
        assert port.act(session, delete)["mode"] == "unchanged"
        port.act(session, delete)
        clipboard[0] = json.dumps({"domain": "b.example", "fetchedAt": "2025-01-02T03:04:05Z", "data": {}})
        port.dispose(session)
        session, view = port.open("history")
        view = port.act(session, action(view, "Add Snapshot from Clipboard"))
        assert titles(view) == ["b.example"], view
        assert "No saved snapshots" in message(port.act(session, action(view, "Clear All History")))


# ---- inspire-search ----

def hep_hit(number, **extra):
    return {"id": str(number), "metadata": {
        "titles": [{"title": f"Paper <i>{number}</i>"}], "authors": [{"full_name": "Aad, Georges"}, {"full_name": "Жук, Иван"}],
        "earliest_date": "2012-07-31", "citation_count": 1234, "arxiv_eprints": [{"value": "1207.7214"}],
        "dois": [{"value": "10.1/x"}], "abstracts": [{"value": "About <b>bosons</b>"}], "keywords": [{"value": "Higgs"}], **extra}}


def hep_routes(method, host, path, query, headers, body):
    assert host == "inspirehep.net", host
    if path.endswith("/1"):
        assert query == "format=bibtex", query
        return 200, "@article{Aad:2012,\n}\n"
    if path != "/api/literature":
        return 404, {"message": "gone"}
    asked = {key: value[0] for key, value in parse_qs(query).items()}
    if asked["q"] == "(":
        return 400, {"message": "The syntax of the search query is invalid."}
    if asked["q"] == "nothing":
        return 200, {"hits": {"total": 0, "hits": []}}
    start = (int(asked["page"]) - 1) * int(asked["size"])
    hits = [hep_hit(n + 1) for n in range(start, min(start + int(asked["size"]), 20))]
    return 200, {"hits": {"total": 20, "hits": hits}}


def test_inspire_search_pages_sorts_and_follows_papers(data):
    clipboard = ["@old{x}\n"]
    with web(hep_routes) as (origin, seen):
        with Port(BINS, LANE, "inspire-search", data, {**ANY, "host.clipboard.read": lambda _: clipboard[0]}, origin) as port:
            asked = lambda key: parse_qs(seen[-1][3])[key][0]  # noqa: E731
            session, view = port.open("index", preferences={"sort": "mostcited"})
            assert "Search papers" in message(view) and not seen
            view = port.search(session, "a aad")
            own_search(view)
            assert (asked("q"), asked("sort"), asked("page")) == ("a aad", "mostcited", "1")
            first = items(view)[0]
            assert first["title"] == "1. Paper 1" and first["subtitle"] == "G. Aad, И. Жук", first
            assert notes(first) == ["cited 1,234", "2012"] and len(items(view)) == 9, first
            assert "Previous Page" not in names(view)
            view = port.act(session, action(view, "Next Page"))
            view = port.act(session, action(view, "Next Page"))
            assert titles(view) == ["19. Paper 19", "20. Paper 20"] and "Next Page" not in names(view), view
            assert options(view)["leastrecent"] == "Least Recent of 20", options(view)
            view = choose(port, session, view, "leastrecent")
            assert (asked("sort"), asked("page")) == ("leastrecent", "1") and titles(view)[0] == "1. Paper 1"
            row = items(view)[0]
            port.act(session, action(view, "Open in Browser", row))
            assert sent(port) == ("shell.open", "https://arxiv.org/pdf/1207.7214")
            port.act(session, action(view, "Copy BibTeX to Clipboard", row))
            assert sent(port) == ("clipboard.write", "@article{Aad:2012,\n}")
            port.act(session, action(view, "Add BibTeX to Clipboard", row))
            assert sent(port) == ("clipboard.write", "@old{x}\n\n@article{Aad:2012,\n}")
            port.act(session, action(view, "Copy BibTeX to Clipboard", items(view)[1]), error="could not find")

            detail = port.act(session, action(view, "View Details", row))
            assert "About bosons" in markdown(detail) and "Abstract" in markdown(detail), detail
            assert facts(detail["root"])["arXiv"] == "1207.7214", detail
            view = back(port, session, detail)
            view = port.act(session, action(view, "Show Citations", items(view)[0]))
            assert asked("q") == "refersto:recid:1" and "cite" in view["title"], view
            view = back(port, session, view)
            assert asked("q") == "refersto:recid:1" and titles(view)[0] == "1. Paper 1"
            port.act(session, action(view, "Show References", items(view)[0]))
            assert asked("q") == "citedby:recid:1"


def test_inspire_search_recovers_after_failures(data):
    broken = [(502, "down"), (200, "<html>"), (200, {"hits": 3})]
    with web(lambda *call: broken.pop(0) if broken else hep_routes(*call)) as (origin, _):
        with Port(BINS, LANE, "inspire-search", data, dict(ANY), origin) as port:
            session, _ = port.open("index")
            view = port.search(session, "x")
            for _ in range(3):
                assert "Could not load the papers" in message(view), view
                view = port.act(session, action(view, "Refresh"))
            assert titles(view)[0] == "1. Paper 1", view
            assert "syntax" in message(port.search(session, "("))
            assert "No papers found" in message(port.search(session, "nothing"))


# ---- llms-txt ----

SITES = [
    {"name": "Вики 😀", "domain": "https://wiki.example", "description": "Notes about everything", "category": "other",
     "llmsTxtUrl": "https://wiki.example/llms.txt"},
    {"name": "Tools", "domain": "https://tools.example/", "description": "For developers", "category": "developer-tools",
     "llmsTxtUrl": "https://tools.example/llms.txt", "llmsFullTxtUrl": "https://tools.example/llms-full.txt"},
    {"name": "Bad", "domain": "javascript:1", "llmsTxtUrl": "https://x.example/llms.txt"},
]


def test_llms_txt_searches_and_uses_the_preferred_action(data):
    with web(lambda *_: (200, SITES)) as (origin, seen):
        with Port(BINS, LANE, "llms-txt", data, dict(ANY), origin) as port:
            wanted = {"primaryAction": "view_llms_full"}
            session, view = port.open("search-websites", preferences=wanted)
            assert seen[0][1] == "raw.githubusercontent.com" and titles(view) == ["Вики 😀", "Tools"], view
            own_search(view)
            assert options(view)["all"] == "All Categories (2)" and options(view)["other"] == "Other (1)", options(view)
            first = [next(a["title"] for a in view["actions"] if a["id"] == r["actionIds"][0]) for r in items(view)]
            assert first == ["View llms.txt", "View llms-full.txt"], first
            port.act(session, items(view)[1]["actionIds"][0])
            assert sent(port) == ("shell.open", "https://tools.example/llms-full.txt")
            port.act(session, action(view, "Copy Domain", items(view)[1]))
            assert sent(port) == ("clipboard.write", "tools.example")
            view = choose(port, session, view, "developer-tools")
            assert titles(view) == ["Tools"], view
            view = port.search(session, "everything")
            assert "No websites found" in message(view), view
            view = choose(port, session, view, "all")
            assert titles(view) == ["Вики 😀"], view
            assert len(seen) == 1, "the list is kept on disk"
            _, view = port.open("search-websites", preferences={"defaultCategory": "other", "showDescriptions": False})
            assert titles(view) == ["Вики 😀"] and items(view)[0]["subtitle"] == "wiki.example" and len(seen) == 1, view


def test_llms_txt_history_repeats_and_removes(data):
    effects = {**ANY, "host.dialog.confirm": answers(False, True)}
    with web(lambda *_: (200, SITES)) as (origin, _):
        with Port(BINS, LANE, "llms-txt", data, effects, origin) as port:
            session, view = port.open("view-history")
            assert "No history yet" in message(view), view
            session, view = port.open("search-websites", preferences={"historySize": "2"})
            for title in ("Copy llms.txt URL", "View llms.txt", "Copy llms-full.txt URL"):
                port.act(session, action(view, title, items(view)[1]))
            session, view = port.open("view-history")
            assert [r["subtitle"] for r in items(view)] == ["Copied llms-full.txt URL", "Viewed llms.txt"], view
            view = port.act(session, action(view, "Repeat Action", items(view)[1]))
            assert sent(port) == ("shell.open", "https://tools.example/llms.txt") and len(items(view)) == 3, view
            assert len(items(port.search(session, "copied"))) == 1
            view = port.search(session, "")
            remove = action(view, "Remove from History", items(view)[0])
            assert port.act(session, remove)["mode"] == "unchanged"
            assert len(items(port.act(session, remove))) == 2


def test_llms_txt_recovers_and_falls_back_to_the_saved_list(data):
    broken = [(500, "down"), (200, []), (200, "x")]
    with web(lambda *_: broken.pop(0) if broken else (200, SITES)) as (origin, _):
        with Port(BINS, LANE, "llms-txt", data, dict(ANY), origin) as port:
            session, view = port.open("search-websites")
            for _ in range(3):
                assert "Could not load the websites" in message(view), view
                view = port.act(session, action(view, "Refresh"))
            assert len(items(view)) == 2, view
            broken.append((500, "down"))
            view = port.act(session, action(view, "Refresh"))
            assert "Saved list of" in titles(view, "List.Section")[0] and len(items(view)) == 2, view
            view = port.act(session, action(view, "Refresh"))
            assert not items(view, "List.Section") and len(items(view)) == 2, view


# ---- open-graph ----

PAGE = """<html><head><title>Plain &amp; title</title><meta name="description" content="Описание">
<meta property="og:title" content="Привет 😀"><meta property="og:type" content="website">
<meta property="og:image" content="/a_(1).png"><meta property="og:image:width" content="1200">
<meta name="twitter:card" content="summary"><meta name="twitter:image" content="https://cdn.example/t.png">
</head></html>"""


def og_routes(method, host, path, query, headers, body):
    if path == "/old":
        return 301, "", {"Location": "/new"}
    if path == "/file":
        return 200, "%PDF", {"Content-Type": "application/pdf"}
    return 200, PAGE, {"Content-Type": "text/html; charset=utf-8"}


def test_open_graph_previews_checks_and_exports(data):
    with web(og_routes) as (origin, seen):
        with Port(BINS, LANE, "open-graph", data, dict(ANY), origin) as port:
            session, view = port.open("open-graph", arguments={"url": "site.example/old"})
            assert [call[1:3] for call in seen] == [("site.example", "/old"), ("site.example", "/new")], seen
            assert "![Preview image](https://site.example/a_%281%29.png)" in markdown(view) and "1200" in markdown(view), view
            known = facts(view["root"])
            assert known["og:title"] == "Привет 😀" and known["Page title"] == "Plain & title", known
            assert known["Validation"] == "2 problems" and known["Images"] == "2", known
            port.act(session, action(view, "Copy Title"))
            assert sent(port) == ("clipboard.write", "Привет 😀")
            port.act(session, action(view, "Copy All as JSON"))
            copied = json.loads(sent(port)[1])
            assert copied["requestedUrl"] == "https://site.example/old" and copied["finalUrl"] == "https://site.example/new"
            port.act(session, action(view, "Copy as HTML Meta Tags"))
            assert '<meta property="og:title" content="Привет 😀">' in sent(port)[1], port.calls[-1]
            port.act(session, action(view, "Copy All as Markdown"))
            assert "| Tag | Content |" in sent(port)[1]
            check = port.act(session, action(view, "Validate Open Graph"))
            assert "og:url is missing" in markdown(check) and "complete web address" in markdown(check).replace("\\", ""), check
            view = back(port, session, check)
            shown = port.act(session, action(view, "Browse Images"))
            assert titles(shown) == ["Open Graph image 1", "Twitter image 2"], shown
            port.act(session, action(shown, "Open Image in Browser", items(shown)[1]))
            assert sent(port) == ("shell.open", "https://cdn.example/t.png")
            assert len(seen) == 2, "one load serves all screens"


def test_open_graph_asks_for_an_address(data):
    clipboard = ["just words"]
    with web(og_routes) as (origin, seen):
        with Port(BINS, LANE, "open-graph", data, {**ANY, "host.clipboard.read": lambda _: clipboard[0]}, origin) as port:
            session, view = port.open("open-graph")
            assert view["root"]["type"] == "Form" and not seen, view
            view = port.act(session, action(view, "Preview Open Graph"), url="not an address")
            field = items(view, "Form.TextField")[0]
            assert "Enter a web address" in field["error"] and field["value"] == "not an address", field
            view = port.act(session, action(view, "Preview Open Graph"), url="http://localhost:3000/x")
            assert "Привет" in markdown(view) and seen[-1][1:3] == ("localhost", "/x"), seen
            clipboard[0] = "https://from.example/clip"
            _, view = port.open("open-graph")
            assert seen[-1][1:3] == ("from.example", "/clip") and view["root"]["type"] == "Detail", seen
            reply = port.request("session.open", sessionId="from-tab", commandName="open-graph", argumentValues={},
                                 preferences={}, launchContext={"url": "https://tab.example/t"})
            assert reply["root"]["type"] == "Detail" and seen[-1][1:3] == ("tab.example", "/t"), seen


def test_open_graph_recovers_after_failures(data):
    broken = [(500, "down"), (404, "gone")]
    with web(lambda *call: broken.pop(0) if broken else og_routes(*call)) as (origin, _):
        with Port(BINS, LANE, "open-graph", data, dict(ANY), origin) as port:
            session, view = port.open("open-graph", arguments={"url": "https://site.example/a"})
            for status in ("500", "404"):
                assert status in message(view), view
                view = port.act(session, action(view, "Refresh"))
            assert "Привет" in markdown(view), view
            _, view = port.open("open-graph", arguments={"url": "https://site.example/file"})
            assert "not a web page" in message(view), view


def test_open_graph_extension_reads_the_tab_or_says_why_not(data):
    if sys.platform != "darwin":
        with Port(BINS, LANE, "open-graph", data, {}) as port:
            port.open("open-graph-extension", error="cannot read the address of a browser tab")
            assert not port.calls
        return
    # A stand-in for osascript: the test never asks a real browser.
    tools = FakeTools(data / "tools", osascript='print("https://tab.example/x")')
    with Port(BINS, LANE, "open-graph", data / "data", {"host.window.launchCommand": True}, env=tools.env) as port:
        port.open("open-graph-extension")
        assert port.calls == [("host.window.launchCommand", {
            "commandName": "open-graph", "launchContext": {"url": "https://tab.example/x"}})], port.calls
        for answer, error in [("print()", "No web page is open"), ("sys.exit(1)", "Automation")]:
            tools.put("osascript", answer)
            port.open("open-graph-extension", error=error)


# ---- url-parse ----

def test_url_parse_saves_copies_and_pastes(data):
    clipboard = ["  "]
    effects = {**ANY, "host.clipboard.read": lambda _: {"text": clipboard[0]}, "host.clipboard.pasteText": True,
               "host.dialog.confirm": answers(False, True, True)}
    long = "https://user:secret@пример.рф:8443/a%20b/%D0%B6?x=1&x=2&y=%F0%9F%98%80#end"
    with Port(BINS, LANE, "url-parse", data, effects) as port:
        session, view = port.open("parse")
        assert "Parse a URL" in message(view), view
        port.act(session, action(view, "Parse URL from Clipboard"), error="no text")
        view = port.search(session, "example.com")
        assert "Not a complete URL" in message(view), view
        port.act(session, action(view, "Parse URL"), error="needs a scheme")
        view = port.search(session, long)
        own_search(view)
        assert len(items(view)) == 1 and items(view)[0]["title"].startswith("https://user:***@xn--"), view
        view = port.act(session, action(view, "Parse URL", items(view)[0]))
        assert "URL parsed" in said(view) and len(items(view)) == 1, view
        detail = rows(view)[0]["children"][0]["props"]["markdown"]
        assert "/a b/ж" in detail and '"x": ["1","2"]' in detail and "secret" not in json.dumps(view), detail
        row = items(view)[0]
        port.act(session, action(view, "Copy Queries", row))
        assert json.loads(sent(port)[1]) == {"x": ["1", "2"], "y": "😀"}
        port.act(session, action(view, "Paste Port", row))
        assert sent(port) == ("clipboard.pasteText", "8443")
        port.act(session, action(view, "Copy as JSON", row))
        assert json.loads(sent(port)[1])["hash"] == "#end"
        clipboard[0] = "https://second.example/`x`"
        view = port.act(session, action(view, "Parse URL from Clipboard"))
        assert len(items(view)) == 2 and "second" in items(view)[0]["title"], view
        port.act(session, action(view, "Copy Port", items(view)[0]), error="no such part")
        port.dispose(session)
        assert not any("secret" in f.read_text(errors="ignore") for f in data.rglob("*") if f.is_file())

        session, view = port.open("parse")
        assert len(items(view)) == 2, "the list is kept"
        delete = action(view, "Delete", items(view)[0])
        assert port.act(session, delete)["mode"] == "unchanged"
        view = port.act(session, delete)
        assert len(items(view)) == 1 and "second" not in items(view)[0]["title"], view
        assert "Parse a URL" in message(port.act(session, action(view, "Clear History")))


# ---- http-observatory ----

SCAN = {"scan": {"grade": "B+", "score": 80, "tests_passed": 9, "tests_quantity": 10, "scanned_at": "2026-12-24T10:00:00Z"},
        "history": [{"grade": "C", "scanned_at": "2026-01-01T10:00:00Z"}, {"grade": "B+", "scanned_at": "2026-12-24T10:00:00Z"}],
        "tests": {"a": {"title": "Good one", "pass": True, "score_modifier": 5, "score_description": "<p>Fine</p>"},
                  "b": {"title": "Bad one", "pass": False, "score_modifier": -25, "score_description": "<p>Missing <code>x-y</code></p>",
                        "recommendation": "<p>Add it</p>", "link": "/en-US/docs/x"}}}


def scanned(port, session):
    """What the app draws after the scan asked for a new drawing."""
    end = time.monotonic() + 15
    while time.monotonic() < end:
        reply = port.refresh(session)
        if reply["mode"] == "view":
            assert port.events, "the scan has to ask for the new drawing"
            return reply
        time.sleep(0.05)
    raise AssertionError("The scan did not finish")


def test_http_observatory_scans_in_the_background(data):
    def routes(*_):
        time.sleep(0.5)
        return 200, SCAN

    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "http-observatory", data, dict(ANY), origin) as port:
            port.open("scan-your-domain", arguments={"url": "localhost"}, error="public website")
            assert not seen
            session, view = port.open("scan-your-domain", arguments={"url": " https://Example.com/path?x=1 "})
            assert "Scanning" in markdown(view) and view["root"]["props"]["isLoading"], view
            view = scanned(port, session)
            assert seen[0][1:4] == ("observatory-api.mdn.mozilla.net", "/api/v2/analyze", "host=example.com"), seen
            text, known = markdown(view), facts(view["root"])
            assert text.index("Bad one") < text.index("Good one") and "-25 points" in text and "Add it" in text, text
            assert "(https://developer.mozilla.org/en-US/docs/x)" in text, text
            assert known["Grade"] == "B+" and known["Tests passed"] == "9 of 10" and known["Grade before"].startswith("C on"), known
            port.act(session, action(view, "Copy Result as JSON"))
            assert json.loads(sent(port)[1]) == SCAN
            port.act(session, action(view, "Open Report in Browser"))
            assert sent(port) == ("shell.open", "https://developer.mozilla.org/en-US/observatory/analyze?host=example.com")
            view = port.act(session, action(view, "Scan Again"))
            assert "Scanning" in markdown(view), view
            scanned(port, session)
            assert len(seen) == 2, seen
            port.dispose(session)


def test_http_observatory_recovers_after_failures(data):
    replies = [(503, "down"), (422, {"error": "invalid-hostname", "message": "Site has no address"}), (200, {"scan": {}}), (200, SCAN)]
    with web(lambda *_: replies.pop(0)) as (origin, _):
        with Port(BINS, LANE, "http-observatory", data, dict(ANY), origin) as port:
            session, _ = port.open("scan-your-domain", arguments={"url": "example.com"})
            for reason in ("", "Site has no address", "did not return a result"):
                view = scanned(port, session)
                assert "Could not scan example.com" in message(view) and reason in message(view), view
                port.act(session, action(view, "Refresh"))
            assert "Bad one" in markdown(scanned(port, session))


# ---- can-i-php ----

FEATURES = [
    {"name": "str_contains()", "description": "Finds <code>a_b</code> text", "added": "8.0", "removed": None, "deprecated": None,
     "keywords": ["string", "поиск"], "resources": [{"name": "Manual", "url": "https://www.php.net/str_contains"},
                                                    {"name": "RFC", "url": "https://wiki.example/rfc"}]},
    {"name": "each()", "description": "", "added": "4.0", "removed": "8.0", "deprecated": "7.2", "keywords": [], "resources": []},
    {"name": "array_any()", "description": "", "added": "8.4", "removed": None, "deprecated": None, "keywords": [], "resources": []},
]


def test_can_i_php_features_follow_the_chosen_versions(data):
    with web(lambda *_: (200, FEATURES)) as (origin, seen):
        with Port(BINS, LANE, "can-i-php", data, {**ANY, "host.settings.open": True}, origin) as port:
            session, view = port.open("index")
            own_search(view)
            assert seen[0][1:3] == ("caniphp.com", "/features.json") and titles(view) == ["str_contains()", "array_any()"], view
            assert notes(items(view)[1]) == ["✗ 8.1", "✗ 8.2", "✗ 8.3", "✓ 8.4", "✓ 8.5"], view
            view = port.search(session, "ПОИСК")
            assert titles(view) == ["str_contains()"], view
            view = port.act(session, action(view, "Show Details"))
            text, known = markdown(view), facts(view["root"])
            assert "**PHP 7.4** ✗" in text and "**PHP 8.0** ✓" in text and "`a_b`" in text, text
            assert known["Added in"] == "8.0" and known["Removed in"] == "Not removed", known
            port.act(session, action(view, "Open php.net"))
            assert sent(port) == ("shell.open", "https://www.php.net/str_contains")
            port.act(session, action(view, "Copy Name"))
            assert sent(port) == ("clipboard.write", "str_contains()")
            assert titles(back(port, session, view)) == ["str_contains()"]
            _, view = port.open("index", preferences={"php_74": True})
            assert "each()" in titles(view), view
            none = {f"php_{n}": False for n in (74, 80, 81, 82, 83, 84, 85)}
            session, view = port.open("index", preferences=none)
            assert "No PHP version is chosen" in message(view), view
            port.act(session, action(view, "Open Settings"))
            assert port.calls[-1][0] == "host.settings.open"


def test_can_i_php_versions_show_their_support(data):
    versions = [
        {"cycle": "9.0", "releaseDate": "2999-01-01", "eol": "2999-12-31", "support": "2999-06-01", "latest": "9.0.0"},
        {"cycle": "8.5", "releaseDate": "2025-11-20", "eol": "2999-12-31", "support": "2998-12-31", "latest": "8.5.1"},
        {"cycle": "8.3", "releaseDate": "2023-11-23", "eol": "2999-12-31", "support": "2025-12-31", "latest": "8.3.9"},
        {"cycle": "7.4", "releaseDate": "2019-11-28", "eol": "2022-11-28", "support": "2021-11-28", "latest": "7.4.33"}]
    broken = [(500, ""), (200, {})]
    with web(lambda *_: broken.pop(0) if broken else (200, versions)) as (origin, seen):
        with Port(BINS, LANE, "can-i-php", data, dict(ANY), origin) as port:
            session, view = port.open("versions")
            for _ in range(2):
                assert "Could not load the versions" in message(view), view
                view = port.act(session, action(view, "Refresh"))
            assert [notes(r)[0] for r in items(view)] == [
                "Not released yet", "Active support", "Security fixes only", "End of life"], view
            detail = facts(rows(view)[3]["children"][0])
            assert detail["Latest version"] == "7.4.33" and "years ago" in detail["Security fixes until"], detail
            port.act(session, action(view, "Release Announcement on php.net", items(view)[3]))
            assert sent(port) == ("shell.open", "https://www.php.net/releases/7_4_0.php")
            assert titles(port.search(session, "8.")) == ["PHP 8.5", "PHP 8.3"]
            assert "No versions found" in message(port.search(session, "zz"))


def test_can_i_php_recovers_after_failures(data):
    broken = [(503, "down"), (200, "x"), (200, {})]
    with web(lambda *_: broken.pop(0) if broken else (200, FEATURES)) as (origin, _):
        with Port(BINS, LANE, "can-i-php", data, dict(ANY), origin) as port:
            session, view = port.open("index")
            for _ in range(3):
                assert "Could not load the features" in message(view), view
                view = port.act(session, action(view, "Refresh"))
            assert len(items(view)) == 2, view


# ---- end-of-life ----

PRODUCTS = {"result": [{"name": "nodejs", "label": "Node.js", "aliases": ["node"], "tags": ["lang"]},
                       {"name": "../x", "label": "Bad"}] + [{"name": f"p{n}", "label": f"Product {n}"} for n in range(80)]}
NODE = {"result": {"labels": {"eoas": "Active LTS", "eol": "Maintenance"}, "releases": [
    {"name": "24", "label": "24 (LTS)", "releaseDate": "2025-05-06", "isLts": True, "isEoas": False, "eoasFrom": "2999-10-20",
     "isEol": False, "eolFrom": "2999-04-30", "isMaintained": True,
     "latest": {"name": "24.1.0", "date": "2025-06-01", "link": "https://nodejs.example/24"}},
    {"name": "0.10", "label": "0.10", "codename": "Старая", "isEol": True, "eolFrom": "2016-10-31", "isMaintained": False, "latest": None}]}}


def eol_routes(method, host, path, query, headers, body):
    assert host == "endoflife.date", host
    if path == "/api/v1/products":
        return 200, PRODUCTS
    return (200, NODE) if path == "/api/v1/products/nodejs" else (404, "<html>")


def test_end_of_life_lists_products_and_releases(data):
    with web(eol_routes) as (origin, _):
        with Port(BINS, LANE, "end-of-life", data, dict(ANY), origin) as port:
            session, view = port.open("index")
            own_search(view)
            assert len(items(view)) == 60 and "Bad" not in titles(view) and len(items(more(port, session))) == 81
            view = port.search(session, "node lang")
            assert titles(view) == ["Node.js"], view
            port.act(session, action(view, "View on endoflife.date", items(view)[0]))
            assert sent(port) == ("shell.open", "https://endoflife.date/nodejs")
            view = port.act(session, action(view, "Show Releases"))
            assert [(r["title"], notes(r)) for r in items(view)] == [("24 (LTS)", ["LTS"]), ("0.10", ["End of life"])], view
            own_search(view)
            detail = facts(rows(view)[0]["children"][0])
            assert detail["Active LTS until"].startswith("2999-10-20 (in ") and detail["Latest version"] == "24.1.0", detail
            port.act(session, action(view, "View Latest Release"))
            assert sent(port) == ("shell.open", "https://nodejs.example/24")
            assert titles(port.search(session, "стар")) == ["0.10"]
            view = port.search(session, "zzz")
            assert "No releases found" in message(view)
            assert titles(back(port, session, view)) == ["Node.js"], "the list keeps its own search"


def test_end_of_life_recovers_after_failures(data):
    broken = [(503, "down"), (200, "x"), (200, {"result": 1})]
    with web(lambda *call: broken.pop(0) if broken else eol_routes(*call)) as (origin, _):
        with Port(BINS, LANE, "end-of-life", data, dict(ANY), origin) as port:
            session, view = port.open("index")
            for _ in range(3):
                assert "Could not load the products" in message(view), view
                view = port.act(session, action(view, "Refresh"))
            broken.append((500, ""))
            view = port.act(session, action(view, "Show Releases", items(view)[0]))
            assert "Could not load the releases" in message(view), view
            assert titles(port.act(session, action(view, "Refresh"))) == ["24 (LTS)", "0.10"]


if __name__ == "__main__":
    run(globals())
