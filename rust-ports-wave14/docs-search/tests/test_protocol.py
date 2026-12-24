"""Protocol tests for the docs-search lane. Run through tools/verify.py."""
import json
from pathlib import Path
import sys
from threading import Event
from time import monotonic, sleep

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OPEN = {"host.shell.open": True, "host.clipboard.write": True}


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


def sections(view):
    return titles(view, "List.Section")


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


def facts(view):
    return {n["props"]["title"]: n["props"].get("text") for n in nodes(view["root"]["metadata"]) if n["props"].get("title")}


def press(p, session, view, title, item=None):
    return p.act(session, action(view, title, item))


def last(p, method, **params):
    assert p.calls[-1] == (method, params), p.calls


def notice(reply):
    return " ".join(e.get("title") or "" for e in reply.get("effects") or [])


def list_fails_then_recovers(slug, command, data, good, expected):
    """A dead server and bad data each show a screen with Refresh, which then works."""
    now = {"answer": (503, "down")}

    def answer(*call):
        return now["answer"] or site(good)(*call)

    with web(answer) as (origin, seen), port(slug, data, origin) as p:
        session, view = p.open(command)
        assert titles(view, "List.EmptyView") == ["Could not load the list"], view
        assert "HTTP 503" in items(view, "List.EmptyView")[0]["description"], view
        before = len(seen)
        assert p.search(session, "x")["mode"] == "unchanged"
        assert p.refresh(session)["mode"] == "unchanged"
        assert len(seen) == before, "Typing asked a failed server again"
        for bad in [(401, "no"), (404, "gone"), (429, "slow down"), (200, "{ not data"), (200, "")]:
            now["answer"] = bad
            view = press(p, session, view, "Refresh")
            assert titles(view, "List.EmptyView") == ["Could not load the list"], (bad, view)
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
        _, view = p.open(command)
        assert expected in titles(view) and not seen, "The saved copy was not used"


def handles_odd_searches(p, session, back_to):
    """Returns the full list; action ids of earlier views are no longer valid."""
    for odd in ["\u043f\u0440\u0438\u0432\u0435\u0442", "\U0001f642", "x" * 5000, "\\ \" ' % _ #", "zzzzqqq"]:
        assert p.search(session, odd)["mode"] == "view", odd
    view = p.search(session, "zzzzqqq")
    assert titles(view, "List.EmptyView") == ["No matches"], view
    view = p.search(session, "   ")
    assert back_to in titles(view), view
    return view


# --- Svelte ------------------------------------------------------------------------------------

def block(crumbs, href, content):
    return {"breadcrumbs": crumbs, "href": href, "content": content, "rank": 0}


SVELTE = {"svelte.dev/content.json": {"blocks": [
    block(["Tutorial", "Basics", "Welcome"], "/tutorial/welcome", "Hello"),
    block(["Docs", "SvelteKit", "Routing"], "/docs/kit/routing", "Pages and files"),
    block(["Docs", "Svelte", "Runes", "$state"], "/docs/svelte/$state#Deep", "Reactive\nvalues \U0001f642"),
]}}


def test_svelte_index_searches_filters_and_opens(data):
    with web(site(SVELTE)) as (origin, seen), port("svelte-docs", data, origin) as p:
        session, view = p.open("index")
        assert titles(view) == ["Runes \u203a $state", "Routing", "Basics \u203a Welcome"], titles(view)
        assert sections(view) == ["Svelte", "SvelteKit", "Tutorial"], view
        press(p, session, view, "Open in Browser")
        last(p, "host.shell.open", target="https://svelte.dev/docs/svelte/$state#Deep")
        press(p, session, view, "Copy URL", row(view, "Routing"))
        last(p, "host.clipboard.write", text="https://svelte.dev/docs/kit/routing")
        assert titles(p.search(session, "reactive")) == ["Runes \u203a $state"]
        view = handles_odd_searches(p, session, "Routing")
        assert choices(view) == ["all", "Svelte", "SvelteKit", "Tutorial"], view
        view = choose(p, session, view, "SvelteKit")
        assert titles(view) == ["Routing"] and menu(view)["props"]["value"] == "SvelteKit", view
        assert len(titles(choose(p, session, view, "all"))) == 3
        assert len(seen) == 1, seen


def test_svelte_index_recovers(data):
    list_fails_then_recovers("svelte-docs", "index", data, SVELTE, "Routing")


