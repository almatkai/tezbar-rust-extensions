"""Protocol tests for the docs-c lane. Run through tools/verify.py."""
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OPEN = {"host.shell.open": True, "host.clipboard.write": True, "host.settings.open": True}
ODD = ["\u043f\u0440\u0438\u0432\u0435\u0442", "\U0001f642", "x" * 5000, "\\ \" ' % _ # &", "zzzzqqq"]


# --- Helpers -----------------------------------------------------------------------------------

def site(pages):
    """Answers host + path from `pages`; anything else is a 404."""
    def answer(_method, host, path, *_):
        reply = pages.get(host + path, (404, "missing"))
        return reply if isinstance(reply, tuple) else (200, reply)
    return answer


def port(slug, data, origin=None, effects=OPEN):
    return Port(BINS, LANE, slug, data, effects, origin)


def row(view, title):
    return next(i for i in items(view) if i["title"] == title)


def rows(view):
    return [(i["title"], i.get("subtitle") or "") for i in items(view)]


def sections(view):
    return titles(view, "List.Section")


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def choices(view):
    return [n["props"]["value"] for n in nodes(menu(view)) if n["type"] == "List.Dropdown.Item"]


def choose(p, session, view, value):
    return p.act(session, menu(view)["props"]["actionId"], value=value)


def back(p, session, view):
    return p.act(session, view["root"]["props"]["backActionId"])


def more(p, session):
    return p.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def text(view):
    return view["root"]["props"]["markdown"]


def facts(root):
    return {n["props"]["title"]: n["props"].get("text") for n in nodes(root) if n["props"].get("title")}


def press(p, session, view, title, item=None):
    return p.act(session, action(view, title, item))


def last(p, method, **params):
    assert p.calls[-1] == (method, params), p.calls


def notice(reply):
    return " ".join(f"{e.get('title')} {e.get('message')}" for e in reply.get("effects") or [])


def failed(view):
    return titles(view, "List.EmptyView") == ["Could not load the list"]


def opens_and_copies(p, session, view, item, url, title="Open in Browser"):
    press(p, session, view, title, item)
    last(p, "host.shell.open", target=url)
    press(p, session, view, "Copy URL", item)
    last(p, "host.clipboard.write", text=url)


def list_fails_then_recovers(slug, data, good, expected, live=False):
    """A dead server and bad data each show a screen with Refresh, which then works.
    Typing must leave a failed server alone, unless each search is a `live` request."""
    now = {"answer": (503, "down")}

    def answer(*call):
        return now["answer"] or site(good)(*call)

    with web(answer) as (origin, seen), port(slug, data, origin) as p:
        session, view = p.open("index")
        assert failed(view) and "HTTP 503" in items(view, "List.EmptyView")[0]["description"], view
        press(p, session, view, "Open Website")
        assert p.calls[-1][1]["target"].startswith("https://"), p.calls
        if not live:
            before = len(seen)
            assert p.search(session, "x")["mode"] == "unchanged"
            assert p.refresh(session)["mode"] == "unchanged"
            assert len(seen) == before, "Typing asked a failed server again"
        for bad in [(401, "no"), (404, "gone"), (429, "slow down"), (200, "{ not data"), (200, "")]:
            now["answer"] = bad
            view = press(p, session, view, "Refresh")
            assert failed(view), (bad, view)
        if not live:
            assert p.search(session, "")["mode"] == "unchanged"
        now["answer"] = None
        view = press(p, session, view, "Refresh")
        assert expected in titles(view), view
        # A later failure keeps the copy and says so.
        now["answer"] = (500, "down")
        view = press(p, session, view, "Refresh")
        assert expected in titles(view) and "older copy" in notice(view), view
        p.dispose(session)
    with web(answer) as (origin, seen), port(slug, data, origin) as p:
        _, view = p.open("index")
        assert expected in titles(view) and not seen, "The saved copy was not used"


def search_fails_then_recovers(slug, command, data, good, expected, bad=(200, "{ not data"), query="word"):
    """A website search that fails says why; typing and Refresh both try again."""
    now = {"answer": (503, "down")}

    def answer(*call):
        return now["answer"] or good(*call)

    with web(answer) as (origin, _), port(slug, data, origin) as p:
        session, _ = p.open(command)
        view = p.search(session, query)
        assert failed(view) and "HTTP 503" in items(view, "List.EmptyView")[0]["description"], view
        for answers in [(401, "no"), (404, "gone"), (429, "slow down"), (500, "down"), bad]:
            now["answer"] = answers
            view = press(p, session, view, "Refresh")
            assert failed(view), (answers, view)
        press(p, session, view, "Open Website")
        assert p.calls[-1][1]["target"].startswith("https://"), p.calls
        now["answer"] = None
        view = press(p, session, view, "Refresh")
        assert expected in titles(view), view
        now["answer"] = (500, "down")
        assert failed(p.search(session, query + "s"))
        now["answer"] = None
        assert expected in titles(p.search(session, query)), "Typing did not try again"


def odd_searches(p, session):
    """Words of any kind reach the website and never break the screen."""
    for odd in ODD:
        assert p.search(session, odd)["mode"] == "view", odd


def odd_list_searches(p, session, expected):
    odd_searches(p, session)
    view = p.search(session, "zzzzqqq")
    assert titles(view, "List.EmptyView") == ["No matches"], view
    view = p.search(session, "   ")
    assert expected in titles(view), view
    return view


# --- Algolia -----------------------------------------------------------------------------------

def hit(url, *levels, **more):
    names = {f"lvl{n}": level for n, level in enumerate(levels)}
    return {"url": url, "hierarchy": {**{f"lvl{n}": None for n in range(7)}, **names}, **more}


