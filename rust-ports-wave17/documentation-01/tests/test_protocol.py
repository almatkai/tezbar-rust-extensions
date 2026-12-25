"""Protocol tests for the documentation-01 lane. Run through tools/verify.py.

Every service is a local server, the browser tab comes from the environment, and speech goes to a
stand-in, so nothing here reaches the network, a browser or the speakers."""
from hashlib import sha256
from pathlib import Path
from urllib.parse import parse_qs
import json
import os
import sys
import time

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "SECRET-key-1234567890"
LONG = "Очень длинный запрос 👋 " * 400
EFFECTS = {"host.clipboard.write": {"written": True}, "host.shell.open": {"opened": True}, "host.settings.open": {"opened": True}}


def port(slug, data, effects=None, origin=None, **env):
    # A test without a server must not reach the network either.
    return Port(BINS, LANE, slug, Path(data) / "data", {**EFFECTS, **(effects or {})}, origin or "http://127.0.0.1:9", env)


def text(value):
    return json.dumps(value, ensure_ascii=False)


def sent(p, method):
    return [params for name, params in p.calls if name == method]


def copied(p):
    return sent(p, "host.clipboard.write")[-1]["text"]


def opened(p):
    return sent(p, "host.shell.open")[-1]["target"]


def notice(reply):
    return reply["effects"][0]["title"]


def do(p, session, view, title, item=None, /, **values):
    return p.act(session, action(view, title, item), **values)


def dropdown(view):
    return items(view, "List.Dropdown")[0]


def choose(p, session, view, value):
    return p.act(session, dropdown(view)["actionId"], value=value)


def empty(view):
    return items(view, "List.EmptyView")[0]["title"]


def row(view, title):
    return next(item for item in items(view) if item["title"] == title)


def beside(view):
    return [props["markdown"] for props in items(view, "List.Item.Detail")]


def labels(view, kind="Label"):
    return [(props.get("title"), props.get("text")) for props in items(view, f"List.Item.Detail.Metadata.{kind}")]


def markdown(view):
    return view["root"]["props"]["markdown"]


def more(p, session):
    return p.request("session.call", sessionId=session, operation="extension:load-more", payload={})


def header(call, name):
    return {key.lower(): value for key, value in call[4].items()}.get(name.lower())


def body(call):
    return json.loads(call[5])


class Service:
    """A server that can be switched off: `status` answers instead of the routes."""

    def __init__(self, answer):
        self.answer, self.status = answer, None

    def __call__(self, *call):
        if self.status:
            return self.status, "<html>out of order</html>"
        return self.answer(*call)


def fails_and_recovers(p, service, command, trouble, good, **options):
    """Opens a command while its service is down and brings the service back."""
    service.status = 503
    session, view = p.open(command, **options)
    assert empty(view) == trouble, view
    assert view["root"]["props"]["__hasServerSearch"] is True, "the search field is gone"
    view = p.search(session, "Привет 👋")
    assert empty(view) == trouble and view["root"]["props"]["searchText"] == "Привет 👋"
    service.status = None
    do(p, session, view, "Refresh")
    view = p.search(session, good)
    assert titles(view), view
    p.dispose(session)


# docsearch

DOCSEARCH = [
    "antd", "antdv", "apollo", "arthas", "astro", "bootstrap", "clerk", "dubbo", "echarts", "flet", "gitbook", "homebrew", "ipfs",
    "laravel", "nuxt", "nvchad", "pnpm", "prettier", "rsshub", "raycast", "react", "react_bootstrap", "react_native", "remix", "slidev",
    "taro", "supabase", "tailwindcss", "tauri", "unidata", "vite", "vitest", "vue_router", "vue", "vueuse", "vuepress", "elementplus",
    "neovim", "less", "sass", "deno", "typescript", "nextjs", "masstransit", "pinia",
]
LISTED = {"gitbook": "https://gitbook.com/docs/", "raycast": "https://developers.raycast.com/", "nextjs": "https://nextjs.org/docs/"}


def docsearch(method, host, path, query, headers, raw):
    if path.endswith("llms.txt"):
        assert method == "GET"
        return 200, "# Docs\n\n## Guide\n\n- [Caching](https://%s/caching.md): Keep answers\n- [Запуск 👋](https://%s/start.md)\n" % (host, host)
    assert method == "POST"
    asked = json.loads(raw)
    if "нет" in asked.get("query", asked.get("q", "")):
        return 200, {"hits": []}
    return 200, {"hits": [
        {"url": "https://docs.example/start#a", "objectID": "1", "hierarchy": {"lvl0": "Guide", "lvl1": "Запуск 👋", "lvl2": None}, "content": None},
        {"url": "https://docs.example/text", "objectID": "2", "hierarchy": {"lvl0": "Guide", "lvl1": "Text &amp; more"}, "content": "x",
         "_highlightResult": {"content": {"value": "a \ue000word\ue001 <b>"}}},
        {"url": "https://docs.example/text?utm=javascript:alert(1)", "hierarchy": {"lvl0": "Odd"}},
    ]}