def test_svelte_cli_builds_commands(data):
    effects = {**OPEN, "host.clipboard.pasteText": True}
    with port("svelte-docs", data, effects=effects) as p:
        session, view = p.open("cli")

        def field(name):
            return next(n["props"] for n in nodes(view["root"]) if n["props"].get("id") == name)

        def preview():
            return items(view, "Form.Description")[0]["text"]

        assert preview() == "npx sv create my-app --template minimal --types ts", view
        view = p.act(session, field("projectPath")["actionId"], value="\u043c\u043e\u0439 app")
        assert 'create "\u043c\u043e\u0439 app"' in preview(), view
        view = p.act(session, field("addons")["actionId"], value=["vitest", "eslint"])
        assert preview().endswith("--add eslint vitest"), view
        values = {key: field(key)["defaultValue"] for key in ["commandType", "template", "types", "skipInstall", "addons"]}
        press_id = action(view, "Copy Command")
        p.act(session, press_id, **values, projectPath="shop", packageManager="pnpm")
        last(p, "host.clipboard.write",
             text="pnpm dlx sv create shop --template minimal --types ts --install pnpm --add eslint vitest")
        calls = len(p.calls)
        p.act(session, press_id, **values, projectPath="a; rm -rf x", packageManager="pnpm", error="project name")
        assert len(p.calls) == calls, "An unsafe name was copied"
        view = p.act(session, field("commandType")["actionId"], value="add")
        assert "projectPath" not in [n["props"].get("id") for n in nodes(view["root"])], view
        p.act(session, action(view, "Paste Command"), commandType="add", packageManager="npm", addons=["drizzle"])
        last(p, "host.clipboard.pasteText", text="npx sv add drizzle")
        press(p, session, view, "Open CLI Docs")
        last(p, "host.shell.open", target="https://svelte.dev/docs/cli/overview")


# --- Prisma ------------------------------------------------------------------------------------

RELAY = "ask-ai-proxy.raycast-0ef.workers.dev"


def parts(*chunks):
    return "".join(json.dumps({"chunk": {"type": kind, "content": content, "stream_end": n == len(chunks) - 1}}) + "\u241e"
                   for n, (kind, content) in enumerate(chunks))


ANSWER = parts(
    ("partial_answer", {"text": "Run `prisma "}),
    ("partial_answer", {"text": "migrate dev` \U0001f642"}),
    ("relevant_sources", {"relevant_sources": [{"source_url": "https://www.prisma.io/docs/orm", "title": "ORM|ORM"}]}),
    ("metadata", {"is_uncertain": False}),
    ("identifiers", {"question_answer_id": "qa-1"}),
)


def settled(p, session):
    """The view after the background request ended, as the app would ask for it."""
    end = monotonic() + 15
    while monotonic() < end:
        view = p.refresh(session)
        if view["mode"] == "view":
            return view
        sleep(0.05)
    raise AssertionError("No answer arrived")


def test_prisma_docs_search_answers_and_votes_once(data):
    gate = Event()

    def answer(_method, _host, path, *_):
        if path.endswith("/chat/stream/"):
            gate.wait(10)
            return 200, ANSWER
        return 200, {}

    said = {"response": 0}
    effects = {**OPEN, "host.dialog.confirm": lambda _: said, "host.settings.open": True}
    with web(answer) as (origin, seen), port("prisma-docs-search", data, origin, effects) as p:
        session, view = p.open("prisma-docs-search", arguments={"query": " How do I *migrate*? "})
        assert "Waiting" in text(view) and view["root"]["props"]["isLoading"], view
        assert "\\*migrate\\*" in text(view), view
        assert p.refresh(session)["mode"] == "unchanged"
        gate.set()
        view = settled(p, session)
        assert text(view) == "Run `prisma migrate dev` \U0001f642", view
        assert facts(view)["Source"] == "ORM" and facts(view)["Words"] == "5", facts(view)
        assert p.refresh(session)["mode"] == "unchanged"
        assert any(e.get("method") == "invalidate" or "invalidate" in json.dumps(e) for e in p.events), p.events
        _method, host, path, _query, headers, body = seen[0]
        assert host == RELAY and json.loads(body)["query"] == "How do I *migrate*?", seen[0]
        user = {k.lower(): v for k, v in headers.items()}["x-uuid"]
        assert len(user) == 36, headers
        press(p, session, view, "Copy Answer")
        last(p, "host.clipboard.write", text="Run `prisma migrate dev` \U0001f642")
        press(p, session, view, "Open: ORM")
        last(p, "host.shell.open", target="https://www.prisma.io/docs/orm")
        press(p, session, view, "Open Settings")
        last(p, "host.settings.open", section="settings-extensions")
        view = press(p, session, view, "Hide Details")
        assert "metadata" not in view["root"], view
        press(p, session, view, "Good Answer")
        assert len(seen) == 1, "Feedback was sent without a yes"
        said["response"] = 1
        view = press(p, session, view, "Good Answer")
        assert "Feedback sent" in notice(view), view
        assert "Bad Answer" not in [a["title"] for a in view["actions"]], view
        assert len(seen) == 2 and json.loads(seen[1][5]) == {
            "user_identifier": user, "reaction": "upvote", "question_answer": "qa-1"}, seen[1]
        p.dispose(session)
        p.open("prisma-docs-search", arguments={"query": "  "}, error="Type a question")
        session, view = p.open("prisma-docs-search", arguments={"query": "x"}, preferences={"showMetadata": False})
        assert "metadata" not in settled(p, session)["root"]