def algolia(app, find, others=None):
    """Answers each query of a request with find(query)."""
    def answer(method, host, path, query, headers, body):
        if host != f"{app.lower()}-dsn.algolia.net":
            return site(others or {})(method, host, path)
        sent = {k.lower(): v for k, v in headers.items()}
        assert method == "POST" and path == "/1/indexes/*/queries" and sent["x-algolia-application-id"] == app, sent
        return 200, {"results": [{"hits": find(q)} for q in json.loads(body)["requests"]]}
    return answer


def asked(seen):
    """The queries of the last request to the search service."""
    return json.loads(next(call[5] for call in reversed(seen) if call[0] == "POST"))["requests"]


# --- TypeScript --------------------------------------------------------------------------------

TS = "https://www.typescriptlang.org/docs/handbook/"


def ts_hits(query):
    if query["query"] == "zzzzqqq":
        return []
    return [
        hit(TS + "2/generics.html#x", "Handbook", "Generics", "Generic &lt;T&gt; \U0001f642"),
        hit(TS + "2/generics#x", "Handbook", "Generics"),
        hit("javascript:alert(1)", "Bad"),
        hit(TS + "enums.html", "Reference", "Enums"),
    ]


def test_typescript_searches_and_opens(data):
    with web(algolia("BGCDYOIYZ5", ts_hits)) as (origin, seen), port("typescript-documentation-search", data, origin) as p:
        session, view = p.open("index")
        assert rows(view) == [("Generic <T> \U0001f642", "Handbook \u203a Generics"), ("Enums", "Reference")], rows(view)
        opens_and_copies(p, session, view, row(view, "Enums"), TS + "enums.html")
        odd_searches(p, session)
        assert asked(seen)[0]["query"] == "zzzzqqq"
        assert titles(p.search(session, "zzzzqqq"), "List.EmptyView") == ["No matches"]


def test_typescript_recovers(data):
    search_fails_then_recovers("typescript-documentation-search", "index", data, algolia("BGCDYOIYZ5", ts_hits), "Enums")


# --- PHP ---------------------------------------------------------------------------------------

PHP = "https://www.php.net"


def php(_method, host, path, query, *_):
    assert (host, path) == ("www.php.net", "/manual-lookup.php"), (host, path)
    pattern = parse_qs(query)["pattern"][0]
    if pattern == "array_map":
        return 302, "", {"Location": "/manual/en/function.array-map.php"}
    if pattern == "elsewhere":
        return 302, "", {"Location": "https://evil.example/x"}
    found = "" if pattern == "zzzzqqq" else '<li><a href="/manual/en/function.array-walk.php"><b>array</b>_walk</a></li>'
    return 200, f'<a href="/x">x</a><ul id="quickref_functions">{found}</ul>'


def test_php_docs_search_and_recent_pages(data):
    with web(php) as (origin, seen), port("php-docs", data, origin) as p:
        session, view = p.open("php")
        assert titles(view, "List.EmptyView") == ["Type to search php.net"] and not seen, view
        view = p.search(session, "array_map")
        assert rows(view)[0] == ("array_map", "Function") and sections(view) == ["Exact match", "Website"], view
        opens_and_copies(p, session, view, row(view, "array_map"), PHP + "/manual/en/function.array-map.php")
        view = p.search(session, "array_wa")
        assert rows(view)[0] == ("array_walk", "Function") and sections(view)[0] == "Closest matches", view
        press(p, session, view, "Open in Browser", row(view, "array_walk"))
        view = p.search(session, "a b&\u044f")
        assert parse_qs(seen[-1][3])["pattern"] == ["a b&\u044f"], seen[-1]
        press(p, session, view, "Open in Browser", items(view)[-1])
        last(p, "host.shell.open", target=PHP + "/search.php?pattern=a%20b%26%D1%8F")
        odd_searches(p, session)
        assert len(titles(p.search(session, "zzzzqqq"))) == 1
        assert failed(p.search(session, "elsewhere"))
        view = p.search(session, "")
        assert titles(view) == ["array_walk", "array_map"] and sections(view) == ["Recently opened"], view
        p.dispose(session)
        session, view = p.open("php")
        view = press(p, session, view, "Remove from Recent", row(view, "array_walk"))
        assert titles(view) == ["array_map"], view


def test_php_docs_recover(data):
    search_fails_then_recovers("php-docs", "php", data, php, "array_walk", bad=(200, "<html>"))


# --- Apple -------------------------------------------------------------------------------------

APPLE = "https://developer.apple.com"


def apple(method, host, path, query, headers, body):
    assert (method, host, path) == ("POST", "devintserv.msc.sbz.apple.com", "/api/v1/query"), (host, path)
    asked_for = json.loads(body)
    assert parse_qs(query)["q"] == [asked_for["text"]] and "search" in asked_for["includedResponses"], (query, body)
    if asked_for["text"] == "zzzzqqq":
        found = []
    else:
        found = [
            {"value": {"metadata": {"metadataKind": "documentation", "title": "View [new]", "permalink": "/documentation/view",
                                    "kind": "symbol", "availability": "iOS 13.0+ | macOS 10.15+"}}},
            {"metadata": {"metadataKind": "documentation", "title": "Sketch", "permalink": APPLE + "/documentation/sketch",
                          "kind": "sampleCode"}},
            {"metadata": {"metadataKind": "developer", "titles": ["Meet \U0001f642"], "itemTypes": ["Session"],
                          "permalinks": [APPLE + "/videos/play/1"], "projectNames": ["WWDC25"]}},
            {"metadata": {"metadataKind": "webPage", "title": "Design", "sourceURL": APPLE + "/design/"}},
        ]
    whole = json.dumps({"results": found}, ensure_ascii=False)
    half = len(whole) // 2
    lines = [
        {"kind": "status"},
        {"kind": "quickSearch", "response": {"results": []}},
        {"kind": "search", "diff": {"removeLast": 0, "append": whole[:half] + "\u044f!"}},
        {"kind": "search", "diff": {"removeLast": 2, "append": whole[half:]}},
    ]
    return 200, "\n".join(json.dumps(line, ensure_ascii=False) for line in lines)


