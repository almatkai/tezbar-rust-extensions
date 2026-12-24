"""Protocol tests for the docs-d lane. Run through tools/verify.py."""
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OPEN = {"host.shell.open": True, "host.clipboard.write": True}
GITHUB = "raw.githubusercontent.com/"
ALGOLIA = "bh4d9od16a-dsn.algolia.net/1/indexes/"


# --- Helpers -----------------------------------------------------------------------------------

def site(pages):
    """Answers host + path from `pages`; anything else is a 404. A function gets the query."""
    def answer(_method, host, path, query, *_):
        reply = pages.get(host + path, (404, "missing"))
        if callable(reply):
            reply = reply({key: value[0] for key, value in parse_qs(query, keep_blank_values=True).items()})
        return reply if isinstance(reply, tuple) else (200, reply)
    return answer


def port(slug, data, origin=None):
    return Port(BINS, LANE, slug, data, OPEN, origin)


def row(view, title):
    return next(i for i in items(view) if i["title"] == title)


def sections(view):
    return titles(view, "List.Section")


def notes(view):
    return [" ".join(a.get("text") or "" for a in i.get("accessories") or []) for i in items(view)]


def menu(view):
    return view["root"]["props"]["searchBarAccessory"]


def choices(view):
    return [o["props"]["value"] for o in menu(view)["children"]]


def choose(p, session, view, value):
    return p.act(session, menu(view)["props"]["actionId"], value=value)


def back(p, session, view):
    return p.act(session, view["root"]["props"]["backActionId"])


def more(p, session):
    return p.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def text(view):
    return view["root"]["props"]["markdown"]


def press(p, session, view, title, item=None):
    return p.act(session, action(view, title, item))


def opens(p, session, view, target, title="Open in Browser", item=None):
    press(p, session, view, title, item)
    assert p.calls[-1] == ("host.shell.open", {"target": target}), p.calls[-1]


def copies(p, session, view, expected, title="Copy URL", item=None):
    press(p, session, view, title, item)
    assert p.calls[-1] == ("host.clipboard.write", {"text": expected}), p.calls[-1]


def notice(reply):
    return " ".join(e.get("title") or "" for e in reply.get("effects") or [])


def list_fails_then_recovers(slug, command, data, good, expected, **settings):
    """A dead server and bad data each show a screen with Refresh, which then works."""
    now = {"answer": (503, "down")}

    def answer(*call):
        return now["answer"] or site(good)(*call)

    with web(answer) as (origin, seen), port(slug, data, origin) as p:
        session, view = p.open(command, **settings)
        assert titles(view, "List.EmptyView") == ["Could not load the list"], view
        assert "HTTP 503" in items(view, "List.EmptyView")[0]["description"], view
        before = len(seen)
        assert p.search(session, "x")["mode"] == "unchanged"
        assert p.refresh(session)["mode"] == "unchanged"
        assert p.search(session, "")["mode"] == "unchanged"
        assert len(seen) == before, "Typing asked a failed server again"
        for bad in [(401, "no"), (404, "gone"), (429, "slow down"), (200, "{ not data"), (200, "")]:
            now["answer"] = bad
            view = press(p, session, view, "Refresh")
            assert titles(view, "List.EmptyView") == ["Could not load the list"], (bad, view)
        now["answer"] = None
        view = press(p, session, view, "Refresh")
        assert expected in titles(view), view
        # A later failure keeps the copy and says so.
        now["answer"] = (500, "down")
        view = press(p, session, view, "Refresh")
        assert expected in titles(view) and "older copy" in notice(view), view
        p.dispose(session)
    with web(answer) as (origin, seen), port(slug, data, origin) as p:
        _, view = p.open(command, **settings)
        assert expected in titles(view) and not seen, "The saved copy was not used"


def search_fails_then_recovers(slug, command, data, pages, expected, **settings):
    """A failed live search shows its reason; Refresh and other words both ask again."""
    now = {"down": False}

    def answer(*call):
        return (500, "down") if now["down"] else site(pages)(*call)

    with web(answer) as (origin, _), port(slug, data, origin) as p:
        session, view = p.open(command, **settings)
        assert items(view), view
        now["down"] = True
        view = p.search(session, "word")
        assert titles(view, "List.EmptyView") == ["Could not load the list"], view
        assert "HTTP 500" in items(view, "List.EmptyView")[0]["description"], view
        now["down"] = False
        assert expected in titles(press(p, session, view, "Refresh"))
        now["down"] = True
        p.search(session, "word o")
        now["down"] = False
        assert expected in titles(p.search(session, "word"))


def handles_odd_searches(p, session, back_to, live=False):
    """Returns the full list; action ids of earlier views are no longer valid."""
    for odd in ["\u043f\u0440\u0438\u0432\u0435\u0442", "\U0001f642", "x" * 5000, "\\ \" ' % _ #", "zzzzqqq"]:
        assert p.search(session, odd)["mode"] == "view", odd
    if not live:
        view = p.search(session, "zzzzqqq")
        assert titles(view, "List.EmptyView") == ["No matches"], view
    view = p.search(session, "   ")
    assert back_to in titles(view), view
    return view


def hit(url, *headings, content=None):
    record = {"url": url, "hierarchy": {f"lvl{n}": name for n, name in enumerate(headings)}}
    if content:
        record["_highlightResult"] = {"content": {"value": content}}
    return record


def index(records):
    """An Algolia index: `records` maps a search text to its hits."""
    return lambda query: {"hits": records.get(query["query"], [])}


# --- Ant Design --------------------------------------------------------------------------------