def test_prisma_docs_search_recovers(data):
    now = {}
    with web(lambda *_: now["answer"]) as (origin, _), port("prisma-docs-search", data, origin) as p:
        now["answer"] = (503, "down")
        session, _ = p.open("prisma-docs-search", arguments={"query": "x"})
        view = settled(p, session)
        assert "No answer" in text(view) and "503" in text(view), view
        for bad, hint in [((401, ""), "401"), ((404, ""), "could not find"), ((429, ""), "rate limiting"), ((200, "<html>"), "sent no answer"), ((200, ""), "sent no answer")]:
            now["answer"] = bad
            press(p, session, view, "Ask Again")
            view = settled(p, session)
            assert hint in text(view), (bad, view)
        now["answer"] = (200, ANSWER[:ANSWER.index("\u241e") + 1])
        press(p, session, view, "Ask Again")
        view = settled(p, session)
        assert "may be incomplete" in text(view), view
        now["answer"] = (200, ANSWER)
        press(p, session, view, "Ask Again")
        view = settled(p, session)
        assert text(view).startswith("Run") and "incomplete" not in text(view), view


# --- Playwright --------------------------------------------------------------------------------

def side_menu(*rows):
    out = '<nav><a href=/>Home</a></nav><ul class="theme-doc-sidebar-menu menu__list">'
    for kind, level, href, title, *folded in rows:
        base = "theme-doc-sidebar-item"
        extra = " menu__list-item--collapsed" if folded else ""
        out += f'<li class="{base}-{kind} {base}-{kind}-level-{level}{extra}"><a href={href}>{title}</a>'
    return out + "</ul>"


PLAYWRIGHT = {
    "playwright.dev/docs/intro": side_menu(
        ("category", 1, "/docs/intro", "Getting Started"), ("link", 2, "/docs/intro", "Installation"),
        ("link", 2, "/docs/writing-tests", "Writing tests"), ("category", 1, "/docs/docker", "Integrations", True),
        ("link", 1, "/docs/release-notes", "Release notes")),
    "playwright.dev/docs/docker": side_menu(
        ("category", 1, "/docs/intro", "Getting Started", True), ("category", 1, "/docs/docker", "Integrations"),
        ("link", 2, "/docs/docker", "Docker")),
    "playwright.dev/docs/api/class-playwright": side_menu(
        ("category", 1, "/docs/api/class-playwright", "API reference"), ("category", 2, "/docs/api/class-page", "Classes"),
        ("link", 3, "/docs/api/class-page", "Page")),
}


def test_playwright_docs_searches_and_opens(data):
    with web(site(PLAYWRIGHT)) as (origin, _), port("playwright-docs", data, origin) as p:
        session, view = p.open("playwright-docs")
        assert titles(view) == ["Installation", "Writing tests", "Docker", "Page", "Release notes"], titles(view)
        assert sections(view) == ["Getting Started", "Integrations", "API reference: Classes", "More"], view
        view = p.search(session, "docker")
        assert titles(view) == ["Docker"], view
        press(p, session, view, "Open in Browser")
        last(p, "host.shell.open", target="https://playwright.dev/docs/docker")
        press(p, session, view, "Copy URL")
        last(p, "host.clipboard.write", text="https://playwright.dev/docs/docker")
        view = handles_odd_searches(p, session, "Page")


def test_playwright_docs_recovers(data):
    list_fails_then_recovers("playwright-docs", "playwright-docs", data, PLAYWRIGHT, "Docker")


# --- dbt ---------------------------------------------------------------------------------------

ALGOLIA = "57zwaoqc7f-dsn.algolia.net"
HITS = {"hits": [
    {"objectID": "1", "url": "https://docs.getdbt.com/docs/models#sql", "hierarchy": {"lvl0": "Build", "lvl1": "Models", "lvl2": "SQL &amp; more"}},
    {"objectID": "2", "url": "javascript:alert(1)", "hierarchy": {"lvl0": "Bad"}},
]}
DBT_PAGE = "<p>x</p><pre><code><div class=token-line>select 1<br/></div><div class=token-line>from {{ ref('a') }}<br/></div></code></pre><pre><code>dbt run</code></pre>"


