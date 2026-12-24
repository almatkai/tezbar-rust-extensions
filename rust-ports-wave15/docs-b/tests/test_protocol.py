"""Protocol tests for the docs-b lane. Run through tools/verify.py."""
import base64
import json
import os
from pathlib import Path
import struct
import sys

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OPEN, COPY = "host.shell.open", "host.clipboard.write"
BASIC = {OPEN: True, COPY: True}
RETAINED = {"host.tray.set": True, "host.tray.remove": True,
            "host.background.retain": lambda p: {"retained": True, "key": p["key"]},
            "host.background.release": lambda p: {"retained": False, "key": p["key"]}}


def last(port, method):
    return [params for name, params in port.calls if name == method][-1]


def opened(port):
    return last(port, OPEN)["target"]


def copied(port):
    return last(port, COPY)["text"]


def notice(view):
    return " ".join((e.get("title") or "") + (e.get("message") or "") for e in view.get("effects") or [])


def empty(view, kind="List.EmptyView"):
    return items(view, kind)[0]


def panel(view, title):
    """Markdown beside the row called `title`."""
    row = next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == title)
    return row["children"][0]["props"]["markdown"]


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def choose(port, session, view, value, kind="List"):
    """Picks an entry of the dropdown in the search bar."""
    picker = view["root"]["props"]["searchBarAccessory"]
    values = [n["props"]["value"] for n in nodes(picker) if n["type"].endswith("Dropdown.Item")]
    assert value in values, values
    hook = picker["props"].get("actionId") or picker["props"].get("onChange")
    return port.act(session, hook, value=value)


# ---- Code Wiki and Zread ------------------------------------------------------------------------

def test_code_wiki(data):
    tab = {"TEZBAR_PORT_FIXTURE_TAB": "https://github.com/owner/project/issues?q=1"}
    with Port(BINS, LANE, "code-wiki", data, BASIC, env=tab) as port:
        _, reply = port.open("open-page", arguments={"url": "github.com/rust-lang/rust"})
        assert reply["mode"] == "no-view" and opened(port) == "https://codewiki.google/github.com/rust-lang/rust"
        port.open("open-page")
        assert opened(port) == "https://codewiki.google/github.com/owner/project"
        count = len(port.calls)
        port.open("open-page", arguments={"url": "просто текст"}, error="not a repository")
        port.open("search-repos", arguments={"query": " "}, error="Type what to search for")
        assert len(port.calls) == count
        port.open("search-repos", arguments={"query": "c++ 😀"})
        assert opened(port) == "https://codewiki.google/search?q=c%2B%2B+%F0%9F%98%80"
    with Port(BINS, LANE, "code-wiki", data, BASIC) as port:
        port.open("open-page", error="No open web page")


@mac_only
def test_code_wiki_asks_the_browser_of_the_mac(data):
    tools = FakeTools(data, osascript='print("https://github.com/owner/project")')
    with Port(BINS, LANE, "code-wiki", data, BASIC, env={"TEZBAR_PORT_FIXTURE_TAB": "live", **tools.env}) as port:
        port.open("open-page")
        assert opened(port) == "https://codewiki.google/github.com/owner/project"


def test_zread(data):
    tab = {"TEZBAR_PORT_FIXTURE_TAB": "https://example.com/not/github"}
    with Port(BINS, LANE, "zread-ai", data, BASIC, env=tab) as port:
        port.open("open-page", arguments={"repoIdentifier": "git@github.com:owner/project.git"})
        assert opened(port) == "https://zread.ai/owner/project"
        port.open("open-page", error="not a GitHub repository")
        port.open("trending-repositories")
        assert opened(port) == "https://zread.ai/trending" and len(port.calls) == 2


# ---- Craft CMS ----------------------------------------------------------------------------------

def craft_page(title, url, kind="Craft CMS 5.x / Reference", html="<p>About <b>it</b>.</p>", links=()):
    return {"id": 1, "title": title, "url": url, "uri": "", "slug": url.rsplit("/", 1)[-1], "type": kind,
            "summaryPlain": "About it.", "summaryHtml": html,
            "docsLinks": [{"title": t, "url": u} for t, u in links]}


GLOSSARY = [
    craft_page("Element", "https://craftcms.com/glossary/element", "Term",
               '<p>See <a href="/glossary/entry">entries</a>.</p>', [("Elements", "https://craftcms.com/docs/5.x/system/elements")]),
    craft_page("Entry", "https://craftcms.com/glossary/entry", "Term"),
    craft_page("404 page", "https://craftcms.com/glossary/404-page", "Term"),
]
CRAFT_PREFERENCES = {"cmsVersion": "5.x", "commerceVersion": "5.x", "viewMode": "rich"}


