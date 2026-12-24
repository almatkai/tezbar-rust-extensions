"""Protocol tests for the dev-helpers lane. Run through tools/verify.py."""
import gzip
import json
from pathlib import Path
import sys

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, run, titles, web  # noqa: E402

BINS = sys.argv[1]
COPY, PASTE = "host.clipboard.write", "host.clipboard.pasteText"
READ, SELECT = "host.clipboard.read", "host.selection.read"
OPEN, ASK, HIDE = "host.shell.open", "host.dialog.confirm", "host.window.visibility"


def more(port, session):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def choose(port, session, view, value):
    """Uses the menu next to the search field."""
    accessory = view["root"]["props"]["searchBarAccessory"]["props"]
    return port.act(session, accessory["actionId"], value=value)


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def notice(reply):
    """What a toast or HUD says."""
    return " ".join(effect["title"] for effect in reply.get("effects") or [])


def empty(view, kind="List.EmptyView"):
    """The title and description shown instead of rows."""
    shown = items(view, kind)
    assert len(shown) == 1, view
    return shown[0]["title"], shown[0]["description"]


def item(view, title, kind="List.Item"):
    return next(props for props in items(view, kind) if props["title"] == title)


def fields(view):
    """Form fields by id with the value they start with."""
    return {p["id"]: p.get("defaultValue") for n in view["root"]["children"] if "id" in (p := n["props"])}


def clipboard(port):
    return [params["text"] for name, params in port.calls if name in (COPY, PASTE)]


def opened(port):
    return [params["target"] for name, params in port.calls if name == OPEN]


# ---------------------------------------------------------------- definitelytyped

def npm(*names):
    return {"objects": [{"package": {"name": name}} for name in names]}


def test_types_search_and_favorites(data):
    routes = lambda *_: (200, npm("@types/node", "node", "@types/babel__core"))
    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "definitelytyped", data, {COPY: True, OPEN: True}, origin) as port:
            session, view = port.open("search-types")
            assert empty(view)[0] == "Search @types packages" and not seen, view
            view = port.search(session, "babel core")
            assert titles(view) == ["node", "@babel/core"], view
            assert seen[0][1:4] == ("registry.npmjs.org", "/-/v1/search", "text=%40types%2Fbabel%20core&size=30"), seen
            row = item(view, "@babel/core")
            port.act(session, action(view, "Copy Install Command", row))
            port.act(session, action(view, "Open on GitHub", row))
            port.act(session, action(view, "Open on Npmx.dev", row))
            assert clipboard(port) == ["npm install -D @types/babel__core"], port.calls
            assert opened(port) == [
                "https://github.com/DefinitelyTyped/DefinitelyTyped/tree/master/types/babel__core",
                "https://npmx.dev/package/@types/babel__core"], port.calls
            view = port.act(session, action(view, "Add to Favorites", row))
            assert notice(view) == "Added to Favorites" and len(seen) == 1, view
            view = port.search(session, "")
            assert titles(view) == ["@babel/core"], view
        # Favorites are still there after a restart.
        with Port(BINS, LANE, "definitelytyped", data, {}, origin) as port:
            session, view = port.open("search-types")
            view = port.act(session, action(view, "Remove from Favorites"))
            assert empty(view)[0] == "Search @types packages", view


def test_types_recover_after_failure(data):
    answers = [(429, "slow down"), (200, "<html>"), (200, {"moved": True}), (200, npm()), (200, npm("@types/react"))]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "definitelytyped", data, {}, origin) as port:
            session, _ = port.open("search-types")
            view = port.search(session, "react")
            assert "rate limiting" in empty(view)[1], view
            for expected in ("invalid JSON", "new format", "No @types package"):
                view = port.act(session, action(view, "Refresh"))
                assert expected in empty(view)[1], view
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["react"], view


# ---------------------------------------------------------------- schemastore