def test_dbt_index_searches_and_copies_code(data):
    pages = {"docs.getdbt.com/docs/models": DBT_PAGE}

    def answer(method, host, path, query, headers, body):
        if host == ALGOLIA:
            return (200, {"hits": []}) if json.loads(body)["query"] == "zzz" else (200, HITS)
        return site(pages)(method, host, path)

    with web(answer) as (origin, seen), port("dbt-documentation", data, origin) as p:
        session, view = p.open("index")
        view = p.search(session, "\u043c\u043e\u0434\u0435\u043b\u0438 \U0001f642")
        assert seen[-1][0] == "POST" and json.loads(seen[-1][5])["query"] == "\u043c\u043e\u0434\u0435\u043b\u0438 \U0001f642", seen
        assert titles(view) == ["SQL & more"] and items(view)[0]["subtitle"] == "Build \u203a Models", view
        press(p, session, view, "Open in Browser")
        last(p, "host.shell.open", target="https://docs.getdbt.com/docs/models#sql")
        code = press(p, session, view, "Show Code Snippets")
        assert len(items(code)) == 2 and code["root"]["props"]["isShowingDetail"], code
        press(p, session, code, "Copy Code")
        last(p, "host.clipboard.write", text="select 1\nfrom {{ ref('a') }}")
        full = press(p, session, code, "Show Full Size", items(code)[1])
        assert text(full) == "```\ndbt run\n```", full
        code = back(p, session, full)
        code = p.search(session, "ref")
        assert titles(code) == ["select 1 from {{ ref('a') }}"], code
        assert titles(back(p, session, code)) == ["SQL & more"]
        assert titles(p.search(session, "zzz"), "List.EmptyView") == ["No matches"]


def test_dbt_index_recovers(data):
    now = {"answer": (503, "down")}
    with web(lambda *_: now["answer"]) as (origin, _), port("dbt-documentation", data, origin) as p:
        session, view = p.open("index")
        assert "HTTP 503" in items(view, "List.EmptyView")[0]["description"], view
        for bad in [(403, "no"), (404, ""), (429, ""), (200, "{ not"), (200, "{}")]:
            now["answer"] = bad
            view = press(p, session, view, "Refresh")
            assert titles(view, "List.EmptyView") == ["Could not load the list"], (bad, view)
        now["answer"] = (200, HITS)
        view = press(p, session, view, "Refresh")
        assert titles(view) == ["SQL & more"], view
        now["answer"] = (500, "")
        code = press(p, session, view, "Show Code Snippets")
        assert "HTTP 500" in items(code, "List.EmptyView")[0]["description"], code
        now["answer"] = (200, "<p>nothing")
        code = press(p, session, code, "Refresh")
        assert titles(code, "List.EmptyView") == ["This page has no code snippets"], code
        now["answer"] = (200, DBT_PAGE)
        assert len(items(press(p, session, code, "Refresh"))) == 2


# --- SQL ---------------------------------------------------------------------------------------

def test_sql_lookup_searches_switches_and_copies(data):
    with port("sql-reference-search", data) as p:
        session, view = p.open("sql-lookup", preferences={"preferredDialect": "mysql"})
        assert menu(view)["props"]["value"] == "mysql" and "ILIKE" not in titles(view), view
        assert len(items(view)) > 50 and sections(view)[0] == "Keywords", view
        view = p.search(session, "group_concat")
        assert titles(view)[0] == "STRING_AGG", titles(view)
        press(p, session, view, "Copy MySQL Syntax", items(view)[0])
        assert "SEPARATOR" in p.calls[-1][1]["text"], p.calls
        view = choose(p, session, view, "postgres")
        assert "ILIKE" in titles(p.search(session, "ilike"))
        page = press(p, session, p.search(session, "upsert"), "Show Full Description")
        assert "ON CONFLICT" in text(page) and "MERGE" not in text(page), page
        press(p, session, page, "Copy PostgreSQL Example")
        assert p.calls[-1][1]["text"].startswith("INSERT INTO settings"), p.calls
        page = press(p, session, page, "Compare All Databases")
        assert all(word in text(page) for word in ["ON CONFLICT", "ON DUPLICATE KEY", "MERGE"]), page
        page = press(p, session, page, "View as T-SQL")
        assert "MERGE" in text(page) and "ON CONFLICT" not in text(page), page
        page = press(p, session, page, "Show TRANSACTIONS")
        assert "BEGIN TRANSACTION" in text(page), page
        assert titles(back(p, session, page)) == ["Upsert"]
        view = press(p, session, p.search(session, ""), "Show Only Patterns")
        assert sections(view) == ["Patterns"], view
        assert "LIKE" in titles(press(p, session, view, "Show All Types"))
        view = handles_odd_searches(p, session, "LIKE")
        p.dispose(session)
    with port("sql-reference-search", data) as p:
        _, view = p.open("sql-lookup", preferences={"preferredDialect": "mysql"})
        assert menu(view)["props"]["value"] == "postgres", "The last choice was not kept"