def test_craft_docs(data):
    broken = {"value": True}

    def routes(method, host, path, query, headers, body):
        if broken["value"]:
            return 503, "down"
        assert host == "craftcms.com", host
        if path == "/api/glossary":
            return 200, GLOSSARY
        assert path == "/api/docs/search", path
        if "nothing" in query:
            return 200, []
        return 200, [
            craft_page("Entries `one`", "https://craftcms.com/docs/5.x/reference/entries"),
            craft_page("Old entries", "https://craftcms.com/docs/4.x/reference/entries", "Craft CMS 4.x / Reference"),
            craft_page("Entry", "https://craftcms.com/glossary/entry", "Term"),
        ]

    with web(routes) as (origin, seen), Port(BINS, LANE, "craft-cms-docs", data, BASIC, origin) as port:
        session, view = port.open("search-docs", preferences=CRAFT_PREFERENCES, arguments={"term": "entries"})
        assert "could not be loaded" in empty(view)["title"], view
        broken["value"] = False
        view = port.act(session, action(view, "Try Again"))
        assert titles(view) == ["Entries one", "Entry"], titles(view)
        assert seen[-1][3] == "query=entries" and "About **it**" in panel(view, "Entries one")
        # Bookmark, copy, open.
        first = items(view)[0]
        view = port.act(session, action(view, "Bookmark", first))
        assert "Bookmarked" in notice(view)
        first = items(view)[0]
        port.act(session, action(view, "Copy URL", first))
        assert copied(port) == "https://craftcms.com/docs/5.x/reference/entries"
        port.act(session, action(view, "Open in Browser", first))
        assert opened(port) == "https://craftcms.com/docs/5.x/reference/entries"
        # One product only.
        view = choose(port, session, view, "cms")
        assert "product=cms&version=5" in seen[-1][3] and titles(view) == ["Entries one"], seen[-1]
        view = port.search(session, "nothing 😀")
        assert empty(view)["title"] == "Nothing found"
        # Saved results stay available without the website.
        broken["value"] = True
        view = port.search(session, "entries")
        assert titles(view) == ["Entries one"] and not view.get("effects")
        view = port.act(session, action(view, "Refresh"))
        assert titles(view) == ["Entries one"] and "saved results" in notice(view)
        broken["value"] = False
        view = choose(port, session, view, "bookmarks")
        assert titles(view) == ["Entries one"]
        view = port.act(session, action(view, "Remove Bookmark"))
        assert empty(view)["title"] == "No matching bookmarks", view


def test_craft_glossary(data):
    with web(lambda *_: (200, GLOSSARY)) as (origin, seen), Port(BINS, LANE, "craft-cms-docs", data, BASIC, origin) as port:
        compact = {**CRAFT_PREFERENCES, "viewMode": "compact"}
        session, view = port.open("search-docs", preferences=compact)
        assert empty(view)["title"] == "Search the Craft docs" and not seen
        view = choose(port, session, view, "glossary")
        assert titles(view, "List.Section") == ["E", "#"] and titles(view) == ["Element", "Entry", "404 page"], titles(view)
        element = items(view)[0]
        port.act(session, action(view, "Docs: Elements", element))
        assert opened(port) == "https://craftcms.com/docs/5.x/system/elements"
        port.act(session, action(view, "Open in Browser", element))
        view = port.act(session, action(view, "View Details", element))
        assert view["root"]["type"] == "Detail"
        view = port.act(session, action(view, "Term: Entry"))
        assert "# Entry" in view["root"]["props"]["markdown"]
        view = port.act(session, action(view, "Back"))
        assert "# Element" in view["root"]["props"]["markdown"]
        view = port.act(session, action(view, "Back"))
        assert view["root"]["type"] == "List" and len(seen) == 1
        # The section is remembered, and the page that was opened is offered under "All Docs".
        session, view = port.open("search-docs", preferences=compact)
        assert len(items(view)) == 3
        view = choose(port, session, view, "all")
        assert titles(view, "List.Section") == ["Recently Opened"] and titles(view) == ["Element"]


def plugin(number, **values):
    return {"id": number, "name": f"Plugin {number}", "handle": f"plugin-{number}", "packageName": f"dev/plugin-{number}",
            "iconUrl": "https://example.com/i.svg", "shortDescription": "Does things", "developerName": "Dev", "developerSlug": "dev",
            "version": "1.2.0", "activeInstalls": 1000 - number, "categoryIds": [1], "keywords": [], "lastUpdate": "2026-05-01T00:00:00Z",
            "url": f"https://plugins.craftcms.com/plugin-{number}", "supportLink": "https://example.com/help",
            "abandoned": False, "cloudTested": False, "supportsGql": False, "ratingAvg": 4.5, "totalReviews": 3,
            "editions": [{"id": 1, "name": "Standard", "handle": "standard", "price": None, "renewalPrice": None, "features": []}], **values}