def catalog(count):
    schemas = [{"name": f"Schema {i:03}", "description": "", "url": f"https://example.com/{i}.json"} for i in range(count)]
    schemas.append({"name": "TypeScript", "description": "Compiler options", "url": "https://example.com/ts.json",
                    "fileMatch": ["tsconfig*.json", "jsconfig.json", "third.json"]})
    return {"schemas": schemas}


def test_schemas_are_searched_and_copied(data):
    with web(lambda *_: (200, catalog(250))) as (origin, seen):
        with Port(BINS, LANE, "schemastore", data, {COPY: True, OPEN: True, PASTE: True}, origin) as port:
            session, view = port.open("search-schema-store")
            assert len(items(view)) == 100 and view["root"]["props"]["__hasMore"], view
            assert view["root"]["children"][0]["props"]["title"] == "100 of 251 schemas", view
            assert len(items(more(port, session))) == 200
            view = port.search(session, "tsconfig.app.json")
            assert titles(view) == ["TypeScript"], view
            assert [a["text"] for a in items(view)[0]["accessories"]] == ["tsconfig*.json", "jsconfig.json"], view
            port.act(session, action(view, "Copy Schema URL"))
            port.act(session, action(view, "Open in Browser"))
            port.act(session, action(view, "Paste Schema URL"))
            assert clipboard(port) == ["https://example.com/ts.json"] * 2 and opened(port) == ["https://example.com/ts.json"]
            assert empty(port.search(session, "нет 🙂"))[0] == "No schemas found"
        assert len(seen) == 1 and seen[0][1:3] == ("www.schemastore.org", "/api/json/catalog.json"), seen


def test_schemas_recover_after_failure(data):
    answers = [(500, ""), (200, "{"), (200, {"schemas": []}), (200, catalog(0))]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "schemastore", data, {}, origin) as port:
            session, view = port.open("search-schema-store")
            for expected in ("HTTP 500", "invalid JSON", "new format"):
                assert expected in empty(view)[1], view
                view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["TypeScript"], view


# ---------------------------------------------------------------- e18e-module-replacements

def replacements(path):
    native = {"mappings": {"is-nan": {"moduleName": "is-nan", "replacements": ["Number.isNaN"], "url": {"type": "e18e", "id": "nan"}},
                           "@babel/thing": {"moduleName": "@babel/thing", "replacements": []}},
              "replacements": {"Number.isNaN": {"id": "Number.isNaN", "type": "native", "url": {"type": "mdn", "id": "Web/isNaN"}}}}
    preferred = {"mappings": {"moment": {"moduleName": "moment", "replacements": ["dayjs", "plain"]}},
                 "replacements": {"dayjs": {"id": "dayjs", "type": "documented", "preferred": True},
                                  "plain": {"id": "plain", "type": "simple", "description": "Use `Intl` <b>",
                                            "example": "new Date()"}}}
    if path.endswith("/native.json"):
        return native
    return preferred if path.endswith("/preferred.json") else {"mappings": {}, "replacements": {}}


def test_replacements_are_listed_and_explained(data):
    with web(lambda method, host, path, *_: (200, replacements(path))) as (origin, seen):
        with Port(BINS, LANE, "e18e-module-replacements", data, {COPY: True, OPEN: True}, origin) as port:
            session, view = port.open("search-module-replacements")
            assert titles(view) == ["@babel/thing", "is-nan", "moment"], view
            assert [s["props"]["title"] for s in view["root"]["children"]] == ["B", "I", "M"], view
            view = choose(port, session, view, "native")
            assert titles(view) == ["is-nan"], view
            view = choose(port, session, view, "all")
            view = port.search(session, "dayjs")
            view = port.act(session, action(view, "View Full Details"))
            text = view["root"]["props"]["markdown"]
            assert "# moment" in text and "`Intl` \\<b\\>" in text and "```js\nnew Date()\n```" in text, text
            port.act(session, action(view, "dayjs: Open on npmx"))
            port.act(session, action(view, "dayjs: Copy Package Name"))
            port.act(session, action(view, "plain: Copy Snippet"))
            assert opened(port) == ["https://npmx.dev/package/dayjs"] and clipboard(port) == ["dayjs", "new Date()"], port.calls
            view = back(port, session, view)
            assert titles(view) == ["moment"] and view["root"]["props"]["searchText"] == "dayjs", view
        assert {call[1] for call in seen} == {"cdn.jsdelivr.net"} and len(seen) == 3, seen