# --- Rust --------------------------------------------------------------------------------------

def links(*pairs):
    return "<a href=\"index.html\">Crate</a>" + "".join(f'<li><a href="{href}">{name}</a></li>' for href, name in pairs)


VEC = "doc.rust-lang.org/std/vec/struct.Vec.html"
RUST = {
    "doc.rust-lang.org/std/index.html": '<dt><a class="mod" href="vec/index.html">vec</a></dt><dt><a class="primitive" href="primitive.str.html">str</a></dt>',
    "doc.rust-lang.org/std/all.html": links(("vec/struct.Vec.html", "vec::Vec"), ("macro.println.html", "println"), *((f"f/fn.f{n}.html", f"f::f{n}") for n in range(150))),
    "doc.rust-lang.org/core/all.html": links(("vec/struct.Vec.html", "vec::Vec"), ("u8/constant.MAX.html", "u8::MAX")),
    "doc.rust-lang.org/alloc/all.html": links(),
    VEC: '<main><div class="docblock"><p>A growable array. See <a href="../slice/index.html">slice</a>.</p><pre class="rust"><code>let v = vec![1];</code></pre></div><div class="docblock">Method</div></main>',
}


def test_rust_search_std_finds_reads_and_keeps_favorites(data):
    with web(site(RUST)) as (origin, seen), port("rust-docs", data, origin) as p:
        session, view = p.open("search-std")
        assert titles(view) == ["vec"] and sections(view) == ["Standard Library Modules"], view
        view = p.search(session, "std::vec::Vec")
        assert titles(view) == ["Vec"], view
        page = press(p, session, view, "Show Details")
        assert "[slice](https://doc.rust-lang.org/std/slice/index.html)" in text(page), page
        assert "```rust\nlet v = vec![1];\n```" in text(page) and "Method" not in text(page), page
        assert facts(page)["Type"] == "struct" and facts(page)["Path"] == "vec::Vec", facts(page)
        press(p, session, page, "Copy Path")
        last(p, "host.clipboard.write", text="vec::Vec")
        view = back(p, session, page)
        reply = press(p, session, view, "Add to Favorites")
        assert "Added to favorites" in notice(reply), reply
        press(p, session, p.search(session, "u8 max"), "Open in Browser")
        last(p, "host.shell.open", target="https://doc.rust-lang.org/core/u8/constant.MAX.html")
        view = p.search(session, "")
        assert sections(view) == ["Favorites", "Recent", "Standard Library Modules"], sections(view)
        assert titles(view) == ["Vec", "MAX", "Vec", "vec"], titles(view)
        many = p.search(session, "f::f")
        assert len(items(many)) == 100 and many["root"]["props"]["pagination"]["hasMore"], len(items(many))
        assert len(items(more(p, session))) == 150
        view = handles_odd_searches(p, session, "vec")
        p.dispose(session)
        assert len(seen) == 5, [call[2] for call in seen]
    with port("rust-docs", data, "http://127.0.0.1:9") as p:
        session, view = p.open("search-std")
        assert sections(view)[0] == "Favorites", "Favourites or the list were not kept"
        assert "Removed" in notice(press(p, session, view, "Remove from Favorites"))
        assert sections(p.search(session, ""))[0] == "Recent"


def test_rust_search_std_recovers(data):
    list_fails_then_recovers("rust-docs", "search-std", data, RUST, "vec")


def test_rust_page_failure_recovers(data):
    pages = {**RUST, VEC: (500, "down")}
    with web(site(pages)) as (origin, _), port("rust-docs", data, origin) as p:
        session, _ = p.open("search-std")
        page = press(p, session, p.search(session, "vec::Vec"), "Show Details")
        assert "Could not load this page" in text(page) and "HTTP 500" in text(page), page
        pages[VEC] = RUST[VEC]
        assert "growable" in text(press(p, session, page, "Refresh"))


# --- devenv ------------------------------------------------------------------------------------