def test_apple_docs_search_filter_and_recent_pages(data):
    with web(apple) as (origin, seen), port("apple-developer-docs", data, origin) as p:
        session, view = p.open("index")
        assert json.loads(seen[0][5])["text"] == "SwiftUI", seen
        assert rows(view) == [("View [new]", "iOS, macOS"), ("Sketch", ""), ("Meet \U0001f642", "WWDC25"), ("Design", "")], view
        view = choose(p, session, view, "video")
        assert titles(view) == ["Meet \U0001f642"] and menu(view)["props"]["value"] == "video", view
        assert choices(view) == ["all", "general", "documentation", "sample_code", "video"], view
        view = choose(p, session, view, "all")
        assert len(titles(view)) == 4 and sections(view) == ["Results"], view
        item = row(view, "View [new]")
        opens_and_copies(p, session, view, item, APPLE + "/documentation/view")
        press(p, session, view, "Copy URL in Markdown", item)
        last(p, "host.clipboard.write", text=f"[View \\[new\\]]({APPLE}/documentation/view)")
        view = p.search(session, "view")
        assert sections(view) == ["Recently opened", "Results"] and titles(view).count("View [new]") == 2, view
        view = press(p, session, view, "Remove from Recent")
        assert sections(view) == ["Results"], view
        odd_searches(p, session)
        assert titles(p.search(session, "zzzzqqq"), "List.EmptyView") == ["No matches"]


def test_apple_docs_recover(data):
    search_fails_then_recovers("apple-developer-docs", "index", data, apple, "Sketch")


# --- Swift Evolution ---------------------------------------------------------------------------

def proposal(number, title, state, **more):
    return {"id": f"SE-{number}", "title": title, "link": f"{number}-x.md", "summary": f"About *{title}*.",
            "status": {"state": state, **more}, "authors": [{"name": "Ann \u042f", "link": "https://github.com/ann"}],
            "reviewManagers": [], "implementation": []}


def swift():
    now = datetime.now(timezone.utc)
    dates = {"start": (now - timedelta(days=2)).isoformat(), "end": (now + timedelta(days=9)).isoformat()}
    done = proposal("0001", "Keywords as labels", "implemented", version="2.2")
    done["implementation"] = [{"account": "swiftlang", "repository": "swift", "type": "pull", "id": "71"}]
    broken = [{"id": "SE-9"}, None, {"id": "SE-8", "link": "../../secret.md"}]
    return {
        "download.swift.org/swift-evolution/v1/evolution.json":
            {"proposals": [done, proposal("0002", "Fast \U0001f642", "rejected"), *broken,
                           proposal("0003", "Borrowing", "activeReview", **dates)]},
        "raw.githubusercontent.com/swiftlang/swift-evolution/main/proposals/0001-x.md":
            "# Keywords\n\nSee [the other](0002-x.md) and [bad](javascript:x).",
    }


def test_swift_evolution_lists_filters_and_reads(data):
    pages = swift()
    page = "https://github.com/swiftlang/swift-evolution/blob/main/proposals/"
    with web(site(pages)) as (origin, seen), port("swift-evolution", data, origin) as p:
        session, view = p.open("index")
        assert titles(view) == ["\U0001f195 Borrowing", "Fast \U0001f642", "Keywords as labels"], titles(view)
        assert view["root"]["props"]["isShowingDetail"], view
        details = [n for n in nodes(view["root"]) if n["type"] == "List.Item.Detail"]
        known = facts(details[2]["metadata"])
        assert known["Implemented in"] == "Swift 2.2" and known["ID"] == "SE-0001", known
        assert known["Author"] == "Ann \u042f" and known["Implementation"] == "swift#71", known
        assert "Review" in facts(details[0]["metadata"]) and details[2]["props"]["markdown"].startswith("About \\*"), details
        view = press(p, session, view, "Toggle Details")
        assert rows(view)[2] == ("SE-0001", "Keywords as labels") and not view["root"]["props"]["isShowingDetail"], view
        assert [a["tag"] for a in items(view)[2]["accessories"]] == ["Implemented", "2.2"], view
        view = press(p, session, view, "Toggle Details")
        opens_and_copies(p, session, view, row(view, "Keywords as labels"), page + "0001-x.md")
        assert titles(p.search(session, "se-0002")) == ["Fast \U0001f642"]
        view = odd_list_searches(p, session, "Keywords as labels")
        view = choose(p, session, view, "implemented")
        assert titles(view) == ["Keywords as labels"], view
        view = choose(p, session, view, "withdrawn")
        assert titles(view, "List.EmptyView") == ["No proposals with this status"], view
        view = choose(p, session, view, "implemented")
        view = press(p, session, view, "Read Proposal")
        assert page + "0002-x.md" in text(view) and "javascript:" not in text(view), view
        opens_and_copies(p, session, view, None, page + "0001-x.md")
        view = back(p, session, view)
        assert titles(view) == ["Keywords as labels"], view
        reader = next(name for name in pages if name.startswith("raw."))
        proposal_text = pages.pop(reader)
        view = press(p, session, view, "Read Proposal")
        assert "# Keywords" in text(view), "A page read a moment ago was not reused"
        view = press(p, session, view, "Refresh")
        assert "Could not load the proposal" in text(view) and "could not find" in text(view), view
        pages[reader] = proposal_text
        assert "# Keywords" in text(press(p, session, view, "Refresh"))
        assert len([call for call in seen if call[1] == "download.swift.org"]) == 1, seen