def antd_page(suffix, *groups):
    cards = "".join(
        f'<h2 class="ant-typography"><div>{group}<span>{len(rows)}</span></div></h2>' + "".join(
            f'<a href="/components/{name}{suffix}"><div class="ant-card-head-title">{title}<!-- --> <!-- -->{extra}</div>'
            f'<img src="https://img.example/{name}.svg" alt="{title}"/></a>' for name, title, extra in rows)
        for group, rows in groups)
    return f'<ul><li><a href="/components/affix{suffix}">Affix</a></li></ul>{cards}'


ANTD = {
    "ant.design/components/overview": antd_page(
        "", ("General", [("button", "Button", ""), ("icon", "Icon", "")]), ("Navigation", [("affix", "Affix", "")])),
    "ant.design/components/overview-cn": antd_page("-cn", ("\u901a\u7528", [("button", "Button", "\u6309\u94ae")])),
    GITHUB + "ant-design/ant-design/master/components/button/index.en-US.md":
        "---\ntitle: Button\ndescription: To trigger an operation.\n---\n# Body",
    GITHUB + "ant-design/ant-design/master/components/button/index.zh-CN.md":
        "---\ntitle: Button\ndescription: \u6309\u94ae\u7528\u4e8e\n---\n",
}


def test_antd_shows_components_and_opens_them(data):
    with web(site(ANTD)) as (origin, _), port("antd-open-browser", data, origin) as p:
        session, view = p.open("index")
        assert titles(view) == ["Button", "Icon", "Affix"] and sections(view) == ["General", "Navigation"], view
        details = [d["markdown"] for d in items(view, "List.Item.Detail")]
        assert "To trigger an operation" in details[0] and "](https://img.example/button.svg)" in details[0], details
        opens(p, session, view, "https://ant.design/components/button")
        copies(p, session, view, "https://ant.design/components/affix", item=row(view, "Affix"))
        assert titles(p.search(session, "trigger")) == ["Button"]
        handles_odd_searches(p, session, "Icon")


def test_antd_follows_the_language_setting(data):
    with web(site(ANTD)) as (origin, _), port("antd-open-browser", data, origin) as p:
        session, view = p.open("index", preferences={"language": "zh-CN"})
        assert titles(view) == ["Button"] and row(view, "Button")["subtitle"] == "\u6309\u94ae", view
        assert "\u6309\u94ae\u7528\u4e8e" in items(view, "List.Item.Detail")[0]["markdown"], view
        opens(p, session, view, "https://ant.design/components/button-cn")


def test_antd_recovers(data):
    list_fails_then_recovers("antd-open-browser", "index", data, ANTD, "Button")


# --- Chakra UI ---------------------------------------------------------------------------------

CHAKRA = {
    GITHUB + "chakra-ui/chakra-ui/main/apps/www/docs.config.ts": """
        const docsLinks: NavItem = { title: "Docs", url: "docs", items: [
          { title: "Get Started", url: "get-started", items: [{ title: "Overview", items: [
            { title: "Installation", url: "installation" }, { title: "CLI", url: "cli" }] }] },
          { title: "Components", url: "components", items: [{ title: "Layout", items: [{ title: "Box", url: "box" }] }] },
        ] }""",
    GITHUB + "chakra-ui/chakra-ui/v2/website/configs/components.sidebar.json":
        {"routes": [{"routes": [{"title": "Forms", "routes": [{"title": "Old Button", "path": "/docs/components/button"}]}]}]},
    GITHUB + "chakra-ui/chakra-ui/v2/website/configs/getting-started.sidebar.json":
        {"routes": [{"title": "Old Start", "path": "/getting-started"}]},
    GITHUB + "chakra-ui/chakra-ui/v2/website/configs/hooks.sidebar.json":
        {"routes": [{"title": "Utilities", "routes": [{"title": "`useBoolean`", "path": "/docs/hooks/use-boolean"}]}]},
    GITHUB + "chakra-ui/chakra-ui/v2/website/configs/styled-system.sidebar.json":
        {"routes": [{"title": "Features", "routes": [{"title": "Style Props", "path": "/docs/styled-system/style-props"}]}]},
}


def test_chakra_lists_each_part_of_the_docs(data):
    with web(site(CHAKRA)) as (origin, _), port("chakra-ui-docs", data, origin) as p:
        session, view = p.open("get-started")
        assert titles(view) == ["Installation", "CLI"] and sections(view) == ["Overview"], view
        opens(p, session, view, "https://chakra-ui.com/docs/get-started/cli", item=row(view, "CLI"))
        session, view = p.open("hooks")
        assert titles(view) == ["useBoolean"] and "searchBarAccessory" not in view["root"]["props"], view
        opens(p, session, view, "https://v2.chakra-ui.com/docs/hooks/use-boolean")
        session, view = p.open("styled-system")
        copies(p, session, view, "https://v2.chakra-ui.com/docs/styled-system/style-props")
        handles_odd_searches(p, session, "Style Props")


def test_chakra_remembers_the_version(data):
    with web(site(CHAKRA)) as (origin, _), port("chakra-ui-docs", data, origin) as p:
        session, view = p.open("components")
        assert titles(view) == ["Box"] and choices(view) == ["v3", "v2"], view
        view = choose(p, session, view, "v2")
        assert titles(view) == ["Old Button"] and menu(view)["props"]["value"] == "v2", view
        opens(p, session, view, "https://v2.chakra-ui.com/docs/components/button")
    with web(site(CHAKRA)) as (origin, _), port("chakra-ui-docs", data, origin) as p:
        session, view = p.open("get-started")
        assert titles(view) == ["Old Start"], view
        assert titles(choose(p, session, view, "v3")) == ["Installation", "CLI"]