def test_docsearch_every_command(data):
    manifest = json.loads((LANE / "docsearch" / "extension.json").read_text(encoding="utf-8"))
    assert [command["name"] for command in manifest["commands"]] == DOCSEARCH
    with web(docsearch) as (origin, seen), port("docsearch", data, origin=origin) as p:
        for command in DOCSEARCH:
            count = len(seen)
            session, view = p.open(command)
            assert len(seen) == count + 1, command
            address = LISTED.get(command)
            assert titles(view)[0] == ("Guide > Caching" if address else "Guide > Запуск 👋"), (command, titles(view))
            do(p, session, view, "Open in Browser", items(view)[0])
            assert opened(p) == (f"https://{seen[-1][1]}/caching" if address else "https://docs.example/start#a"), command
            p.dispose(session)


def test_docsearch_search_and_versions(data):
    with web(docsearch) as (origin, seen):
        with port("docsearch", data, origin=origin) as p:
            session, view = p.open("antd", arguments={"search": " button "})
            method, host, path, *_ = seen[-1]
            assert (method, host, path) == ("POST", "bh4d9od16a-dsn.algolia.net", "/1/indexes/ant_design/query")
            assert header(seen[-1], "X-Algolia-Application-Id") == "BH4D9OD16A" and header(seen[-1], "X-Algolia-API-Key")
            assert body(seen[-1])["query"] == "button" and body(seen[-1])["facetFilters"] == ["tags:en"]
            assert view["root"]["props"]["searchText"] == "button" and dropdown(view)["value"] == "en-US"
            assert view["root"]["props"]["isShowingDetail"] is True
            assert "**word** \\<b\\>" in beside(view)[1] and titles(view)[1] == "Guide > Text & more"
            do(p, session, view, "Copy URL", items(view)[1])
            assert copied(p) == "https://docs.example/text"
            view = choose(p, session, view, "zh-CN")
            assert body(seen[-1])["facetFilters"] == ["tags:cn"] and dropdown(view)["value"] == "zh-CN"
            for typed in ["кнопка 👋", LONG]:
                view = p.search(session, typed)
                assert body(seen[-1])["query"] == typed.strip() and titles(view)
            view = p.search(session, "нет такого")
            assert empty(view) == "Nothing Found"
            do(p, session, view, "Open Documentation")
            assert opened(p) == "https://ant.design/index-cn"
            # An id from an older drawing draws the view again.
            assert p.act(session, "gone")["root"]["type"] == "List"
        with port("docsearch", data, origin=origin) as p:
            _, view = p.open("antd")
            assert dropdown(view)["value"] == "zh-CN", "the version is not remembered"
            _, view = p.open("tauri")
            assert dropdown(view)["value"] == "en-US"
            assert seen[-1][1].endswith("meilisearch.io") and header(seen[-1], "Authorization").startswith("Bearer ")
            assert body(seen[-1])["filter"] == ["lang = en"] and body(seen[-1])["q"] == ""


def test_docsearch_failures(data):
    service = Service(docsearch)
    with web(service) as (origin, _), port("docsearch", data, origin=origin) as p:
        fails_and_recovers(p, service, "vue", "The Search Failed", "ref")
        fails_and_recovers(p, service, "rsshub", "The Search Failed", "route")
        fails_and_recovers(p, service, "nextjs", "The Search Failed", "caching")
        for status in (401, 403, 404):
            service.status = status
            session, view = p.open("vue")
            assert "closed or replaced" in items(view, "List.EmptyView")[0]["description"]
        do(p, session, view, "Open Documentation")
        assert opened(p) == "https://vuejs.org/"
        service.status = None
        assert titles(do(p, session, view, "Refresh"))
        service.answer = lambda *_: (200, {"message": "hello"})
        assert empty(p.search(session, "a")) == "The Search Failed"
        service.answer = lambda *_: (200, "not json")
        assert empty(p.search(session, "b")) == "The Search Failed"
    with port("docsearch", data / "offline") as p:
        assert empty(p.open("react")[1]) == "The Search Failed"