def test_replacements_recover_and_keep_the_last_lists(data):
    state = {"answer": (503, "")}
    routes = lambda method, host, path, *_: state["answer"] or (200, replacements(path))
    with web(routes) as (origin, _):
        with Port(BINS, LANE, "e18e-module-replacements", data, {}, origin) as port:
            session, view = port.open("search-module-replacements")
            assert "HTTP 503" in empty(view)[1], view
            state["answer"] = (200, {"moved": 1})
            view = port.act(session, action(view, "Refresh"))
            assert "new format" in empty(view)[1], view
            state["answer"] = None
            view = port.act(session, action(view, "Refresh"))
            assert "moment" in titles(view), view
        state["answer"] = (500, "")
        with Port(BINS, LANE, "e18e-module-replacements", data, {}, origin) as port:
            _, view = port.open("search-module-replacements")
            assert "moment" in titles(view) and "Showing the saved lists" in notice(view), view


# ---------------------------------------------------------------- manifest-viewer

MASTER = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2149280,RESOLUTION=1280x720\nhd/list.m3u8\n#EXT-X-VERSION:3\n"
MEDIA = "#EXTM3U\n" + "".join(f"#EXTINF:9.0,\nseg{i}.ts\n" for i in range(150))


def test_manifests_are_followed(data):
    def routes(method, host, path, query, headers, body):
        if path == "/old.m3u8":
            return 302, "", {"Location": "https://cdn.example.com/v/main.m3u8?token=1"}
        return (200, MASTER) if path == "/v/main.m3u8" else (200, MEDIA) if path == "/v/hd/list.m3u8" else (404, "")

    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "manifest-viewer", data, {COPY: True, OPEN: True}, origin) as port:
            session, view = port.open("view-manifest")
            assert empty(view)[0] == "Type the address of a manifest", view
            assert empty(port.search(session, "not an address"))[0] == "Not a web address"
            view = port.search(session, "https://example.com/old.m3u8")
            view = port.act(session, action(view, "Load URL"))
            assert "#EXT-X-VERSION:3" in view["root"]["props"]["markdown"], view
            port.act(session, action(view, "Copy Content"))
            view = port.act(session, action(view, "Open Navigation"))
            assert titles(view) == ["EXTM3U", "1280x720 (2.1 Mbps)", "EXT-X-VERSION"], view
            row = items(view)[1]
            port.act(session, action(view, "Copy Linked URL", row))
            assert clipboard(port) == [MASTER, "https://cdn.example.com/v/hd/list.m3u8"], port.calls
            view = port.act(session, action(view, "Open Linked Resource", row))
            view = port.act(session, action(view, "Open Navigation"))
            assert len(items(view)) == 100 and len(items(more(port, session))) == 151, view
            assert titles(port.search(session, "seg149")) == ["Segment (9 s)"]
            view = port.search(session, "seg7.ts")
            view = port.act(session, action(view, "Open Linked Resource"))
            assert "HTTP 404" in view["root"]["props"]["markdown"], view
            for expected in ("List", "Detail", "List", "Detail", "List"):
                view = back(port, session, view)
                assert view["root"]["type"] == expected, view
            assert view["root"]["props"]["searchText"] == "https://cdn.example.com/v/main.m3u8?token=1", view
        assert len(seen) == 4, seen