def test_chakra_recovers(data):
    list_fails_then_recovers("chakra-ui-docs", "components", data, CHAKRA, "Box")
    list_fails_then_recovers("chakra-ui-docs", "hooks", data, CHAKRA, "useBoolean")


# --- Figma Learn -------------------------------------------------------------------------------

HELP = "help.figma.com/api/v2/help_center/"


def figma_search(query):
    if query["query"] not in ("auto layout", "word"):
        return {"results": []}
    return {"results": [
        {"title": "Guide to auto layout", "html_url": "https://help.figma.com/hc/en-us/articles/1", "section_id": 7},
        {"title": "No link", "section_id": 7},
    ]}


FIGMA = {
    HELP + "articles/search": figma_search,
    HELP + "en-us/sections.json": lambda query: (
        {"sections": [{"id": 1, "name": "Other"}], "next_page": "https://help.figma.com/next"} if query["page"] == "1"
        else {"sections": [{"id": 7, "name": "Layout"}], "next_page": None}),
    "www.figma.com/release-notes/feed/atom.xml": """<?xml version="1.0"?><feed><title>Release notes</title>
        <entry><title type="html"><![CDATA[Voting &amp; timers]]></title><link href="https://www.figma.com/release-notes/?title=voting"/>
        <updated>2026-12-17T00:00:00.000Z</updated><content type="html"><![CDATA[<p>New in <b>FigJam</b>. <a href="/pricing">Plans</a> \U0001f642</p>]]></content></entry>
        <entry><title>Pens</title><link href="https://www.figma.com/release-notes/?title=pens"/>
        <updated>2026-12-01T00:00:00.000Z</updated><content type="html">&lt;p&gt;Sharper&lt;/p&gt;</content></entry></feed>""",
}


def test_figma_shows_topics_and_searches(data):
    with web(site(FIGMA)) as (origin, seen), port("figma-learn-companion", data, origin) as p:
        session, view = p.open("search")
        assert sections(view) == ["Featured Topics", "More"] and "Auto layout" in titles(view) and not seen, view
        opens(p, session, view, "https://help.figma.com/hc/en-us/articles/360040451373", item=row(view, "Auto layout"))
        view = p.search(session, "auto layout")
        assert titles(view) == ["Guide to auto layout"] and notes(view) == ["Layout"], view
        opens(p, session, view, "https://help.figma.com/hc/en-us/articles/1")
        copies(p, session, view, "https://help.figma.com/hc/en-us/articles/1")
        view = p.search(session, "nothing here")
        assert titles(view, "List.EmptyView") == ["No matches"], view
        handles_odd_searches(p, session, "Auto layout", live=True)


def test_figma_searches_without_section_names(data):
    pages = {key: value for key, value in FIGMA.items() if "sections" not in key}
    with web(site(pages)) as (origin, _), port("figma-learn-companion", data, origin) as p:
        session, _ = p.open("search")
        assert titles(p.search(session, "word")) == ["Guide to auto layout"]


def test_figma_search_recovers(data):
    search_fails_then_recovers("figma-learn-companion", "search", data, FIGMA, "Guide to auto layout")


def test_figma_updates_can_be_read(data):
    with web(site(FIGMA)) as (origin, seen), port("figma-learn-companion", data, origin) as p:
        session, view = p.open("updates")
        assert titles(view) == ["Voting & timers", "Pens"], view
        assert [(i["icon"], i["subtitle"]) for i in items(view)] == [("\U0001f4e3", "FigJam"), ("\U0001f4e3", "Figma")], view
        assert titles(p.search(session, "figjam")) == ["Voting & timers"]
        view = p.search(session, "")
        page = press(p, session, view, "Show Details")
        assert "**FigJam**" in text(page) and "(https://www.figma.com/pricing)" in text(page), page
        assert "Dec 17, 2026" in text(page), page
        press(p, session, page, "Copy Text")
        copied = p.calls[-1][1]["text"]
        assert copied.startswith("Voting & timers\n\n") and "New in FigJam" in copied and "<" not in copied, copied
        press(p, session, page, "Copy Markdown")
        assert "**FigJam**" in p.calls[-1][1]["text"], p.calls[-1]
        opens(p, session, page, "https://www.figma.com/release-notes/?title=voting")
        view = back(p, session, page)
        assert titles(view) == ["Voting & timers", "Pens"] and len(seen) == 1, (view, seen)
        copies(p, session, view, "https://www.figma.com/release-notes/?title=pens", "Copy Link", row(view, "Pens"))


def test_figma_updates_recover(data):
    list_fails_then_recovers("figma-learn-companion", "updates", data, FIGMA, "Pens")


# --- Motion ------------------------------------------------------------------------------------

MOTION = {"motion.dev/llms.txt": """# Motion
## Tools for coding agents
- [Kit](https://motion.dev/docs/kit): For agents
## React docs
- [Drag animation](https://motion.dev/docs/react-drag): Physics-based drag.
## Vue docs
- [Drag animation](https://motion.dev/docs/vue-drag): For Vue \U0001f642
## Magazine
- [An article](https://motion.dev/magazine/x): Old
"""}