def test_craft_plugins(data):
    broken = {"value": True}
    paid = [{"id": 2, "name": "Pro", "handle": "pro", "price": 99, "renewalPrice": 49, "features": [{"name": "More_things"}]}]
    store = [plugin(n) for n in range(1, 211)]
    store[0].update(name="Поиск 😀", editions=paid, supportsGql=True, categoryIds=[2])
    store[1]["abandoned"] = True

    def routes(method, host, path, query, headers, body):
        if broken["value"]:
            return 429, "slow down"
        assert host == "api.craftcms.com", host
        if path.endswith("/core-data"):
            return 200, {"categories": [{"id": 1, "title": "Tools"}, {"id": 2, "title": "Search"}]}
        page = int(dict(p.split("=") for p in query.split("&"))["page"])
        return 200, {"totalResults": len(store), "plugins": store[(page - 1) * 200:page * 200]}

    with web(routes) as (origin, seen), Port(BINS, LANE, "craft-cms-docs", data, BASIC, origin) as port:
        session, view = port.open("search-plugins")
        assert "could not be loaded" in empty(view)["title"]
        broken["value"] = False
        view = port.act(session, action(view, "Try Again"))
        found = titles(view, "Grid.Item")
        assert len(found) == 48 and found[:2] == ["Поиск 😀", "Plugin 3"] and view["root"]["props"]["pagination"]["hasMore"], found
        view = more(port, session)
        assert len(items(view, "Grid.Item")) == 96
        view = choose(port, session, view, "paid", "Grid")
        assert titles(view, "Grid.Item") == ["Поиск 😀"] and "From $99" in items(view, "Grid.Item")[0]["subtitle"]
        view = port.act(session, action(view, "View Details"))
        text = json.dumps(view["root"], ensure_ascii=False)
        assert "$99, then $49 a year" in text and "1 May 2026" in text and "Search" in text, text
        port.act(session, action(view, "Copy Shell Command"))
        assert copied(port) == 'composer require "dev/plugin-1:^1.2.0" -w && php craft plugin/install plugin-1'
        port.act(session, action(view, "Copy DDEV Command"))
        assert copied(port).startswith("ddev composer require")
        port.act(session, action(view, "Open in Plugin Store"))
        assert opened(port) == "https://plugins.craftcms.com/plugin-1"
        view = port.act(session, action(view, "Back to Plugins"))
        view = choose(port, session, view, "cat:1", "Grid")
        view = port.search(session, "PLUGIN-210")
        assert titles(view, "Grid.Item") == ["Plugin 210"]
        view = port.search(session, "ничего")
        assert empty(view, "Grid.EmptyView")["title"] == "No plugins found"
        broken["value"] = True
        view = port.search(session, "")
        view = port.act(session, action(view, "Refresh Plugins"))
        assert "saved plugin list" in notice(view) and items(view, "Grid.Item")


# ---- CoCart -------------------------------------------------------------------------------------

DOCS = "https://docs.cocartapi.com"
COCART = f"""# Quick Start
Source: {DOCS}/getting-started/core/quick-start

Learn how to create a cart.

<Tip>
  Read [this](/overview/faq) первым 😀
</Tip>

# Get cart
Source: {DOCS}/api-reference/v2/cart/get-cart

api-reference/v2/spec.yaml get /cart
Returns the cart.

# Get Cart
Source: {DOCS}/api-reference/v1/cart/get-cart

api-reference/v1/gone.yaml get /get-cart
The old cart.

# Error Codes
Source: {DOCS}/api-reference/v1/error-codes

| HTTP Code | Error Code | Error Message |
| --------- | ---------- | ------------- |
| 401 | `cocart_cannot_read_cart` | Cannot read cart! |
| 404 | `cocart_product_missing` | Product not found! |

# Action hooks
Source: {DOCS}/documentation/developers/actions

### `cocart_init`

Fires once CoCart has loaded.

```php
add_action( 'cocart_init', 'mine' );
```

# Functions
Source: {DOCS}/documentation/developers/functions

## `cocart_count_carts_active()`

Counts active carts.

# CoCart Core Updates
Source: {DOCS}/updates/core

<Update label="May 2026" description="v5.0">
  ## Faster
</Update>

# CoCart Core v4
Source: {DOCS}/breaking-changes/core-v4

Things that changed.
"""
COCART_SPEC = """
paths:
  /cart:
    get:
      parameters:
        - {name: cart_key, in: query, description: Which cart, schema: {type: string}}
      responses:
        "200": {content: {application/json: {schema: {$ref: "#/components/schemas/Cart"}}}}
components:
  schemas:
    Cart: {type: object, properties: {cart_hash: {type: string}}}
"""


def cocart_routes(broken):
    def routes(method, host, path, query, headers, body):
        if broken["value"]:
            return 500, "down"
        assert host == "docs.cocartapi.com", host
        return {"/llms-full.txt": (200, COCART), "/api-reference/v2/spec.yaml": (200, COCART_SPEC)}.get(path, (404, "no"))
    return routes