def test_manifest_from_an_argument_recovers(data):
    answers = [(503, ""), (200, "<html>"), (200, "WEBVTT\n\n00:01 --> 00:02\nпривет ```")]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "manifest-viewer", data, {}, origin) as port:
            session, view = port.open("view-manifest", arguments={"url": "example.com/a.vtt"})
            assert "HTTP 503" in view["root"]["props"]["markdown"], view
            view = port.act(session, action(view, "Try Again"))
            assert "not an HLS" in view["root"]["props"]["markdown"], view
            view = port.act(session, action(view, "Try Again"))
            assert "привет" in view["root"]["props"]["markdown"], view
            assert "Open Navigation" not in [a["title"] for a in view["actions"]], view
            port.open("view-manifest", arguments={"url": "ftp://x"}, error="full web address")


# ---------------------------------------------------------------- sitemap

def urlset(*urls):
    entries = "".join(f"<url><loc>{url}</loc><lastmod>2026-01-02T03:04:05Z</lastmod><priority>0.5</priority></url>" for url in urls)
    return f'<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">{entries}</urlset>'


def test_sitemaps_are_joined_and_searched(data):
    def routes(method, host, path, query, headers, body):
        if path == "/robots.txt":
            return 200, "User-agent: *\nSitemap: https://www.example.com/index.xml\nSitemap: https://evil.test/x.xml"
        if path == "/index.xml":
            files = "".join(f"<sitemap><loc>https://example.com/{name}</loc></sitemap>" for name in ("a.xml.gz", "b.xml", "gone.xml", "index.xml"))
            return 200, f"<sitemapindex>{files}</sitemapindex>"
        if path == "/a.xml.gz":
            return 200, gzip.compress(urlset(*[f"https://example.com/blog/post-{i}" for i in range(150)]).encode())
        if path == "/b.xml":
            return 200, urlset("https://example.com/%D0%BE-%D0%BD%D0%B0%D1%81", "https://other.test/x", "https://example.com/blog/post-1")
        return 404, "<html>"

    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "sitemap", data, {COPY: True, OPEN: True}, origin) as port:
            session, view = port.open("search-sitemap", arguments={"url": "example.com/some/page"})
            assert len(items(view)) == 100 and "100 of 151" in view["root"]["children"][0]["props"]["title"], view
            assert "1 sitemap files could not be loaded" in notice(view) and "1 addresses of other" in notice(view), view
            assert [a["text"] for a in items(view)[0]["accessories"]] == ["0.5", "2026-01-02"], view
            assert len(items(more(port, session))) == 151
            view = port.search(session, "о-нас")
            assert titles(view) == ["о-нас"], view
            port.act(session, action(view, "Open Page"))
            port.act(session, action(view, "Copy URL"))
            assert opened(port) == clipboard(port) == ["https://example.com/%D0%BE-%D0%BD%D0%B0%D1%81"], port.calls
            count = len(seen)
            port.open("search-sitemap", arguments={"url": "https://example.com/some/page"})
            assert len(seen) == count, "A site that was read is remembered"
        assert "evil.test" not in {call[1] for call in seen}, seen


def test_sitemap_of_the_browser_tab_recovers(data):
    state = {"answer": (500, "")}
    with web(lambda *_: state["answer"]) as (origin, _):
        env = {"TEZBAR_PORT_FIXTURE_TAB": "https://example.com/docs"}
        with Port(BINS, LANE, "sitemap", data, {}, origin, env) as port:
            session, view = port.open("search-sitemap")
            assert "HTTP 500" in empty(view)[1], view
            state["answer"] = (200, "<html><body>Hello</body></html>")
            view = port.act(session, action(view, "Refresh"))
            assert "did not answer with a sitemap" in empty(view)[1], view
            state["answer"] = (200, urlset())
            view = port.act(session, action(view, "Refresh"))
            assert empty(view)[1] == "The sitemap lists no pages", view
            state["answer"] = (200, urlset("https://docs.example.com/"))
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["docs.example.com"], view
            port.open("search-sitemap", arguments={"url": "???"}, error="website address")