def test_motion_documentation_opens(data):
    with web(site(MOTION)) as (origin, _), port("framer-motion", data, origin) as p:
        session, view = p.open("index")
        assert sections(view) == ["React docs", "Vue docs"] and notes(view) == ["React", "Vue"], view
        opens(p, session, view, "https://motion.dev/docs/react-drag")
        view = p.search(session, "drag vue")
        copies(p, session, view, "https://motion.dev/docs/vue-drag")
        handles_odd_searches(p, session, "Drag animation")


def test_motion_documentation_recovers(data):
    list_fails_then_recovers("framer-motion", "index", data, MOTION, "Drag animation")


def test_motion_utilities_are_copied_offline(data):
    with port("framer-motion", data) as p:
        session, view = p.open("utilities")
        assert sections(view)[:2] == ["Layout", "Gestures"] and "3D" in sections(view), view
        assert "Refresh" not in [a["title"] for a in view["actions"]], view
        copies(p, session, view, "whileHover={{ }}", "Copy Utility Value", row(view, "whileHover"))
        view = p.search(session, "scrolly")
        copies(p, session, view, "const { scrollY } = useScroll()", "Copy Utility Value", row(view, "useScroll()"))
        handles_odd_searches(p, session, "whileTap")


# --- Helm --------------------------------------------------------------------------------------

def helm_menu(*rows):
    kind = "theme-doc-sidebar-item"
    out = ""
    for group, closed, pages in rows:
        shut = " menu__list-item--collapsed" if closed else ""
        out += (f'<li class="{kind}-category {kind}-category-level-1{shut}"><a href="/docs/v3/{group.lower()}/">{group}</a>'
                + "".join(f'<li class="{kind}-link {kind}-link-level-2"><a href="/docs/v3/{group.lower()}/{name.lower()}">{name}</a></li>'
                          for name in pages) + "</li>")
    return f'<ul class="theme-doc-sidebar-menu menu__list">{out}</ul>'


def algolia_checked(records):
    def answer(query):
        assert query["facetFilters"] == "tags:docs", query
        return index(records)(query)
    return answer


HELM = {
    "helm.sh/docs/v3/": helm_menu(("Intro", False, ["Install"]), ("Topics", True, [])),
    "helm.sh/docs/v3/topics/": helm_menu(("Intro", True, []), ("Topics", False, ["Charts"])),
    "v2.helm.sh/docs/": '<li class="toctree-l1"><a href="/docs/using_helm/">Using Helm</a><ul>'
                        '<li class="toctree-l2"><a href="/docs/using_helm/#quickstart-guide">Quickstart</a></li></ul></li>',
    "v2-14-0.helm.sh/docs/": '<li class="toctree-l1"><a href="/docs/related/">Related</a>'
                             '<li class="toctree-l2"><a href="/docs/related/#plugins">Plugins</a></li>',
    ALGOLIA + "helm": algolia_checked({"chart": [
        hit("https://helm.sh/docs/topics/charts/#files", "Charts", "The Chart File", content="a <span>chart</span> &amp; more")]}),
    ALGOLIA + "helm_v2": algolia_checked({"word": [hit("https://v2.helm.sh/docs/x/#tiller", "Install", "Tiller")]}),
}


def test_helm_lists_pages_and_searches(data):
    with web(site(HELM)) as (origin, _), port("helm-docs", data, origin) as p:
        session, view = p.open("index")  # The default "master" is the newest version.
        assert titles(view) == ["Install", "Charts"] and sections(view) == ["Intro", "Topics"], view
        opens(p, session, view, "https://helm.sh/docs/v3/topics/charts", item=row(view, "Charts"))
        view = p.search(session, "chart")
        assert row(view, "The Chart File")["subtitle"] == "a chart & more", view
        opens(p, session, view, "https://helm.sh/docs/v3/topics/charts/#files")
        copies(p, session, view, "https://helm.sh/docs/v3/topics/charts/#files")
        handles_odd_searches(p, session, "Install", live=True)


def test_helm_follows_the_version_setting(data):
    with web(site(HELM)) as (origin, _), port("helm-docs", data, origin) as p:
        session, view = p.open("index", preferences={"version": "v2.16.7"})
        opens(p, session, view, "https://v2.helm.sh/docs/using_helm/#quickstart-guide")
        view = p.search(session, "word")
        opens(p, session, view, "https://v2.helm.sh/docs/x/#tiller")
        session, view = p.open("index", preferences={"version": "v2.14.0"})
        opens(p, session, view, "https://v2-14-0.helm.sh/docs/related/#plugins")


def test_helm_recovers(data):
    list_fails_then_recovers("helm-docs", "index", data, HELM, "Charts")
    search_fails_then_recovers("helm-docs", "index", data / "search", HELM, "Tiller", preferences={"version": "v2.16.7"})


# --- Inertia.js --------------------------------------------------------------------------------

INERTIA = {
    "laravel.com/inertia/docs/1.x/introduction":
        '<nav><h2>Getting Started</h2><a href="/inertia/docs/1.x/introduction">Introduction</a>'
        '<h2>The Basics</h2><a href="/inertia/docs/1.x/forms">Forms</a></nav><a href="/inertia/docs/1.x/forms#a">see</a>',
    ALGOLIA + "inertiajs": index({"word": [
        hit("https://inertiajs.com/forms#form-helper", "Forms", "Form helper"),
        hit("https://inertiajs.com/releases/inertia-1", "Releases")]}),
}