def test_swift_evolution_recovers(data):
    list_fails_then_recovers("swift-evolution", data, swift(), "Keywords as labels")


# --- MUI ---------------------------------------------------------------------------------------

def mui_hits(query):
    if query["query"] == "zzzzqqq":
        return []
    if query["filters"] == "productId:material-ui":
        pages = [hit(f"https://mui.com/material-ui/r{n}/", "Components", f"Row {n}") for n in range(12)]
        return [hit("https://mui.com/material-ui/react-text-field/#s", "Components", "Text Field", "Sizes"), *pages]
    if query["filters"] == "productId:joy-ui":
        return [hit("https://mui.com/joy-ui/api/button/", "Component API", "Button API"),
                hit("https://mui.com/joy-ui/api/button/#p", "Component API", "Button API", "Props")]
    if query["filters"] == "productCategoryId:x":
        return [hit("https://mui.com/x/react-charts/", "", "Charts")]
    return []


def mui(joy_source=200):
    folder = "/mui/material-ui/tree/v7.x/packages/mui-joy/src/Button"
    pages = {"github.com" + folder: (joy_source, ""),
             "github.com/mui/material-ui/tree/master/packages/mui-material/src/TextField": ""}
    return algolia("TZGZ85B9TB", mui_hits, pages)


def test_mui_searches_every_library(data):
    source = "https://github.com/mui/material-ui/tree/"
    with web(mui(404)) as (origin, seen), port("mui-documentation", data, origin) as p:
        session, view = p.open("index")
        assert titles(view, "List.EmptyView") == ["Type to search"] and not seen, view
        view = p.search(session, "button")
        assert sections(view) == ["Components", "Component API", "MUI X"], view
        assert titles(view) == ["Text Field", "Row 0", "Row 1", "Row 2", "Row 3", "Button API", "Charts"], view
        assert [q["indexName"] for q in asked(seen)] == [
            "material-ui-v9", "material-ui-v8", "material-ui-v6", "material-ui-v9", "material-ui-v9"], asked(seen)
        item = row(view, "Text Field")
        assert item["subtitle"] == "\u203a Sizes", item
        opens_and_copies(p, session, view, item, "https://mui.com/material-ui/react-text-field/#s")
        press(p, session, view, "View Source Code", item)
        last(p, "host.shell.open", target=source + "master/packages/mui-material/src/TextField")
        # This folder does not exist, so the package opens instead.
        press(p, session, view, "View Source Code", row(view, "Button API"))
        last(p, "host.shell.open", target=source + "v7.x/packages/mui-joy/src")
        press(p, session, view, "Open Settings")
        last(p, "host.settings.open", section="settings-extensions")
        view = choose(p, session, view, "joy-ui")
        assert titles(view) == ["Button API"] and len(asked(seen)) == 1, view
        odd_searches(p, session)
        p.dispose(session)
        _, view = p.open("index")
        assert menu(view)["props"]["value"] == "joy-ui", "The library was not remembered"


def test_mui_follows_the_settings(data):
    off = {name: False for name in ["material-ui", "joy-ui", "base", "mui-x", "system"]}
    with web(mui()) as (origin, seen), port("mui-documentation", data, origin) as p:
        session, _ = p.open("index", preferences={**off, "material-ui": True, "limit": "all"})
        view = p.search(session, "row")
        assert len(titles(view)) == 13 and [q["filters"] for q in asked(seen)] == ["productId:material-ui"], view
        session, _ = p.open("index", preferences=off)
        view = p.search(session, "row")
        assert "switched off" in titles(view, "List.EmptyView")[0] and view["root"]["props"]["searchText"] == "row", view
        assert len(titles(choose(p, session, view, "all"))) == 7


def test_mui_recovers(data):
    search_fails_then_recovers("mui-documentation", "index", data, mui(), "Text Field")


# --- Vue ---------------------------------------------------------------------------------------

VUE = {
    "vuejs.org/guide/introduction.html":
        '<nav id="VPSidebarNav"><h2>Start</h2><a href="/guide/introduction">Introduction</a><a href="/guide/quick">Quick \u042f</a></nav>',
    "v2.vuejs.org/v2/guide/installation.html":
        '<ul class="menu-root"><h3>Old</h3><li><a href="/v2/guide/">Introduction 2</a></li></ul>',
}


def vue_hits(query):
    if query["query"] == "zzzzqqq":
        return []
    version = query["facetFilters"][0]
    return [
        hit(f"https://vuejs.org/{version[-2:]}#ref", "API", "Reactivity", "ref()", content="Makes a <b>value</b>"),
        hit("https://vuejs.org/guide/x", "Guide", "Basics"),
        hit("https://vuejs.org/api/y", "API", "Hooks", "mounted"),
    ]


def vue(*call):
    return algolia("ML0LEBN7FQ", vue_hits, VUE)(*call)


def test_vue_guide_and_search_for_both_versions(data):
    with web(vue) as (origin, seen), port("vuejs-documentation", data, origin) as p:
        session, view = p.open("index")
        assert titles(view) == ["Introduction", "Quick \u042f"] and sections(view) == ["Start"], view
        opens_and_copies(p, session, view, row(view, "Introduction"), "https://vuejs.org/guide/introduction")
        view = p.search(session, "ref")
        assert titles(view) == ["ref()", "mounted", "Basics"] and sections(view) == ["API", "Guide"], view
        assert rows(view)[1] == ("mounted", "Hooks") and asked(seen)[0]["facetFilters"] == ["version:v3"], view
        view = choose(p, session, view, "v2")
        assert asked(seen)[0]["facetFilters"] == ["version:v2"], asked(seen)
        opens_and_copies(p, session, view, row(view, "ref()"), "https://vuejs.org/v2#ref")
        odd_searches(p, session)
        assert titles(p.search(session, "")) == ["Introduction 2"]
        p.dispose(session)
        _, view = p.open("index")
        assert titles(view) == ["Introduction 2"] and menu(view)["props"]["value"] == "v2", view