@mac_only
def test_sitemap_asks_the_browser_of_the_mac(data):
    tools = FakeTools(data, osascript='print("https://example.com/docs")')
    with web(lambda *_: (200, urlset("https://docs.example.com/"))) as (origin, seen):
        env = {"TEZBAR_PORT_FIXTURE_TAB": "live", **tools.env}
        with Port(BINS, LANE, "sitemap", data, {}, origin, env) as port:
            assert titles(port.open("search-sitemap")[1]) == ["docs.example.com"] and seen[0][1] == "example.com"
            tools.put("osascript", "sys.exit(1)")
            assert "Allow Tezbar under Privacy & Security" in empty(port.open("search-sitemap")[1])[1]
    assert tools.calls()[0][:3] == ["osascript", "-l", "JavaScript"]


# ---------------------------------------------------------------- webhook-sender

def test_webhook_is_sent_saved_and_repeated(data):
    asked = []
    confirm = lambda params: asked.append(params) or {"response": 1}
    routes = lambda *_: (201, {"id": 7, "text": "готово"})
    with web(routes) as (origin, seen):
        with Port(BINS, LANE, "webhook-sender", data, {ASK: confirm, COPY: True}, origin) as port:
            session, view = port.open("index")
            assert titles(view) == ["Send New Webhook"], view
            view = port.act(session, action(view, "New Webhook"))
            key = next(name for name in fields(view) if name.startswith("key-"))[4:]
            typed = {"url": "http://example.com/hook?a=1", "method": "PUT", "name": "My hook",
                     f"key-{key}": "count", f"value-{key}": "3", f"type-{key}": "number"}
            view = port.act(session, action(view, "Add Field"), **typed)
            now = fields(view)
            assert now["url"] == typed["url"] and now[f"value-{key}"] == "3" and now["method"] == "PUT", now
            second = [name[4:] for name in now if name.startswith("key-")][1]
            typed |= {f"key-{second}": "имя", f"value-{second}": "Ада 🙂", f"type-{second}": "string"}
            assert notice(port.act(session, action(view, "Save Webhook"), **typed)) == "Webhook saved"
            session, view = port.open("index")
            assert titles(view) == ["Send New Webhook", "My hook"], view
            view = port.act(session, action(view, "Send Webhook", item(view, "My hook")))
            text = view["root"]["props"]["markdown"]
            assert "201 Created" in text and "готово" in text and "имя" in text, text
            port.act(session, action(view, "Copy Response"))
            port.act(session, action(view, "Copy Request Body"))
            assert json.loads(clipboard(port)[0]) == {"id": 7, "text": "готово"}, port.calls
            assert json.loads(clipboard(port)[1]) == {"count": 3, "имя": "Ада 🙂"}, port.calls
            view = back(port, session, view)
            assert titles(view)[2] == "http://example.com/hook?a=1", view
        assert len(seen) == 1 and len(asked) == 1 and "PUT to example.com" in asked[0]["detail"], asked
        method, host, path, query, headers, body = seen[0]
        assert (method, host, path, query) == ("PUT", "example.com", "/hook", "a=1"), seen
        assert {k.lower(): v for k, v in headers.items()}["content-type"] == "application/json" and json.loads(body) == {"count": 3, "имя": "Ада 🙂"}, seen


def test_webhook_input_is_checked_and_nothing_typed_is_lost(data):
    with web(lambda *_: (200, "ok")) as (origin, seen):
        with Port(BINS, LANE, "webhook-sender", data, {ASK: {"response": 0}}, origin) as port:
            session, view = port.open("index")
            view = port.act(session, action(view, "New Webhook"))
            send = action(view, "Send Webhook")
            port.act(session, send, url="", error="Type the URL")
            port.act(session, send, url="ftp://a.com", error="http:// or https://")
            port.act(session, action(view, "Save Webhook"), url="https://a.com", name="", error="Type a name")
            view = port.act(session, action(view, "Use Raw JSON"), url="https://a.com")
            port.act(session, action(view, "Send Webhook"), url="https://a.com", raw="{x", error="not valid JSON")
            # The question before sending was answered with Cancel.
            view = port.act(session, action(view, "Send Webhook"), url="https://a.com", raw='{"a": 1}')
            assert fields(view)["raw"] == '{"a": 1}' and not seen, view
            view = port.act(session, action(view, "Use Key-Value Fields"), url="https://a.com", raw='{"a": 2}')
            view = port.act(session, action(view, "Use Raw JSON"), url="https://a.com")
            assert fields(view)["raw"] == '{"a": 2}', view