def test_cocart_docs(data):
    broken = {"value": True}
    with web(cocart_routes(broken)) as (origin, seen), Port(BINS, LANE, "cocart-docs", data, BASIC, origin) as port:
        session, view = port.open("search-docs")
        assert "could not be loaded" in empty(view)["title"]
        broken["value"] = False
        view = port.act(session, action(view, "Try Again"))
        assert titles(view)[0] == "Quick Start" and "Error Codes" not in titles(view), titles(view)
        assert f"[this]({DOCS}/overview/faq) первым 😀" in panel(view, "Quick Start")
        view = choose(port, session, view, "legacy")
        assert titles(view) == ["Get Cart", "Error Codes"]
        # A search covers every page.
        view = port.search(session, "cart returns")
        assert titles(view) == ["Get cart"]
        view = port.search(session, "quick")
        first = items(view)[0]
        port.act(session, action(view, "Copy Title", first))
        assert copied(port) == "Quick Start"
        port.act(session, action(view, "Open in Browser", first))
        assert opened(port) == f"{DOCS}/getting-started/core/quick-start"
        view = port.act(session, action(view, "Read Here", first))
        assert view["root"]["type"] == "Detail"
        view = port.act(session, action(view, "Back"))
        view = port.search(session, "ничего")
        assert empty(view)["title"] == "Nothing found"
        broken["value"] = True
        view = port.act(session, action(view, "Refresh Docs"))
        assert "saved docs" in notice(view)

        _, view = port.open("browse-endpoints")
        assert titles(view) == ["Get cart"] and items(view)[0]["accessories"] == [{"tag": "GET"}]
        text = panel(view, "Get cart")
        assert "`cart_key` (string, query): Which cart" in text and "`cart_hash` (string)" in text, text

        session, view = port.open("search-hooks-filters")
        assert titles(view) == ["cocart_init", "cocart_count_carts_active()"]
        port.act(session, action(view, "Copy Example Code"))
        assert copied(port) == "add_action( 'cocart_init', 'mine' );"
        view = choose(port, session, view, "Functions")
        port.act(session, action(view, "Copy Name"))
        assert copied(port) == "cocart_count_carts_active()"

        session, view = port.open("search-error-codes")
        assert titles(view, "List.Section") == ["HTTP 401", "HTTP 404"]
        view = choose(port, session, view, "HTTP 404")
        port.act(session, action(view, "Copy Error Code"))
        assert copied(port) == "cocart_product_missing"
        port.act(session, action(view, "Copy Message"))
        assert copied(port) == "Product not found!"

        session, view = port.open("whats-new")
        assert titles(view) == ["CoCart Core v4", "CoCart Core Updates"], titles(view)
        assert "## May 2026 · v5.0\n\n## Faster" in panel(view, "CoCart Core Updates")
        view = choose(port, session, view, "Updates")
        assert titles(view) == ["CoCart Core Updates"]


def test_cocart_recent_and_links(data):
    broken = {"value": False}
    with web(cocart_routes(broken)) as (origin, seen), Port(BINS, LANE, "cocart-docs", data, BASIC, origin) as port:
        session, view = port.open("recent-docs")
        assert titles(view, "List.Section") == ["Quick Access"] and titles(view) == ["Quick Start", "Get cart"], titles(view)
        view = port.act(session, action(view, "Open in Browser", items(view)[1]))
        assert opened(port) == f"{DOCS}/api-reference/v2/cart/get-cart"
        assert titles(view, "List.Section") == ["Recently Opened", "Quick Access"]
        assert items(view)[0]["accessories"] == [{"text": "just now"}]
        view = choose(port, session, view, "docs")
        assert empty(view)["title"] == "No recent pages"
        view = choose(port, session, view, "endpoints")
        view = port.act(session, action(view, "Clear Recent Pages"))
        assert not items(view)

        session, view = port.open("quick-links")
        assert len(items(view)) == 10
        port.act(session, action(view, "Open in Browser", items(view)[0]))
        assert opened(port) == DOCS + "/"
        port.act(session, action(view, "Copy URL", items(view)[-1]))
        assert copied(port) == "https://wordpress.org/plugins/cart-rest-api-for-woocommerce/"