ADA = "devenv.sh/languages/ada/index.md"
DEVENV = {
    "devenv.sh/llms.txt": "# devenv\n- [Getting Started](https://devenv.sh/getting-started/index.md): Install it.\n"
                          "- [Overview](https://devenv.sh/languages/index.md)\n- [ada](https://devenv.sh/languages/ada/index.md)\n"
                          "- [News](https://devenv.sh/blog/2025/news/index.md)\n",
    ADA: "# Ada\n\n### languages.ada.enable\n\nTurns on tools, see [inputs](/inputs/).\n\n*Type:* boolean\n\n*Default:*\n\n```nix\nfalse\n```\n\n"
         "### languages.ada.package\n\nThe compiler.\n\n*Type:* package\n",
    "devenv.sh/getting-started/index.md": "# Getting Started\n\n<div>\nRun \U0001f642 [this](#run).\n</div>\n",
}


def test_devenv_docs_reads_pages_and_options(data):
    with web(site(DEVENV)) as (origin, seen), port("devenv-docs", data, origin) as p:
        session, view = p.open("search-devenv-docs", preferences={"githubToken": "test-token-value"})
        assert titles(view) == ["Getting Started", "Languages Overview", "Ada"], titles(view)
        page = press(p, session, view, "Read Page")
        assert "[this](https://devenv.sh/getting-started/#run)" in text(page) and "<div>" not in text(page), page
        press(p, session, page, "Open on devenv.sh")
        last(p, "host.shell.open", target="https://devenv.sh/getting-started/")
        view = choose(p, session, back(p, session, page), "Languages")
        assert titles(view) == ["Languages Overview", "Ada"], view
        options = press(p, session, view, "View Options", row(view, "Ada"))
        assert titles(options) == ["languages.ada.enable", "languages.ada.package"], options
        assert items(options)[0]["accessories"] == [{"text": "Type: boolean"}, {"text": "Default: false"}], options
        press(p, session, options, "Copy Option Name")
        last(p, "host.clipboard.write", text="languages.ada.enable")
        assert titles(p.search(session, "package")) == ["languages.ada.package"]
        options = p.search(session, "")
        option = press(p, session, options, "View Option")
        assert facts(option) == {"Type": "boolean", "Default": "false"}, option
        assert "https://devenv.sh/inputs/" in text(option) and "compiler" not in text(option), option
        press(p, session, option, "Copy URL")
        last(p, "host.clipboard.write", text="https://devenv.sh/languages/ada/#languagesadaenable")
        assert titles(back(p, session, back(p, session, option))) == ["Languages Overview", "Ada"]
        view = handles_odd_searches(p, session, "Ada")
        assert "test-token-value" not in json.dumps([list(map(str, call)) for call in seen]), "The token was sent"


def test_devenv_docs_recovers(data):
    list_fails_then_recovers("devenv-docs", "search-devenv-docs", data, DEVENV, "Ada")


def test_devenv_page_failure_recovers(data):
    pages = {**DEVENV, ADA: (404, "")}
    with web(site(pages)) as (origin, _), port("devenv-docs", data, origin) as p:
        session, view = p.open("search-devenv-docs")
        failed = press(p, session, view, "View Options", row(view, "Ada"))
        assert titles(failed, "List.EmptyView") == ["Could not load the list"], failed
        view = back(p, session, failed)
        page = press(p, session, view, "Read Page", row(view, "Ada"))
        assert "Could not load this page" in text(page), page
        pages[ADA] = DEVENV[ADA]
        assert "languages.ada.enable" in text(press(p, session, page, "Refresh"))


# --- Fumadocs ----------------------------------------------------------------------------------

def tree_page(*children):
    data = 'x:{"tree":' + json.dumps({"type": "root", "name": "Docs", "children": list(children)}) + "}"
    cut = len(data) // 2
    return "".join(f"<script>self.__next_f.push([1,{json.dumps(piece)}])</script>" for piece in (data[:cut], data[cut:]))


def leaf(name, url):
    return {"type": "page", "name": name, "url": url, "description": "About " + name}


FUMA_TREE = tree_page(
    {"type": "folder", "name": "Framework", "root": "framework", "children": [
        leaf("Quick Start", "/docs"), {"type": "separator", "name": "Guides"}, leaf("Search \U0001f642", "/docs/search")]},
    {"type": "folder", "name": "UI", "root": True, "children": [leaf("Overview", "/docs/ui"), leaf("Themes", "/docs/ui/theme")]})
FUMA = {"www.fumadocs.dev/docs": FUMA_TREE, "www.fumadocs.dev/docs/ui": FUMA_TREE,
        "docs.example.com/guide": '<aside id="nd-sidebar"><p>Start</p><a href="/guide">Welcome</a><a href="/guide/next">Next</a></aside>'}