def test_inertia_lists_pages_and_searches(data):
    with web(site(INERTIA)) as (origin, _), port("inertiajs-documentation", data, origin) as p:
        session, view = p.open("inertiajs")
        assert titles(view) == ["Introduction", "Forms"] and sections(view) == ["Getting Started", "The Basics"], view
        opens(p, session, view, "https://laravel.com/inertia/docs/1.x/forms", item=row(view, "Forms"))
        view = p.search(session, "word")
        assert titles(view) == ["Form helper"], "A page that is gone was listed"
        opens(p, session, view, "https://laravel.com/inertia/docs/1.x/forms#form-helper")
        copies(p, session, view, "https://laravel.com/inertia/docs/1.x/forms#form-helper")
        handles_odd_searches(p, session, "Forms", live=True)


def test_inertia_recovers(data):
    list_fails_then_recovers("inertiajs-documentation", "inertiajs", data, INERTIA, "Forms")
    search_fails_then_recovers("inertiajs-documentation", "inertiajs", data / "search", INERTIA, "Form helper")


# --- Laracasts ---------------------------------------------------------------------------------

def laracasts_page(props):
    return f'<html><script data-page="app" type="application/json">{json.dumps({"props": props})}</script></html>'


def series(title, slug, body=""):
    return {"title": title, "path": f"/series/{slug}", "difficultyLevel": "Beginner", "runTime": "2h 12m",
            "taxonomy": {"name": "Frameworks"}, "author": {"profile": {"full_name": "A Teacher"}}, "strippedBody": body,
            "thumbnail": "https://img.example/a.png"}


LARACASTS = {
    "laracasts.com/series": lambda query: laracasts_page({"series": {
        "data": [series("Laravel From Scratch", "scratch")] if query.get("page", "1") == "1"
        else [series("Eloquent Performance", "eloquent", "Fast queries \U0001f642")],
        "meta": {"last_page": 2}}}),
    "laracasts.com/series/eloquent": laracasts_page({"series": {"chapters": [{"heading": "Start", "episodes": [
        {"title": "Measure", "position": 1, "lengthForHumans": "4m 43s", "free": True, "path": "/episodes/2542"},
        {"title": "Index", "position": 2, "lengthForHumans": "6m", "free": False, "path": "/episodes/2543"}]}]}}),
}


def test_laracasts_finds_series_and_episodes(data):
    with web(site(LARACASTS)) as (origin, seen), port("laracasts", data, origin) as p:
        session, view = p.open("laracasts")
        assert titles(view) == ["Laravel From Scratch", "Eloquent Performance"], view
        opens(p, session, view, "https://laracasts.com/series/scratch")
        view = p.search(session, "queries")
        assert titles(view) == ["Eloquent Performance"], view
        opens(p, session, view, "https://laracasts.com/series?q=queries", "Search on Laracasts")
        view = press(p, session, view, "Show Episodes")
        assert titles(view) == ["1. Measure", "2. Index"] and sections(view) == ["Start"], view
        assert notes(view) == ["4m 43s \u00b7 Free", "6m"], view
        assert titles(p.search(session, "index")) == ["2. Index"]
        view = p.search(session, "")
        opens(p, session, view, "https://laracasts.com/episodes/2542")
        view = back(p, session, view)
        assert view["root"]["props"]["searchText"] == "queries" and titles(view) == ["Eloquent Performance"], view
        copies(p, session, view, "https://laracasts.com/series/eloquent")
        handles_odd_searches(p, session, "Laravel From Scratch")
        assert len(seen) == 3, [call[2:4] for call in seen]


def test_laracasts_recovers(data):
    list_fails_then_recovers("laracasts", "laracasts", data, LARACASTS, "Eloquent Performance")
    now = {"down": True}

    def answer(*call):
        return (500, "down") if now["down"] and call[2] == "/series/eloquent" else site(LARACASTS)(*call)

    with web(answer) as (origin, _), port("laracasts", data / "episodes", origin) as p:
        session, view = p.open("laracasts")
        view = press(p, session, view, "Show Episodes", row(view, "Eloquent Performance"))
        assert "HTTP 500" in items(view, "List.EmptyView")[0]["description"], view
        now["down"] = False
        view = press(p, session, view, "Refresh")
        assert titles(view) == ["1. Measure", "2. Index"], view
        assert len(titles(back(p, session, view))) == 2


# --- Laravel Nova ------------------------------------------------------------------------------

def nova_index(query):
    version = query["facetFilters"].removeprefix("version:")
    folder = f"https://nova.laravel.com/docs/{version.removesuffix('.0')}"
    if not query["query"]:
        assert query["hitsPerPage"] == "1000", query
        return {"hits": [hit(f"{folder}/resources/fields.html#a", "Fields", "Text"), hit(f"{folder}/installation.html", "Installation")]}
    hits = [hit(f"{folder}/resources/fields.html#f{n}", "Fields", f"Field {n} of {version}") for n in range(150)]
    return {"hits": hits[:int(query["hitsPerPage"])] if query["query"] == "word" else []}


NOVA = {ALGOLIA + "laravel_nova": nova_index}


def test_nova_searches_the_chosen_version(data):
    with web(site(NOVA)) as (origin, _), port("laravel-nova", data, origin) as p:
        session, view = p.open("nova")
        assert titles(view) == ["Installation", "Fields"] and sections(view) == ["Getting Started", "Resources"], view
        assert menu(view)["props"]["value"] == "3.0.0" and notes(view) == ["Archived copy"] * 2, view
        opens(p, session, view, "https://web.archive.org/web/2022/https://nova.laravel.com/docs/3.0/installation.html")
        view = p.search(session, "word")
        assert len(items(view)) == 20 and "Field 0 of 3.0.0" in titles(view), view
        view = choose(p, session, view, "4.0.0")
        assert "Field 0 of 4.0.0" in titles(view) and menu(view)["props"]["value"] == "4.0.0", view
        opens(p, session, view, "https://nova.laravel.com/docs/v4/resources/fields#f0")
        copies(p, session, view, "https://nova.laravel.com/docs/v4/resources/fields#f0")
        handles_odd_searches(p, session, "Installation", live=True)