def test_cocart_menu_bar(data):
    broken = {"value": False}
    with web(cocart_routes(broken)) as (origin, seen), Port(BINS, LANE, "cocart-docs", data, {**BASIC, **RETAINED}, origin) as port:
        _, reply = port.open("menu-bar")
        assert reply["mode"] == "no-view" and [name for name, _ in port.calls] == ["host.tray.set", "host.background.retain"]
        menu = {i["title"]: i["id"] for i in last(port, "host.tray.set")["items"]}
        assert list(menu)[:3] == ["Quick Access", "Quick Start", "GET Get cart"], menu
        assert (LANE / "cocart-docs" / last(port, "host.tray.set")["icon"]).is_file()
        port.request("background.event", resourceId="menu-bar", actionId=menu["GET Get cart"])
        assert opened(port) == f"{DOCS}/api-reference/v2/cart/get-cart"
        assert last(port, "host.tray.set")["items"][0]["title"] == "Recently Opened"
        port.request("background.event", resourceId="menu-bar", actionId=menu["Open Documentation"])
        assert opened(port) == DOCS + "/"
        broken["value"] = True
        port.request("background.event", resourceId="menu-bar", actionId=menu["Refresh"])
        port.request("background.event", resourceId="menu-bar", actionId="gone", error="no longer in the menu")
        port.request("background.event", resourceId="menu-bar", actionId=menu["Remove CoCart Docs"])
        assert [name for name, _ in port.calls][-2:] == ["host.background.release", "host.tray.remove"]
    # A restart of the app hands the lease back.
    with Port(BINS, LANE, "cocart-docs", data, {**BASIC, **RETAINED}, "http://127.0.0.1:9") as port:
        assert port.request("background.activate", key="menu-bar", data={}) is True
        assert last(port, "host.tray.set")["items"][0]["title"] == "Recently Opened"
    # Without the lease nothing stays behind.
    effects = {**RETAINED, "host.background.retain": {"retained": False}}
    with Port(BINS, LANE, "cocart-docs", data, effects, "http://127.0.0.1:9") as port:
        port.open("menu-bar", error="could not keep the menu running")
        assert port.calls[-1][0] == "host.tray.remove"


# ---- Pianoman -----------------------------------------------------------------------------------

def test_pianoman(data):
    with Port(BINS, LANE, "pianoman", data, BASIC) as port:
        session, view = port.open("pianoman-chord")
        assert len(items(view)) >= 12
        view = port.act(session, action(view, "Show Chords", next(i for i in items(view) if i["title"] == "C")))
        assert view["root"]["type"] == "Grid"
        minor = next(i for i in items(view, "Grid.Item") if "Cm7" in i["keywords"])
        assert minor["content"].startswith("data:image/svg+xml;base64,")
        port.act(session, action(view, "Copy Notes", minor))
        assert copied(port) == "C Eb G Bb"
        view = port.act(session, action(view, "Show Chord", minor))
        markdown = view["root"]["props"]["markdown"]
        assert markdown.count("data:image/svg+xml;base64,") == 4 and "Third inversion" in markdown
        port.act(session, action(view, "Open on PianoChord.io"))
        assert opened(port).startswith("https://pianochord.io/chord/C/")
        view = port.act(session, action(view, "Back to Chords"))
        assert view["root"]["type"] == "Grid"
        _, view = port.open("pianoman-chord", arguments={"rootNote": "c#"})
        assert view["root"]["type"] == "Grid" and "C#" in view["title"], view["title"]
        _, view = port.open("pianoman-chord", arguments={"rootNote": "Привет 😀"})
        assert view["root"]["type"] == "List" and "not a note" in notice(view)


# ---- NodebookMD ---------------------------------------------------------------------------------

def test_nodebookmd(data):
    broken = {"value": False}
    pages = [
        {"path": "nodes/sop/box", "title": "Box", "nodeType": "SOP", "icon": "SOP/box.svg", "summary": "Creates a cube"},
        {"path": "nodes/sop/copytopoints", "title": "Copy to Points", "nodeType": "SOP", "icon": "", "summary": ""},
        {"path": "vex/functions/point", "title": "point", "nodeType": "VEX", "icon": "", "summary": "Reads a point"},
    ]

    def routes(method, host, path, query, headers, body):
        assert host == "127.0.0.1", host
        if broken["value"]:
            return 500, "down"
        if path == "/api/index_status":
            return 200, {"ready": True}
        if path == "/api/titles":
            return 200, pages
        if path == "/api/search":
            return 200, [dict(pages[2], score=3)]
        if path == "/hicon/SOP/box.svg":
            return 200, "<svg xmlns='http://www.w3.org/2000/svg'/>"
        if path == "/nodes/sop/box.md":
            return 200, "---\ntitle: Box\n---\n# Box\n\nКуб 😀"
        return 404, "no"

    effects = {**BASIC, "host.dialog.confirm": {"response": 0}}
    # An empty folder instead of the real app, so that nothing can be started.
    env = {"LOCALAPPDATA": str(data)}
    with web(routes) as (origin, seen), Port(BINS, LANE, "nodebookmd", data / "store", effects, origin, env=env) as port:
        session, view = port.open("search")
        assert empty(view)["title"] == "Search the Houdini docs", view
        view = port.search(session, "box")
        first = items(view)[0]
        assert first["title"] == "Box" and first["icon"].startswith("data:image/svg+xml"), first
        assert panel(view, "Box") == "# Box\n\nКуб 😀"
        port.act(session, action(view, "Copy as Markdown", first))
        assert "Куб" in copied(port)
        port.act(session, action(view, "Open in NodebookMD", first))
        assert opened(port) == "nodebookmd://docs/houdini/nodes/sop/box"
        port.act(session, action(view, "Open on SideFX", first))
        assert opened(port) == "https://www.sidefx.com/docs/houdini/nodes/sop/box.html"
        view = port.search(session, "v:poi")
        assert titles(view) == ["point"]
        # History: remove, undo, clear only after a yes.
        view = port.search(session, "h:")
        assert titles(view) == ["Box"]
        view = port.act(session, action(view, "Remove from History"))
        assert not items(view)
        view = port.act(session, action(view, "Undo Remove"))
        assert titles(view) == ["Box"]
        assert port.act(session, action(view, "Clear History"))["mode"] == "unchanged"
        port.effects["host.dialog.confirm"] = {"response": 1}
        view = port.act(session, action(view, "Clear History"))
        assert not items(view) and [n for n, _ in port.calls].count("host.dialog.confirm") == 2
        broken["value"] = True
        view = port.search(session, "point 😀")
        assert empty(view)["title"] == "NodebookMD is not reachable" and view["root"]["props"]["searchText"] == "point 😀", view
        view = port.act(session, action(view, "Try Again"))
        assert "not running" in empty(view)["description"]
        broken["value"] = False
        view = port.act(session, action(view, "Try Again"))
        view = port.search(session, "box")
        assert titles(view)[0] == "Box"