def test_fumadocs_search_documentation(data):
    with web(site(FUMA)) as (origin, seen), port("fumadocs", data, origin) as p:
        session, view = p.open("search-documentation")
        assert titles(view) == ["Quick Start", "Search \U0001f642"] and sections(view) == ["Guides"], view
        assert choices(view) == ["Framework", "Fumadocs UI", "Fumadocs Core", "Fumadocs MDX", "Fumadocs CLI"], view
        view = choose(p, session, view, "Fumadocs UI")
        assert titles(view) == ["Overview", "Themes"], view
        press(p, session, view, "Open in Browser", row(view, "Themes"))
        last(p, "host.shell.open", target="https://www.fumadocs.dev/docs/ui/theme")
        press(p, session, view, "Copy URL")
        last(p, "host.clipboard.write", text="https://www.fumadocs.dev/docs/ui")
        view = handles_odd_searches(p, session, "Themes")
        p.dispose(session)
        requests = len(seen)
        _, view = p.open("search-documentation")
        assert menu(view)["props"]["value"] == "Fumadocs UI" and len(seen) == requests, "The source was not kept"


def test_fumadocs_search_documentation_recovers(data):
    list_fails_then_recovers("fumadocs", "search-documentation", data, FUMA, "Quick Start")


def test_fumadocs_manage_docs(data):
    said = {"response": 0}
    effects = {**OPEN, "host.dialog.confirm": lambda _: said}
    with web(site(FUMA)) as (origin, _), port("fumadocs", data, origin, effects) as p:
        session, view = p.open("manage-docs")
        assert len(items(view)) == 5 and items(view)[0]["subtitle"] == "https://www.fumadocs.dev/docs", view
        press(p, session, view, "Open in Browser")
        last(p, "host.shell.open", target="https://www.fumadocs.dev/docs")
        view = press(p, session, view, "Hide Documentation")
        assert "Show Documentation" in [a["title"] for a in view["actions"]], view

        form = press(p, session, view, "Add New Documentation")
        assert [f["id"] for f in items(form, "Form.TextField")] == ["name", "url"], form
        save = action(form, "Add Documentation")
        p.act(session, save, name="", url="https://docs.example.com/guide", error="Enter a name")
        p.act(session, save, name="Mine", url="docs.example.com", error="Enter a full URL")
        p.act(session, save, name="fumadocs ui", url="https://docs.example.com", error="already exists")
        view = p.act(session, save, name=" \u041c\u043e\u0438 \U0001f642 ", url="https://docs.example.com/guide")
        mine = "\u041c\u043e\u0438 \U0001f642"
        assert titles(view)[-1] == mine and "added" in notice(view), view

        other, found = p.open("search-documentation")
        assert "Framework" not in choices(found) and mine in choices(found), found
        found = choose(p, other, found, mine)
        assert titles(found) == ["Welcome", "Next"] and sections(found) == ["Start"], found
        p.dispose(other)

        press(p, session, view, "Delete Documentation", row(view, mine))
        assert p.calls[-1][0] == "host.dialog.confirm" and mine in p.calls[-1][1]["detail"], p.calls
        view = p.search(session, "")
        assert mine in titles(view), "Deleted without a yes"
        said["response"] = 1
        view = press(p, session, view, "Delete Documentation", row(view, mine))
        assert len(items(view)) == 5 and mine not in titles(view), view
        for title in titles(view):
            view = press(p, session, view, "Delete Documentation", row(view, title))
        assert titles(view, "List.EmptyView") == ["No documentation sources"], view
        _, empty = p.open("search-documentation")
        assert titles(empty, "List.EmptyView") == ["No documentation sources"], empty
        said["response"] = 0
        press(p, session, view, "Reset to Defaults")
        view = p.search(session, "")
        assert not titles(view), "Reset without a yes"
        said["response"] = 1
        view = press(p, session, view, "Reset to Defaults")
        assert len(items(view)) == 5 and all(i["accessories"][0] in ({"text": "Visible"}, {"tag": "Visible"}) for i in items(view)), view


# --- WebGlossary -------------------------------------------------------------------------------

ARIA = "webglossary.info/terms/aria/"
GLOSSARY = {
    "webglossary.info/terms/": "<header><a href=/terms/>Terms</a></header><main><ol><li><a href=/terms/aria/>ARIA</a>"
                               "<li><a href=/terms/box-model/>Box &amp; Model</a></ol></main>",
    ARIA: "<main><ul><li>Accessible *names* for <a href=https://www.w3.org/>the web</a></ul><ol><li>Related terms: "
          "<a href=/terms/box-model/>Box Model</a><li>Previous term: <a href=/terms/zed/>Zed</a></ol></main>",
    "webglossary.info/terms/box-model/": "<main><ul><li>Boxes</ul></main>",
}