def test_nova_follows_its_settings(data):
    with web(site(NOVA)) as (origin, _), port("laravel-nova", data, origin) as p:
        session, view = p.open("nova", preferences={"novaVersion": "4.0.0", "hitLimit": "7"})
        opens(p, session, view, "https://nova.laravel.com/docs/v4/installation")
        assert len(items(p.search(session, "word"))) == 7
        session, _ = p.open("nova", preferences={"hitLimit": "lots"})
        assert len(items(p.search(session, "word"))) == 20


def test_nova_recovers(data):
    list_fails_then_recovers("laravel-nova", "nova", data, NOVA, "Installation")
    search_fails_then_recovers("laravel-nova", "nova", data / "search", NOVA, "Field 0 of 3.0.0")


# --- Linux commands ----------------------------------------------------------------------------

LINUX = {
    "unpkg.com/linux-command/dist/data.json": {
        "ls": {"n": "ls", "p": "/ls", "d": "\u663e\u793a\u76ee\u5f55\u5185\u5bb9\u5217\u8868"},
        "a+b": {"n": "a+b", "p": "/a b", "d": "odd name"}},
    "unpkg.com/linux-command/command/ls.md": "ls\n===\n\n\u663e\u793a <b>\n\n```shell\nls -la\n```\n[x](https://site.example/x)",
}


def test_linux_commands_are_found_and_read(data):
    with web(site(LINUX)) as (origin, _), port("linux-command", data, origin) as p:
        session, view = p.open("index")
        assert sorted(titles(view)) == ["a+b", "ls"], view
        view = p.search(session, "\u76ee\u5f55")
        assert titles(view) == ["ls"], view
        opens(p, session, view, "https://jaywcjlove.github.io/linux-command/c/ls.html")
        copies(p, session, view, "https://jaywcjlove.github.io/linux-command/c/ls.html", "Copy Detail URL")
        page = press(p, session, view, "Show Details")
        assert "```shell\nls -la\n```" in text(page) and "[x](https://site.example/x)" in text(page), page
        assert titles(back(p, session, page)) == ["ls"]
        view = handles_odd_searches(p, session, "ls")
        opens(p, session, view, "https://jaywcjlove.github.io/linux-command/c/a%20b.html", item=row(view, "a+b"))


def test_linux_command_recovers(data):
    list_fails_then_recovers("linux-command", "index", data, LINUX, "ls")
    pages = {key: value for key, value in LINUX.items() if not key.endswith(".md")}
    with web(lambda *call: site(pages)(*call)) as (origin, _), port("linux-command", data / "page", origin) as p:
        session, view = p.open("index")
        view = press(p, session, view, "Show Details", row(view, "ls"))
        assert "Press Refresh" in text(view), view
        pages.update(LINUX)
        assert "ls -la" in text(press(p, session, view, "Refresh"))


# --- Pest --------------------------------------------------------------------------------------

PEST = {
    "pestphp.com/llms.txt": "# Pest\n## Getting Started\n- [Installation](https://pestphp.com/docs/installation/llms.txt): Set up\n"
                            "## Testing\n- [Expectations](https://pestphp.com/docs/expectations/llms.txt): Check values\n",
    ALGOLIA + "pestphp": index({"word": [
        hit("https://pestphp.com/docs/expectations/#expect-tobe", "Expectations", "toBe()"),
        hit("https://pestphp.com/docs/changelog#1", "Changelog")]}),
}


def test_pest_lists_pages_and_searches(data):
    with web(site(PEST)) as (origin, _), port("pestphp-documentation", data, origin) as p:
        session, view = p.open("pestphp")
        assert titles(view) == ["Installation", "Expectations"] and sections(view) == ["Getting Started", "Testing"], view
        opens(p, session, view, "https://pestphp.com/docs/installation")
        view = p.search(session, "word")
        assert titles(view) == ["toBe()"], view
        opens(p, session, view, "https://pestphp.com/docs/expectations#expect-tobe")
        copies(p, session, view, "https://pestphp.com/docs/expectations#expect-tobe")
        handles_odd_searches(p, session, "Installation", live=True)


def test_pest_recovers(data):
    list_fails_then_recovers("pestphp-documentation", "pestphp", data, PEST, "Expectations")
    search_fails_then_recovers("pestphp-documentation", "pestphp", data / "search", PEST, "toBe()")


# --- Radix -------------------------------------------------------------------------------------

def radix_routes(product, label, title, slug):
    return (f'export const {product}Routes = [\n\t{{\n\t\tlabel: "{label}",\n\t\tpages: [\n\t\t\t{{ title: "{title}", '
            f'slug: "{slug}" }},\n\t\t],\n\t}},\n];\n')


RADIX = {
    GITHUB + "radix-ui/website/main/utils/colorsRoutes.ts": radix_routes("colors", "Palette", "Scales", "colors/docs/palette/scales"),
    GITHUB + "radix-ui/website/main/utils/primitivesRoutes.ts":
        radix_routes("primitives", "Components", "Accordion", "primitives/docs/components/accordion"),
    GITHUB + "radix-ui/website/main/utils/themesRoutes.ts": radix_routes("themes", "Overview", "Styling", "themes/docs/overview/styling"),
    GITHUB + "radix-ui/website/main/data/primitives/docs/components/accordion.mdx":
        "---\nmetaTitle: Accordion\n---\n# Accordion\n<Description>\n  Headings that reveal content &amp; more.\n</Description>",
    GITHUB + "radix-ui/website/main/data/themes/docs/overview/styling.mdx": "---\nmetaDescription: How to style.\n---\n# Styling",
}