def test_webhook_failure_is_kept_and_can_be_repeated(data):
    answers = [(500, "broken `` text"), (200, "")]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        effects = {ASK: {"response": 1}}
        with Port(BINS, LANE, "webhook-sender", data, effects, "http://127.0.0.1:1") as port:
            session, view = port.open("index")
            view = port.act(session, action(view, "New Webhook"))
            view = port.act(session, action(view, "Send Webhook"), url="https://a.com", method="GET")
            assert "Could not reach" in notice(view) and fields(view)["url"] == "https://a.com", view
        with Port(BINS, LANE, "webhook-sender", data, effects, origin) as port:
            session, view = port.open("index")
            view = port.act(session, action(view, "Open in Form (Failed)"))
            view = port.act(session, action(view, "Send Webhook"), **fields(view))
            assert "500 Internal Server Error" in view["root"]["props"]["markdown"], view
            view = port.act(session, action(view, "Edit in Form"))
            view = port.act(session, action(view, "Send Webhook"), **fields(view))
            assert "200 OK" in view["root"]["props"]["markdown"] and "no body" in view["root"]["props"]["markdown"], view
            assert [call[0] for call in seen] == ["GET", "GET"], seen
            view = back(port, session, view)
            assert len(items(view)) == 4, view
            view = port.act(session, action(view, "Delete Entry", items(view)[1]))
            assert len(items(view)) == 3 and notice(view) == "Deleted", view
            view = port.act(session, action(view, "View Response"))
            view = port.act(session, action(back(port, session, view), "Clear All History"))
            assert titles(view) == ["Send New Webhook"], view


# ---------------------------------------------------------------- defuddle

TEXT = "The comet passed by the Earth last night, and it could be seen without a telescope in nearly every city. " * 3
ARTICLE = f"""<html><head><title>Comet | News</title><meta property="og:site_name" content="News">
<meta name="author" content="Ada L."></head><body><nav><a href="/">Home</a></nav>
<article><h1>Comet</h1><p>{TEXT}</p><p><a href="/more">More *news*</a></p>
<img src="/here.png" alt="Sky"><img src="/gone.png" alt="Lost"></article><footer>2026</footer></body></html>"""


def page(method, host, path, query, headers, body):
    if path.endswith(".png"):
        assert method == "HEAD", method
        return (404 if "gone" in path else 200), b""
    return 200, ARTICLE, {"Content-Type": "text/html; charset=utf-8"}


def test_page_becomes_markdown(data):
    downloads = data / "downloads"
    downloads.mkdir()
    effects = {READ: {"text": "https://example.com/copied"}, SELECT: "just words", COPY: True, OPEN: True, ASK: {"response": 1}}
    env = {"TEZBAR_PORT_DOWNLOADS": str(downloads), "TEZBAR_PORT_FIXTURE_TAB": "https://example.com/tab"}
    with web(page) as (origin, seen):
        with Port(BINS, LANE, "defuddle", data / "store", effects, origin, env) as port:
            session, view = port.open("get-markdown")
            assert titles(view) == ["Extract from Clipboard", "Extract from Browser Tab"] and not seen, view
            view = port.act(session, action(view, "Extract and View Markdown", items(view)[0]))
            port.act(session, action(view, "Copy Markdown"))
            text = clipboard(port)[0]
            assert text == f"{TEXT.strip()}\n\n[More \\*news\\*](https://example.com/more)\n\n![Sky](https://example.com/here.png)", text
            view = port.act(session, action(view, "Show Details"))
            labels = {p["title"]: p["text"] for p in items(view, "Detail.Metadata.Label")}
            assert (labels["Title"], labels["Author"], labels["Domain"]) == ("Comet", "Ada L.", "example.com"), labels
            for name in ("Comet.md", "Comet (1).md"):
                assert name in notice(port.act(session, action(view, "Save Markdown to Downloads")))
                assert (downloads / name).read_text(encoding="utf-8") == text + "\n"
            view = back(port, session, view)
            view = port.act(session, action(view, "Extract and View Markdown", items(view)[1]))
            port.act(session, action(view, "Open in Browser"))
            assert opened(port) == ["https://example.com/tab"], port.calls
            port.dispose(session)
            session, view = port.open("recent-markdown")
            assert [i["subtitle"] for i in items(view)] == ["https://example.com/tab", "https://example.com/copied"], view
            view = port.act(session, action(view, "View Markdown"))
            assert "# Comet" in view["root"]["props"]["markdown"], view
            view = port.act(session, action(view, "Remove from History"))
            assert len(items(view)) == 1, view
            view = port.act(session, action(view, "Clear History"))
            assert empty(view)[0] == "No recent pages", view