# ---- Reka UI ------------------------------------------------------------------------------------

REKA = """---
title: Accordion
description: Headings that open — раздел 😀
---

<Highlights
  :features="[
    'Full keyboard navigation',
  ]"
/>

## Anatomy

```vue
<template>
  <AccordionRoot />
</template>
```
"""


def test_reka(data):
    status = {"value": 401}

    def routes(method, host, path, query, headers, body):
        sent = {name.lower(): value for name, value in headers.items()}
        if host == "api.github.com":
            assert sent.get("authorization") == "Bearer secret-token", sent
            return status["value"], [{"name": "accordion.md"}, {"name": "date-field.md"}, {"name": "notes.txt"}]
        assert host == "raw.githubusercontent.com" and "authorization" not in sent
        return (200, REKA) if path.endswith("/accordion.md") else (404, "no")

    effects = {**BASIC, "host.settings.open": True}
    with web(routes) as (origin, seen), Port(BINS, LANE, "reka-ui", data, effects, origin) as port:
        token = {"ghPat": "secret-token"}
        session, view = port.open("search-components", preferences=token)
        assert "rejected the token" in empty(view)["description"] and "secret-token" not in json.dumps(view)
        port.act(session, action(view, "Open Settings"))
        assert port.calls[-1][0] == "host.settings.open"
        status["value"] = 403
        view = port.act(session, action(view, "Try Again"))
        assert "limiting requests" in empty(view)["description"]
        status["value"] = 200
        view = port.act(session, action(view, "Try Again"))
        assert titles(view) == ["Accordion", "Date Field"]
        text = panel(view, "Accordion")
        assert "раздел 😀" in text and "- Full keyboard navigation" in text and "<AccordionRoot />" in text
        assert "could not be loaded" in panel(view, "Date Field")
        port.act(session, action(view, "Open Documentation"))
        assert opened(port) == "https://reka-ui.com/docs/components/accordion"
        port.act(session, action(view, "Copy Documentation Link"))
        assert copied(port) == "https://reka-ui.com/docs/components/accordion"
        session, view = port.open("search-components", preferences={**token, "features": False, "anatomy": False})
        assert "keyboard" not in panel(view, "Accordion")
        status["value"] = 500
        view = port.act(session, action(view, "Refresh"))
        assert "saved list" in notice(view) and len(items(view)) == 2
    stored = "".join(p.read_text(encoding="utf-8", errors="replace") for p in data.rglob("*") if p.is_file())
    assert "secret-token" not in stored


# ---- FRC Programming ----------------------------------------------------------------------------

WPILIB = "https://github.wpilib.org/allwpilib/docs/release"