def test_radix_describes_and_opens_pages(data):
    with web(site(RADIX)) as (origin, _), port("radix", data, origin) as p:
        for command, title, slug, about in [
            ("colors", "Scales", "colors/docs/palette/scales", "no description"),
            ("primitives", "Accordion", "primitives/docs/components/accordion", "reveal content"),
            ("themes", "Styling", "themes/docs/overview/styling", "How to style"),
        ]:
            session, view = p.open(command)
            assert titles(view) == [title] and len(sections(view)) == 1, view
            assert about in items(view, "List.Item.Detail")[0]["markdown"], view
            opens(p, session, view, f"https://www.radix-ui.com/{slug}")
            copies(p, session, view, f"https://www.radix-ui.com/{slug}")
        handles_odd_searches(p, session, "Styling")


def test_radix_recovers(data):
    list_fails_then_recovers("radix", "primitives", data, RADIX, "Accordion")


# --- Shopify -----------------------------------------------------------------------------------

def shopify_item(title, name, *categories):
    tags = "".join(f"<category>{c}</category>" for c in categories)
    return (f"<item><title>{title}</title><description><![CDATA[<p>About <code>{name}</code></p>]]></description>"
            f"<pubDate>Tue, 22 Dec 2026 17:00:00 +0000</pubDate>{tags}<link>https://shopify.dev/changelog/{name}</link></item>")


def shopify_feed(*entries):
    return f'<?xml version="1.0"?><rss version="2.0"><channel><title>Changelog</title>{"".join(entries)}</channel></rss>'


SHOPIFY = {"shopify.dev/changelog/feed.xml": shopify_feed(
    shopify_item("Carts &amp; more", "carts", "API", "New"),
    shopify_item("Old scopes go", "scopes", "Action Required", "Tools", "Deprecation announcement"))}


def test_shopify_changelog_is_listed_and_read(data):
    with web(site(SHOPIFY)) as (origin, _), port("shopify-developer-changelog", data, origin) as p:
        session, view = p.open("shopify-changelog")
        assert titles(view) == ["Carts & more", "Old scopes go"], view
        assert [i["icon"] for i in items(view)] == ["\u2728", "\U0001f480"], view
        assert row(view, "Old scopes go")["subtitle"] == "Tools \u00b7 Action required", view
        opens(p, session, view, "https://shopify.dev/changelog/carts")
        copies(p, session, view, "https://shopify.dev/changelog/scopes", "Copy Link", row(view, "Old scopes go"))
        assert titles(p.search(session, "deprecation")) == ["Old scopes go"]
        view = handles_odd_searches(p, session, "Carts & more")
        page = press(p, session, view, "Show Details")
        assert "About `carts`" in text(page) and "Dec 22, 2026" in text(page), page
        copies(p, session, page, "Carts & more\n\nAbout carts", "Copy Text")
        assert len(titles(back(p, session, page))) == 2


