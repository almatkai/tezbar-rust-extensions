"""Protocol tests for the documentation-02 lane. Run through tools/verify.py.

Everything happens in temporary folders. All services are a local server with invented answers.
"""
from contextlib import contextmanager
from datetime import date, timedelta
import json
import os
from pathlib import Path
import sys
from urllib.parse import parse_qsl, unquote, urlsplit

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
OPEN, COPY, ASK, LEAVE = "host.shell.open", "host.clipboard.write", "host.dialog.confirm", "host.navigation.popToRoot"


class Site:
    """Canned answers by "METHOD host/path". An answer is text or JSON data, a finished
    (status, body[, headers]), or a function of (query, body, headers) that returns one of these."""

    def __init__(self, table):
        self.table, self.down, self.calls = table, None, []

    def __call__(self, method, host, path, query, headers, body):
        key = f"{method} {host}{unquote(path)}"
        query = dict(parse_qsl(query, keep_blank_values=True))
        headers = {name.lower(): value for name, value in headers.items()}
        if "urlencoded" in headers.get("content-type", ""):
            body = dict(parse_qsl(body.decode(), keep_blank_values=True))
        else:
            body = json.loads(body) if body else None
        self.calls.append((key, query, body, headers))
        if self.down:
            return self.down
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, body, headers)
        if answer is None:
            return 404, {"message": f"no {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)

    def sent(self, part):
        return [call for call in self.calls if part in call[0]]


@contextmanager
def drive(slug, data, site=None, effects=None, secrets=()):
    """A running extension. Afterwards no secret may be in a view, a host call or a file."""
    data = Path(data).resolve()
    home, store = data / "home", data / "store"
    home.mkdir(parents=True, exist_ok=True)
    host = {name: True for name in (OPEN, COPY, LEAVE, "host.settings.open")} | (effects or {})
    with web(site or Site({})) as (origin, _):
        port = Port(BINS, LANE, slug, store, host)
        port.env = {name: os.environ[name] for name in ("SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR") if name in os.environ}
        port.env |= {"HOME": str(home), "USERPROFILE": str(home), "TEZBAR_PORT_FIXTURE_ORIGIN": origin}
        replies, inner = [], port.request

        def request(method, **params):
            replies.append(inner(method, **params))
            return replies[-1]
        port.request = request
        with port:
            yield port
    for secret in secrets:
        assert secret not in json.dumps([replies, port.calls], ensure_ascii=False), f"{secret} was shown"
        for file in store.rglob("*"):
            assert not file.is_file() or secret.encode() not in file.read_bytes(), f"{secret} is in {file.name}"


def item(view, title):
    found = [props for props in items(view) if props["title"] == title]
    assert found, f"No row {title!r} in {titles(view)}"
    return found[0]


def press(port, session, view, title, row=None, /, *, error=None, **values):
    return port.act(session, action(view, title, row and item(view, row)), error=error, **values)


def offers(view, row):
    names = {a["id"]: a["title"] for a in view["actions"]}
    return [names[key] for key in item(view, row)["actionIds"]]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


def menu(view):
    """The menu beside the search field, where the app looks for it."""
    return view["root"]["props"]["searchBarAccessory"]


def choose(port, session, view, value):
    known = [n["props"]["value"] for n in nodes(menu(view)) if n["type"] == "List.Dropdown.Item"]
    assert value in known, known
    return port.act(session, menu(view)["props"]["actionId"], value=value)


def field(view, name):
    found = [n["props"] for n in nodes(view["root"]) if n["props"].get("id") == name]
    assert found, f"No field {name}"
    return found[0]


def entries(view, name):
    """The (value, title) pairs that a field offers."""
    node = next(n for n in nodes(view["root"]) if n["props"].get("id") == name)
    return [(n["props"]["value"], n["props"]["title"]) for n in nodes(node) if n["type"].endswith("er.Item") or n["type"].endswith("Dropdown.Item")]


def change(port, session, view, name, value):
    """A field that calls back when it changes."""
    return port.act(session, field(view, name)["actionId"], value=value)


def extras(view, row):
    return [extra["text"] for extra in item(view, row)["accessories"]]


def sections(view):
    return titles(view, "List.Section")


def says(view):
    """The text of an empty list, an error page or a Detail."""
    empty = [f"{p['title']} {p.get('description')}" for p in items(view, "List.EmptyView")]
    return " ".join([view["root"]["props"].get("markdown") or "", *empty]).replace("\\", "")


def panel(view, row):
    return next(n for n in nodes(view["root"]) if n["type"] == "List.Item" and n["props"]["title"] == row)


def page(view, row):
    return next(n["props"]["markdown"] for n in nodes(panel(view, row)) if n["type"] == "List.Item.Detail").replace("\\", "")


def facts(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def tags(root):
    return [n["props"]["text"] for n in nodes(root) if n["type"].endswith("TagList.Item")]


def called(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return called(port, COPY)[-1]["text"]


def opened(port):
    return called(port, OPEN)[-1]["target"]


def notice(reply):
    return " ".join(effect.get("title") or "" for effect in reply.get("effects") or [])


def leaves(port, reply, words):
    """The command finished: it said so and went back to the start of the app."""
    assert reply["mode"] == "no-view" and words in json.dumps(reply, ensure_ascii=False), reply
    assert called(port, LEAVE)


TROUBLES = [((500, "<h1>oops</h1>"), "has problems"), ((429, {}), "limits how often"), ((404, "x"), "does not know this"), ((200, "<h1>login</h1>"), "cannot read")]


def recovers(port, site, command, query=None, troubles=TROUBLES, **more):
    """Uses a command while its service is broken in several ways, then when it works again."""
    site.down = troubles[0][0]
    session, view = port.open(command, **more)
    if query:
        view = port.search(session, query)
    for down, words in troubles:
        site.down = down
        view = press(port, session, view, "Refresh")
        assert words in says(view) and not items(view), (words, says(view), items(view))
        assert "<h1>" not in json.dumps(view)
    site.down = None
    return session, press(port, session, view, "Refresh")


def searches_oddly(port, session):
    """Cyrillic, emoji, control characters, nothing and very long texts."""
    for text in ("Привет мир", "👋🏽", "a\u0000b\n(", " ", "ы" * 20_000, ""):
        view = port.search(session, text)
        assert view["root"]["type"] == "List"
    return view


UPSTREAM = "GET raw.githubusercontent.com/raycast/extensions/e9f67c6b2c1a25a834ea6a3d2779f6bd25f12778/extensions/"


# --- documentation -----------------------------------------------------------------------------

def smell(name, first, second, third):
    return f'  {{ name: "{name}", link: "https://smells.example.org/{name.lower().replace(" ", "-")}", categories: {{ Obstruction: ["{first}"], Ocurrence: ["{second}"], SmellHierarchies: ["{third}"] }} }},\n'


def test_code_smells(data):
    source = "import { A } from 'x';\nexport const codeSmells: A[] = [\n" + smell("Long Cat", "Bloaters", "Data", "Code Smell") + smell("Лишний код", "Couplers", "Names", "Code Smell") + "];\n"
    site = Site({UPSTREAM + "code-smells/src/data/code-smells.ts": source})
    with drive("code-smells", data, site) as port:
        session, view = recovers(port, site, "index")
        assert sections(view) == ["Obstructions", "Occurrences", "Smell Hierarchies", "Smells"] and len(titles(view)) == 27
        view = port.search(session, "лишний")
        assert titles(view) == ["Лишний код"], titles(view)
        press(port, session, view, "Go to Лишний код")
        press(port, session, view, "Copy Link to Clipboard", "Лишний код")
        assert opened(port).startswith("https://smells.example.org/") and copied(port).startswith("https://smells.example.org/")
        view = port.search(session, "coup")
        assert titles(view) == ["Couplers"]
        view = press(port, session, view, "Show Couplers")
        assert titles(view) == ["Лишний код"]
        assert titles(back(port, session, view)) == ["Couplers"]
        searches_oddly(port, session)
        before = len(site.calls)
        port.open("index")
        assert len(site.calls) == before, "the table is kept"


def test_zod_documentation(data):
    four = "export const docs = [{ title: 'Intro', slug: '', headings: ['Features', 'Zero deps'] }, { title: 'Codecs', slug: 'codecs', headings: [{ title: 'Как это', headings: ['Async'] }] }] satisfies A[];"
    three = "export const docs = [{ title: 'Basics', id: 'basics', children: [{ title: 'Usage', id: 'basic-usage' }] }];"
    site = Site({UPSTREAM + "zod-documentation/src/docs/zod-4.ts": four, UPSTREAM + "zod-documentation/src/docs/zod-3.ts": three})
    with drive("zod-documentation", data, site) as port:
        session, view = recovers(port, site, "search-documentation")
        assert titles(view) == ["Intro", "Features | Intro", "Zero deps | Intro", "Codecs", "Как это | Codecs", "Async | Codecs | Как это"]
        press(port, session, view, "Open in Browser", "Async | Codecs | Как это")
        assert opened(port) == "https://zod.dev/codecs#async"
        view = searches_oddly(port, session)
        view = choose(port, session, view, "3")
        assert titles(view) == ["Usage | Basics"]
        press(port, session, view, "Copy to Clipboard", "Usage | Basics")
        assert copied(port) == "https://v3.zod.dev/?id=basic-usage"
        session, view = port.open("search-documentation")
        assert titles(view) == ["Usage | Basics"] and menu(view)["props"]["value"] == "3", "the version is remembered"


def test_serverless_framework_docs(data):
    pages = {"Guide": [{"title": "Введение", "subtitle": "Start", "url": "https://sls.example.org/intro"}], "Events": [{"title": "Cron", "subtitle": "", "url": "https://sls.example.org/cron"}]}
    site = Site({UPSTREAM + "serverless-framework-docs/src/documentation/latest.json": json.dumps(pages, indent=2, ensure_ascii=False)})
    with drive("serverless-framework-docs", data, site) as port:
        session, view = recovers(port, site, "index")
        assert sections(view) == ["Guide", "Events"] and titles(view) == ["Введение", "Cron"]
        assert titles(port.search(session, "events")) == ["Cron"]
        view = searches_oddly(port, session)
        press(port, session, view, "Open in Browser", "Cron")
        press(port, session, view, "Copy URL", "Введение")
        assert (opened(port), copied(port)) == ("https://sls.example.org/cron", "https://sls.example.org/intro")


def test_axios_docs(data):
    with drive("axios-docs", data) as port:
        session, view = port.open("index")
        assert sections(view) == ["Getting Started", "Axios API", "Other"] and len(titles(view)) == 14
        view = port.search(session, "errors")
        press(port, session, view, "Open in Browser", "Handling Errors")
        press(port, session, view, "Copy URL", "Handling Errors")
        assert opened(port) == copied(port) == "https://axios-http.com/docs/handling_errors"
        assert "Nothing Found" in says(port.search(session, "нет такого"))
        assert len(titles(searches_oddly(port, session))) == 14


def test_dotnet_api_browser(data):
    found = [{"displayName": "System.Collections.Generic.List<T>", "itemType": "Class", "url": "/dotnet/api/list", "description": "Список"},
             {"displayName": "System.String.Join(Char)", "itemType": "Method", "url": "/dotnet/api/join", "description": ""}]
    site = Site({"GET learn.microsoft.com/api/apibrowser/dotnet/search": lambda query, *_: (400, {}) if "(" in query["search"] else {"results": found}})
    with drive("dotnet-api-browser", data, site) as port:
        session, view = port.open("index")
        assert "Type the name" in says(view) and not site.calls, "nothing is asked before something is typed"
        session, view = recovers(port, site, "index", "list")
        assert site.calls[-1][1] == {"search": "list", "api-version": "0.2", "locale": "en-us"}
        assert titles(view) == ["List<T>", "String.Join(Char)"] and extras(view, "List<T>") == ["Class"]
        press(port, session, view, "Open in Browser", "List<T>")
        assert opened(port) == "https://learn.microsoft.com/dotnet/api/list"
        assert "Nothing Found" in says(port.search(session, "a("))
        searches_oddly(port, session)
        session, _ = port.open("index", preferences={"truncate": False})
        assert titles(port.search(session, "list"))[0] == "System.Collections.Generic.List<T>"


def test_directus(data):
    def hits(_, body, headers):
        assert headers["x-algolia-application-id"] and body["hitsPerPage"] == 15
        hit = {"objectID": "1", "url": "https://docs.example.org/a#b", "hierarchy": {"lvl0": "Docs", "lvl1": "Items &amp; API", "lvl2": "Поиск", "lvl3": body["query"][:20]}}
        return {"hits": [] if body["query"] == "none" else [hit, {"objectID": "2", "url": "https://docs.example.org/a", "hierarchy": {"lvl1": "Only a page", "lvl2": None}}]}
    site = Site({"POST T5BDNEU205-dsn.algolia.net/1/indexes/directus/query": hits, "POST t5bdneu205-dsn.algolia.net/1/indexes/directus/query": hits})
    with drive("directus", data, site) as port:
        session, view = recovers(port, site, "directus")
        assert sections(view) == ["Items & API"] and titles(view) == ["Поиск api"]
        view = port.search(session, "filter")
        assert titles(view) == ["Поиск filter"]
        press(port, session, view, "Open in Browser")
        press(port, session, view, "Copy URL")
        assert opened(port) == copied(port) == "https://docs.example.org/a#b"
        assert "did not find any matches" in says(port.search(session, "none"))
        searches_oddly(port, session)


def test_primer(data):
    react = {"name": "ActionBar", "status": "beta", "a11yReviewed": True, "props": [{"name": "size", "type": "'small' | 'large'", "required": True, "description": "Размер *x*", "defaultValue": "'small'"}],
             "subcomponents": [{"name": "ActionBar.Item", "props": [{"name": "icon", "type": "Component", "deprecated": True}]}]}
    site = Site({"GET primer-5dd8f1e892-26441320.drafts.github.io/components.json": {"components": [
        {"id": "action-bar", "name": "Action bar", "description": "Кнопки в ряд", "implementations": {"react": react}}, {"id": "ghost", "name": "Ghost", "description": ""}, 5]}})
    with drive("primer", data, site) as port:
        session, view = recovers(port, site, "index")
        assert titles(view) == ["Action bar", "Ghost"] and tags(panel(view, "Action bar")) == ["Beta", "Reviewed"]
        assert facts(panel(view, "Ghost"))["React Implementation"] == "Not available"
        for title, target in [("Open Documentation", "https://primer.style/design/components/action-bar"), ("Open React Documentation", "https://primer.style/design/components/action-bar/react"),
                              ("Open React Source Code", "https://github.com/primer/react/blob/main/src/ActionBar")]:
            press(port, session, view, title, "Action bar")
            assert opened(port) == target
        press(port, session, view, "Copy React Component Name", "Action bar")
        assert copied(port) == "ActionBar"
        props = press(port, session, view, "View React Props", "Action bar")
        assert titles(props) == ["size", "icon"] and sections(props) == ["ActionBar", "ActionBar.Item"]
        assert extras(props, "size") == ["Required"] and extras(props, "icon") == ["Deprecated"] and facts(panel(props, "size")) == {"Default Value": "'small'"}
        press(port, session, props, "Copy Prop Name", "size")
        assert copied(port) == "size"
        props = choose(port, session, props, "ActionBar.Item")
        assert titles(props) == ["icon"]
        assert titles(back(port, session, props)) == ["Action bar", "Ghost"]
        searches_oddly(port, session)


def test_mandarin_chinese_dictionary(data):
    word = {"title": "河", "Field": "國語", "revised_dict": {"heteronyms": [{"bopomofo": "ㄏㄜˊ", "pinyin": "hé", "definitions": [{"def": "水道的通稱。[例]江河"}]}]}}

    def look(query, *_):
        if query["api_key"] != "mandarin-key-5":
            return json.dumps('{"message": "api_key" error}')
        return word if query["term"] == "河" else {}
    site = Site({"GET pedia.cloud.edu.tw/api/v2/Detail": look})
    with drive("mandarin-chinese-dictionary", data, site, secrets=["mandarin-key-5", "wrong-key-6"]) as port:
        session, view = port.open("find-textual-definition")
        assert "API Key Needed" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        press(port, session, view, "Get an API Key")
        assert called(port, "host.settings.open") and opened(port) == "https://pedia.cloud.edu.tw/Home/OpenAPI"
        session, _ = port.open("find-textual-definition", preferences={"apiKey": "wrong-key-6"})
        assert "does not know the key" in says(port.search(session, "河"))
        session, view = recovers(port, site, "find-textual-definition", "河", preferences={"apiKey": "mandarin-key-5"})
        assert titles(view) == ["河"] and extras(view, "河") == ["國語"] and facts(panel(view, "河")) == {"bopomofo": "ㄏㄜˊ", "pinyin": "hé"}
        assert "水道的通稱。" in page(view, "河") and "[例]江河" in page(view, "河")
        press(port, session, view, "Open in Web")
        assert unquote(opened(port)) == "https://pedia.cloud.edu.tw/Entry/Detail?title=河"
        assert "No Entry Found" in says(port.search(session, "無"))
        searches_oddly(port, session)


def test_r_pkg_search(data):
    source = {"Package": "ggplot2", "Version": "4.0.1", "Title": "Графика", "Description": "Plots *well*", "Date/Publication": "2026-02-03 10:00:00 UTC", "downloads": 1000, "revdeps": 11,
              "URL": "https://ggplot2.example.org,\nhttps://github.com/acme/ggplot2", "BugReports": "https://github.com/acme/ggplot2/issues", "Depends": "R (>= 4.1)", "Imports": "cli (*), rlang", "Author": "Анна,\nLi"}
    hits = [{"_score": 9, "_source": {"Package": "ggplot2extra", "Version": "1", "Title": "x"}}, {"_score": 1, "_source": source}, {"_source": {"Package": "bad\")"}}]
    site = Site({"GET search.r-pkg.org/package/_search": lambda query, *_: (400, {}) if "(" in query["q"] else {"hits": {"hits": hits}}})
    with drive("r-pkg-search", data, site) as port:
        session, view = port.open("index")
        assert "Type a name" in says(view) and not site.calls
        session, view = recovers(port, site, "index", "ggplot2")
        assert site.calls[-1][1] == {"q": "ggplot2", "size": "25"}
        assert titles(view) == ["ggplot2", "ggplot2extra"], "the exact name comes first"
        assert offers(view, "ggplot2")[0] == "Open Homepage" and offers(view, "ggplot2extra")[0] == "Open on CRAN"
        press(port, session, view, 'Copy install.packages("ggplot2")', "ggplot2")
        assert copied(port) == 'install.packages("ggplot2")'
        press(port, session, view, 'Copy pak::pak("acme/ggplot2")', "ggplot2")
        assert copied(port) == 'pak::pak("acme/ggplot2")'
        press(port, session, view, "Open Homepage", "ggplot2")
        assert opened(port) == "https://ggplot2.example.org/"
        about = press(port, session, view, "Description", "ggplot2")
        assert facts(about["root"]) == {"Version": "4.0.1", "Updated": "2026-02-03", "Downloads": "1000", "Dependencies": "3", "Reverse Dependencies": "10"}
        assert "**Imports:** cli, rlang" in says(about) and "- Анна" in says(about)
        assert titles(press(port, session, about, "Back to package search results")) == ["ggplot2", "ggplot2extra"]
        assert "Leave them out" in says(port.search(session, "a("))
        searches_oddly(port, session)
        session, _ = port.open("index", preferences={"defaultCopyAction": "alt", "defaultAlternateInstall": "devtools", "defaultOpenAction": "openBug"})
        offered = offers(port.search(session, "ggplot2"), "ggplot2")
        assert offered[0] == "Open Bugs" and [name for name in offered if "install" in name][0] == 'Copy devtools::install_cran("ggplot2")'


# --- backstage ---------------------------------------------------------------------------------

def component(name, **more):
    return {"kind": "Component", "metadata": {"name": name, "namespace": "default", "description": more.get("about", ""), "links": more.get("links", [])}, "spec": {"owner": more.get("owner", "team-a")}}


CATALOG = "GET backstage.example.org/base/api/catalog/entities"
BACKSTAGE = {"backstageUrl": "https://backstage.example.org/base/"}


def test_backstage_with_a_token(data):
    site = Site({CATALOG: [component("web", about="Сайт", links=[{"title": "Wiki", "url": "https://wiki.example.org/"}]), component("api"), {"metadata": 5}]})
    more = {"preferences": BACKSTAGE | {"backstageStaticToken": "static-77"}}
    with drive("backstage", data, site, secrets=["static-77"]) as port:
        _, view = port.open("search-components")
        assert "Address Needed" in says(view) and not site.calls
        _, view = port.open("search-components", preferences={"backstageUrl": "ftp://x"})
        assert "Address Not Valid" in says(view) and not site.calls
        session, view = recovers(port, site, "search-components", **more)
        assert titles(view) == ["api", "web"] and extras(view, "web") == ["team-a"]
        assert site.calls[-1][1] == {"filter": "kind=component"} and site.calls[-1][3]["authorization"] == "Bearer static-77"
        press(port, session, view, "Open in Backstage", "web")
        assert opened(port) == "https://backstage.example.org/base/catalog/default/component/web"
        links = press(port, session, view, "Search Links", "web")
        press(port, session, links, "Open Link", "Wiki")
        assert opened(port) == "https://wiki.example.org/"
        back(port, session, links)
        view = searches_oddly(port, session)
        site.down, before = (302, "", {"Location": "https://evil.example.org/"}), len(site.calls)
        view = press(port, session, view, "Refresh")
        assert "Backstage Wants a Sign-In" in says(view) and len(site.calls) == before + 1, "a redirect is not followed"
        press(port, session, view, "Open Settings")
        site.down = None
        port.open("search-components", preferences={"backstageUrl": "http://backstage.example.org/base"})
        assert "authorization" not in site.calls[-1][3], "a server at home needs no token"


def test_backstage_behind_google(data):
    tokens = iter(range(1, 9))

    def token(_, form, __):
        assert form["client_id"] == "own-client" and form["client_secret"] == "own-secret"
        if form["grant_type"] == "authorization_code":
            assert form["code"] == "c0de-1" and len(form["code_verifier"]) == 64 and form["redirect_uri"] == "http://127.0.0.1"
            return {"access_token": "acc-1", "id_token": "for-own-client", "refresh_token": "refresh-g1", "expires_in": 3599}
        assert form["refresh_token"] == "refresh-g1" and form["audience"] == "iap-client"
        return {"id_token": f"iap-token-{next(tokens)}", "expires_in": 3599}
    good = ["iap-token-1"]
    site = Site({"POST oauth2.googleapis.com/token": token, CATALOG: lambda _, __, headers: [component("web")] if headers.get("authorization") == f"Bearer {good[0]}" else (401, "")})
    more = {"preferences": BACKSTAGE | {"iapOAuthClientId": "iap-client", "raycastOAuthClientId": "own-client", "googleClientSecret": "own-secret"}}
    with drive("backstage", data, site, secrets=["own-secret", "c0de-1", "refresh-g1", "iap-token-1", "iap-token-2", "for-own-client"]) as port:
        session, view = port.open("search-components", preferences={**more["preferences"], "googleClientSecret": ""})
        assert "Client Secret Needed" in says(view)
        session, view = port.open("search-components", **more)
        assert "Sign in to Google" in says(view)
        view = press(port, session, view, "Open Sign-In Page")
        asked = dict(parse_qsl(urlsplit(opened(port)).query))
        assert opened(port).startswith("https://accounts.google.com/") and (asked["client_id"], asked["code_challenge_method"], asked["access_type"]) == ("own-client", "S256", "offline")
        view = press(port, session, view, "Finish Sign-In", error="Check the Form", codeSecret="http://127.0.0.1/?code=c0de-1&state=other")
        assert "does not belong" in field(view, "codeSecret")["error"] and not site.sent("token")
        # The window may close while the browser is in front.
        session, view = port.open("search-components", **more)
        view = press(port, session, view, "Finish Sign-In", codeSecret=f"http://127.0.0.1/?state={asked['state']}&code=c0de-1")
        assert titles(view) == ["web"]
        good[0] = "iap-token-2"
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["web"] and len(site.sent("token")) == 3, "a token that ended early is renewed once"
        view = press(port, session, view, "Sign Out of Google", "web")
        assert "Sign in to Google" in says(view)


# --- trek --------------------------------------------------------------------------------------

B = "3.basecampapi.com/11/"
MINE = {"preferences": {"clientId": "client-1", "clientSecret": "trek-secret-9"}}
TREK_SECRETS = ["trek-secret-9", "trek-code-1", "trek-token-1", "trek-token-2", "trek-refresh-1"]


def todo(number, title, **more):
    person = lambda name: {"id": 1, "name": name, "email_address": "person@example.org"}  # noqa: E731
    return {"id": number, "title": title, "status": "active", "completed": False, "due_on": "2026-12-31", "starts_on": None, "created_at": "2026-01-02T03:04:05Z", "description": "<div>Очень <strong>важно</strong></div>",
            "parent": {"title": "Launch", "app_url": "https://3.basecamp.com/11/lists/8"}, "creator": {"name": "Li", "company": {"name": "Acme"}}, "assignees": [person("Анна")], "completion_subscribers": [],
            "comments_count": 1, "visible_to_clients": False, "app_url": f"https://3.basecamp.com/11/todos/{number}", "comments_url": f"https://3.basecampapi.com/11/buckets/5/recordings/{number}/comments.json", **more}


def basecamp(**more):
    def token(_, form, __):
        assert form["client_id"] == "client-1" and form["client_secret"] == "trek-secret-9"
        if form["type"] == "refresh":
            assert form["refresh_token"] == "trek-refresh-1"
            return {"access_token": "trek-token-2", "expires_in": 1209600}
        assert form["type"] == "web_server" and form["code"] == "trek-code-1" and form["redirect_uri"] == "http://localhost/callback"
        return {"access_token": "trek-token-1", "refresh_token": "trek-refresh-1", "expires_in": 1209600}

    dock = [{"id": 6, "name": "todoset", "title": "To-dos", "enabled": True, "app_url": "https://3.basecamp.com/11/todosets/6"}, {"id": 7, "name": "schedule", "title": "Schedule", "enabled": True, "app_url": "https://3.basecamp.com/11/schedules/7"}]
    projects = [{"id": 4, "name": "Archive", "bookmarked": False, "dock": [{"id": 9, "name": "schedule", "enabled": False}]}, {"id": 5, "name": "Мост", "bookmarked": True, "dock": dock}]
    lists = [{"id": 8, "title": "Launch", "completed_ratio": "1/3", "app_url": "https://3.basecamp.com/11/lists/8"}, {"id": 80, "title": "Later", "completed_ratio": "0/0", "app_url": "https://3.basecamp.com/11/lists/80"}]

    def paged(query, *_):
        if query.get("page") == "2":
            return [todo(22, "Second page")]
        return 200, [todo(21, "Мост 👋"), todo(23, "Done one", completed=True)], {"Link": '<https://3.basecampapi.com/11/x?page=2>; rel="next"'}
    return Site({
        "POST launchpad.37signals.com/authorization/token": token,
        "GET launchpad.37signals.com/authorization.json": {"accounts": [{"product": "bc3", "id": 11, "name": "Студия"}, {"product": "bcx", "id": 12, "name": "Old"}, {"product": "bc3", "id": "1/2", "name": "Odd"}]},
        f"GET {B}projects.json": projects, f"GET {B}buckets/5/todosets/6/todolists.json": lists, f"GET {B}buckets/5/todolists/8/todos.json": paged,
        f"GET {B}projects/5/people.json": [{"id": 1, "name": "Анна"}, {"id": 2, "name": "Li"}, {"id": 3, "name": "Li"}], f"GET {B}projects/4/people.json": [],
        f"GET {B}buckets/5/recordings/21/comments.json": [{"id": 31, "creator": {"name": "Li"}, "created_at": "2026-01-02T03:04:05Z", "content": "<div>Да!</div>"}],
        f"POST {B}buckets/5/recordings/21/comments.json": (201, {"id": 32}), f"POST {B}buckets/5/todos/21/completion.json": (204, ""),
        f"PUT {B}buckets/5/recordings/21/status/trashed.json": (204, ""), f"POST {B}buckets/5/todolists/8/todos.json": (201, {"id": 40}),
        f"POST {B}buckets/5/schedules/7/entries.json": (201, {"id": 50, "app_url": "https://3.basecamp.com/11/entries/50"}), **more})


def sign_in(port, command="view-all-basecamps"):
    session, view = port.open(command, **MINE)
    view = press(port, session, view, "Open Sign-In Page")
    asked = dict(parse_qsl(urlsplit(opened(port)).query))
    assert opened(port).startswith("https://launchpad.37signals.com/authorization/new?") and (asked["type"], asked["client_id"], asked["redirect_uri"]) == ("web_server", "client-1", "http://localhost/callback")
    return session, press(port, session, view, "Finish Sign-In", codeSecret="http://localhost/callback?code=trek-code-1")


def lists_of(port, session, view):
    """From the accounts to the to-do lists of the project Мост."""
    for title, row in [("Select Account", "Студия"), ("Select Project", "Мост"), ("View Todo Lists", "To-dos")]:
        view = press(port, session, view, title, row)
    return view


def test_trek_signs_in_and_shows_projects(data):
    site = basecamp()
    with drive("trek", data, site, secrets=TREK_SECRETS) as port:
        session, view = port.open("view-all-basecamps")
        assert "Client ID Needed" in says(view) and not site.calls
        press(port, session, view, "Open Settings")
        press(port, session, view, "Register an Application")
        assert opened(port) == "https://launchpad.37signals.com/integrations"
        session, view = sign_in(port)
        assert titles(view) == ["Студия"], "only accounts of this Basecamp, with proper ids"
        assert site.calls[-1][3]["authorization"] == "Bearer trek-token-1"
        projects = press(port, session, view, "Select Account", "Студия")
        assert titles(projects) == ["Мост", "Archive"], "bookmarked ones come first"
        press(port, session, projects, "Open Project", "Мост")
        assert opened(port) == "https://3.basecamp.com/11/projects/5"
        for down, words in [((500, "<h1>x</h1>"), "has problems"), ((200, "{}"), "cannot read"), ((403, ""), "refused this request")]:
            site.down = down
            projects = press(port, session, projects, "Refresh")
            assert words in says(projects), says(projects)
        site.down = None
        projects = press(port, session, projects, "Refresh")
        assert "turned off" in says(press(port, session, projects, "Select Project", "Archive"))
        # The default Basecamp opens at once.
        _, view = port.open("view-projects", **MINE)
        assert "No Default Basecamp Set" in says(view)
        session, view = port.open("view-all-basecamps", **MINE)
        view = press(port, session, view, "Set Default Basecamp", "Студия")
        assert extras(view, "Студия") == ["★"] and "Default Basecamp set" in notice(view)
        other, projects = port.open("view-projects", **MINE)
        assert titles(projects) == ["Мост", "Archive"]
        searches_oddly(port, other)
        view = press(port, session, view, "Remove Default Basecamp", "Студия")
        assert extras(view, "Студия") == []
        view = press(port, session, view, "Sign Out", "Студия")
        assert "Sign in to Basecamp" in says(view)


def test_trek_works_with_todos(data):
    answer = {"response": 0}
    site = basecamp()
    with drive("trek", data, site, {ASK: lambda _: dict(answer)}, secrets=TREK_SECRETS + ["person@example.org"]) as port:
        session, view = sign_in(port)
        lists = lists_of(port, session, view)
        assert titles(lists) == ["Launch", "Later"] and extras(lists, "Launch") == ["1/3 done"]
        todos = press(port, session, lists, "View Todos", "Launch")
        assert titles(todos) == ["Мост 👋", "Done one"] and todos["root"]["props"]["pagination"]["hasMore"]
        assert "Очень **важно**" in page(todos, "Мост 👋")
        known = facts(panel(todos, "Мост 👋"))
        assert (known["Due Date"], known["Company"], known["Comments"], known["Visibility"]) == ("2026-12-31", "Acme", "1", "Internal Only") and "Анна" in tags(panel(todos, "Мост 👋"))
        assert "Mark as Complete" not in offers(todos, "Done one")
        todos = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(todos) == ["Мост 👋", "Done one", "Second page"] and not todos["root"]["props"]["pagination"]["hasMore"]
        press(port, session, todos, "Copy URL to Todo", "Мост 👋")
        assert copied(port) == "https://3.basecamp.com/11/todos/21"
        todos = press(port, session, todos, "Mark as Complete", "Мост 👋")
        assert len(site.sent("completion")) == 1 and "marked as complete" in notice(todos)
        press(port, session, todos, "Move to Trash", "Мост 👋")
        assert not site.sent("trashed") and "Мост 👋" in called(port, ASK)[-1]["message"]
        answer["response"] = 1
        todos = press(port, session, todos, "Move to Trash", "Мост 👋")
        assert len(site.sent("trashed")) == 1 and "moved to the trash" in notice(todos)
        site.table[f"PUT {B}buckets/5/recordings/21/status/trashed.json"] = (500, "")
        todos = press(port, session, todos, "Move to Trash", "Мост 👋", error="Service Trouble")
        assert len(site.sent("trashed")) == 2, "a change that failed is not repeated"

        comments = press(port, session, todos, "View Comments", "Мост 👋")
        assert titles(comments) == ["Comment by Li"] and "Да!" in page(comments, "Comment by Li")
        form = press(port, session, comments, "Add Comment", "Comment by Li")
        form = press(port, session, form, "Add Comment", error="Check the Form", comment=" ")
        comments = press(port, session, form, "Add Comment", comment="Привет **мир** <b>")
        assert site.sent("POST " + B + "buckets/5/recordings/21/comments")[-1][2] == {"content": "<div>Привет <strong>мир</strong> &lt;b&gt;</div>"}
        assert titles(comments) == ["Comment by Li"] and "Comment added" in notice(comments)
        todos = press(port, session, comments, "Mark Todo Complete", "Comment by Li")
        assert "Done one" in titles(todos) and len(site.sent("completion")) == 2

        form = press(port, session, todos, "Create Todo", "Мост 👋")
        assert entries(form, "assignees-5") == [("Анна", "Анна"), ("Li", "Li"), ("Li (3)", "Li (3)")]
        form = press(port, session, form, "Create Todo", error="Check the Form", title="", due="soon")
        assert field(form, "title")["error"] and field(form, "due")["error"]
        done = press(port, session, form, "Create Todo", title="Новое", due="2026-12-31", notes="a", notify=True, **{"assignees-5": ["Li (3)"], "watchers-5": ["Анна"]})
        assert "To-do created" in notice(done) and "Done one" in titles(done)
        assert site.sent("POST " + B + "buckets/5/todolists/8/todos")[-1][2] == {"content": "Новое", "due_on": "2026-12-31", "description": "<div>a</div>", "assignee_ids": [3], "notify": True, "completion_subscriber_ids": [1]}


def test_trek_default_list(data):
    site, post = basecamp(), f"POST {B}buckets/5/todolists/8/todos"
    with drive("trek", data, site, secrets=TREK_SECRETS) as port:
        port.open("quick-create-todo", arguments={"todo-name": "x"}, error="No default to-do list set", **MINE)
        session, view = port.open("create-todo-default-list", **MINE)
        assert "No Default Todo List Set" in says(view)
        port.open("view-projects", **MINE)
        view = press(port, session, view, "View All Basecamps")
        view = press(port, session, view, "Open Sign-In Page")
        view = press(port, session, view, "Finish Sign-In", codeSecret="http://localhost/callback?code=trek-code-1")
        lists = lists_of(port, session, view)
        lists = press(port, session, lists, "Set Default Todo List", "Launch")
        assert "★" in extras(lists, "Launch") and "Set Default Todo List" not in offers(lists, "Launch")
        view = lists
        for _ in range(4):
            view = back(port, session, view)
        assert field(view, "title"), "the first screen knows about the new default"
        reply = press(port, session, view, "Create Todo", title="From the form")
        leaves(port, reply, "To-do created")
        assert site.sent(post)[-1][2] == {"content": "From the form"}

        _, reply = port.open("quick-create-todo", arguments={"todo-name": "Молоко 🥛", "todo-description": "2 *литра*"}, **MINE)
        assert "To-do created" in json.dumps(reply) and site.sent(post)[-1][2] == {"content": "Молоко 🥛", "description": "<div>2 <em>литра</em></div>"}
        port.open("quick-create-todo", arguments={"todo-name": " "}, error="Write what is to be done", **MINE)
        count = len(site.sent(post))
        site.table[post + ".json"] = (503, "")
        port.open("quick-create-todo", arguments={"todo-name": "x"}, error="Service Trouble", **MINE)
        assert len(site.sent(post)) == count + 1, "a change that failed is not repeated"

        # A refused token is renewed once, and only then the change is sent again.
        site.table[post + ".json"] = lambda _, __, headers: (201, {"id": 1}) if headers["authorization"] == "Bearer trek-token-2" else (401, "")
        port.open("quick-create-todo", arguments={"todo-name": "y"}, **MINE)
        assert len(site.sent(post)) == count + 3 and len(site.sent("authorization/token")) == 2

        session, view = port.open("create-todo-default-list", **MINE)
        view = press(port, session, view, "Clear Default Todo List")
        assert "No Default Todo List Set" in says(view)


def test_trek_create_todo_anywhere(data):
    site = basecamp()
    with drive("trek", data, site, secrets=TREK_SECRETS) as port:
        session, view = sign_in(port, "create-todo")
        assert field(view, "account")["value"] == "11", "the only account is chosen"
        assert entries(view, "project") == [("", "Choose…"), ("5", "★ Мост"), ("4", "Archive")] and entries(view, "list") == [("", "Choose…")]
        view = change(port, session, view, "project", "5")
        assert entries(view, "list") == [("", "Choose…"), ("8", "Launch"), ("80", "Later")] and field(view, "assignees-5")
        view = press(port, session, view, "Create Todo", error="Check the Form", title="a")
        assert field(view, "list")["error"] == "To-Do List is required" and field(view, "title")["defaultValue"] == "a"
        view = change(port, session, view, "list", "8")
        reply = press(port, session, view, "Create Todo", title="Где угодно", notify=True)
        leaves(port, reply, "To-do created")
        assert site.sent("POST " + B)[-1][0].endswith("todolists/8/todos.json") and site.sent("POST " + B)[-1][2] == {"content": "Где угодно"}
        session, view = port.open("create-todo", **MINE)
        assert field(view, "project")["value"] == "5", "the last project is remembered"
        site.down = (500, "")
        view = press(port, session, view, "Refresh")
        assert "has problems" in says(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert entries(view, "list")[1] == ("8", "Launch")


def test_trek_schedule_meeting(data):
    site, post = basecamp(), "POST " + B + "buckets/5/schedules/7/entries.json"
    with drive("trek", data, site, secrets=TREK_SECRETS) as port:
        session, view = sign_in(port, "schedule-meeting")
        view = change(port, session, view, "project", "4")
        assert "No Schedule Available" in titles(view, "Form.Description")
        view = change(port, session, view, "project", "5")
        assert field(view, "schedule")["value"] == "7"
        view = press(port, session, view, "Schedule Meeting", error="Check the Form", summary="", start="2026-12-31 10:00", end="2026-12-31 09:00")
        assert field(view, "summary")["error"] and "before the start" in field(view, "end")["error"]
        reply = press(port, session, view, "Schedule Meeting", summary="Встреча", start="2026-12-31T10:00:00Z", end="2026-12-31T11:00:00Z", description="", notify=True, **{"participants-5": ["Анна"]})
        leaves(port, reply, "Meeting scheduled")
        assert copied(port) == "https://3.basecamp.com/11/entries/50"
        assert site.sent(post)[-1][2] == {"summary": "Встреча", "starts_at": "2026-12-31T10:00:00Z", "ends_at": "2026-12-31T11:00:00Z", "all_day": False, "participant_ids": [1], "notify": True}
        copies = len(called(port, COPY))
        session, view = port.open("schedule-meeting", preferences={**MINE["preferences"], "copyMeetingUrl": False})
        assert field(view, "project")["value"] == "5" and len(field(view, "start")["defaultValue"]) == 16
        view = change(port, session, view, "allDay", True)
        assert field(view, "day")["defaultValue"] in [(date.today() + timedelta(days=days)).isoformat() for days in (0, 1)]
        press(port, session, view, "Schedule Meeting", summary="Весь день", day="2026-12-31")
        assert site.sent(post)[-1][2] == {"summary": "Весь день", "starts_at": "2026-12-31", "ends_at": "2026-12-31", "all_day": True}
        assert len(called(port, COPY)) == copies and len(site.sent(post)) == 2


# --- omg.lol -----------------------------------------------------------------------------------

O = "api.omg.lol/address/some/"  # noqa: E741
OMG = {"preferences": {"apiKey": "omg-key-3"}}


def omg(response, status=200):
    return status, {"request": {"status_code": status, "success": status < 300}, "response": response}


def lol(**more):
    addresses = [{"address": "late", "registration": {"unix_epoch_time": 200}}, {"address": "some", "registration": {"unix_epoch_time": "100"}}]
    return Site({"GET api.omg.lol/account/list/addresses": omg(addresses),
                 f"GET {O}pastebin": omg({"pastebin": [{"title": "notes", "content": "Привет\n```\nx", "listed": 1}, {"title": "b", "content": "b"}]}),
                 f"GET {O}purls": omg({"purls": [{"name": "site", "url": "https://target.example.org/", "counter": 5, "listed": None}]}),
                 f"GET {O}statuses": omg({"statuses": [{"id": "5f", "content": "Кофе", "emoji": "☕"}]}),
                 f"POST {O}pastebin": lambda _, body, __: omg({"title": body["title"]}), f"POST {O}purl": lambda _, body, __: omg({"name": body["name"]}),
                 f"POST {O}statuses": omg({"id": "6a", "url": "https://status.lol/some/6a"}), f"DELETE {O}pastebin/notes": omg({"message": "ok"}), f"DELETE {O}purl/site": omg({"message": "ok"}),
                 f"DELETE {O}statuses/5f": omg({"message": "ok"}), **more})


def test_omg_lol_lists(data):
    site, answer = lol(), {"response": 0}
    with drive("omg-lol", data, site, {ASK: lambda _: dict(answer)}, secrets=["omg-key-3"]) as port:
        _, view = port.open("view-pastebin")
        assert "API Key Needed" in says(view) and not site.calls
        session, view = recovers(port, site, "view-pastebin", **OMG)
        assert titles(view) == ["notes", "b"] and site.calls[-1][3]["authorization"] == "Bearer omg-key-3"
        assert facts(panel(view, "notes")) == {"Title": "notes", "URL": "https://some.paste.lol/notes", "Listed": "yes"} and facts(panel(view, "b"))["Listed"] == "no"
        press(port, session, view, "Copy to Clipboard", "notes")
        assert copied(port) == "Привет\n```\nx"
        press(port, session, view, "Copy URL to Clipboard", "notes")
        assert copied(port) == "https://some.paste.lol/notes"
        searches_oddly(port, session)
        for command, row, path, words in [("view-pastebin", "notes", "pastebin/notes", "paste"), ("view-purls", "site", "purl/site", "PURL"), ("view-statuses", "☕ Кофе", "statuses/5f", "status")]:
            session, view = port.open(command, **OMG)
            answer["response"] = 0
            press(port, session, view, "Delete", row)
            assert not site.sent("DELETE") and row in called(port, ASK)[-1]["message"]
            answer["response"] = 1
            view = press(port, session, view, "Delete", row)
            assert [call[0] for call in site.sent("DELETE")] == [f"DELETE {O}{path}"] and f"The {words} was deleted" in notice(view)
            site.table[f"DELETE {O}{path}"] = (502, "")
            view = press(port, session, view, "Delete", row, error="Service Trouble")
            assert len(site.sent("DELETE")) == 2, "a change that failed is not repeated"
            site.calls.clear()
        press(port, session, view, "Copy to Clipboard", "☕ Кофе")
        press(port, session, view, "Open in Browser", "☕ Кофе")
        assert (copied(port), opened(port)) == ("☕ Кофе", "https://some.status.lol/5f")
        session, view = port.open("view-purls", **OMG)
        assert facts(panel(view, "site")) == {"Name": "site", "URL": "https://target.example.org/", "Counter": "5", "Listed": "no"}
        press(port, session, view, "Copy to Clipboard", "site")
        press(port, session, view, "Open in Browser", "site")
        assert (copied(port), opened(port)) == ("https://some.url.lol/site", "https://target.example.org/")
        site.table = {"GET api.omg.lol/address/other/pastebin": omg({"pastebin": []}), "GET api.omg.lol/address/other/statuses": omg({"message": "none"}, 404)}
        _, view = port.open("view-pastebin", preferences={"apiKey": "omg-key-3", "username": "@Other"})
        assert "No pastes in your pastebin!" in says(view)
        _, view = port.open("view-statuses", preferences={"apiKey": "omg-key-3", "username": "other"})
        assert "No statuses!" in says(view)
        site.down = omg({"message": "no"}, 401)
        _, view = port.open("view-purls", **OMG)
        assert "API Key Not Accepted" in says(view)


def test_omg_lol_creates(data):
    site, answer = lol(), {"response": 0}
    site.table[f"GET {O}pastebin/taken"] = omg({"paste": {"title": "taken"}})
    emoji = {"components": {}, "emojis": [{"emoji": "😀", "description": "grinning face", "category": "face-emotion"}, {"emoji": "🐈", "description": "cat", "category": "animals-nature"}]}
    file = "GET cdn.jsdelivr.net/npm/unicode-emoji@2.5.0/unicode-emoji.js"
    with drive("omg-lol", data, site, {ASK: lambda _: dict(answer), "host.clipboard.read": "Из буфера"}, secrets=["omg-key-3"]) as port:
        session, view = port.open("create-paste", **OMG)
        view = press(port, session, view, "Create", error="Check the Form", title="a b", content="")
        assert field(view, "title")["error"] and field(view, "content")["error"] and not site.calls
        press(port, session, view, "Create", title="taken", content="x")
        assert not site.sent("POST") and "Replace this paste?" in called(port, ASK)[-1]["title"]
        site.table[f"GET {O}pastebin/new"] = (500, "")
        view = press(port, session, view, "Create", error="Service Trouble", title="new", content="x")
        assert not site.sent("POST"), "without an answer nothing is replaced"
        answer["response"] = 1
        reply = press(port, session, view, "Create", title="taken", content="Текст", listed=True)
        leaves(port, reply, "Paste created and copied")
        assert site.sent("POST")[-1][2] == {"title": "taken", "content": "Текст", "listed": "on"} and copied(port) == "https://paste.lol/some/taken"

        session, view = port.open("create-purl", **OMG)
        view = press(port, session, view, "Create", error="Check the Form", name="", url="nothing")
        assert field(view, "name")["error"] and field(view, "url")["error"]
        questions = len(called(port, ASK))
        press(port, session, view, "Create", name="docs", url="https://docs.example.org/", listed=False)
        assert site.sent("POST")[-1][2] == {"name": "docs", "url": "https://docs.example.org/", "listed": False} and copied(port) == "https://some.url.lol/docs" and len(called(port, ASK)) == questions

        session, view = port.open("create-status", **OMG)
        assert entries(view, "emoji") == [("", "✨ Default Emoji")] and any("could not be loaded" in n["props"].get("text", "") for n in nodes(view["root"]))
        site.table[file] = "export default " + json.dumps(emoji, ensure_ascii=False) + ";"
        view = press(port, session, view, "Refresh")
        assert [value for value, _ in entries(view, "emoji")] == ["", "😀", "🐈"] and titles(view, "Form.Dropdown.Section") == ["Smileys & Emotion", "Animals & Nature"]
        view = press(port, session, view, "Create", error="Check the Form", content="", skip=True)
        press(port, session, view, "Create", emoji="🐈", content="Мяу", skip=True)
        assert site.sent("POST")[-1][2] == {"emoji": "🐈", "content": "Мяу", "skip_mastodon_post": False} and copied(port) == "https://status.lol/some/6a"
        loads = len(site.sent("jsdelivr"))
        session, view = port.open("create-status", **OMG)
        assert len(site.sent("jsdelivr")) == loads, "the emoji are kept"
        press(port, session, view, "Create", emoji="", content="x", skip=False)
        assert site.sent("POST")[-1][2] == {"emoji": None, "content": "x", "skip_mastodon_post": True}

        count = len(site.sent("POST"))
        _, reply = port.open("create-paste-clipboard", **OMG)
        body = site.sent("POST")[-1][2]
        assert body["content"] == "Из буфера" and len(body["title"]) == 6 and copied(port) == f"https://paste.lol/some/{body['title']}" and len(site.sent("POST")) == count + 1
        port.effects["host.clipboard.read"] = ""
        port.open("create-paste-clipboard", error="holds no text", **OMG)
        port.effects["host.clipboard.read"] = "x"
        site.table[f"POST {O}pastebin"] = (503, "")
        port.open("create-paste-clipboard", error="Service Trouble", **OMG)
        assert len(site.sent("POST")) == count + 2


# --- improvmx ----------------------------------------------------------------------------------

V = "api.improvmx.com/v3/"
MX = {"preferences": {"api_token": "mx-token-4"}}


def improv(premium=True, **more):
    def domains(query, *_):
        rows = [{"domain": "example.org", "display": "example.org", "active": True, "banned": False, "aliases": [1, 2]}] if query["page"] == "1" else [{"domain": "xn--e1afmkfd.example", "display": "пример.example", "active": False, "aliases": []}]
        return {"success": True, "domains": rows, "total": 2, "limit": 1, "page": int(query["page"])}
    event = {"id": "e1", "status": "DELIVERED", "message": "Принято", "created": 1_700_000_000_000, "code": 250, "local": "mx1", "server": "mail.example.org", "recipient": {"name": "Li", "email": "li@example.org"}}
    return Site({f"GET {V}domains": domains, f"GET {V}account": {"account": {"email": "me@example.org", "premium": premium}}, f"POST {V}domains/example.org/aliases": lambda _, body, __: {"alias": {"alias": body["alias"]}},
                 f"GET {V}domains/example.org/aliases": {"aliases": [{"alias": "news", "forward": "me@example.org", "created": 1_700_000_000_000}], "total": 1, "limit": 50, "page": 1},
                 f"GET {V}domains/example.org/logs": {"logs": [{"id": "l1", "subject": "Письмо", "url": "https://logs.example.org/l1", "events": [event, {**event, "id": "e2", "status": "QUEUED"}]}, {"id": "l2", "subject": "Письмо", "url": "", "events": [event]}]},
                 f"POST {V}domains": lambda _, body, __: {"domain": {"display": body["domain"]}}, f"POST {V}domains/example.org/credentials": {"success": True},
                 f"GET {V}account/generate-login-link": {"account": "login-secret-8"}, **more})


def test_improvmx_domains_aliases_and_logs(data):
    site = improv()
    with drive("improvmx", data, site, secrets=["mx-token-4", "LXRva2Vu"]) as port:
        _, view = port.open("manage-domain-and-aliases")
        assert "API Token Needed" in says(view) and not site.calls
        session, view = recovers(port, site, "manage-domain-and-aliases", **MX)
        assert site.calls[-1][3]["authorization"] == "Basic YXBpOm14LXRva2VuLTQ="
        assert sections(view) == ["Active Domains", "Actions"] and extras(view, "example.org") == ["2 aliases"]
        view = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(view) == ["example.org", "пример.example", "Add New Domain"] and sections(view) == ["Active Domains", "Inactive Domains", "Actions"]
        press(port, session, view, "Show Aliases", "пример.example", error="Domain Not Set Up")
        view = searches_oddly(port, session)
        aliases = press(port, session, view, "Show Aliases", "example.org")
        assert titles(aliases) == ["news@example.org", "Create New Alias", "Create Masked Email Address"] and item(aliases, "news@example.org")["subtitle"] == "-> me@example.org"
        press(port, session, aliases, "Copy Alias", "news@example.org")
        assert copied(port) == "news@example.org"
        aliases = press(port, session, aliases, "Create Masked Email Address")
        assert len(site.sent("POST")) == 1 and copied(port).endswith("@example.org") and "news@example.org" in titles(aliases)
        form = press(port, session, aliases, "Create New Alias")
        assert field(form, "domain")["defaultValue"] == "example.org" and field(form, "forward")["defaultValue"] == "me@example.org"
        aliases = press(port, session, form, "Create Alias", domain="example.org", alias="shop", forward="me@example.org")
        assert site.sent("POST")[-1][2] == {"alias": "shop", "forward": "me@example.org"} and copied(port) == "shop@example.org" and "shop@example.org created" in notice(aliases)
        view = back(port, session, aliases)

        logs = press(port, session, view, "View Domain Logs", "example.org")
        assert sections(logs) == ["Письмо", "Письмо"] and titles(logs) == ["DELIVERED", "QUEUED", "DELIVERED"] and not logs["root"]["props"]["isShowingDetail"]
        press(port, session, logs, "Download Log", "QUEUED")
        assert opened(port) == "https://logs.example.org/l1"
        logs = press(port, session, logs, "Toggle Details", "QUEUED")
        assert facts(panel(logs, "QUEUED"))["Recipient"] == "Li <li@example.org>" and tags(panel(logs, "QUEUED")) == ["QUEUED"]
        logs = choose(port, session, logs, "QUEUED")
        assert titles(logs) == ["QUEUED"]
        logs = choose(port, session, logs, "REFUSED")
        assert "No Log Entries" in says(logs)
        view = back(port, session, logs)
        form = press(port, session, view, "Add New Domain")
        form = press(port, session, form, "Add Domain", error="Check the Form", domain="nothing")
        view = press(port, session, form, "Add Domain", domain="new.example.org")
        assert site.sent("POST")[-1][2] == {"domain": "new.example.org"} and "new.example.org added" in notice(view)


def test_improvmx_creates_once(data):
    site, alias = improv(), f"POST {V}domains/example.org/aliases"
    with drive("improvmx", data, site, secrets=["mx-token-4"]) as port:
        session, view = port.open("create-masked-email-address", **MX)
        assert titles(view) == ["example.org", "пример.example"] and not site.sent("POST")
        press(port, session, view, "Set Default Domain", "example.org")
        view = press(port, session, view, "Create a Masked Email Address", "пример.example", error="Domain Not Set Up")
        reply = press(port, session, view, "Create a Masked Email Address", "example.org")
        body = site.sent(alias)[-1][2]
        assert len(body["alias"]) == 22 and body["forward"] == "me@example.org" and copied(port) == f"{body['alias']}@example.org"
        leaves(port, reply, "@example.org created and copied")

        ready = {"preferences": MX["preferences"] | {"default_domain": "example.org"}}
        _, reply = port.open("create-masked-email-address", **ready)
        leaves(port, reply, "created and copied")
        assert len(site.sent(alias)) == 2
        site.table[alias] = (400, {"code": 400, "error": "Your account is limited to 2 aliases"})
        session, view = port.open("create-masked-email-address", **ready)
        assert "limited to 2 aliases" in says(view) and len(site.sent(alias)) == 3
        press(port, session, view, "Upgrade Account")
        assert opened(port) == "https://app.improvmx.com/account/payment"
        view = press(port, session, view, "Refresh")
        assert "example.org" in titles(view) and len(site.sent(alias)) == 3, "a refresh creates nothing"
        _, view = port.open("create-masked-email-address", preferences=MX["preferences"] | {"default_domain": "other.example"})
        assert "Default Domain Not Found" in says(view)

        session, form = port.open("create-alias", **MX)
        assert entries(form, "domain") == [("example.org", "example.org")], "only domains that work"
        form = press(port, session, form, "Create Alias", error="Check the Form", domain="example.org", alias="a@b", forward="")
        assert field(form, "alias")["error"] and field(form, "forward")["error"]
        site.table[alias] = (400, {"errors": {"alias": ["Такой адрес уже есть"]}})
        form = press(port, session, form, "Create Alias", error="ImprovMX Refused This", domain="example.org", alias="a", forward="me@example.org")
        site.table[alias] = (503, "")
        form = press(port, session, form, "Create Alias", error="Service Trouble", domain="example.org", alias="a", forward="me@example.org")
        assert len(site.sent(alias)) == 5, "a change that failed is not repeated"
        site.table[alias] = {"alias": {"alias": "a"}}
        leaves(port, press(port, session, form, "Create Alias", domain="example.org", alias="a", forward="me@example.org"), "a@example.org created")

        port.open("add-domain", arguments={"domain": "мост"}, error="Invalid Domain", **MX)
        _, reply = port.open("add-domain", arguments={"domain": "more.example.org"}, **MX)
        assert "more.example.org added" in json.dumps(reply) and len(site.sent(f"POST {V}domains")) == 7


def test_improvmx_credentials_and_dashboard(data):
    site = improv()
    path = f"POST {V}domains/example.org/credentials"
    with drive("improvmx", data, site, secrets=["mx-token-4"]) as port:
        session, form = port.open("create-smtp-credentials", **MX)
        form = press(port, session, form, "Create Credentials", error="Check the Form", domain="example.org", username="me", password="pw-5x", limited="true")
        assert field(form, "password")["error"] and field(form, "password")["defaultValue"] == "" and "pw-5x" not in json.dumps(form)
        press(port, session, form, "Create Credentials", domain="example.org", username="me", password="long enough 9", limited="false")
        assert site.sent(path)[-1][2] == {"username": "me", "password": "long enough 9", "is_limited": "false"} and copied(port) == "long enough 9"
        session, form = port.open("create-smtp-credentials", **MX)
        reply = press(port, session, form, "Create Credentials", domain="example.org", username="me", password="", limited="true")
        made = site.sent(path)[-1][2]["password"]
        assert len(made) == 12 and copied(port) == made and made not in json.dumps(reply)
        _, reply = port.open("open-dashboard", **MX)
        assert opened(port) == "https://app.improvmx.com/auth/login-secret-8" and "login-secret-8" not in json.dumps(reply)
        site.down = (401, {"code": 401, "error": "no"})
        port.open("open-dashboard", error="Invalid API Token", **MX)
        site.down = None
        site.table[f"GET {V}account"] = {"account": {"email": "me@example.org", "premium": False}}
        session, view = port.open("create-smtp-credentials", **MX)
        assert "Paid Plan Needed" in says(view)


if __name__ == "__main__":
    run(globals())
