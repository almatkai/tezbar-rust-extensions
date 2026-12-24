"""Protocol tests for the search-sites lane. Run through tools/verify.py."""
import json
from pathlib import Path
import re
import sys
from urllib.parse import parse_qs, parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
ODD = "Привет 🙂 & <b>*x*</b>"
LONG = "ж🙂 " * 20_000
APPS = [{"name": "Brave Browser", "path": "/apps/brave"}, {"name": "Firefox", "path": "/apps/firefox"}]


def effects(**answers):
    known = {"host.shell.open": True, "host.clipboard.write": True, "host.dialog.confirm": {"response": 1},
             "host.apps.list": APPS, "host.shell.openWithApp": True, "host.settings.open": True}
    return {**known, **answers}


def port(slug, data, origin=None, **answers):
    return Port(BINS, LANE, slug, data, effects(**answers), origin)


def opened(p):
    return [params["target"] for method, params in p.calls if method == "host.shell.open"]


def copied(p):
    return [params["text"] for method, params in p.calls if method == "host.clipboard.write"]


def query(link):
    return dict(parse_qsl(urlsplit(link).query))


def item(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def notice(reply):
    return (reply.get("message") or "") + " ".join(e.get("title") or "" for e in reply.get("effects") or [])


def empty(view, kind="List.EmptyView"):
    found = items(view, kind)
    assert len(found) == 1, titles(view)
    return found[0]


def fields(view):
    return {props["id"]: props for kind in ("TextField", "TextArea", "Dropdown") for props in items(view, f"Form.{kind}")}


def flaky(answer, status=503):
    """Routes that fail until `flaky.works` is set."""
    def routes(method, host, path, search, headers, body):
        if not routes.works:
            return routes.status, routes.body
        return answer(method, host, path, search, headers, body)
    routes.works, routes.status, routes.body = False, status, "down"
    return routes


# ------------------------------------------------------------ Search engines with suggestions

def suggestions(shape):
    return lambda method, host, path, search, *_: (200, shape(parse_qs(search)))


def check_engine(folder, slug, command, shape, host, page):
    """What Bing, Brave and Ecosia have in common."""
    routes = flaky(suggestions(shape))
    with web(routes) as (origin, seen), port(slug, folder, origin) as p:
        session, view = p.open(command)
        assert empty(view)["description"] == "Type to see suggestions" and not seen
        # The typed text can be searched even when the suggestions do not work.
        view = p.search(session, "rust")
        assert titles(view) == ["rust", "Suggestions are not available"], titles(view)
        for body in ("<html>", "{}", "[1]"):
            routes.status, routes.body = 200, body
            view = p.act(session, action(view, "Refresh"))
            assert "Suggestions are not available" in titles(view), body
        routes.works = True
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["rust", "rust one", "rust два"], titles(view)
        assert all(call[1] == host for call in seen)
        p.act(session, action(view, "Open in Browser", item(view, "rust два")))
        p.act(session, action(view, "Copy URL", item(view, "rust")))
        p.act(session, action(view, "Copy Text", item(view, "rust one")))
        assert opened(p)[0].startswith(page) and query(opened(p)[0])["q"] == "rust два"
        assert query(copied(p)[0])["q"] == "rust" and copied(p)[1] == "rust one"
        view = p.search(session, ODD)
        assert titles(view)[0] == ODD
        p.act(session, action(view, "Open in Browser", items(view)[0]))
        assert query(opened(p)[-1])["q"] == ODD
        view = p.search(session, LONG)
        p.act(session, action(view, "Open in Browser", items(view)[0]))
        assert len(opened(p)[-1]) <= 4096
        view = p.search(session, "  ")
        # Without a text there are the earlier searches, or a hint.
        assert titles(view)[1:] == [ODD, "rust два"] if items(view) else slug == "ecosia-search"
        p.dispose(session)


def bing(search):
    q = search.get("query", [])
    return [q[0], [q[0], f"{q[0]} one", f"{q[0]} два"]] if q else ["", []]


def brave(search):
    q = search["q"][0]
    return [q, [{"q": q}, {"q": f"{q} one", "name": "x", "desc": "y"}, {"q": f"{q} два"}, {}]]


def ecosia(search):
    q = search["q"][0]
    return {"query": q, "suggestions": [f"{q} one", f"{q} два"], "contextData": []}


def test_bing_search(folder):
    check_engine(folder, "bing-search", "search", bing, "www.bing.com", "https://www.bing.com/search?")


def test_brave_search(folder):
    check_engine(folder, "brave-search", "index", brave, "search.brave.com", "https://search.brave.com/search?")


def test_ecosia_search(folder):
    check_engine(folder, "ecosia-search", "index", ecosia, "ac.ecosia.org", "https://www.ecosia.org/search?")


def test_bing_history_lasts_one_session(folder):
    with web(suggestions(bing)) as (origin, _), port("bing-search", folder, origin) as p:
        session, view = p.open("search")
        view = p.search(session, "kept")
        p.act(session, action(view, "Open in Browser", items(view)[0]))
        view = p.search(session, "")
        assert titles(view) == ["kept"]
        view = p.act(session, action(view, "Remove from History"))
        assert empty(view)
        session, view = p.open("search")
        assert empty(view)
    assert not list(folder.rglob("storage.json"))


def test_brave_history_and_browsers(folder):
    with web(suggestions(brave)) as (origin, _), port("brave-search", folder, origin) as p:
        session, view = p.open("index")
        for text in ("first", "второй", "first", "third"):
            view = p.search(session, text)
            p.act(session, action(view, "Open in Browser", items(view)[0]))
        view = p.search(session, "third")
        p.act(session, action(view, "Open in Brave", items(view)[0]))
        method, params = p.calls[-1]
        assert method == "host.shell.openWithApp" and params["appPath"] == "/apps/brave", params
        assert query(params["path"])["q"] == "third"
        p.act(session, action(view, "Open in Chrome", items(view)[0]), error="Chrome was not found")
        # A new session reads the file.
        session, view = p.open("index")
        assert titles(view) == ["third", "first", "второй"], titles(view)
        view = p.act(session, action(view, "Remove from History", item(view, "first")))
        assert titles(view) == ["third", "второй"]
        p.effects["host.dialog.confirm"] = {"response": 0}
        assert "root" not in p.act(session, action(view, "Clear All History"))
        assert titles(p.open("index")[1]) == ["third", "второй"]
        p.effects["host.dialog.confirm"] = {"response": 1}
        assert empty(p.act(session, action(view, "Clear All History")))
        assert empty(p.open("index")[1])


def test_brave_history_can_be_off(folder):
    with web(suggestions(brave)) as (origin, _), port("brave-search", folder, origin) as p:
        session, _ = p.open("index", preferences={"rememberSearchHistory": False})
        view = p.search(session, "secret")
        p.act(session, action(view, "Open in Browser", items(view)[0]))
        assert empty(p.open("index")[1])
    assert not any("secret" in path.read_text(encoding="utf-8") for path in folder.rglob("*.json"))


def test_brave_web_addresses(folder):
    with web(suggestions(brave)) as (origin, _), port("brave-search", folder, origin) as p:
        session, _ = p.open("index")
        view = p.search(session, "https://example.com/a")
        assert items(view)[0]["subtitle"] == "Open example.com"
        p.act(session, action(view, "Open in Browser", items(view)[0]))
        assert opened(p) == ["https://example.com/a"]
        session, _ = p.open("index", preferences={"enableSearchForURLs": True})
        view = p.search(session, "https://example.com/a")
        p.act(session, action(view, "Open in Browser", items(view)[0]))
        assert query(opened(p)[-1])["q"] == "https://example.com/a"


# ------------------------------------------------------------ Brave Search with Results

KEYS = {"suggest_api_key": "suggest-secret", "data_for_search_api_key": "search-secret"}


def brave_api(method, host, path, search, headers, body):
    q = parse_qs(search)["q"][0]
    token = headers["x-subscription-token"]
    assert host == "api.search.brave.com", host
    if path.endswith("/suggest/search"):
        assert token == "suggest-secret"
        return 200, {"type": "suggest", "results": [{"query": q}, {"query": f"{q} help"}]}
    assert token == "search-secret"
    if q == "nothing":
        return 200, {"type": "search"} if path.endswith("/web/search") else {"type": "images", "results": []}
    if path.endswith("/web/search"):
        return 200, {"type": "search", "web": {"results": [
            {"title": "Первый 🙂", "url": "https://www.example.com/a?x=1", "meta_url": {"favicon": "https://img.example/f.ico"}},
            {"title": "Bad", "url": "javascript:alert(1)"}]}}
    return 200, {"type": "images", "results": [
        {"title": "Cat", "url": "https://example.com/cat", "thumbnail": {"src": "https://img.example/t.jpg"},
         "properties": {"url": "https://example.com/cat.jpg"}}]}


def test_brave_results_web(folder):
    routes = flaky(brave_api)
    with web(routes) as (origin, seen), port("brave-search-with-results", folder, origin) as p:
        session, view = p.open("index", preferences=KEYS)
        assert empty(view)["title"] == "No searches yet"
        view = p.search(session, "Rust")
        assert titles(view) == ["Rust", "Suggestions are not available"]
        view = p.act(session, action(view, "Search Web"))
        for status, body, said in (
                (429, "{}", "plan"), (503, "", "503"), (200, "<html>", ""), (200, "{}", "unknown format"),
                (422, {"error": {"code": "SUBSCRIPTION_TOKEN_INVALID"}}, "rejected this API key"), (401, "", "rejected")):
            routes.status, routes.body = status, body
            view = p.act(session, action(view, "Refresh"))
            assert empty(view)["title"] == "Could not search" and said in empty(view)["description"], empty(view)
        p.act(session, action(view, "Open Settings"))
        assert p.calls[-1] == ("host.settings.open", {"section": "extensions"})
        routes.works = True
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Первый 🙂"] and items(view)[0]["subtitle"] == "example.com/a"
        p.act(session, action(view, "Open in Browser"))
        p.act(session, action(view, "Copy URL"))
        p.act(session, action(view, "Copy Title"))
        assert opened(p) == ["https://www.example.com/a?x=1"]
        assert copied(p) == ["https://www.example.com/a?x=1", "Первый 🙂"]
        picker = p.act(session, action(view, "Open With..."))
        assert titles(picker) == ["Brave", "Firefox"]
        p.act(session, action(picker, "Open in Firefox"))
        assert p.calls[-1][1] == {"path": "https://www.example.com/a?x=1", "appPath": "/apps/firefox"}
        view = p.act(session, picker["root"]["props"]["backActionId"])
        assert titles(view) == ["Первый 🙂"]
        view = p.act(session, view["root"]["props"]["backActionId"])
        assert titles(view) == ["Rust"], titles(view)
        view = p.search(session, "Rust")
        assert titles(view) == ["Rust", "Rust help"]
        view = p.search(session, "nothing")
        view = p.act(session, action(view, "Search Web", items(view)[0]))
        assert empty(view)["title"] == "Nothing found"
        view = p.search(session, "")
        assert titles(view) == ["nothing", "rust"]
        assert "secret" not in json.dumps(view) and all("secret" not in call[3] for call in seen)
        view = p.act(session, action(view, "Delete Entry", item(view, "nothing")))
        assert titles(view) == ["rust"]
        view = p.act(session, action(view, "Search", item(view, "rust")))
        assert titles(view) == ["Первый 🙂"]
        _, view = p.open("index", preferences=KEYS)
        assert titles(view) == ["rust"]
        p.effects["host.dialog.confirm"] = {"response": 0}
        assert "root" not in p.act(_, action(view, "Delete All Entries"))
        p.effects["host.dialog.confirm"] = {"response": 1}
        assert empty(p.act(_, action(view, "Delete All Entries")))
    assert not any("secret" in path.read_text(encoding="utf-8") for path in folder.rglob("*.json"))


def test_brave_results_images(folder):
    with web(brave_api) as (origin, _), port("brave-search-with-results", folder, origin) as p:
        session, view = p.open("imageSearch", preferences=KEYS)
        view = p.search(session, "cat")
        view = p.act(session, action(view, "Search Images", items(view)[0]))
        assert view["root"]["type"] == "Grid"
        assert items(view, "Grid.Item")[0]["content"] == "https://img.example/t.jpg"
        for title in ("View Image", "View Website"):
            p.act(session, action(view, title))
        for title in ("Copy Image URL", "Copy Website URL", "Copy Title"):
            p.act(session, action(view, title))
        assert opened(p) == ["https://example.com/cat.jpg", "https://example.com/cat"]
        assert copied(p) == ["https://example.com/cat.jpg", "https://example.com/cat", "Cat"]
        view = p.search(session, "nothing")
        view = p.act(session, action(view, "Search Images", items(view)[0]))
        assert empty(view, "Grid.EmptyView")["title"] == "Nothing found"
        # The two commands keep separate histories.
        assert empty(p.open("index", preferences=KEYS)[1])


def test_brave_results_without_keys(folder):
    with web(brave_api) as (origin, seen), port("brave-search-with-results", folder, origin) as p:
        for command, kind, search in (("index", "List", "Search Web"), ("imageSearch", "Grid", "Search Images")):
            session, _ = p.open(command)
            view = p.search(session, LONG)
            assert action(view, "Open Settings", item(view, "Suggestions are not available"))
            view = p.act(session, action(view, search, items(view)[0]))
            assert "Data for Search API key" in empty(view, f"{kind}.EmptyView")["description"]
            p.act(session, action(view, "Open Settings"))
        assert not seen


# ------------------------------------------------------------ Forms that open a page

def test_you_com_search(folder):
    with port("you-com-search", folder) as p:
        session, view = p.open("search")
        assert set(fields(view)) == {"query", "chatMode"} and fields(view)["chatMode"]["defaultValue"] == "default"
        ask = action(view, "Ask You.com")
        p.act(session, ask, query=f"{ODD}\nline", chatMode="research")
        assert opened(p)[0].startswith("https://you.com/search?")
        assert query(opened(p)[0]) == {"q": f"{ODD}\nline", "tbm": "youchat", "chatMode": "research"}
        p.act(session, ask, query="x", chatMode="other")
        assert query(opened(p)[1])["chatMode"] == "default"
        p.act(session, ask, query=" \n ", chatMode="agent", error="Type a question")
        p.act(session, ask, query=LONG, chatMode="agent", error="too long")
        assert len(opened(p)) == 2


def test_scira(folder):
    routes = flaky(lambda *_: (200, "**Answer** ![x](https://track.example/p.gif)\n\n[1](https://example.com)"))
    routes.status, routes.body = 401, {"error": "Authentication required"}
    with web(routes) as (origin, seen), port("scira", folder, origin) as p:
        session, view = p.open("search-scira")
        ask = action(view, "Search")
        p.act(session, action(view, "Open in Browser"), query=ODD, group="web")
        p.act(session, ask, query="", group="web", error="Type a question")
        p.act(session, ask, query=LONG, group="web", error="too long")
        assert not seen
        view = p.act(session, ask, query=ODD, group="x")
        method, host, path, _, _, body = seen[0]
        assert (method, host, path) == ("POST", "scira.ai", "/api/raycast")
        sent = json.loads(body)
        assert sent["group"] == "x" and sent["messages"][0]["parts"][0]["text"] == ODD
        assert "without an account" in view["root"]["props"]["markdown"]
        p.act(session, action(view, "Open in Browser"))
        assert [query(link)["q"] for link in opened(p)] == [ODD, ODD]
        for status, body in ((404, ""), (429, ""), (500, ""), (200, "  ")):
            routes.status, routes.body = status, body
            view = p.act(session, action(view, "Refresh"))
            assert "No answer from Scira" in view["root"]["props"]["markdown"], status
        routes.works = True
        view = p.act(session, action(view, "Refresh"))
        text = view["root"]["props"]["markdown"]
        assert "**Answer** [x](" in text and "![" not in text and "<b>" not in text, text
        p.act(session, action(view, "Copy Answer"))
        assert copied(p)[0].startswith("**Answer**")
        view = p.act(session, action(view, "New Search"))
        assert fields(view)["query"]["defaultValue"] == ODD and fields(view)["group"]["defaultValue"] == "x"


def test_google_advanced_search(folder):
    with port("google-advanced-search", folder) as p:
        session, view = p.open("google-advanced-search")
        assert len(fields(view)) == 13, fields(view).keys()
        search = action(view, "Search in Browser")
        p.act(session, search, as_q=ODD, as_epq="", as_sitesearch="example.com", lr="lang_ru", cr="countryKZ",
              as_qdr="w", as_occt="title", as_filetype="pdf", as_rights="made up")
        assert opened(p)[0].startswith("https://www.google.com/search?")
        assert query(opened(p)[0]) == {
            "as_q": ODD, "as_sitesearch": "example.com", "lr": "lang_ru", "cr": "countryKZ", "as_qdr": "w",
            "as_occt": "title", "as_filetype": "pdf"}
        p.act(session, action(view, "Copy Search URL"), as_epq="exact phrase", as_qdr="all")
        assert copied(p) == ["https://www.google.com/search?as_epq=exact+phrase"]
        p.act(session, search, as_eq="x", error="Enter a word")
        names = ["as_q", "as_epq", "as_oq", "as_eq", "as_sitesearch"]
        p.act(session, search, **{name: LONG for name in names}, error="too long")
        assert len(opened(p)) == 1


def test_google_scholar(folder):
    with port("google-scholar", folder) as p:
        session, view = p.open("search-articles")
        search = action(view, "Search in Browser")
        view = p.act(session, search, allWords=ODD, wordOccurrence="title", authors="Кюри", sortBy="relevance",
                     startYear="2001", endYear="2020")
        sent = query(opened(p)[0])
        assert opened(p)[0].startswith("https://scholar.google.com/scholar?")
        assert (sent["as_q"], sent["as_occt"], sent["as_sauthors"], sent["as_ylo"], sent["as_yhi"]) == (
            ODD, "title", "Кюри", "2001", "2020"), sent
        search = action(view, "Search in Browser")
        p.act(session, search, withoutWords="x", error="Enter a word")
        p.act(session, search, allWords="x", startYear="99", error="four digits")
        p.act(session, search, allWords="x", startYear="2020", endYear="2001", error="after the last")
        p.act(session, action(view, "Open Google Scholar"))
        assert opened(p)[1:] == ["https://scholar.google.com/"]
        for number in range(12):
            view = p.act(session, action(view, "Search in Browser"), allWords=f"word {number}", sortBy="date")
        assert query(opened(p)[-1])["scisbd"] == "1"
        session, view = p.open("search-articles")
        again = [a["title"] for a in view["actions"] if a["title"].startswith("Search Again")]
        assert again == [f"Search Again: word {n}" for n in (11, 10, 9, 8, 7)], again
        view = p.act(session, action(view, "Search Again: word 9"))
        assert query(opened(p)[-1])["as_q"] == "word 9"
        assert [a["title"] for a in view["actions"]][2] == "Search Again: word 9"
        p.effects["host.dialog.confirm"] = {"response": 0}
        assert "root" not in p.act(session, action(view, "Clear Recent Searches"))
        p.effects["host.dialog.confirm"] = {"response": 1}
        p.act(session, action(view, "Clear Recent Searches"))
        assert len(p.open("search-articles")[1]["actions"]) == 2


# ------------------------------------------------------------ Semantic Scholar

PAPERS = {"total": 2, "offset": 0, "data": [
    {"paperId": "abc", "url": "https://www.semanticscholar.org/paper/abc", "title": "Attention *is* all", "year": 2017,
     "abstract": "<b>We</b> show 🙂", "authors": [{"name": "А. Автор"}, {"name": "B. Two"}], "venue": "NeurIPS",
     "citationCount": 5, "externalIds": {"DOI": "10.1000/a<b>(1)"}},
    {"paperId": "def", "url": None, "title": None, "year": None, "abstract": None, "authors": [], "venue": None,
     "citationCount": None, "externalIds": None}]}


def scholar(method, host, path, search, headers, body):
    if host == "doi.org":
        assert unquote(path) == "/10.1000/a<b>(1)" and headers["accept"] == "application/x-bibtex", path
        return scholar.bibtex
    assert host == "api.semanticscholar.org" and path == "/graph/v1/paper/search", (host, path)
    q = parse_qs(search)["query"][0]
    return 200, {"total": 0, "offset": 0} if q == "nothing" else PAPERS


def test_semantic_scholar(folder):
    routes = flaky(scholar, 429)
    scholar.bibtex = (404, "")
    with web(routes) as (origin, seen), port("semantic-scholar", folder, origin) as p:
        session, view = p.open("index")
        assert empty(view)["title"] == "Search papers" and not seen
        view = p.search(session, "attention")
        assert "shares one limit" in empty(view)["description"]
        for status, body in ((500, ""), (200, "<html>"), (200, "{}")):
            routes.status, routes.body = status, body
            view = p.act(session, action(view, "Refresh"))
            assert empty(view)["title"] == "Could not search papers", status
        routes.works = True
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Attention *is* all", "Untitled"]
        first, second = items(view)
        assert first["subtitle"] == "2017, 5 citations" and first["accessories"][0]["text"] == "А. Автор et al."
        p.act(session, action(view, "Open Paper in Browser", second))
        p.act(session, action(view, "Open Search in Browser", first))
        assert opened(p)[0] == "https://www.semanticscholar.org/paper/def" and query(opened(p)[1])["q"] == "attention"
        for title in ("Copy Title", "Copy URL", "Copy DOI"):
            p.act(session, action(view, title, first))
        assert copied(p) == ["Attention *is* all", "https://www.semanticscholar.org/paper/abc", "10.1000/a<b>(1)"]
        for answer in ((404, ""), (200, "<html>"), (200, " @article{a, title={Б}}\n")):
            scholar.bibtex = answer
            good = answer[1].startswith(" @")
            p.act(session, action(view, "Copy BibTeX", first), error=None if good else "no BibTeX entry")
        assert copied(p)[-1] == "@article{a, title={Б}}"
        page = p.act(session, action(view, "Show Details", first))
        assert "\\<b\\>We" in page["root"]["props"]["markdown"], page["root"]["props"]
        assert item(page, "Authors", "Detail.Metadata.Label")["text"] == "А. Автор, B. Two"
        p.act(session, action(page, "Open in Connected Papers"))
        assert opened(p)[-1] == "https://www.connectedpapers.com/main/abc"
        view = p.act(session, page["root"]["props"]["backActionId"])
        page = p.act(session, action(view, "Show Details", items(view)[1]))
        assert "Not available" in page["root"]["props"]["markdown"]
        assert empty(p.search(session, "nothing"))["title"] == "No papers found"
        assert len(titles(p.search(session, LONG))) == 2 and len(seen[-1][3]) < 6000
        assert empty(p.search(session, ""))["title"] == "Search papers"


# ------------------------------------------------------------ Search RegExp

# For each pattern a text that must not match. Together with the sample of the extension this
# checks the patterns with a real regular expression engine.
WRONG = {
    "Whole number": "12a", "Whole number with an optional sign": "+-1", "Decimal number": "3.",
    "Number with thousands separators": "12,50", "Hexadecimal number": "0xG1", "Fraction": "3/0",
    "Latin letters only": "naïve", "Letters and digits": "a b", "User name, 3 to 16 characters": "ab",
    "Slug": "-a--b", "Several spaces in a row": "a b c", "Repeated word": "the then",
    "Email address, simple check": "a@b", "Email address, strict check": "a@b..com",
    "Email addresses in a text": "no address @ all", "At least 8 characters with a letter and a digit": "abcdefghi",
    "At least 8 characters in both cases with a digit": "abcdefg1",
    "At least 10 characters in both cases with a digit and a symbol": "Abcdefghi1",
    "Web address": "ftp://example.com", "Web address, https:// optional": "example", "Domain name": "-a.com",
    "YouTube video with its id": "https://youtube.com/", "IPv4 address": "256.1.1.1", "IPv4 network": "10.0.0.0/33",
    "IPv6 address, full form": "1:2:3", "MAC address": "00:1A:2B", "YYYY-MM-DD": "2026-13-01",
    "DD.MM.YYYY": "32.01.2026", "DD/MM/YYYY": "12/24/2026", "MM/DD/YYYY": "24/12/2026",
    "ISO 8601 date and time": "2026-12-24 18:30", "HH:MM, 24 hours": "24:00", "HH:MM:SS, 24 hours": "18:30:60",
    "H:MM AM or PM": "13:00 PM", "HTML tag": "1 < 2 > 0", "HTML comment": "<!- x ->",
    "Color as #RGB or #RRGGBB": "#12345", "Windows path": "/usr/bin", "macOS or Linux path": "usr//bin",
    "File extension": "README", "Image file": "a.txt", "International number (E.164)": "+0123456789",
    "US and Canada": "555-01", "Visa": "5111111111111111", "Mastercard": "4555555555554444",
    "American Express": "368282246310005", "Card expiry date, MM/YY": "13/29", "IBAN": "gb82 west",
}


def python_regex(link):
    given = query(link)
    flags = re.ASCII | (re.IGNORECASE if "i" in given.get("flags", "") else 0)
    return re.compile(given["regex"], flags), given["testString"]


def test_search_regexp(folder):
    with port("search-regexp", folder) as p:
        session, view = p.open("searchRegexp")
        rows = items(view)
        assert len(rows) == len(WRONG) + 2, len(rows)
        for row in rows:
            if row["title"] in ("ZIP codes by country", "Letters of any alphabet"):
                continue  # Python's `re` has no \p.
            p.act(session, action(view, "Try on regex101", row))
            regex, sample = python_regex(opened(p)[-1])
            assert regex.search(sample), row["title"]
            assert not regex.search(WRONG[row["title"]]), row["title"]
        p.act(session, action(view, "Copy RegExp", item(view, "Fraction")))
        p.act(session, action(view, "Copy Pattern Without Slashes", item(view, "Fraction")))
        assert copied(p) == [r"/^\d+\/[1-9]\d*$/", r"^\d+/[1-9]\d*$"], copied(p)
        choose = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = p.act(session, choose, value="email")
        assert len(items(view)) == 3
        assert titles(p.search(session, "STRICT")) == ["Email address, strict check"]
        for text in (ODD, LONG):
            assert empty(p.search(session, text))["title"] == "No pattern found"
        view = p.search(session, "")
        choose = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        assert titles(p.act(session, choose, value="zipcode")) == ["ZIP codes by country"]


def test_search_regexp_countries(folder):
    broken = {"DE"}

    def answer(method, host, path, *_):
        if host == "chromium-i18n.appspot.com":
            return 200, {"id": "data", "countries": "DE~AQ~US~KZ"}
        assert host == "www.gstatic.com", host
        code = path.rsplit("/", 1)[1]
        if code in broken:
            return 500, ""
        zips = {"DE": (r"\d{5}", "26133,53225"), "US": (r"(\d{5})(?:[ \-](\d{4}))?", "95014"), "KZ": (r"\d{6}", "040900")}
        found = zips.get(code)
        return 200, {"key": code, "name": code, **({"zip": found[0], "zipex": found[1]} if found else {})}

    routes = flaky(answer)
    with web(routes) as (origin, seen), port("search-regexp", folder, origin) as p:
        session, view = p.open("searchRegexp")
        view = p.search(session, "zip")
        view = p.act(session, action(view, "Show Countries"))
        assert empty(view)["title"] == "Could not load the ZIP codes"
        routes.status, routes.body = 200, "{}"
        assert "unknown format" in empty(p.act(session, action(view, "Refresh")))["description"]
        routes.works = True
        view = p.search(session, "")
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Kazakhstan", "United States"]
        assert items(view, "List.Section")[0]["title"] == "1 countries could not be loaded"
        broken.clear()
        view = p.act(session, action(view, "Refresh"))
        assert titles(view) == ["Germany", "Kazakhstan", "United States"]
        for row in items(view):
            p.act(session, action(view, "Try on regex101", row))
            regex, sample = python_regex(opened(p)[-1])
            assert regex.search(sample) and not regex.search(sample + "0000000"), row
        view = p.search(session, "kz")
        p.act(session, action(view, "Copy RegExp"))
        assert copied(p) == [r"/^(?:\d{6})$/"]
        view = p.act(session, view["root"]["props"]["backActionId"])
        assert empty(view)
        # The next start uses the saved list, also without a network.
        routes.works, asked = False, len(seen)
        session, view = p.open("searchRegexp")
        view = p.act(session, action(view, "Show Countries"))
        assert len(items(view)) == 3 and len(seen) == asked
        view = p.act(session, action(view, "Refresh"))
        assert len(items(view)) == 3 and len(seen) > asked
        assert "last saved list" in items(view, "List.Section")[0]["title"]


# ------------------------------------------------------------ Get Direct Link

def test_get_direct_link(folder):
    text = {"now": "https://drive.google.com/file/d/1a-B_c/view?usp=sharing"}
    with port("get-direct-link", folder, **{"host.clipboard.read": lambda _: text["now"]}) as p:
        reply = p.open("index")[1]
        assert "Google Drive direct link copied" in notice(reply), reply
        for link, direct in (
                ("https://www.dropbox.com/scl/fi/ab/a.pdf?rlkey=k&dl=0",
                 "https://dl.dropboxusercontent.com/scl/fi/ab/a.pdf?rlkey=k&dl=1"),
                ("https://imgur.com/AbCd123", "https://i.imgur.com/AbCd123.jpeg")):
            text["now"] = link
            p.open("index")
            assert copied(p)[-1] == direct
        assert copied(p)[0] == "https://drive.google.com/uc?id=1a-B_c&export=download"
        text["now"] = "https://i.imgur.com/AbCd123.jpeg"
        assert "direct link already" in notice(p.open("index")[1])
        for other in ("", ODD, LONG, None, "https://example.com/file"):
            text["now"] = other
            p.open("index", error="Copy a share link")
        text["now"] = "https://imgur.com/a/AbCd1"
        p.open("index", error="albums")
        assert len(copied(p)) == 3
        p.effects["host.clipboard.read"] = RuntimeError("busy")
        p.open("index", error="could not read the clipboard")
        p.effects["host.clipboard.read"] = "https://imgur.com/AbCd123"
        p.effects["host.clipboard.write"] = False
        p.open("index", error="could not write")


# ------------------------------------------------------------ GitHub Users

def github(method, host, path, search, headers, body):
    assert host == "api.github.com" and "Authorization" not in headers, host
    if path == "/search/users":
        q = parse_qs(search)["q"][0]
        people = [{"login": "ann", "avatar_url": "https://img.example/a"}, {"login": "bot[bot]", "avatar_url": None}, {}]
        return 200, {"total_count": 2, "items": [] if q == "nobody" else people}
    if path == "/users/ann":
        return 200, {"login": "ann", "name": "Аня <b>", "bio": "I *write* 🙂", "blog": "ann.example", "company": "@x",
                     "location": None, "twitter_username": "ann_x", "followers": 7, "avatar_url": "https://img.example/a"}
    return 404, {"message": "Not Found"}


def test_github_users(folder):
    routes = flaky(github)
    with web(routes) as (origin, seen), port("github-users", folder, origin) as p:
        session, view = p.open("list")
        assert "503" in empty(view, "Grid.EmptyView")["description"]
        for status, body in ((200, "<html>"), (200, "{}"), (422, "{}"), (429, "{}")):
            routes.status, routes.body = status, body
            view = p.act(session, action(view, "Refresh"))
            assert empty(view, "Grid.EmptyView")["title"] == "Could not search users", status
        assert "without a sign-in" in empty(view, "Grid.EmptyView")["description"]
        routes.works = True
        view = p.act(session, action(view, "Refresh"))
        assert titles(view, "Grid.Item") == ["ann", "bot[bot]"]
        assert parse_qs(seen[-1][3])["q"] == ["followers:>0"]
        view = p.search(session, ODD)
        assert parse_qs(seen[-1][3])["q"] == [ODD]
        ann, bot = items(view, "Grid.Item")
        assert (ann["content"], bot["content"]) == ("https://img.example/a", "Person")
        p.act(session, action(view, "Open in GitHub", ann))
        p.act(session, action(view, "Copy Profile URL", ann))
        assert opened(p) == copied(p) == ["https://github.com/ann"]
        routes.works = False
        page = p.act(session, action(view, "Show Profile", ann))
        assert "Could not load this profile" in page["root"]["props"]["markdown"]
        routes.works = True
        page = p.act(session, action(page, "Refresh"))
        text = page["root"]["props"]["markdown"]
        assert "Аня \\<b\\>" in text and "I \\*write\\* 🙂" in text, text
        assert item(page, "Followers", "Detail.Metadata.Label")["text"] == "7"
        p.act(session, action(page, "Open Website"))
        p.act(session, action(page, "Open X (Twitter)"))
        assert opened(p)[1:] == ["https://ann.example/", "https://x.com/ann_x"], opened(p)
        view = p.act(session, page["root"]["props"]["backActionId"])
        assert len(titles(view, "Grid.Item")) == 2
        page = p.act(session, action(view, "Show Profile", items(view, "Grid.Item")[1]))
        assert "no such user" in page["root"]["props"]["markdown"]
        assert empty(p.search(session, "nobody"), "Grid.EmptyView")["title"] == "No users found"
        assert len(titles(p.search(session, LONG), "Grid.Item")) == 2


# ------------------------------------------------------------ Speed Dial

def test_speed_dial(folder):
    with port("speed-dial", folder) as p:
        session, view = p.open("list-rooms")
        assert empty(view)["title"] == "No rooms yet"
        form = p.act(session, action(view, "Add Room"))
        p.act(session, action(form, "Add Room"), url="not a link", name="x", error="web address")
        p.act(session, action(form, "Add Room"), url="zoom.us/j/1", name=" ", error="Enter a name")
        view = p.act(session, action(form, "Add Room"), url="us02web.zoom.us/j/1?pwd=a", name=ODD)
        assert titles(view) == [ODD] and "added" in notice(view)
        assert items(view)[0]["accessories"][0]["text"] == "Zoom"

        # "Add Room" as a command of its own.
        adding, form = p.open("add-room")
        p.act(adding, action(form, "Add Room"), url="https://us02web.zoom.us/j/1?pwd=a", name="Again", error="saved already")
        view = p.act(adding, action(form, "Add Room"), url="https://example.com/room", name="Other")
        assert titles(view) == [ODD, "Other"]

        session, view = p.open("list-rooms", arguments={"room": "other"})
        assert view["root"]["props"]["searchText"] == "other" and len(items(view)) == 2
        other = item(view, "Other")
        p.act(session, action(view, "Open Room", other))
        p.act(session, action(view, "Copy Link", other))
        assert opened(p) == copied(p) == ["https://example.com/room"]
        form = p.act(session, action(view, "Edit Room Name", other))
        assert fields(form)["name"]["defaultValue"] == "Other" and "url" not in fields(form)
        view = p.act(session, form["root"]["props"]["backActionId"])
        form = p.act(session, action(view, "Edit Room Name", item(view, "Other")))
        view = p.act(session, action(form, "Save Name"), name="Новое имя")
        assert titles(view) == [ODD, "Новое имя"]

        p.effects["host.dialog.confirm"] = {"response": 0}
        assert "root" not in p.act(session, action(view, "Remove Room", item(view, ODD)))
        assert len(items(p.open("list-rooms")[1])) == 2
        p.effects["host.dialog.confirm"] = {"response": 1}
        view = p.act(session, action(view, "Remove Room", item(view, ODD)))
        assert titles(view) == ["Новое имя"]
        assert titles(p.open("list-rooms")[1]) == ["Новое имя"]


if __name__ == "__main__":
    run(globals())