def test_page_recovers_after_failure(data):
    answers = [(503, ""), (200, "<div id=root></div>"), (200, b"\x00", {"Content-Type": "image/png"}), (200, "<p>Привет, мир</p>")]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "defuddle", data, {}, origin) as port:
            session, view = port.open("get-markdown", arguments={"url": "example.com/a"})
            for expected in ("HTTP 503", "No readable text", "not a web page"):
                text = view["root"]["props"]["markdown"].replace("\\", "")
                assert expected in text, view
                view = port.act(session, action(view, "Try Again"))
            assert "Привет, мир" in view["root"]["props"]["markdown"], view
            port.open("get-markdown", arguments={"url": "nothing"}, error="web address")


# ---------------------------------------------------------------- json-to-gcf-converter

def test_json_is_converted(data):
    wanted = 'GCF profile=generic\n## [2]{id,name}\n1|Ada\n2|"a|b"\n'
    source = '[{"id": 1, "name": "Ada"}, {"id": 2, "name": "a|b"}]'
    effects = {SELECT: source, READ: "{}", COPY: True, PASTE: True, HIDE: True}
    with Port(BINS, LANE, "json-to-gcf-converter", data, effects) as port:
        _, reply = port.open("convert-json")
        assert reply["message"] == "Copied as GCF" and clipboard(port) == [wanted], port.calls
        port.effects[SELECT] = RuntimeError("Nothing is selected")
        port.effects[READ] = {"text": source}
        port.calls.clear()
        port.open("convert-json", preferences={"defaultAction": "paste"})
        assert port.calls[-1] == (PASTE, {"text": wanted}), port.calls
        port.calls.clear()
        port.open("convert-json", preferences={"inputSource": "clipboard"})
        assert [name for name, _ in port.calls] == [READ, COPY], port.calls


def test_json_problems_leave_the_clipboard_alone(data):
    with Port(BINS, LANE, "json-to-gcf-converter", data, {SELECT: "", READ: "{'a': 1}", HIDE: True}) as port:
        port.open("convert-json", error="not valid JSON (line 1, column 2)")
        port.effects[READ] = " "
        port.open("convert-json", error="No JSON found")


# ---------------------------------------------------------------- tex2typst

def test_formulas_are_converted_both_ways(data):
    with Port(BINS, LANE, "tex2typst", data, {READ: r"$\frac{a}{b} \leq \sqrt{x}$", COPY: True}) as port:
        _, reply = port.open("convert-tex-to-typst")
        assert reply["message"] == "Copied as Typst" and clipboard(port) == ["a/b <= sqrt(x)"], port.calls
        port.effects[READ] = {"text": "a/b <= sqrt(x)"}
        port.open("convert-typst-to-tex")
        assert clipboard(port)[1] == r"\frac{a}{b} \leq \sqrt{x}", port.calls
        port.effects[READ] = r"\foo x"
        _, reply = port.open("convert-tex-to-typst")
        assert r"Not translated: \foo" in reply["message"], reply