def test_long_changelog_loads_in_steps(data):
    feed = shopify_feed(*[shopify_item(f"Change {n}", f"c{n}", "API", "Update") for n in range(250)])
    with web(site({"shopify.dev/changelog/feed.xml": feed})) as (origin, _), port("shopify-developer-changelog", data, origin) as p:
        session, view = p.open("shopify-changelog")
        assert len(items(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"], view["root"]["props"]
        assert len(items(more(p, session))) == 200
        view = more(p, session)
        assert len(items(view)) == 250 and not view["root"]["props"]["pagination"]["hasMore"]


def test_shopify_recovers(data):
    list_fails_then_recovers("shopify-developer-changelog", "shopify-changelog", data, SHOPIFY, "Old scopes go")


# --- Terraform ---------------------------------------------------------------------------------

REGISTRY = "registry.terraform.io/v2/"


def provider(name, downloads, tier="community"):
    return {"id": str(downloads), "type": "providers", "attributes": {
        "full-name": name, "downloads": downloads, "tier": tier, "logo-url": "/images/a.svg",
        "source": f"https://github.com/{name.replace('/', '/terraform-provider-')}"}}


def doc(key, category, title, subcategory=None):
    return {"id": key, "type": "provider-docs", "attributes": {
        "category": category, "title": title, "slug": title, "subcategory": subcategory, "language": "hcl",
        "path": f"docs/{category}/{title}.md"}}


PROVIDERS = {"1": [provider("small/one", 5)], "2": [provider("hashicorp/aws", 900, "official"), provider("small/one", 5)]}
TERRAFORM = {
    REGISTRY + "providers": lambda query: {"data": PROVIDERS[query["page[number]"]], "meta": {"pagination": {"total-pages": 2}}},
    REGISTRY + "providers/hashicorp/aws": {"included": [
        {"id": "11", "attributes": {"version": "5.0.0", "tag": "v5.0.0", "published-at": "2023-05-25T00:00:00Z"}},
        {"id": "12", "attributes": {"version": "5.31.0", "tag": "v5.31.0", "published-at": "2023-12-15T02:15:00Z"}}]},
    REGISTRY + "provider-versions/12": {"included": [
        doc("23", "data-sources", "s3_bucket", "S3"), doc("22", "resources", "s3_bucket", "S3"), doc("21", "overview", "index")]},
    REGISTRY + "provider-docs/22": {"data": {"attributes": {
        "content": "---\npage_title: x\n---\n# Resource: aws_s3_bucket\n~> **Note** careful \U0001f642\n\n```terraform\n-> <kept>\n```\n"}}},
    REGISTRY + "provider-docs/21": (500, "down"),
    GITHUB + "hashicorp/terraform-provider-aws/v5.31.0/docs/overview/index.md": "# From the repository",
}


def terraform_pages(p):
    """Opens the page list of the newest version of the largest provider."""
    session, view = p.open("list_providers")
    assert titles(view) == ["hashicorp/aws", "small/one"] and notes(view) == ["official", "community"], view
    opens(p, session, view, "https://registry.terraform.io/providers/hashicorp/aws")
    view = press(p, session, view, "Show Versions")
    assert titles(view) == ["v5.31.0", "v5.0.0"] and notes(view)[0] == "Dec 15, 2023", view
    opens(p, session, view, "https://registry.terraform.io/providers/hashicorp/aws/5.31.0/docs")
    return session, press(p, session, view, "Show Pages")


def test_terraform_walks_from_provider_to_page(data):
    with web(site(TERRAFORM)) as (origin, _), port("terraform-doc", data, origin) as p:
        session, view = terraform_pages(p)
        assert sections(view) == ["overview", "resources", "data-sources"], view
        assert choices(view) == ["all", "overview", "resources", "data-sources"], view
        view = choose(p, session, view, "resources")
        assert titles(view) == ["s3_bucket"] and menu(view)["props"]["value"] == "resources", view
        opens(p, session, view, "https://registry.terraform.io/providers/hashicorp/aws/5.31.0/docs/resources/s3_bucket")
        raw = "https://raw.githubusercontent.com/hashicorp/terraform-provider-aws/v5.31.0/docs/resources/s3_bucket.md"
        opens(p, session, view, raw, "Open Raw Doc in Browser")
        page = press(p, session, view, "Show Documentation")
        assert text(page).startswith("# Resource: aws_s3_bucket"), page
        assert "> **Note** careful \U0001f642" in text(page) and "-> <kept>" in text(page), page
        opens(p, session, page, raw, "Open Raw Doc in Browser")
        view = back(p, session, page)
        assert menu(view)["props"]["value"] == "resources", view
        assert titles(p.search(session, "bucket s3")) == ["s3_bucket"]
        view = back(p, session, p.search(session, ""))
        assert titles(view) == ["v5.31.0", "v5.0.0"], view
        view = back(p, session, view)
        assert titles(p.search(session, "small")) == ["small/one"]
        handles_odd_searches(p, session, "hashicorp/aws")


def test_terraform_history_returns_to_pages(data):
    with web(site(TERRAFORM)) as (origin, _), port("terraform-doc", data, origin) as p:
        session, view = p.open("list_history")
        assert "Pages you open" in titles(view, "List.EmptyView")[0], view
        session, view = terraform_pages(p)
        # The registry has no text for the overview; the repository has.
        page = press(p, session, view, "Show Documentation", row(view, "index"))
        assert text(page) == "# From the repository", page
        view = back(p, session, page)
        press(p, session, view, "Show Documentation", next(i for i in items(view) if i["id"] == "22"))
    with web(site(TERRAFORM)) as (origin, _), port("terraform-doc", data, origin) as p:
        session, view = p.open("list_history")
        assert titles(view) == ["s3_bucket", "index"] and row(view, "index")["subtitle"] == "hashicorp/aws 5.31.0", view
        opens(p, session, view, "https://registry.terraform.io/providers/hashicorp/aws/5.31.0/docs", item=row(view, "index"))
        page = press(p, session, view, "Show Documentation", row(view, "index"))
        assert "From the repository" in text(page), page
        assert titles(back(p, session, page)) == ["index", "s3_bucket"], "The last page is not on top"
        handles_odd_searches(p, session, "index")


def test_terraform_recovers(data):
    list_fails_then_recovers("terraform-doc", "list_providers", data, TERRAFORM, "hashicorp/aws")
    now = {"down": ""}

    def answer(*call):
        return (500, "down") if now["down"] and now["down"] in call[1] + call[2] else site(TERRAFORM)(*call)

    with web(answer) as (origin, _), port("terraform-doc", data / "pages", origin) as p:
        session, view = p.open("list_providers")
        for part, step, expected in [("v2/providers/", "Show Versions", "v5.31.0"), ("provider-versions", "Show Pages", "index")]:
            now["down"] = part
            view = press(p, session, view, step)
            assert "HTTP 500" in items(view, "List.EmptyView")[0]["description"], view
            now["down"] = ""
            view = press(p, session, view, "Refresh")
            assert expected in titles(view), view
        now["down"] = "provider-docs"
        page = press(p, session, view, "Show Documentation", next(i for i in items(view) if i["id"] == "22"))
        assert "Press Refresh" in text(page), page
        now["down"] = ""
        assert "careful" in text(press(p, session, page, "Refresh"))


def test_terraform_asks_again_for_a_lost_part(data):
    lost = []

    def answer(*call):
        if "%5D=2&" in call[3] and not lost:
            lost.append(call)
            return 502, "busy"
        return site(TERRAFORM)(*call)

    with web(answer) as (origin, _), port("terraform-doc", data, origin) as p:
        _, view = p.open("list_providers")
        assert lost and titles(view) == ["hashicorp/aws", "small/one"], view


run(globals())