def test_frc_java(data):
    broken = {"value": True}

    def routes(method, host, path, query, headers, body):
        assert host == "github.wpilib.org", host
        if broken["value"]:
            return 502, "down"
        if path.endswith("type-search-index.js"):
            return 200, 'typeSearchIndex = [{"p":"edu.wpi.first.math","l":"PIDController"},{"p":"edu.wpi.first.wpilibj","l":"Timer"}];updateSearchResults();'
        return 200, 'memberSearchIndex = [{"p":"edu.wpi.first.math","c":"PIDController","l":"calculate(double)"},{"p":"edu.wpi.first.math","c":"PIDController","l":"reset()"}];updateSearchResults();'

    with web(routes) as (origin, seen), Port(BINS, LANE, "frc-programming", data, BASIC, origin) as port:
        session, view = port.open("wpilib-java-documentation")
        assert "could not be loaded" in empty(view)["title"]
        broken["value"] = False
        view = port.act(session, action(view, "Try Again"))
        assert titles(view) == ["PIDController", "Timer"]
        view = port.search(session, "calculate")
        assert titles(view) == ["PIDController"]
        port.act(session, action(view, "Open in Browser"))
        assert opened(port) == f"{WPILIB}/java/edu/wpi/first/math/PIDController.html"
        view = port.act(session, action(view, "Browse Members"))
        assert titles(view) == ["calculate(double)", "reset()"]
        view = port.search(session, "res")
        port.act(session, action(view, "Copy Link"))
        assert copied(port) == f"{WPILIB}/java/edu/wpi/first/math/PIDController.html#reset()"
        view = port.act(session, action(view, "Back to Classes"))
        assert view["root"]["props"]["searchText"] == "calculate"
        broken["value"] = True
        view = port.act(session, action(view, "Fetch Documentation"))
        assert "saved index" in notice(view)
        # The search is still there next time.
        _, view = port.open("wpilib-java-documentation")
        assert view["root"]["props"]["searchText"] == "calculate"
        session, view = port.open("wpilib-java-documentation")
        view = port.search(session, "нет 😀")
        assert empty(view)["title"] == "No classes found"


def test_frc_cpp(data):
    broken = {"value": True}

    def routes(method, host, path, query, headers, body):
        if broken["value"]:
            return 200, "<html>not a script</html>"
        if path.endswith("/classes_0.js"):
            return 200, "var searchData=\n[\n  ['pid_0',['PIDController',['../classfrc_1_1_p_i_d.html',1,'frc']]]\n];\n"
        return 404, "no"

    with web(routes) as (origin, seen), Port(BINS, LANE, "frc-programming", data, BASIC, origin) as port:
        session, view = port.open("wpilib-cpp-documentation")
        assert "unknown format" in empty(view)["description"]
        broken["value"] = False
        view = port.act(session, action(view, "Try Again"))
        assert titles(view) == ["PIDController"] and items(view)[0]["accessories"] == [{"tag": "frc"}]
        port.act(session, action(view, "Open in Browser"))
        assert opened(port) == f"{WPILIB}/cpp/classfrc_1_1_p_i_d.html"


def test_frc_tools(data):
    with Port(BINS, LANE, "frc-programming", data, BASIC) as port:
        port.open("status-light-reference")
        assert opened(port).endswith("/status-lights-ref.html")
        session, view = port.open("frc-unit-converter")
        view = port.search(session, "36 km/h to m/s")
        assert items(view)[0]["subtitle"].startswith("10"), items(view)[0]
        port.act(session, action(view, "Copy Answer"))
        assert copied(port).startswith("10")
        view = port.act(session, action(view, "Put Answer in Search Bar"))
        assert view["root"]["props"]["searchText"].startswith("10")
        view = port.search(session, "пять 😀")
        assert not any(a["title"] == "Copy Answer" for a in view["actions"]) and "Help" in titles(view)


# ---- Aqua ---------------------------------------------------------------------------------------

def test_aqua(data):
    broken = {"value": True}
    registry = "packages:\n  - type: github_release\n    repo_owner: cli\n    repo_name: cli\n    description: Tool для 😀\n    files: [{name: gh}]\n    supported_envs: [darwin]\n  - type: http\n    name: other/tool\n"

    def routes(method, host, path, query, headers, body):
        assert (host, path) == ("raw.githubusercontent.com", "/aquaproj/aqua-registry/main/registry.yaml")
        return (404, "no") if broken["value"] else (200, registry)

    with web(routes) as (origin, seen), Port(BINS, LANE, "aqua-registry-search", data, BASIC, origin) as port:
        session, view = port.open("search-aqua-registry")
        assert "could not be loaded" in empty(view)["title"]
        broken["value"] = False
        view = port.act(session, action(view, "Try Again"))
        assert titles(view) == ["cli/cli", "other/tool"]
        view = port.search(session, "gh")
        port.act(session, action(view, "Copy Add Command"))
        assert copied(port) == "aqua g -i cli/cli"
        port.act(session, action(view, "Open Registry Page"))
        assert opened(port) == "https://github.com/aquaproj/aqua-registry/tree/main/pkgs/cli/cli"
        view = port.act(session, action(view, "Show Details"))
        assert "Tool для 😀" in panel(view, "cli/cli")
        view = port.search(session, "😀😀")
        assert empty(view)["title"] == "No packages found"
        broken["value"] = True
        view = port.act(session, action(view, "Refresh Registry"))
        assert "saved registry" in notice(view)