def test_docsearch_page_lists(data):
    pages = "## Guide\n" + "".join(f"- [Page {n}](https://gitbook.com/docs/p{n}.md): text\n" for n in range(250))
    service = Service(lambda *_: (200, pages))
    with web(service) as (origin, seen):
        with port("docsearch", data, origin=origin) as p:
            session, view = p.open("gitbook")
            assert len(items(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"] is True
            assert len(items(more(p, session))) == 200
            view = more(p, session)
            assert len(items(view)) == 250 and view["root"]["props"]["pagination"]["hasMore"] is False
            view = p.search(session, "page 249")
            assert titles(view) == ["Guide > Page 249"] and len(seen) == 1, "the list is loaded only once"
        with port("docsearch", data, origin=origin) as p:
            assert len(items(p.open("gitbook")[1])) == 100 and len(seen) == 1, "the saved list is not used"
        saved = data / "data" / "gitbook.txt"
        os.utime(saved, (time.time() - 3 * 86400,) * 2)
        service.status = 500
        with port("docsearch", data, origin=origin) as p:
            _, view = p.open("gitbook")
            assert len(items(view)) == 100 and notice(view).startswith("Showing the saved copy")
        saved.write_bytes(b"\xff\x00 damaged")
        with port("docsearch", data, origin=origin) as p:
            assert empty(p.open("gitbook")[1]) == "The Search Failed"


# statamic-docs

VERSIONS = [{"version": "6", "branch": "6.x", "url": "https://statamic.dev"}, {"version": "5", "branch": "5.x", "url": "https://v5.statamic.dev"}]


def statamic(method, host, path, query, headers, raw):
    if path == "/versions.json":
        return 200, VERSIONS
    assert (method, host) == ("POST", "search.statamic.dev")
    if json.loads(raw)["q"] == "нет":
        return 200, {"hits": []}
    return 200, {"hits": [
        {"hierarchy_lvl0": "Поля", "hierarchy_lvl1": "Text 👋", "search_content": "It&#039;s a field", "url": "/fieldtypes/text#a"},
        {"hierarchy_lvl0": "Tags", "hierarchy_lvl1": "", "search_content": None, "url": "/tags"},
        {"hierarchy_lvl0": "Поля", "hierarchy_lvl1": "Date", "search_content": None, "url": "/fieldtypes/date"},
        {"hierarchy_lvl0": "Bad", "url": "https://elsewhere.example/"},
    ]}


def test_statamic(data):
    service = Service(statamic)
    with web(service) as (origin, seen):
        with port("statamic-docs", data, origin=origin) as p:
            session, view = p.open("statamic")
            assert seen[-1][2] == "/indexes/docs-6/search" and header(seen[-1], "Authorization").startswith("Bearer ")
            assert titles(view, "List.Section") == ["Поля", "Tags"] and titles(view) == ["Text 👋", "Date", "Tags"]
            assert items(view)[0]["subtitle"] == "It's a field"
            do(p, session, view, "Open in Browser", items(view)[0])
            assert opened(p) == "https://statamic.dev/fieldtypes/text#a"
            view = p.search(session, "поле 👋")
            assert body(seen[-1]) == {"q": "поле 👋", "hitsPerPage": 20}
            p.search(session, LONG)
            assert body(seen[-1])["q"] == LONG.strip()
            assert empty(p.search(session, "нет")) == "Nothing Found"
            view = choose(p, session, p.search(session, "x"), "5")
            assert seen[-1][2] == "/indexes/docs-5/search"
            do(p, session, view, "Copy URL", items(view)[2])
            assert copied(p) == "https://v5.statamic.dev/tags"
        with port("statamic-docs", data, origin=origin) as p:
            _, view = p.open("statamic")
            assert dropdown(view)["value"] == "5", "the version is not remembered"
        with port("statamic-docs", data / "other", origin=origin) as p:
            fails_and_recovers(p, service, "statamic", "The Search Failed", "x")


# mldocs

NEW = {name: {"url": f"https://docs.example/{name}"} for name in [
    "torch.nn.Linear", "pandas.DataFrame.merge", "sklearn.svm.SVC", "numpy.dot", "numpy.reshape", "matplotlib.pyplot.plot", "seaborn.heatmap",
    "statsmodels.api.OLS", *(f"numpy.many.item_{n}" for n in range(80))]}
OLD = {"tf.data.Dataset": {"url": "https://tensorflow.example/Dataset"}, "numpy.old": {"url": "https://docs.example/old"}}
ML = {"tf": "tf.data.Dataset", "torch": "torch.nn.Linear", "pandas": "pandas.DataFrame.merge", "sklearn": "sklearn.svm.SVC", "numpy": "numpy.dot",
      "matplotlib": "matplotlib.pyplot.plot", "seaborn": "seaborn.heatmap", "statsmodels": "statsmodels.api.OLS"}


def ml(method, host, path, query, headers, raw):
    assert host == "raw.githubusercontent.com"
    return 200, OLD if path.startswith("/lsgrep/") else NEW


def test_mldocs(data):
    service = Service(ml)
    with web(service) as (origin, seen):
        with port("mldocs", data, origin=origin) as p:
            for command, name in ML.items():
                session, view = p.open(command)
                assert empty(view) == "Type a Name"
                view = p.search(session, name.rsplit(".", 1)[1].upper())
                assert titles(view)[0] == name, (command, titles(view))
                do(p, session, view, "Open in Browser", items(view)[0])
                assert opened(p) == (NEW | OLD)[name]["url"]
                p.dispose(session)
            assert len(seen) == 2, "each list is loaded once"
            session, _ = p.open("numpy")
            assert titles(p.search(session, "np.dot")) == ["numpy.dot"]
            assert titles(p.search(session, "reshpe")) == ["numpy.reshape"], "a typing mistake is not forgiven"
            view = p.search(session, "item")
            assert len(items(view)) == 50 and titles(view, "List.Section") == ["50 Results"]
            do(p, session, view, "Copy URL", items(view)[0])
            assert copied(p).startswith("https://docs.example/numpy.many.item_")
            for typed in ["Привет 👋", LONG, "torch"]:
                assert empty(p.search(session, typed)) == "Nothing Found"
        with port("mldocs", data / "other", origin=origin) as p:
            fails_and_recovers(p, service, "tf", "The List Cannot Be Loaded", "dataset")
            fails_and_recovers(p, service, "torch", "The List Cannot Be Loaded", "linear")


# raycast-manual

MANUAL = """# Raycast Manual
## Basics
- [Search Bar](https://manual.raycast.com/search-bar.md): How to search
- [Запуск 👋](https://manual.raycast.com/start.md)
## Tools
- [Snippets](https://manual.raycast.com/snippets.md)
- [Everything](https://manual.raycast.com/llms-full.txt)
"""


def manual(method, host, path, query, headers, raw):
    assert (method, host) == ("GET", "manual.raycast.com")
    if path == "/llms.txt":
        return 200, MANUAL
    if path == "/search-bar.md":
        return 200, "# Search Bar\n\nТекст 👋, see [Snippets](/snippets)."
    return 404, "<!DOCTYPE html>"


def test_manual(data):
    service = Service(manual)
    with web(service) as (origin, _):
        with port("raycast-manual", data, origin=origin) as p:
            session, view = p.open("search-raycast-manual")
            assert titles(view) == ["Search Bar", "Запуск 👋", "Snippets"] and titles(view, "List.Section") == ["Basics", "Tools"]
            assert titles(p.search(session, "запуск")) == ["Запуск 👋"]
            assert empty(p.search(session, LONG)) == "Nothing Found"
            view = p.search(session, "search")
            do(p, session, view, "Open in Browser", items(view)[0])
            assert opened(p) == "https://manual.raycast.com/search-bar"
            page = do(p, session, view, "Read Here", items(view)[0])
            assert page["root"]["type"] == "Detail"
            assert markdown(page) == "# Search Bar\n\nТекст 👋, see [Snippets](https://manual.raycast.com/snippets)."
            do(p, session, page, "Copy as Markdown")
            assert copied(p) == markdown(page)
            view = p.act(session, page["root"]["props"]["backActionId"])
            assert titles(view) == ["Search Bar"] and view["root"]["props"]["searchText"] == "search"
            service.status = 503
            page = do(p, session, view, "Read Here", items(view)[0])
            assert page["root"]["type"] == "Detail" and "Текст" not in markdown(page)
            service.status = None
            assert "Текст" in markdown(do(p, session, page, "Refresh"))
            view = do(p, session, page, "Back to the List")
            view = p.search(session, "snippets")
            page = do(p, session, view, "Read Here", items(view)[0])
            assert "<!DOCTYPE" not in markdown(page) and action(page, "Open in Browser")
        with port("raycast-manual", data / "other", origin=origin) as p:
            fails_and_recovers(p, service, "search-raycast-manual", "The Manual Cannot Be Loaded", "bar")


# chatwith

KEYS = {"apiKey": SECRET, "chatbotId": "bot/1"}


def chat(method, host, path, query, headers, raw):
    assert (method, host, path) == ("POST", "api.chatwith.tools", "/v1/chatbot/bot%2F1/chat"), path
    asked = json.loads(raw)
    assert asked["stream"] is False
    return 200, f"**Ответ** 👋 to {asked['message'][:40]}"


def test_chatwith(data):
    service = Service(chat)
    with web(service) as (origin, seen), port("chatwith", data, origin=origin) as p:
        session, view = p.open("ask", arguments={"question": "Hi"})
        assert "Set Up Chatwith" in markdown(view) and not seen
        do(p, session, view, "Open Settings")
        assert sent(p, "host.settings.open")
        do(p, session, view, "Open Chatwith Account")
        assert opened(p) == "https://chatwith.tools/app/account"

        session, view = p.open("ask", arguments={"question": " Как дела? "}, preferences=KEYS)
        assert body(seen[-1])["message"] == "Как дела?" and header(seen[-1], "Authorization") == f"Bearer {SECRET}"
        assert markdown(view) == "**Ответ** 👋 to Как дела?"
        do(p, session, view, "Copy Answer")
        assert copied(p) == markdown(view)
        replies = [view]
        # The question can start automations, so nothing but the user sends it again.
        count = len(seen)
        p.refresh(session)
        p.search(session, "x")
        assert len(seen) == count
        for status, reason in [(503, "No Answer"), (401, "rejected the API key"), (404, "no chatbot with this ID")]:
            service.status = status
            view = do(p, session, view, "Ask Again")
            assert reason in markdown(view).replace("\\", ""), markdown(view)
            replies.append(view)
        service.status = None
        assert "Ответ" in markdown(do(p, session, view, "Ask Again"))

        session, view = p.open("ask", preferences=KEYS)
        assert view["root"]["type"] == "Form"
        send, count = action(view, "Ask"), len(seen)
        p.act(session, send, question="   ", error="Type a question")
        assert len(seen) == count
        view = p.act(session, send, question=LONG)
        assert body(seen[-1])["message"] == LONG.strip() and "Ответ" in markdown(view)
        assert SECRET not in text([*replies, view])
    for file in Path(data).rglob("*"):
        assert not file.is_file() or SECRET.encode() not in file.read_bytes(), file


# parrot-translate

PARROT = {"lang1": "en", "lang2": "zh-CHS", "appId": "my-app", "appKey": SECRET, "delayFetchTranslateAPITime": "50"}
PASTE = {"host.clipboard.pasteText": {"pasted": True}}


def youdao(method, host, path, query, headers, raw):
    assert (method, host, path) == ("POST", "openapi.youdao.com", "/api")
    form = {key: values[0] for key, values in parse_qs(raw.decode()).items()}
    asked = form["q"]
    units = asked.encode("utf-16-le")
    part = asked if len(units) <= 40 else units[:20].decode("utf-16-le") + str(len(units) // 2) + units[-20:].decode("utf-16-le")
    assert form["sign"] == sha256(f"my-app{part}{form['salt']}{form['curtime']}{SECRET}".encode()).hexdigest(), "wrong signature"
    if asked == "hello" and form["to"] == "en":
        # The text already is English, so the first answer has the same language twice.
        return 200, {"errorCode": "0", "l": "en2en", "translation": ["hello"]}
    if asked == "hello":
        return 200, {"errorCode": "0", "l": f"en2{form['to']}", "translation": ["你好"], "basic": {"phonetic": "həˈləʊ", "explains": ["int. 喂；哈罗"]},
                     "web": [{"key": "Hello Kitty", "value": ["凯蒂猫", "吉蒂猫"]}]}
    if asked == "unknown app":
        return 200, {"errorCode": "108", "l": "en2zh-CHS"}
    return 200, {"errorCode": "0", "l": f"zh-CHS2{form['to']}", "translation": ["make it work"]}


def test_parrot_translates(data):
    service = Service(youdao)
    with web(service) as (origin, seen), port("parrot-translate", data, PASTE, origin) as p:
        session, view = p.open("parrot", preferences=PARROT)
        assert empty(view) == "Type Something to Translate" and not seen
        view = p.search(session, "hello")
        assert len(seen) == 2, "the other language was not asked"
        assert titles(view, "List.Section") == ["English -> Chinese-Simplified", "Dictionary", "Derivatives"]
        assert titles(view) == ["你好", "int. 喂；哈罗", "Hello Kitty"] and items(view)[2]["subtitle"] == "凯蒂猫；吉蒂猫"
        assert notice(do(p, session, view, "Copy 你好")) == "Copied and pasted"
        assert copied(p) == "你好" and sent(p, "host.clipboard.pasteText")[-1]["text"] == "你好"
        do(p, session, view, "Copy All", items(view)[2])
        assert copied(p) == "凯蒂猫；吉蒂猫"
        do(p, session, view, "See Google Translate Results", items(view)[0])
        assert opened(p) == "https://translate.google.com/?sl=en&tl=zh-CN&text=hello&op=translate"
        again = do(p, session, view, "Japanese", items(view)[0])
        assert titles(again, "List.Section")[0] == "English -> Japanese"
        for typed, result in [("> 让它工作", "makeItWork"), (">>让它工作", "MAKE_IT_WORK"), ("让它工作", "make it work")]:
            view = p.search(session, typed)
            do(p, session, view, f"Copy {result}")
            assert copied(p) == result
        assert titles(p.search(session, LONG)) == ["make it work"]
        view = p.search(session, "unknown app")
        assert "App ID" in items(view, "List.EmptyView")[0]["description"] and SECRET not in text(view)
        do(p, session, view, "Open Settings")
        assert sent(p, "host.settings.open")
        service.status = 503
        view = p.search(session, "hello")
        assert empty(view) == "The Translation Failed" and SECRET not in text(view)
        service.status = None
        assert titles(do(p, session, view, "Refresh"))[0] == "你好"
        count = len(seen)
        assert empty(p.search(session, " >> ")) == "Type Something to Translate" and len(seen) == count


def test_parrot_settings(data):
    with web(youdao) as (origin, _):
        with port("parrot-translate", data, PASTE, origin) as p:
            for change, title in [({"lang2": "en"}, "Language Conflict"), ({"lang1": ""}, "Choose Two Languages"), ({"appKey": ""}, "Youdao Application Needed")]:
                assert empty(p.open("parrot", preferences={**PARROT, **change})[1]) == title
            plain = {**PARROT, "isAutomaticPaste": False, "isQuickSwitchLanguage": False, "isPlayTTS": False}
            eudic = {"name": "Eudic", "bundleId": "com.eusoft.eudic", "path": "/Applications/Eudic.app"}
            session, _ = p.open("parrot", preferences={**plain, "openThirdPartyDict": eudic})
            view = p.search(session, "hello")
            offered = {entry["title"] for entry in view["actions"]}
            assert not offered & {"Japanese", "Play Query Text Sound"}, offered
            do(p, session, view, "Copy 你好")
            assert copied(p) == "你好" and not sent(p, "host.clipboard.pasteText")
            do(p, session, view, "Query Text with Eudic", items(view)[0])
            assert opened(p) == "eudic://dict/hello"
            session, _ = p.open("parrot", preferences={**plain, "openThirdPartyDict": {"name": "Notes", "path": "/Applications/Notes.app"}})
            view = p.search(session, "hello")
            p.act(session, action(view, "Query Text with Notes"), error="Only Eudic")
        with port("parrot-translate", data / "other", {"host.clipboard.pasteText": Exception("no window")}, origin) as p:
            session, _ = p.open("parrot", preferences=PARROT)
            p.act(session, action(p.search(session, "hello"), "Copy 你好"), error="could not paste")
            assert copied(p) == "你好"


def test_parrot_speaks(data):
    tools = FakeTools(data, say="""
from pathlib import Path
if sys.argv[1:] == ["-v", "?"]:
    sys.stdout.buffer.write("Bad News  en_US  # Hi\\nSamantha  en_US  # Hi\\nTingting  zh_CN  # Hi\\n".encode())
else:
    said = sys.argv[2].encode() + b"\\n" + sys.stdin.buffer.read()
    (Path(__file__).parent / "spoken").write_bytes(said)
""")
    spoken = tools.folder / "spoken"

    def heard(voice, said):
        for _ in range(100):
            if spoken.exists():
                first, _, rest = spoken.read_bytes().decode().partition("\n")
                if first.startswith(voice) and rest == said:
                    return True
            time.sleep(0.1)
        return False

    with web(youdao) as (origin, _), port("parrot-translate", data, PASTE, origin, **tools.env) as p:
        session, _ = p.open("parrot", preferences=PARROT)
        view = p.search(session, "hello")
        do(p, session, view, "Play Query Text Sound", items(view)[0])
        assert heard("Samantha", "hello"), "the text was not read"
        do(p, session, view, "Play Result Text Sound", items(view)[0])
        assert heard("Tingting", "你好"), "the translation was not read"


# deepwiki

WIKI = "# Page: Обзор\n\n# Обзор\nText 👋\n\n# Page: Build\nMore"


def deepwiki(method, host, path, query, headers, raw):
    if host == "api.devin.ai":
        assert (method, path) == ("GET", "/ada/list_public_indexes")
        if parse_qs(query)["search_repo"] == ["нет"]:
            return 200, {"indices": []}
        return 200, {"indices": [{"repo_name": "facebook/react", "description": "UI 👋", "stargazers_count": 230000}, {"repo_name": "facebook/react"},
                                 {"repo_name": "preact/preact", "description": None}, {"repo_name": "../bad"}]}
    assert (method, host, path) == ("POST", "mcp.deepwiki.com", "/mcp")
    call = json.loads(raw)
    assert call["method"] == "tools/call" and call["params"]["name"] == "read_wiki_contents"
    name = call["params"]["arguments"]["repoName"]
    result = {"content": [{"type": "text", "text": WIKI}]} if name == "facebook/react" else {
        "isError": True, "content": [{"type": "text", "text": "Error processing question: Repository not found."}]}
    return 200, "event: message\ndata: " + json.dumps({"jsonrpc": "2.0", "id": 1, "result": result}) + "\n\n", {"Content-Type": "text/event-stream"}


def test_deepwiki_open(data):
    with port("deepwiki", data) as p:
        for typed, target in [("facebook/react", "facebook/react"), (" https://github.com/facebook/react/issues?x=1 ", "facebook/react"),
                              ("https://deepwiki.com/facebook/react/2-api", "facebook/react/2-api")]:
            _, reply = p.open("open-deepwiki", arguments={"repoIdentifier": typed})
            assert reply["mode"] == "no-view" and opened(p) == f"https://deepwiki.com/{target}"
        count = len(p.calls)
        for typed in ["react", "Привет/👋", LONG, "https://example.com/a/b", "a/../b"]:
            p.open("open-deepwiki", arguments={"repoIdentifier": typed}, error="Type owner/repository")
        p.open("open-deepwiki", error="No open web page")
        p.open("crawl-deepwiki-docs", error="No open web page")
        assert len(p.calls) == count
    with port("deepwiki", data, TEZBAR_PORT_FIXTURE_TAB="https://github.com/facebook/react/tree/main") as p:
        p.open("open-deepwiki")
        assert opened(p) == "https://deepwiki.com/facebook/react"


def test_deepwiki_crawl(data):
    service = Service(deepwiki)
    with web(service) as (origin, _), port("deepwiki", data, origin=origin, TEZBAR_PORT_FIXTURE_TAB="https://deepwiki.com/facebook/react") as p:
        for arguments in [{"repoIdentifier": "facebook/react"}, {}]:
            _, reply = p.open("crawl-deepwiki-docs", arguments=arguments)
            assert "Copied 2 pages of facebook/react" in text(reply), reply
            assert copied(p) == "## Page: Обзор\n\n# Обзор\nText 👋\n\n\n---\n\n## Page: Build\nMore\n"
        count = len(p.calls)
        p.open("crawl-deepwiki-docs", arguments={"repoIdentifier": "no/wiki"}, error="no documentation of no/wiki")
        service.status = 503
        p.request("session.open", sessionId="s", commandName="crawl-deepwiki-docs", argumentValues={"repoIdentifier": "facebook/react"},
                  preferences={}, launchContext={}, error=" ")
        assert len(p.calls) == count
        service.status = None
        p.open("crawl-deepwiki-docs", arguments={"repoIdentifier": "facebook/react"})
        assert len(p.calls) == count + 1


def test_deepwiki_search(data):
    service = Service(deepwiki)
    with web(service) as (origin, seen):
        with port("deepwiki", data, origin=origin) as p:
            session, view = p.open("search-deepwiki")
            assert empty(view) == "Type to Search" and not seen
            view = p.search(session, "react 👋")
            assert parse_qs(seen[-1][3]) == {"search_repo": ["react 👋"]}
            assert titles(view) == ["facebook/react", "preact/preact"] and items(view)[0]["accessories"][0]["text"] == "230000"
            react = items(view)[0]
            do(p, session, view, "Open in DeepWiki", react)
            assert opened(p) == "https://deepwiki.com/facebook/react"
            do(p, session, view, "Open in GitHub", react)
            assert opened(p) == "https://github.com/facebook/react"
            for title, value in [("Copy DeepWiki URL", "https://deepwiki.com/facebook/react"), ("Copy GitHub URL", "https://github.com/facebook/react"),
                                 ("Copy Org/repo", "facebook/react")]:
                do(p, session, view, title, react)
                assert copied(p) == value
            assert notice(do(p, session, view, "Crawl and Copy Docs", react)) == "Copied 2 pages of facebook/react"
            p.act(session, action(view, "Crawl and Copy Docs", items(view)[1]), error="no documentation of preact/preact")
            do(p, session, view, "Open in DeepWiki", items(view)[1])
            do(p, session, view, "Open in DeepWiki", react)
            assert empty(p.search(session, "нет")) == "No Repositories Found"
            assert titles(p.search(session, LONG))
        with port("deepwiki", data, origin=origin) as p:
            _, view = p.open("search-deepwiki")
            assert titles(view, "List.Section") == ["History"] and titles(view) == ["facebook/react", "preact/preact"]
            assert items(view)[0]["subtitle"] == "UI 👋"
            service.status = 503
            session, _ = p.open("search-deepwiki")
            view = p.search(session, "react")
            assert empty(view) == "The Search Failed" and view["root"]["props"]["searchText"] == "react"
            service.status = None
            assert titles(do(p, session, view, "Refresh"))


# http-mime

MIME = {
    "application/json": {"extensions": ["json", "map"]}, "application/zip": {"extensions": ["zip"]}, "text/html": {"extensions": ["html", "htm"]},
    "text/none": {"source": "iana"}, "model/obj": {"extensions": ["obj"]}, **{f"application/x-type-{n:03}": {"extensions": [f"t{n}"]} for n in range(240)},
}


def test_http_mime(data):
    service = Service(lambda *_: (200, MIME))
    with web(service) as (origin, seen):
        with port("http-mime", data, origin=origin) as p:
            session, view = p.open("index")
            assert seen[-1][1:3] == ("cdn.jsdelivr.net", "/npm/mime-db@1/db.json")
            assert titles(view)[0] == "application/json" and len(items(view)) == 100
            assert items(view)[0]["subtitle"].startswith(".json .map")
            assert len(items(more(p, session))) == 200
            view = more(p, session)
            assert not view["root"]["props"]["pagination"]["hasMore"] and titles(view)[-1] == "model/obj"
            view = p.search(session, ".zip")
            assert titles(view) == ["application/zip"]
            do(p, session, view, "Copy to Clipboard")
            assert copied(p) == "application/zip"
            view = do(p, session, view, "Show Details")
            assert view["root"]["props"]["isShowingDetail"] is True
            assert labels(view) == [("MIME", "application/zip"), ("Description", "ZIP archive"), ("Extensions", ".zip")]
            for typed in ["Привет 👋", LONG]:
                assert empty(p.search(session, typed)) == "No Results"
            assert titles(p.search(session, "html PAGE")) == ["text/html"]
        with port("http-mime", data, origin=origin) as p:
            session, view = p.open("index")
            assert view["root"]["props"]["isShowingDetail"] is True, "the choice is not remembered"
            assert do(p, session, view, "Hide Details")["root"]["props"]["isShowingDetail"] is False
            assert len(seen) == 1, "the saved list is not used"
        with port("http-mime", data / "other", origin=origin) as p:
            fails_and_recovers(p, service, "index", "The List Cannot Be Loaded", "json")


# search-shopify-liquid-documentation

def liquid(method, host, path, query, headers, raw):
    assert host == "raw.githubusercontent.com" and path.startswith("/Shopify/theme-liquid-docs/main/data/")
    name = path.rsplit("/", 1)[1]
    entry = {"summary": "Runs a [block](/docs/x) 👋", "syntax": "{% if a %}", "examples": [], "deprecated": False}
    return 200, {
        "tags.json": [{**entry, "name": "if", "category": "conditional"}],
        "filters.json": [{**entry, "name": f"filter_{n}", "category": "string"} for n in range(150)],
        "objects.json": [{**entry, "name": "product", "category": "", "deprecated": True, "deprecation_reason": "Старое.",
                          "properties": [{"name": "id", "return_type": [{"type": "number"}]}]}],
    }[name]


def test_shopify(data):
    service = Service(liquid)
    with web(service) as (origin, seen):
        with port("search-shopify-liquid-documentation", data, origin=origin) as p:
            session, view = p.open("index")
            assert len(seen) == 3 and titles(view)[:6] == ["handles", "operators", "types", "truthy and falsy", "whitespace control", "if"]
            assert titles(view, "List.Section") == ["Basics", "Tags: Conditional", "Filters: String"] and len(items(view)) == 100
            view = more(p, session)
            assert titles(view)[-1] == "product" and len(items(view)) == 157 and len(seen) == 3
            view = p.search(session, "if")
            assert titles(view) == ["if"] and view["root"]["props"]["isShowingDetail"] is True
            assert "[block](https://shopify.dev/docs/x) 👋" in beside(view)[0] and "```liquid\n{% if a %}\n```" in beside(view)[0]
            do(p, session, view, "Open in Browser")
            assert opened(p) == "https://shopify.dev/docs/api/liquid/tags/if"
            view = p.search(session, "product")
            assert "Старое" in beside(view)[0] and ("id", "number") in labels(view)
            for typed in ["Привет 👋", LONG]:
                view = p.search(session, typed)
                assert empty(view) == "Nothing Found"
            do(p, session, view, "Open Documentation")
            assert opened(p) == "https://shopify.dev/docs/api/liquid"
        with port("search-shopify-liquid-documentation", data / "other", origin=origin) as p:
            fails_and_recovers(p, service, "index", "The Reference Cannot Be Loaded", "product")


if __name__ == "__main__":
    run(globals())