def test_broken_formulas_leave_the_clipboard_alone(data):
    with Port(BINS, LANE, "tex2typst", data, {READ: r"\frac{a"}) as port:
        port.open("convert-tex-to-typst", error="is not closed")
        port.effects[READ] = "sqrt(x"
        port.open("convert-typst-to-tex", error="is not closed")
        port.effects[READ] = ""
        port.open("convert-typst-to-tex", error="clipboard is empty")


# ---------------------------------------------------------------- latex-board

def test_equation_is_created_and_organized(data):
    with Port(BINS, LANE, "latex-board", data, {COPY: True, ASK: {"response": 1}}) as port:
        session, view = port.open("create-equation")
        assert empty(view, "Grid.EmptyView")[0] == "Type an equation", view
        view = port.search(session, r"\frac{a}{b}")
        source = items(view, "Grid.Item")[0]["content"]["value"]["source"]
        assert source["dark"].startswith("https://latex.codecogs.com/svg.image?") and "White" in source["dark"], view
        view = port.act(session, action(view, "Create Equation"))
        save = action(view, "Create Equation")
        latex = fields(view)["latex"]
        port.act(session, save, latex=latex, title="Дробь", tags=[], error="at least one tag")
        view = port.act(session, save, latex=latex, title="Дробь", tags=["raycast-blue"])
        assert notice(view) == "Equation created", view

        session, view = port.open("organize-equations")
        assert titles(view, "Grid.Item") == ["Дробь"], view
        port.act(session, action(view, "Copy to Clipboard"))
        assert clipboard(port) == [r"\frac{a}{b}"], port.calls
        view = port.act(session, action(view, "Duplicate Equation"))
        assert titles(view, "Grid.Item") == ["Дробь", "Дробь (Copy)"], view
        view = port.act(session, action(view, "Edit Equation", items(view, "Grid.Item")[1]))
        view = port.act(session, action(view, "Save Equation"), latex="x", title="X", tags=["raycast-red"])
        assert titles(view, "Grid.Item") == ["Дробь", "X"], view
        view = port.act(session, action(view, "Add to Favorites", items(view, "Grid.Item")[1]))
        view = choose(port, session, view, "favorite")
        assert titles(view, "Grid.Item") == ["X"], view
        view = choose(port, session, view, "raycast-blue")
        assert titles(view, "Grid.Item") == ["Дробь"], view
        view = port.act(session, action(view, "Delete Equation"))
        assert empty(view, "Grid.EmptyView")[1] == "No equation has this tag", view
        view = choose(port, session, view, "all")
        view = port.act(session, action(view, "Delete All Equations"))
        assert "Use Create Equation" in empty(view, "Grid.EmptyView")[1], view


def test_templates_are_exported_after_a_failure(data):
    downloads = data / "downloads"
    downloads.mkdir()
    answers = [(500, ""), (200, "no picture"), (200, "<svg>1</svg>")]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        env = {"TEZBAR_PORT_DOWNLOADS": str(downloads)}
        with Port(BINS, LANE, "latex-board", data / "store", {COPY: True}, origin, env) as port:
            session, view = port.open("search-templates")
            assert len(items(view, "Grid.Item")) > 120, view
            view = choose(port, session, view, "Physics")
            row = item(view, "Ohm's law", "Grid.Item")
            port.act(session, action(view, "Copy to Clipboard", row))
            assert clipboard(port) == ["U = R I"], port.calls
            export = action(view, "Export Image", row)
            port.act(session, export, error="HTTP 500")
            port.act(session, export, error="did not answer with a picture")
            assert "Ohm's law.svg" in notice(port.act(session, export))
            assert (downloads / "Ohm's law.svg").read_text() == "<svg>1</svg>"
            view = port.act(session, action(view, "Create New Equation from Template", row))
            assert fields(view)["title"] == "Ohm's law" and fields(view)["latex"] == "U = R I", view
        assert seen[0][1:4] == ("latex.codecogs.com", "/svg.image", "%5Clarge%20U%20%3D%20R%20I"), seen


if __name__ == "__main__":
    run(globals())