# ---- Pele ---------------------------------------------------------------------------------------

def size(png):
    assert png[:8] == b"\x89PNG\r\n\x1a\n"
    return struct.unpack(">II", png[16:24])


def field(view, name):
    return next(p for kind in ("Form.TextArea", "Form.Dropdown", "Form.Checkbox")
                for p in items(view, kind) if p["id"].startswith(name + "~"))


def test_pele(data):
    folder = data / "сохранено"
    picture = {}

    def write_image(params):
        picture["bytes"] = Path(params["path"]).read_bytes()
        return True

    clipboard = {"text": "just words"}
    effects = {**BASIC, "host.selection.read": "Notes\n```mermaid\nflowchart LR\n  A[Привет] --> B[😀]\n```\n",
               "host.clipboard.read": lambda _: dict(clipboard), "host.clipboard.writeImage": write_image, "host.shell.reveal": True}
    with Port(BINS, LANE, "pele", data / "store", effects) as port:
        settings = {"scale": "1", "saveFolder": str(folder)}
        session, view = port.open("pele", preferences=settings)
        markdown = view["root"]["props"]["markdown"]
        assert markdown.startswith("![Diagram](data:image/png;base64,"), markdown[:200]
        size(base64.b64decode(markdown.split("base64,")[1].rstrip(")"), validate=True))
        assert "host.clipboard.read" not in [name for name, _ in port.calls]
        port.act(session, action(view, "Copy Image"))
        small = size(picture["bytes"])
        port.act(session, action(view, "Copy SVG Code"))
        assert copied(port).startswith("<svg")
        port.act(session, action(view, "Copy Mermaid Code"))
        assert copied(port) == "flowchart LR\n  A[Привет] --> B[😀]"
        port.act(session, action(view, "Open Full Size"))
        assert opened(port).endswith("diagram.png") and Path(opened(port)).is_file()
        port.act(session, action(view, "Open SVG"))
        assert opened(port).endswith("diagram.svg")
        view = port.act(session, action(view, "Save PNG"))
        assert "Saved to" in notice(view)
        view = port.act(session, action(view, "Save SVG"))
        assert sorted(p.suffix for p in folder.iterdir()) == [".png", ".svg"]
        port.act(session, action(view, "Show Saved File"))
        assert Path(last(port, "host.shell.reveal")["path"]).suffix == ".svg"
        # Change the scale in the form.
        view = port.act(session, action(view, "Edit Diagram"))
        source, scale = field(view, "source"), field(view, "scale")
        assert source["value"].startswith("flowchart LR") and scale["value"] == "1"
        view = port.act(session, action(view, "Preview Diagram"), **{source["id"]: source["value"], scale["id"]: "3"})
        port.act(session, action(view, "Copy Image"))
        large = size(picture["bytes"])
        assert abs(large[0] - 3 * small[0]) <= 3, (small, large)


def test_pele_form(data):
    clipboard = {"text": "just words"}
    effects = {**BASIC, "host.selection.read": RuntimeError("nothing selected"), "host.clipboard.read": lambda _: dict(clipboard)}
    with Port(BINS, LANE, "pele", data, effects) as port:
        session, view = port.open("pele")
        assert view["root"]["type"] == "Form" and field(view, "source")["value"] == "" and field(view, "theme")["value"] == "auto"
        source = field(view, "source")["id"]
        view = port.act(session, action(view, "Preview Diagram"), **{source: "flowchart TD\n  subgraph X\n  A-->B"})
        assert "line 2" in field(view, "source")["error"]
        view = port.act(session, action(view, "Load Example: Sequence"), **{source: "x"})
        assert field(view, "source")["id"] != source and field(view, "source")["value"].startswith("sequenceDiagram")
        view = port.act(session, action(view, "Preview Diagram"))
        assert view["root"]["type"] == "Detail" and "Sequence diagram" in json.dumps(view["root"]["metadata"])
        view = port.act(session, action(view, "Edit Diagram"))
        clipboard["text"] = "```mermaid\npie\n  \"a\" : 1\n```"
        view = port.act(session, action(view, "Use Clipboard"))
        assert field(view, "source")["value"] == 'pie\n  "a" : 1'
        port.act(session, action(view, "Open Pele Documentation"))
        assert opened(port) == "https://pele.run/"
        clipboard["text"] = "```mermaid\npie\n```\n```mermaid\npie\n```"
        _, view = port.open("pele")
        assert "several Mermaid blocks" in items(view, "Form.Description")[0]["text"]
        # A relative folder is refused before anything is written.
        clipboard["text"] = "graph TD\n  A-->B"
        session, view = port.open("pele", preferences={"saveFolder": "relative", "transparent": True})
        port.act(session, action(view, "Save PNG"), error="full path")
        assert os.path.isabs(str(data)) and not Path("relative").exists()


if __name__ == "__main__":
    run(globals())