def test_vue_recovers(data):
    search_fails_then_recovers("vuejs-documentation", "index", data, vue, "mounted")


def test_vue_guide_keeps_a_copy(data):
    pages = dict(VUE)
    with web(site(pages)) as (origin, _), port("vuejs-documentation", data, origin) as p:
        session, view = p.open("index")
        pages["vuejs.org/guide/introduction.html"] = "<p>new design</p>"
        view = press(p, session, view, "Refresh")
        assert "Introduction" in titles(view) and "could not be read" in notice(view), view


# --- GitHub CLI --------------------------------------------------------------------------------

MANUAL = "https://cli.github.com/manual/"
GH = {"cli.github.com/manual/":
      '<a href="/x">x</a><nav class="docs-nav"><a href="/manual/">Getting started</a><a href="/manual/gh_alias">alias</a>'
      '<a href="/manual/gh_alias_set">set</a><a href="/manual/gh_pr_create">create</a></nav>'}


def test_gh_manual_lists_commands(data):
    with web(site(GH)) as (origin, seen), port("github-cli-manual", data, origin) as p:
        session, view = p.open("index")
        assert titles(view) == ["Getting started", "gh alias", "gh alias set", "gh pr create"], view
        assert sections(view) == ["Getting Started", "alias", "pr"], view
        assert titles(p.search(session, "pr cre")) == ["gh pr create"]
        view = odd_list_searches(p, session, "gh alias set")
        item = row(view, "gh alias set")
        opens_and_copies(p, session, view, item, MANUAL + "gh_alias_set")
        press(p, session, view, "Copy Command", item)
        last(p, "host.clipboard.write", text="gh alias set")
        assert len(seen) == 1, seen


def test_gh_manual_recovers(data):
    list_fails_then_recovers("github-cli-manual", data, GH, "gh alias set")


# --- Astro -------------------------------------------------------------------------------------

ASTRO = "https://docs.astro.build/"


def astro_menu(language):
    return ('<nav id="starlight__sidebar"><a class="tab-link" href="#t">Tabs</a><details><summary>Tutorial</summary>'
            f'<a href="/{language}/tutorial/0/">Build a blog</a></details><details><summary>Guides</summary>'
            f'<a href="/{language}/guides/images/">Images</a><a href="/{language}/guides/routing/">Routing \U0001f642</a></details></nav>')


ASTRO_PAGES = {f"docs.astro.build/{code}/getting-started/": astro_menu(code) for code in ["en", "pl"]}


def astro_hits(query):
    if query["query"] == "zzzzqqq":
        return []
    return [hit(ASTRO + "en/guides/images/", "Guides", "Images"), hit(ASTRO + "en/x/#y", "Guides", "Assets", "Remote images")]


def astro(*call):
    return algolia("7AFBU8EPJU", astro_hits, ASTRO_PAGES)(*call)


def test_astro_pages_and_text(data):
    with web(astro) as (origin, seen), port("search-astro-docs", data, origin) as p:
        session, view = p.open("index")
        assert titles(view) == ["Images", "Routing \U0001f642", "Build a blog"] and sections(view) == ["Guides", "Tutorial"], view
        view = p.search(session, "imag")
        assert sections(view) == ["Pages", "In the text"] and titles(view) == ["Images", "Images", "Remote images"], view
        assert asked(seen)[0]["facetFilters"] == ["lang:en"], asked(seen)
        opens_and_copies(p, session, view, row(view, "Remote images"), ASTRO + "en/x/#y")
        press(p, session, view, "Open the Astro Documentation")
        last(p, "host.shell.open", target=ASTRO + "en/getting-started/")
        press(p, session, view, "Open Settings")
        last(p, "host.settings.open", section="settings-extensions")
        odd_searches(p, session)
        assert titles(p.search(session, "zzzzqqq"), "List.EmptyView") == ["No matches"]
        # The setting names Polish "po", the website "pl".
        _, view = p.open("index", preferences={"language": "po"})
        assert items(view)[0]["id"].endswith(ASTRO + "pl/guides/images/"), view


def test_astro_recovers(data):
    list_fails_then_recovers("search-astro-docs", data, ASTRO_PAGES, "Images", live=True)


def test_astro_search_works_with_one_source(data):
    down = {"docs.astro.build": False, "7afbu8epju-dsn.algolia.net": True}

    def answer(*call):
        return (503, "down") if down[call[1]] else astro(*call)

    with web(answer) as (origin, _), port("search-astro-docs", data, origin) as p:
        session, _ = p.open("index")
        view = p.search(session, "imag")
        assert sections(view) == ["Pages"] and "Some results are missing" in notice(view), view
        assert failed(p.search(session, "zzzzqqq"))
        down["7afbu8epju-dsn.algolia.net"] = False
        view = p.search(session, "imag")
        assert sections(view) == ["Pages", "In the text"] and not notice(view), view
        down["docs.astro.build"] = True
        _, view = p.open("index", preferences={"language": "po"})
        assert failed(view), view


# --- Kubernetes --------------------------------------------------------------------------------

K8S = "https://kubernetes.io/"


def k8s_menu(prefix, *more):
    pages = [("docs/", "Documentation"), ("docs/concepts/", "Concepts"), ("docs/tasks/", "Tasks"),
             ("docs/concepts/workloads/", "Workloads"), ("docs/concepts/workloads/pods/", "Pods \u8212"), *more]
    links = [f'<a class="align-left td-sidebar-link" href="/{prefix}{path}"><span>{title}</span></a>' for path, title in pages]
    return '<a href="/blog/">Blog</a>' + "".join(links)