def test_search_webglossary_reads_definitions(data):
    with web(site(GLOSSARY)) as (origin, _), port("webglossary-search", data, origin) as p:
        session, view = p.open("search-webglossary")
        assert titles(view) == ["ARIA", "Box & Model"], view
        page = press(p, session, view, "Show Definition")
        assert "Accessible \\*names\\* for [the web](https://www.w3.org/)" in text(page), page
        assert "Zed" not in json.dumps(page), page
        page = press(p, session, page, 'Show "Box Model"')
        assert "Boxes" in text(page), page
        view = back(p, session, page)
        assert titles(view) == ["ARIA", "Box & Model"], view
        press(p, session, view, "Open Definition in Browser")
        last(p, "host.shell.open", target="https://webglossary.info/terms/aria/")
        press(p, session, view, "Copy Definition URL")
        last(p, "host.clipboard.write", text="https://webglossary.info/terms/aria/")
        view = p.search(session, "\u0441\u0435\u0442\u044c / x")
        assert titles(view, "List.EmptyView") == ["No matches"], view
        press(p, session, view, "Search the Full Text")
        last(p, "host.shell.open", target="https://webglossary.info/search/%D1%81%D0%B5%D1%82%D1%8C%20%2F%20x")
        view = handles_odd_searches(p, session, "ARIA")


def test_search_webglossary_recovers(data):
    list_fails_then_recovers("webglossary-search", "search-webglossary", data, GLOSSARY, "ARIA")


def test_webglossary_page_failure_recovers(data):
    pages = {**GLOSSARY, ARIA: (500, "")}
    with web(site(pages)) as (origin, _), port("webglossary-search", data, origin) as p:
        session, view = p.open("search-webglossary")
        page = press(p, session, view, "Show Definition")
        assert "Could not load this definition" in text(page), page
        pages[ARIA] = "<p>moved"
        page = press(p, session, page, "Refresh")
        assert "no definition" in text(page), page
        pages[ARIA] = GLOSSARY[ARIA]
        assert "Accessible" in text(press(p, session, page, "Refresh"))


# --- Typst -------------------------------------------------------------------------------------

def package(name, version, **more):
    return {"name": name, "version": version, "authors": ["Ann <ann@mail.example>"], "license": "MIT",
            "description": f"About {name}", "updatedAt": 1735689600, **more}


README = "packages.typst.org/preview/readmes/cetz-0.10.0.md"
TYPST = {
    "packages.typst.org/preview/index.json": [
        package("cetz", "0.9.0"), package("cetz", "0.10.0", repository="https://github.com/x/cetz", categories=["visualization"]),
        package("basic-resume", "0.2.0", template={"path": "template"}, keywords=["cv"])],
    README: "<h1>CeTZ</h1>\n\n![logo](logo.png) Draw \U0001f642 [docs](https://cetz.example/)\n",
}


def test_search_typst_universe_finds_and_copies(data):
    with web(site(TYPST)) as (origin, _), port("typst-universe", data, origin) as p:
        session, view = p.open("search-typst-universe")
        assert titles(view) == ["cetz", "basic-resume"], view
        assert "mail.example" not in json.dumps(view), "An e-mail address is shown"
        press(p, session, view, "Copy Import", row(view, "cetz"))
        last(p, "host.clipboard.write", text='#import "@preview/cetz:0.10.0": *')
        press(p, session, view, "Open Repository")
        last(p, "host.shell.open", target="https://github.com/x/cetz")
        page = press(p, session, view, "Show Details")
        assert text(page).startswith("# CeTZ") and "logo" not in text(page) and "[docs](https://cetz.example/)" in text(page), page
        assert facts(page) == {"Authors": "Ann", "Version": "0.10.0", "License": "MIT", "Categories": "visualization",
                               "Updated": "2025-01-01", "Repository": "Open repository"}, facts(page)
        view = choose(p, session, back(p, session, page), "templates")
        assert titles(view) == ["basic-resume"], view
        press(p, session, view, "Copy Template Command")
        last(p, "host.clipboard.write", text="typst init @preview/basic-resume:0.2.0")
        press(p, session, view, "Open in Typst Universe")
        last(p, "host.shell.open", target="https://typst.app/universe/package/basic-resume")
        page = press(p, session, view, "Show Details")
        assert "Could not load the description" in text(page) and "could not find" in text(page), page
        view = choose(p, session, back(p, session, page), "all")
        assert titles(p.search(session, "cv")) == ["basic-resume"]
        view = handles_odd_searches(p, session, "cetz")


def test_search_typst_universe_recovers(data):
    list_fails_then_recovers("typst-universe", "search-typst-universe", data, TYPST, "cetz")


if __name__ == "__main__":
    run(globals())