K8S_PAGES = {"kubernetes.io/docs/home/": k8s_menu(""), "kubernetes.io/zh-cn/docs/home/": k8s_menu("zh-cn/", ("docs/x/", "\u6982\u5ff5"))}


def test_kubernetes_pages(data):
    with web(site(K8S_PAGES)) as (origin, seen), port("kubernetes-docs", data, origin) as p:
        session, view = p.open("index")
        assert rows(view) == [("Concepts", ""), ("Workloads", ""), ("Pods \u8212", "Workloads"), ("Tasks", "")], rows(view)
        assert sections(view) == ["Concepts", "Tasks"], view
        view = odd_list_searches(p, session, "Tasks")
        press(p, session, view, "Open Website")
        last(p, "host.shell.open", target=K8S + "docs/home/")
        view = p.search(session, "pods")
        assert titles(view) == ["Pods \u8212"], view
        opens_and_copies(p, session, view, items(view)[0], K8S + "docs/concepts/workloads/pods/")
        view = p.search(session, "no such&page")
        press(p, session, view, "Search the Website")
        last(p, "host.shell.open", target=K8S + "search/?q=no%20such%26page")
        _, view = p.open("index", preferences={"language": "zh"})
        assert "\u6982\u5ff5" in titles(view) and items(view)[0]["id"] == K8S + "zh-cn/docs/concepts/", view
        assert len(seen) == 2, seen


def test_kubernetes_shows_long_lists_in_parts(data):
    many = [(f"docs/concepts/p{n}/", f"Page {n}") for n in range(230)]
    with web(site({"kubernetes.io/docs/home/": k8s_menu("", *many)})) as (origin, _), port("kubernetes-docs", data, origin) as p:
        session, view = p.open("index")
        assert len(titles(view)) == 100 and view["root"]["props"]["__hasMore"], len(titles(view))
        more(p, session)
        view = more(p, session)
        assert len(titles(view)) == 234 and not view["root"]["props"]["__hasMore"], len(titles(view))


def test_kubernetes_recovers(data):
    list_fails_then_recovers("kubernetes-docs", data, K8S_PAGES, "Workloads")


# --- .NET --------------------------------------------------------------------------------------

LEARN = "https://learn.microsoft.com/en-us/dotnet/api/"


def dotnet(_method, host, path, query, *_):
    assert (host, path) == ("learn.microsoft.com", "/api/apibrowser/dotnet/search"), (host, path)
    asked_for = parse_qs(query)
    skip = int(asked_for.get("$skip", ["0"])[0])
    if asked_for["search"] == ["zzzzqqq"]:
        return 200, {"results": []}
    size = 25 if skip < 50 else 3
    found = [{"displayName": f"List<T> {n}", "url": f"/dotnet/api/list.{n}", "itemType": "Class",
              "description": None if n else "A list \U0001f642"} for n in range(skip, skip + size)]
    return 200, {"results": found, **({"@nextLink": "next"} if size == 25 else {})}


def test_dotnet_search_versions_and_pages(data):
    with web(dotnet) as (origin, seen), port("dotnet-docs-search", data, origin) as p:
        session, view = p.open("index")
        assert titles(view, "List.EmptyView") == ["Type to search the .NET APIs"] and not seen, view
        assert len(choices(view)) == 45 and "netframework-4.8.1" in choices(view), choices(view)
        view = p.search(session, "list")
        assert rows(view)[0] == ("List<T> 0", "A list \U0001f642") and len(titles(view)) == 25, view
        assert "$filter" not in parse_qs(seen[-1][3]) and view["root"]["props"]["__hasMore"], seen[-1]
        opens_and_copies(p, session, view, items(view)[0], LEARN + "list.0")
        assert len(titles(more(p, session))) == 50
        view = more(p, session)
        assert len(titles(view)) == 53 and not view["root"]["props"]["__hasMore"], view
        assert more(p, session)["mode"] == "unchanged"
        view = choose(p, session, view, "net-8.0")
        assert parse_qs(seen[-1][3])["$filter"] == ["monikers/any(t: t eq 'net-8.0')"], seen[-1]
        opens_and_copies(p, session, view, items(view)[0], LEARN + "list.0?view=net-8.0")
        odd_searches(p, session)
        assert parse_qs(seen[-2][3])["search"] == [ODD[3]], seen[-2]
        assert titles(p.search(session, "zzzzqqq"), "List.EmptyView") == ["No matches"]
        p.dispose(session)
        _, view = p.open("index")
        assert menu(view)["props"]["value"] == "net-8.0", "The version was not remembered"


def test_dotnet_keeps_rows_when_more_fails(data):
    down = []

    def answer(*call):
        return (503, "down") if down else dotnet(*call)

    with web(answer) as (origin, _), port("dotnet-docs-search", data, origin) as p:
        session, _ = p.open("index")
        p.search(session, "list")
        down.append(1)
        assert "HTTP 503" in notice(more(p, session))
        down.clear()
        assert len(titles(more(p, session))) == 50


def test_dotnet_recovers(data):
    search_fails_then_recovers("dotnet-docs-search", "index", data, dotnet, "List<T> 0")


# --- WCAG --------------------------------------------------------------------------------------

def criterion(name, number, title, level, versions=("2.0", "2.1", "2.2")):
    return {"id": name, "num": number, "handle": title, "title": f"All about {title}.", "level": level, "versions": versions,
            "content": f"<p>Text of <a href=\"#dfn-x\">{title}</a> &amp; more</p><script>x()</script>"}


WCAG = {"www.w3.org/WAI/WCAG22/wcag.json": {"principles": [
    {"num": "1", "handle": "Perceivable", "guidelines": [
        {"num": "1.1", "handle": "Text Alternatives", "successcriteria": [criterion("non-text-content", "1.1.1", "Non-text Content", "A")]},
        {"num": "1.4", "handle": "Distinguishable", "successcriteria": [criterion("contrast", "1.4.3", "Contrast \u042f", "AA")]}]},
    {"num": "4", "handle": "Robust", "guidelines": [
        {"num": "4.1", "handle": "Compatible", "successcriteria": [criterion("parsing", "4.1.1", "Parsing", "A", ["2.0"])]}]}]}}


def test_wcag_criteria(data):
    with web(site(WCAG)) as (origin, seen), port("wcag", data, origin) as p:
        session, view = p.open("index")
        assert titles(view) == ["1.1.1 Non-text Content", "1.4.3 Contrast \u042f"], view
        assert sections(view) == ["1.1 Text Alternatives", "1.4 Distinguishable"], view
        view = choose(p, session, view, "AA")
        assert titles(view) == ["1.4.3 Contrast \u042f"], view
        view = choose(p, session, view, "")
        assert titles(p.search(session, "1.4.3")) == ["1.4.3 Contrast \u042f"]
        view = odd_list_searches(p, session, "1.1.1 Non-text Content")
        item = row(view, "1.1.1 Non-text Content")
        opens_and_copies(p, session, view, item, "https://www.w3.org/TR/WCAG22/#non-text-content", "Open Guideline in Browser")
        press(p, session, view, "Open Explanation", item)
        last(p, "host.shell.open", target="https://www.w3.org/WAI/WCAG22/Understanding/non-text-content.html")
        view = press(p, session, view, "Read Criterion", item)
        assert "https://www.w3.org/TR/WCAG22/#dfn-x" in text(view) and "& more" in text(view), view
        assert "x()" not in text(view) and facts(view["root"]["metadata"])["Level"] == "A", view
        press(p, session, view, "Open Guideline in Browser")
        assert len(titles(back(p, session, view))) == 2 and len(seen) == 1, seen


def test_wcag_recovers(data):
    list_fails_then_recovers("wcag", data, WCAG, "1.1.1 Non-text Content")


# --- WordPress ---------------------------------------------------------------------------------

WP = "https://developer.wordpress.org/"
WP_FEED = f"""<rss version="2.0"><channel><title>Search</title>
<item><title>Hooks &#8211; Plugins \U0001f642</title><description><![CDATA[All <b>about</b> hooks]]></description><link>{WP}plugins/hooks/</link></item>
<item><title>do_action()</title><description><![CDATA[Runs hooks.]]></description><link>{WP}reference/functions/do_action/</link></item>
</channel></rss>"""


def wordpress(names_work=True):
    def answer(_method, host, path, query, *_):
        assert host == "developer.wordpress.org", host
        asked_for = parse_qs(query)
        if path == "/":
            assert asked_for["feed"] == ["rss"], query
            return 200, "<rss></rss>" if asked_for["s"] == ["zzzzqqq"] else WP_FEED
        if not names_work or path != "/wp-json/wp/v2/search":
            return 500, "down"
        if asked_for["search"] == ["zzzzqqq"]:
            return 200, []
        return 200, [{"title": "do_action()", "url": WP + "reference/functions/do_action/"},
                     {"title": "add_action()", "url": WP + "reference/functions/add_action/"}]
    return answer


def test_wordpress_search(data):
    with web(wordpress()) as (origin, seen), port("wordpress-docs", data, origin) as p:
        session, view = p.open("index")
        assert titles(view)[0] == "Code Reference" and len(titles(view)) == 7 and not seen, view
        view = p.search(session, "add_action")
        assert rows(view) == [("add_action()", ""), ("Hooks \u2013 Plugins \U0001f642", "All about hooks"), ("do_action()", "Runs hooks.")], rows(view)
        opens_and_copies(p, session, view, items(view)[0], WP + "reference/functions/add_action/")
        odd_searches(p, session)
        assert titles(p.search(session, "zzzzqqq"), "List.EmptyView") == ["No matches"]


def test_wordpress_summary(data):
    said = {"answer": RuntimeError("no provider")}
    questions = []

    def ask(params):
        questions.append(params)
        return said["answer"]

    with web(wordpress(False)) as (origin, _), port("wordpress-docs", data, origin, {**OPEN, "host.ai.ask": ask}) as p:
        session, _ = p.open("index")
        view = p.search(session, "do_action")
        assert titles(view)[0] == "do_action()", "Names are optional"
        view = press(p, session, view, "View AI Summary", items(view)[0])
        assert "did not answer" in text(view) and "no provider" not in text(view), view
        press(p, session, view, "Open Settings")
        last(p, "host.settings.open", section="settings-extensions")
        said["answer"] = "Runs hooks. ![x](https://evil.example/x.png)\n\n```php\ndo_action( 'init' );\n```"
        view = press(p, session, view, "Try Again")
        assert "Runs hooks." in text(view) and "![" not in text(view), view
        assert "do_action()" in questions[-1]["prompt"] and WP in questions[-1]["prompt"], questions
        press(p, session, view, "Copy Snippet")
        last(p, "host.clipboard.write", text="do_action( 'init' );")
        press(p, session, view, "Copy Summary")
        assert p.calls[-1][1]["text"].startswith("Runs hooks."), p.calls
        assert p.refresh(session)["mode"] == "unchanged" and len(questions) == 2, questions
        press(p, session, view, "Ask Again")
        assert len(questions) == 3, questions
        view = back(p, session, p.act(session, action(press(p, session, view, "Ask Again"), "Ask Again")))
        assert titles(view)[0] == "do_action()", view


def test_wordpress_recovers(data):
    search_fails_then_recovers("wordpress-docs", "index", data, wordpress(), "do_action()", bad=(200, "<html>"))


# --- discord.js --------------------------------------------------------------------------------

DOCS = "https://discord.js.org/docs/packages/"


def tokens(*words):
    return [{"k": "Content", "t": word} for word in words]


def djs(*more):
    members = [
        {"k": "Constructor", "ex": tokens("constructor();")},
        {"k": "Method", "n": "login", "d": "/**\n * Signs in, see {@link Client | the \u042f client}.\n * @param token - The *token*\n"
         " * @returns The token\n * @example\n * ```js\n * client.login('x');\n * ```\n */",
         "ex": tokens("public login(token: ", "string", "): ", "Promise<string>", ";"),
         "ps": [{"pn": "token", "ptr": {"st": 1, "en": 2}, "op": True}], "rtr": {"st": 3, "en": 4}},
        {"k": "Property", "n": "user", "d": "/** The user \U0001f642 */", "ex": tokens("user: ", "User"), "prtr": {"st": 1, "en": 2}},
        {"k": "Event", "n": "ready", "ex": tokens("public on(eventName: 'ready')")},
        {"k": "Method", "n": "_secret"}, {"k": "Method", "n": "hidden", "pr": True},
    ]
    entries = [{"k": "Function", "n": "bold", "d": "/** Makes text bold. */", "ex": tokens("export declare function bold()")},
               {"k": "Class", "n": "Client", "d": "/** The main hub. */", "ex": tokens("export class Client "), "ms": members}, *more]
    return {"k": "Package", "ms": [{"k": "EntryPoint", "ms": entries}]}


def versions(*names):
    return [{"name": f"{name}.api.json"} for name in names]


RAW, LIST = "raw.githubusercontent.com/discordjs/docs/main/", "api.github.com/repos/discordjs/docs/contents/"
DJS = {
    LIST + "discord.js": versions("14.9.0", "14.26.3", "main"),
    RAW + "discord.js/14.26.3.api.json": djs(),
    RAW + "discord.js/main.api.json": djs({"k": "Enum", "n": "Fresh", "ex": tokens("enum Fresh")}),
    LIST + "voice": versions("0.19.0"),
    RAW + "voice/0.19.0.api.json": djs({"k": "Class", "n": "VoiceConnection", "ex": tokens("class V")}),
    "raw.githubusercontent.com/discordjs/RPC/docs/master.json": {"classes": [
        {"name": "RPCClient", "description": "The hub", "methods": [{"name": "getGuild", "params": [
            {"name": "id", "type": [[["Snowflake"]]]}], "returns": [[["Promise", "<"], ["Guild", ">"]]]}]}]},
}


def test_discordjs_classes_and_members(data):
    client = DOCS + "discord.js/14.26.3/Client:Class"
    with web(site(DJS)) as (origin, seen), port("discordjs-documentation", data, origin) as p:
        session, view = p.open("index")
        assert rows(view) == [("Client", "The main hub."), ("bold", "Makes text bold.")], rows(view)
        assert sections(view) == ["Classes", "Functions"], view
        opens_and_copies(p, session, view, row(view, "Client"), client)
        view = odd_list_searches(p, session, "bold")
        view = press(p, session, view, "See Members", row(view, "Client"))
        assert titles(view) == ["user", "constructor", "login", "ready"], view
        assert sections(view) == ["Properties", "Methods", "Events"], view
        assert rows(view)[0] == ("user", "The user \U0001f642"), view
        opens_and_copies(p, session, view, row(view, "ready"), client + "#ready")
        view = p.search(session, "login")
        assert titles(view) == ["login"], view
        view = press(p, session, view, "See Info")
        for part in ["# Client\\.login", "login(token: string): Promise<string>;", "`the \u042f client`", "The *token*",
                     "## Returns", "client.login('x');"]:
            assert part in text(view), (part, text(view))
        assert facts(view["root"]["metadata"])["Returns"] == "Promise<string>", view
        press(p, session, view, "Copy Declaration")
        last(p, "host.clipboard.write", text="login(token: string): Promise<string>;")
        opens_and_copies(p, session, view, None, client + "#login")
        view = back(p, session, view)
        assert titles(view) == ["login"], view
        view = back(p, session, view)
        assert titles(view) == ["Client", "bold"] and len(seen) == 2, seen
        view = press(p, session, view, "See Info", row(view, "bold"))
        assert "function bold()" in text(view), view


def test_discordjs_packages(data):
    with web(site(DJS)) as (origin, seen), port("discordjs-documentation", data, origin) as p:
        session, view = p.open("index")
        assert choices(view) == ["stable", "main", "collection", "builders", "voice", "rpc"], view
        view = choose(p, session, view, "main")
        opens_and_copies(p, session, view, row(view, "Fresh"), DOCS + "discord.js/main/Fresh:Enum")
        view = choose(p, session, view, "voice")
        opens_and_copies(p, session, view, row(view, "VoiceConnection"), DOCS + "voice/0.19.0/VoiceConnection:Class")
        view = choose(p, session, view, "rpc")
        view = press(p, session, view, "See Members", row(view, "RPCClient"))
        view = press(p, session, view, "See Info", row(view, "getGuild"))
        assert "getGuild(id: Snowflake): Promise<Guild>" in text(view), view
        opens_and_copies(p, session, view, None, "https://github.com/discordjs/RPC")
        # Collection is missing on the server: the menu still leads back to a package that works.
        view = choose(p, session, back(p, session, back(p, session, view)), "collection")
        assert failed(view), view
        assert "Client" in titles(choose(p, session, view, "stable"))
        p.dispose(session)
        _, view = p.open("index")
        assert menu(view)["props"]["value"] == "stable", view


def test_discordjs_recovers(data):
    list_fails_then_recovers("discordjs-documentation", data, DJS, "Client")


run(globals())
