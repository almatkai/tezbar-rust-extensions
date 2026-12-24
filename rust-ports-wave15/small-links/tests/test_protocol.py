"""Protocol tests for the small-links lane. Run through tools/verify.py.

Every Port gets the origin of a local server, so nothing here reaches a real service.
"""
import base64
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}
DEAD = "http://127.0.0.1:9"  # Nothing listens there.
OPEN, COPY, ASK, SETTINGS = "host.shell.open", "host.clipboard.write", "host.dialog.confirm", "host.settings.open"
READ, SELECTION, HIDE = "host.clipboard.read", "host.selection.read", "host.window.visibility"
TEXT = "Привет 🙂 & <b>"


def calls(port, method):
    return [params for name, params in port.calls if name == method]


def copied(port):
    return [c["text"] for c in calls(port, COPY)]


def opened(port):
    return [c["target"] for c in calls(port, OPEN)]


def asked(port):
    return [c["title"] + " " + c["message"] for c in calls(port, ASK)]


def said(reply):
    """Every notice of a reply, and the message of a command without a view."""
    lines = [e.get("title") or "" for e in reply.get("effects") or []]
    return " ".join([*lines, reply.get("message") or ""])


def markdown(view):
    return view["root"]["props"]["markdown"]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def shown(view):
    return json.dumps(view, ensure_ascii=False)


def names(view):
    return [a["title"] for a in view["actions"]]


def back(port, session, view):
    return port.act(session, view["root"]["props"]["backActionId"])


class Service:
    """Answers through `handler(method, path, query, headers, body)` for one host, and first with
    whatever a test puts in `fail`. `log` has the method and the path of every request."""

    def __init__(self, host, handler):
        self.host, self.handler, self.fail, self.log, self.bodies = host, handler, [], [], []

    def __call__(self, method, host, path, query, headers, body):
        assert host == self.host, host
        headers = {name.lower(): value for name, value in headers.items()}
        self.log.append((method, path))
        if self.fail:
            return self.fail.pop(0)
        if headers.get("content-type", "").startswith("application/json"):
            body = json.loads(body)
        self.bodies.append(body)
        return self.handler(method, path, parse_qs(query), headers, body)


def host(answers=None, effects=None):
    """Synthetic host effects. `answers` are the answers to the questions; the default is yes."""
    ask = (lambda _: answers.pop(0)) if answers is not None else YES
    return {OPEN: True, COPY: True, ASK: ask, SETTINGS: True, HIDE: True, READ: "", SELECTION: "", **(effects or {})}


BAD = [((500, "x"), "HTTP 500"), ((429, {}), "rate limiting"), ((404, {}), "could not find"), ((200, "<html>"), "invalid JSON")]


def recovers(port, service, command, good, key, preferences):
    """Each kind of failure gives a page with Refresh, and Refresh brings the real page."""
    for answer, words in BAD:
        service.fail = [answer]
        session, view = port.open(command, preferences=preferences)
        assert words in shown(view), view
        view = port.act(session, action(view, "Refresh"))
        assert good(view), view
    service.fail = [(401, {"error": "bad " + preferences[key]})]
    session, view = port.open(command, preferences=preferences)
    assert preferences[key] not in shown(view), view
    port.act(session, action(view, "Open Settings"))
    assert calls(port, SETTINGS)


def needs_key(port, service, command, preferences, **arguments):
    """Without a key there is a page that says so, and nothing is sent."""
    before = len(service.log)
    session, view = port.open(command, preferences=preferences, **arguments)
    port.act(session, action(view, "Open Settings"))
    assert calls(port, SETTINGS), port.calls
    assert "settings" in shown(view) and len(service.log) == before, "Asked the service without a key"


# ---- antisocials ----

def test_antisocials_opens_the_frontends(data):
    site = Service("xcancel.com", lambda *_: (200, "<html>"))
    with web(site) as (origin, _), Port(BINS, LANE, "antisocials", data, host(), origin) as port:
        port.effects[READ] = " https://x.com/a/status/12?s=20&t=abc\n"
        _, reply = port.open("index")
        assert "xcancel.com" in said(reply) and reply["mode"] == "no-view", reply
        assert opened(port) == ["https://xcancel.com/a/status/12"]
        assert site.log == [("GET", "/")], "The post must not be part of the question"
        port.effects[READ] = "https://www.instagram.com/reel/AbC-1_x/?igsh=1"
        port.open("index")
        assert opened(port)[-1] == "https://imginn.com/p/AbC-1_x/" and len(site.log) == 1
        before = len(opened(port))
        for text, words in [("", "no text"), (TEXT, "no link"), ("https://example.com/x.com/", "no link"), ("я" * 9000, "no link")]:
            port.effects[READ] = text
            port.open("index", error=words)
        assert len(opened(port)) == before
        port.effects[READ], port.effects[OPEN] = "https://x.com/a", False
        port.open("index", error="could not open")


def test_antisocials_says_when_xcancel_is_suspended_and_works_when_it_is_back(data):
    site = Service("xcancel.com", lambda *_: (200, "ok"))
    site.fail = [(451, "XCancel service is suspended")]
    link = {READ: "https://twitter.com/a/status/1"}
    with web(site) as (origin, _), Port(BINS, LANE, "antisocials", data, host(effects=link), origin) as port:
        port.open("index", error="suspended")
        assert not opened(port)
        port.open("index")
        assert opened(port) == ["https://xcancel.com/a/status/1"]
    # Without an answer the browser decides.
    with Port(BINS, LANE, "antisocials", data, host(effects=link), DEAD) as port:
        port.open("index")
        assert opened(port) == ["https://xcancel.com/a/status/1"]


# ---- orshot ----

PNG = b"\x89PNG\r\n\x1a\n" + b"picture"
PICTURE = {"data": {"content": "data:image/png;base64," + base64.b64encode(PNG).decode()}}


def test_orshot_saves_both_kinds_of_pictures(data):
    api = Service("orshot.com", lambda *_: (200, PICTURE))
    folder = data / "снимки"
    folder.mkdir()
    with web(api) as (origin, _), Port(BINS, LANE, "orshot", data, {}, origin) as port:
        settings = {"saveDirectory": str(folder), "apiKey": "os-key"}
        _, reply = port.open("create-tweet-screenshot", preferences=settings, arguments={"tweetUrl": " https://x.com/a/status/12 "})
        file = next(folder.iterdir())
        assert file.name in said(reply) and file.name.startswith("tweet-screenshot-") and file.suffix == ".png", (reply, file)
        assert file.read_bytes() == PNG
        assert api.log == [("POST", "/api/templates/make-playground-request")]
        assert "https://x.com/a/status/12" in shown(api.bodies[-1]) and api.bodies[-1]["userAPIKey"] == "os-key", api.bodies
        port.open("create-website-screenshot", preferences={"saveDirectory": str(folder)}, arguments={"websiteUrl": "example.com"})
        assert "https://example.com" in shown(api.bodies[-1]) and "userAPIKey" not in api.bodies[-1], api.bodies
        assert len(list(folder.glob("website-screenshot-*.png"))) == 1


def test_orshot_explains_failures_and_recovers(data):
    api = Service("orshot.com", lambda *_: (200, PICTURE))
    folder = data / "out"
    folder.mkdir()
    settings, site = {"saveDirectory": str(folder), "apiKey": "os-key"}, {"websiteUrl": "example.com"}
    with web(api) as (origin, _), Port(BINS, LANE, "orshot", data, {}, origin) as port:
        for answer, words in [*BAD, ((400, {"error": "os-key has no credit"}), "*** has no credit"), ((200, {"data": {}}), "did not return a picture"),
                              ((200, {"data": {"content": "data:image/png;base64,AAAA"}}), "PNG")]:
            api.fail = [answer]
            port.open("create-website-screenshot", preferences=settings, arguments=site, error=words)
        before = len(api.log)
        port.open("create-tweet-screenshot", preferences=settings, arguments={"tweetUrl": "example.com"}, error="link of a tweet")
        port.open("create-website-screenshot", preferences=settings, arguments={"websiteUrl": "🙂"}, error="address of a website")
        port.open("create-website-screenshot", preferences={"saveDirectory": str(data / "none")}, arguments=site, error="does not exist")
        assert len(api.log) == before and not list(folder.iterdir())
        port.open("create-website-screenshot", preferences=settings, arguments=site)
        assert len(list(folder.iterdir())) == 1
    with Port(BINS, LANE, "orshot", data, {}, DEAD) as port:
        port.open("create-website-screenshot", preferences=settings, arguments=site, error="Could not reach")


# ---- rdir ----

RDIR = {"apiKey": "rd-key"}


def rdir_service():
    def handler(method, path, query, headers, body):
        assert (method, path, headers["authorization"]) == ("POST", "/api/v1/links", "Bearer rd-key")
        return 201, {"shortUrl": "https://rdir.pl/abc", "url": body["url"]}
    return Service("rdir.pl", handler)


def test_rdir_form(data):
    api = rdir_service()
    with web(api) as (origin, _), Port(BINS, LANE, "rdir", data, host(effects={READ: "https://example.com/long"}), origin) as port:
        session, view = port.open("create-link", preferences=RDIR)
        assert fields(view)["url"]["value"] == "https://example.com/long"
        create = action(view, "Create Short Link")
        for wrong in ["", "nonsense", "ftp://example.com", TEXT]:
            port.act(session, create, url=wrong, error="full web address")
        assert not api.log
        for answer, words in [*BAD, ((422, {"error": {"type": "x", "message": "rd-key: bad host"}}), "***: bad host"), ((200, {}), "did not return"), ((401, {}), "rejected your")]:
            api.fail = [answer]
            port.act(session, create, url="https://example.com/long", error=words)
        view = port.act(session, create, url="https://example.com/длинный")
        assert unquote(api.bodies[-1]["url"]) == "https://example.com/длинный"
        assert copied(port) == ["https://rdir.pl/abc"] and "copied" in said(view).lower() and "rdir\\.pl/abc" in markdown(view), view
        view = port.act(session, action(view, "Shorten Another Address"))
        assert "url" in fields(view)
        # Both options off: an empty field and no copy.
        port.calls.clear()
        session, view = port.open("create-link", preferences={**RDIR, "autoFillFromClipboard": False, "copyToClipboard": False})
        assert not fields(view)["url"].get("value") and not calls(port, READ)
        view = port.act(session, action(view, "Create Short Link"), url="https://example.com")
        assert not copied(port), port.calls
        port.act(session, action(view, "Copy Short Link"))
        assert copied(port) == ["https://rdir.pl/abc"]
        needs_key(port, api, "create-link", {"apiKey": " "})


def test_rdir_from_clipboard(data):
    api, command = rdir_service(), "shorten-from-clipboard"
    with web(api) as (origin, _), Port(BINS, LANE, "rdir", data, host(), origin) as port:
        port.open(command, preferences=RDIR, error="empty")
        port.effects[READ] = TEXT
        port.open(command, preferences=RDIR, error="no web address")
        port.effects[READ] = "https://example.com/a\n"
        port.open(command, preferences={"apiKey": ""}, error="API key")
        assert not api.log
        api.fail = [(503, "x")]
        port.open(command, preferences=RDIR, error="HTTP 503")
        assert not copied(port)
        _, reply = port.open(command, preferences=RDIR)
        assert copied(port) == ["https://rdir.pl/abc"] and "https://rdir.pl/abc" in said(reply)
        assert api.bodies == [{"url": "https://example.com/a"}]


# ---- the-forest-link ----

def test_the_forest_link_walks_and_remembers(data):
    steps = {"/go-for-a-walk/": "/step", "/step": "https://www.example.com/a?b=1"}
    forest = Service("theforest.link", lambda method, path, *_: (302, "", {"Location": steps[path]}))
    with web(forest) as (origin, _), Port(BINS, LANE, "the-forest-link", data, host(answers=[NO, YES]), origin) as port:
        assert not titles(port.open("view-walk-history")[1])
        _, reply = port.open("go-to-a-random-site")
        assert opened(port) == ["https://www.example.com/a?b=1"] and "example.com" in said(reply)
        assert [path for _, path in forest.log] == ["/go-for-a-walk/", "/step"], "Only The Forest is asked"
        steps["/step"] = "https://second.example/"
        port.open("go-to-a-random-site")
        session, view = port.open("view-walk-history")
        assert titles(view) == ["second.example", "example.com"], view
        port.act(session, action(view, "Open in Browser", items(view)[1]))
        port.act(session, action(view, "Copy Address"))
        assert opened(port)[-1] == "https://www.example.com/a?b=1" and copied(port) == ["https://second.example/"]
        clear = action(view, "Clear Walk History")
        port.act(session, clear)
        assert len(titles(port.open("view-walk-history")[1])) == 2, "Cleared after a no"
        view = port.act(session, clear)
        assert len(asked(port)) == 2 and titles(view) == []
        assert not titles(port.open("view-walk-history")[1])


def test_the_forest_link_walk_without_a_destination(data):
    forest = Service("theforest.link", lambda *_: (302, "", {"Location": "https://ok.example/"}))
    with web(forest) as (origin, _), Port(BINS, LANE, "the-forest-link", data, host(), origin) as port:
        for answers in [[(500, "x")], [(200, "page")], [(302, "")], [(302, "", {"Location": "javascript:alert(1)"})], [(302, "", {"Location": "/again"})] * 5]:
            forest.fail = list(answers)
            _, reply = port.open("go-to-a-random-site")
            assert "history" in said(reply) and opened(port)[-1] == "https://theforest.link/go-for-a-walk/", reply
        assert not titles(port.open("view-walk-history")[1])
        port.open("go-to-a-random-site")
        assert opened(port)[-1] == "https://ok.example/"
        port.effects[OPEN] = False
        port.open("go-to-a-random-site", error="could not open")
        assert titles(port.open("view-walk-history")[1]) == ["ok.example"], "A walk that did not happen was saved"


def test_the_forest_link_keeps_a_hundred_walks(data):
    step = {"n": 0}

    def handler(*_):
        step["n"] += 1
        return 302, "", {"Location": f"https://site{step['n']}.example/"}
    with web(Service("theforest.link", handler)) as (origin, _), Port(BINS, LANE, "the-forest-link", data, host(), origin) as port:
        for _ in range(102):
            port.open("go-to-a-random-site")
        found = titles(port.open("view-walk-history")[1])
        assert len(found) == 100 and found[0] == "site102.example" and found[-1] == "site3.example", found


def test_the_forest_link_plants_and_opens(data):
    forest = Service("theforest.link", lambda *_: (200, "ok"))
    with web(forest) as (origin, _), Port(BINS, LANE, "the-forest-link", data, host(answers=[NO, YES, YES]), origin) as port:
        _, reply = port.open("open-the-forest")
        assert opened(port) == ["https://theforest.link/"] and reply["mode"] == "no-view"
        session, view = port.open("plant-a-website")
        plant = action(view, "Plant Website")
        for wrong in ["", "word", "a b.com", "mailto:a@b.co", "🙂"]:
            port.act(session, plant, website=wrong, error="Enter a domain")
        assert not asked(port)
        port.act(session, plant, website="example.com/я")
        assert not forest.log, "Sent after a no"
        forest.fail = [(503, "x")]
        port.act(session, plant, website="example.com/я", error="HTTP 503")
        view = port.act(session, plant, website="example.com/я")
        assert forest.log == [("POST", "/api/submit/index.php")] * 2 and "sent" in said(view)
        assert unquote(parse_qs(forest.bodies[-1].decode())["website"][0]) == "https://example.com/я"


# ---- tabstack ----

def settle(port, session, seconds=15):
    """Redraws like the app does until the job has ended."""
    end, view = time.monotonic() + seconds, None
    while time.monotonic() < end:
        reply = port.refresh(session)
        if reply.get("mode") == "view":
            view = reply
            if not view["root"]["props"].get("isLoading"):
                return view
        time.sleep(0.05)
    raise AssertionError(f"Still working: {view}")


def sse(*events):
    return "".join(f"event: {name}\ndata: {json.dumps(data, ensure_ascii=False)}\n\n" for name, data in events)


TAB = {"apiKey": "ts-key"}


def tab_service(path, answer):
    def handler(method, asked_path, query, headers, body):
        assert (method, asked_path, headers["authorization"]) == ("POST", path, "Bearer ts-key")
        return 200, answer
    return Service("api.tabstack.ai", handler)


def tab_run(port, command, arguments, **preferences):
    session, view = port.open(command, preferences={**TAB, **preferences}, arguments=arguments)
    if view["root"]["props"].get("isLoading"):
        view = settle(port, session)
    return session, view


def test_tabstack_extract(data):
    raw = "# Привет 🙂\n\n![pic](https://tracker.example/a.png)"
    api, arguments = tab_service("/v1/extract/markdown", {"url": "x", "content": raw}), {"url": "example.com/a"}
    with web(api) as (origin, _), Port(BINS, LANE, "tabstack", data, host(), origin) as port:
        session, view = tab_run(port, "extract", arguments)
        assert "# Привет 🙂" in markdown(view) and "![" not in markdown(view), view
        assert api.bodies[0]["url"] == "https://example.com/a"
        port.act(session, action(view, "Copy Result"))
        port.act(session, action(view, "Open Page in Browser"))
        assert copied(port) == [raw] and opened(port) == ["https://example.com/a"]
        assert port.refresh(session)["mode"] == "unchanged", "Redrawn without news"
        for answer, words in [((500, "x"), "HTTP 500"), ((429, {}), "rate limiting"), ((422, {}), "could not read that page"), ((200, "<html>"), "invalid JSON"),
                              ((200, {"content": " "}), "no text"), ((400, {"error": "ts-key is odd"}), "is odd")]:
            api.fail = [answer]
            session, view = tab_run(port, "extract", arguments)
            assert "This did not work" in markdown(view) and words in markdown(view), view
            assert "ts-key" not in shown(view) and "Copy Result" not in names(view), view
        port.act(session, action(view, "Run Again"))
        assert "Привет" in markdown(settle(port, session))
        api.fail = [(401, "Unauthorized")]
        session, view = tab_run(port, "extract", arguments)
        port.act(session, action(view, "Open Settings"))
        needs_key(port, api, "extract", {"apiKey": ""}, arguments=arguments)
        before = len(api.log)
        _, view = port.open("extract", preferences=TAB, arguments={"url": "nonsense"})
        assert "address" in shown(view) and len(api.log) == before, view
    with Port(BINS, LANE, "tabstack", data, host(), DEAD) as port:
        assert "Could not reach" in markdown(tab_run(port, "extract", arguments)[1])


def test_tabstack_generate(data):
    api = tab_service("/v1/generate/json", {"title": "Сад", "summary": "Short.", "key_points": ["one", "two"], "takeaways": ["three"]})
    arguments = {"url": "https://example.com", "instructions": "цены"}
    with web(api) as (origin, _), Port(BINS, LANE, "tabstack", data, host(), origin) as port:
        api.fail = [(200, {})]
        session, view = tab_run(port, "generate", arguments)
        assert "This did not work" in markdown(view), view
        port.act(session, action(view, "Run Again"))
        view = settle(port, session)
        assert all(word in markdown(view) for word in ["Сад", "Short", "one", "two", "three"]), view
        assert api.bodies[-1]["instructions"] == "цены" and api.bodies[-1]["json_schema"]["type"] == "object", api.bodies
        port.act(session, action(view, "Copy Result"))
        assert "Сад" in copied(port)[0] and "three" in copied(port)[0]


def test_tabstack_research(data):
    pages = [{"title": "One [1]", "url": "https://one.example/"}, {"title": "Bad", "url": "file:///x"}]
    answer = sse(("start", {"message": "Starting"}), ("complete", {"report": "The *answer*", "metadata": {"citedPages": pages}}))
    api = tab_service("/v1/research", answer)
    with web(api) as (origin, _), Port(BINS, LANE, "tabstack", data, host(), origin) as port:
        session, view = tab_run(port, "research", {"query": "Почему?"}, researchMode="balanced")
        assert "The *answer*" in markdown(view) and "https://one.example/" in markdown(view) and "file:" not in markdown(view), view
        assert api.bodies[0]["query"] == "Почему?" and api.bodies[0]["mode"] == "balanced"
        for answer, words in [((200, sse(("start", {"message": "Starting"}))), "ended before the answer"), ((200, sse(("error", {"error": {"message": "ts-key limit"}}))), "limit"),
                              ((200, "data: {broken\n\n"), "This did not work"), ((503, "x"), "HTTP 503"), ((401, "Unauthorized"), "rejected your")]:
            api.fail = [answer]
            session, view = tab_run(port, "research", {"query": "q"})
            assert words in markdown(view) and "ts-key" not in shown(view), view
        assert "Open Settings" in names(view)
        port.act(session, action(view, "Run Again"))
        assert "The *answer*" in markdown(settle(port, session))


def test_tabstack_automate(data):
    answer = sse(("task:started", {"url": "https://example.com/"}), ("agent:action", {"action": "click", "ref": "E1"}),
                 ("task:completed", {"finalAnswer": "It is **42**", "success": True}))
    api, arguments = tab_service("/v1/automate", answer), {"task": "Find the number", "url": "example.com"}
    with web(api) as (origin, _), Port(BINS, LANE, "tabstack", data, host(), origin) as port:
        api.fail = [(500, "x")]
        session, view = tab_run(port, "automate", arguments)
        assert "HTTP 500" in markdown(view), view
        port.act(session, action(view, "Run Again"))
        view = settle(port, session)
        assert "It is **42**" in markdown(view) and "click" in markdown(view), view
        assert api.bodies[-1]["task"] == "Find the number" and api.bodies[-1]["url"].startswith("https://example.com"), api.bodies
        port.act(session, action(view, "Copy Result"))
        assert copied(port) == ["It is **42**"]


def test_tabstack_stops(data):
    def slow(*_):
        time.sleep(3)
        return 200, sse(("complete", {"report": "late"}))
    with web(Service("api.tabstack.ai", slow)) as (origin, _), Port(BINS, LANE, "tabstack", data, host(), origin) as port:
        session, view = port.open("research", preferences=TAB, arguments={"query": "q"})
        assert view["root"]["props"]["isLoading"] is True and "Copy Result" not in names(view), view
        began = time.monotonic()
        view = port.act(session, action(view, "Stop"))
        if view.get("mode") != "view" or view["root"]["props"].get("isLoading"):
            view = settle(port, session)
        assert "Run Again" in names(view) and "Stop" not in names(view) and time.monotonic() - began < 2.5, view
        time.sleep(3)
        assert "late" not in shown(port.refresh(session)), "A stopped job came back"


# ---- namecrane ----

CRANE = {"api_key": "crane_1"}


def crane_service():
    records = [{"id": "r1", "name": "www", "type": "A", "content": "192.0.2.1", "ttl": 3600}, {"id": 2, "name": "@", "type": "TXT", "content": "ключ *x*"}]
    servers = {"now": ["ns1.example.net", "ns2.example.net"]}

    def handler(method, path, query, headers, body):
        assert headers["authorization"] == "Bearer crane_1"
        if (method, path) == ("GET", "/api/v1/account/balance"):
            return 200, {"credit_balance": 12.5}
        if (method, path) == ("GET", "/api/v1/domains"):
            return 200, [{"domain": "example.com", "status": "active", "expiry_date": "2027-03-04T00:00:00Z", "auto_renew": True},
                         {"domain": "xn--e1afmkfd.xn--p1ai", "status": "pending_transfer"}]
        if path == "/api/v1/domains/example.com/nameservers":
            if method == "PUT":
                servers["now"] = body["nameservers"]
            return 200, {"nameservers": servers["now"]}
        if path == "/api/v1/dns/example.com/records":
            if method == "POST":
                records.append({**body, "id": "new", "ttl": 60})
            return 200, records
        assert (method, path) == ("DELETE", "/api/v1/dns/example.com/records/r1"), (method, path)
        records[:] = [r for r in records if r["id"] != "r1"]
        return 204, ""
    return Service("namecrane.com", handler), servers


def test_namecrane_balance(data):
    api, _ = crane_service()
    with web(api) as (origin, _), Port(BINS, LANE, "namecrane", data, host(), origin) as port:
        for answer, words in [((500, "x"), "HTTP 500"), ((401, {"error": "Invalid API key."}), "rejected your"), ((200, {}), "did not return a balance")]:
            api.fail = [answer]
            port.open("get-balance", preferences=CRANE, error=words)
        _, reply = port.open("get-balance", preferences=CRANE)
        assert "12.5" in said(reply) and reply["mode"] == "no-view"
        before = len(api.log)
        port.open("get-balance", preferences={"api_key": ""}, error="API key")
        assert len(api.log) == before


def test_namecrane_dns_records(data):
    api, _ = crane_service()
    with web(api) as (origin, _), Port(BINS, LANE, "namecrane", data, host(answers=[NO, YES]), origin) as port:
        session, view = port.open("manage-domains", preferences=CRANE)
        assert titles(view) == ["example.com", "xn--e1afmkfd.xn--p1ai"] and "2027" in shown(view), view
        view = port.act(session, action(view, "Manage DNS Records"))
        assert titles(view) == ["www", "@"], view
        remove = action(view, "Delete Record")
        port.act(session, remove)
        assert "DELETE" not in str(api.log) and "www" in asked(port)[0], "Deleted after a no"
        view = port.act(session, remove)
        assert titles(view) == ["@"]
        assert api.log.count(("DELETE", "/api/v1/dns/example.com/records/r1")) == 1
        view = port.act(session, action(view, "Create Record"))
        create = action(view, "Create Record")
        port.act(session, create, type="A", name="api", content="not an address", error="IPv4")
        port.act(session, create, type="TXT", name="", content="x", error="name")
        api.fail = [(422, {"message": "Invalid", "errors": [{"name": ["Already used"]}]})]
        port.act(session, create, type="A", name="api", content="192.0.2.9", error="Already used")
        view = port.act(session, create, type="A", name="api", content="192.0.2.9")
        assert {"type": "A", "name": "api", "content": "192.0.2.9"} in api.bodies, api.bodies
        assert titles(view) == ["@", "api"], view
        assert titles(back(port, session, view))[0] == "example.com"
        recovers(port, api, "manage-domains", lambda v: len(titles(v)) == 2, "api_key", CRANE)
        needs_key(port, api, "manage-domains", {"api_key": " "})
        api.fail = [(200, [])]
        assert not titles(port.open("manage-domains", preferences=CRANE)[1])


def test_namecrane_nameservers(data):
    api, servers = crane_service()
    with web(api) as (origin, _), Port(BINS, LANE, "namecrane", data, host(answers=[NO, YES]), origin) as port:
        session, view = port.open("manage-domains", preferences=CRANE)
        view = port.act(session, action(view, "Manage Nameservers"))
        assert fields(view)["nameservers"]["value"] == "ns1.example.net\nns2.example.net"
        update = action(view, "Update Nameservers")
        port.act(session, update, nameservers="ns 1", error="nameserver")
        assert not asked(port)
        port.act(session, update, nameservers="a.example.org\nb.example.org")
        assert servers["now"][0] == "ns1.example.net", "Changed after a no"
        port.act(session, update, nameservers="a.example.org\nb.example.org\n")
        assert servers["now"] == ["a.example.org", "b.example.org"] and "b.example.org" in asked(port)[-1]
        assert api.log.count(("PUT", "/api/v1/domains/example.com/nameservers")) == 1


# ---- cl1p ----

CLIP = {"apiToken": "cl-token"}


def cl1p_service():
    def handler(method, path, query, headers, body):
        assert (method, headers["cl1papitoken"]) == ("POST", "cl-token") and headers["content-type"].startswith("text/html"), headers
        return 200, "saved"
    return Service("api.cl1p.net", handler)


def test_cl1p_save(data):
    api = cl1p_service()
    with web(api) as (origin, _), Port(BINS, LANE, "cl1p", data, host(answers=[NO] + [YES] * 9), origin) as port:
        session, view = port.open("save", preferences=CLIP)
        save = action(view, "Save to cl1p.net")
        for name, content, words in [(" / ", "x", "Enter a name"), ("..", "x", "dots"), ("a", " \n", "Enter the text")]:
            port.act(session, save, title=name, content=content, error=words)
        assert not asked(port)
        port.act(session, save, title="моя-note", content=TEXT)
        assert not api.log and len(asked(port)) == 1, "Published after a no"
        for answer, words in [((409, "Title cl-token is taken"), "Title *** is taken"), ((500, "x"), "HTTP 500"), ((401, "x"), "rejected your")]:
            api.fail = [answer]
            port.act(session, save, title="моя-note", content=TEXT, error=words)
        assert not copied(port)
        view = port.act(session, save, title="моя-note", content=TEXT)
        assert unquote(api.log[-1][1]) == "/моя-note" and api.bodies[-1].decode() == TEXT
        assert unquote(copied(port)[0]) == "https://cl1p.net/моя-note" and "cl-token" not in shown(view)
        port.act(session, action(view, "Copy Address"))
        assert len(copied(port)) == 2
        needs_key(port, api, "save", {"apiToken": ""})
    with Port(BINS, LANE, "cl1p", data, host(), DEAD) as port:
        session, view = port.open("save", preferences=CLIP)
        port.act(session, action(view, "Save to cl1p.net"), title="a", content="b", error="Could not reach")


def test_cl1p_save_selected(data):
    api, note = cl1p_service(), {"title": "note"}
    with web(api) as (origin, _), Port(BINS, LANE, "cl1p", data, host(answers=[NO, YES, YES]), origin) as port:
        port.open("save-selected", preferences=CLIP, arguments=note, error="selected")
        port.effects[SELECTION] = TEXT * 1000
        before = len(port.calls)
        port.open("save-selected", preferences={"apiToken": ""}, arguments=note, error="API token")
        port.open("save-selected", preferences=CLIP, arguments={"title": "/"}, error="Enter a name")
        assert len(port.calls) == before, "The selection was read for nothing"
        port.open("save-selected", preferences=CLIP, arguments=note)
        assert not api.log and not copied(port), "Published after a no"
        api.fail = [(503, "x")]
        port.open("save-selected", preferences=CLIP, arguments=note, error="HTTP 503")
        _, reply = port.open("save-selected", preferences=CLIP, arguments=note)
        assert api.bodies[-1].decode() == TEXT * 1000 and copied(port) == ["https://cl1p.net/note"] and "cl1p.net/note" in said(reply)


# ---- u2l ----

U2L = {"apiKey": "u2-key"}


def u2l_service(count=120):
    links = [{"domain": "u2l.ai", "slug": f"s{n}", "shortLink": f"https://u2l.ai/s{n}", "destination": f"https://example.com/{n}", "title": f"Ссылка {n}",
              "clicks": n, "createdAt": "2026-01-02T03:04:05Z", "tags": ["тег"], "type": "SL"} for n in range(1, count + 1)]

    def handler(method, path, query, headers, body):
        assert headers["authorization"] == "Bearer u2-key"
        if method == "POST":
            return 201, {"domain": "u.gy", "slug": "new", "url": body["url"]}
        if method == "DELETE":
            links[:] = [link for link in links if path != f"/api/v1/links/u2l.ai/{link['slug']}"]
            return 200, {"success": True}
        assert path == "/api/v1/links", path
        found = [link for link in links if query.get("search", [""])[0] in link["title"]]
        page = int(query["page"][0])
        return 200, {"links": found[(page - 1) * 50:page * 50], "total": len(found)}
    return Service("u2l.ai", handler)


def test_u2l_shorten(data):
    api = u2l_service()
    with web(api) as (origin, _), Port(BINS, LANE, "u2l", data, host(effects={READ: "https://copied.example/", SELECTION: "https://selected.example/"}), origin) as port:
        _, reply = port.open("shorten", preferences=U2L, arguments={"url": "https://typed.example/a"})
        assert api.bodies[-1] == {"url": "https://typed.example/a"} and copied(port) == ["https://u.gy/new"] and "https://u.gy/new" in said(reply)
        before = len(port.calls)
        port.open("shorten", preferences=U2L, arguments={"url": "nonsense"}, error="address")
        assert len(port.calls) == before and len(api.log) == 1, "Fell back to the selection or the clipboard"
        port.open("shorten", preferences=U2L)
        assert api.bodies[-1] == {"url": "https://selected.example/"}
        port.effects[SELECTION] = ""
        port.open("shorten", preferences=U2L)
        assert api.bodies[-1] == {"url": "https://copied.example/"}
        port.effects[READ], before = TEXT, len(api.log)
        port.open("shorten", preferences=U2L, error="address")
        port.open("shorten", preferences={"apiKey": ""}, arguments={"url": "https://a.example"}, error="API key")
        assert len(api.log) == before
        for answer, words in [((400, {"error": {"code": "x", "message": "u2-key: blocked"}}), "***: blocked"), ((500, "x"), "HTTP 500"), ((200, {}), "did not return"), ((401, {}), "rejected your")]:
            api.fail = [answer]
            port.open("shorten", preferences=U2L, arguments={"url": "https://a.example"}, error=words)
        port.open("shorten", preferences=U2L, arguments={"url": "https://a.example"})
        assert api.bodies[-1]["url"].startswith("https://a.example")


def test_u2l_search_page_and_delete(data):
    api = u2l_service()
    with web(api) as (origin, _), Port(BINS, LANE, "u2l", data, host(answers=[NO, YES, YES]), origin) as port:
        session, view = port.open("search-links", preferences=U2L)
        assert len(titles(view)) == 50 and titles(view)[0] == "Ссылка 1", view

        def more():
            return port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        api.fail = [(500, "x")]
        assert "HTTP 500" in said(more())
        assert len(titles(more())) == 100
        view = more()
        assert len(titles(view)) == 120 and view["root"]["props"]["pagination"]["hasMore"] is False
        assert titles(port.search(session, "Ссылка 11")) == ["Ссылка 11", *[f"Ссылка {n}" for n in range(110, 120)]]
        assert not titles(port.search(session, "🙂" * 500))
        view = port.search(session, "Ссылка 120")
        for title in ["Copy Short Link", "Open Short Link", "Open Destination"]:
            port.act(session, action(view, title))
        assert copied(port) == ["https://u2l.ai/s120"] and opened(port) == ["https://u2l.ai/s120", "https://example.com/120"]
        port.act(session, action(view, "Delete Link"))
        assert "DELETE" not in str(api.log), "Deleted after a no"
        view = port.act(session, action(view, "View Details"))
        assert "тег" in shown(view) and "120" in shown(view), view
        view = port.act(session, action(view, "Delete Link"))
        assert api.log.count(("DELETE", "/api/v1/links/u2l.ai/s120")) == 1 and titles(view) == [], view
        view = port.search(session, "Ссылка 119")
        view = port.act(session, action(view, "Delete Link"))
        assert titles(view) == [] and "s119" in asked(port)[-1]
        recovers(port, api, "search-links", lambda v: len(titles(v)) == 50, "apiKey", U2L)
        needs_key(port, api, "search-links", {"apiKey": ""})
        api.fail = [(200, {"links": [], "total": 0})]
        assert not titles(port.open("search-links", preferences=U2L)[1])


# ---- linkpilot ----

PILOT = {"apiKey": "lp_live_1"}
API = "/functions/v1/api-v1"


def pilot_service():
    def handler(method, path, query, headers, body):
        assert method == "POST" and headers["authorization"] == "Bearer lp_live_1"
        if path == API + "/links":
            return 201, {"id": "1", "short_url": "https://shrd.link/abc"}
        assert path == API + "/secrets", path
        return 201, {"id": "1", "secret_url": "https://shrd.link/s/xyz", "burn_after_read": body["burn_after_read"]}
    return Service("khiydxamyihofmtmgvjz.supabase.co", handler)


def raw(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def test_linkpilot_secret_never_leaves_in_clear(data):
    api, form = pilot_service(), {"secret": "пароль 🙂", "ttl": "86400", "burn": True}
    with web(api) as (origin, seen), Port(BINS, LANE, "linkpilot", data, host(answers=[NO] + [YES] * 9), origin) as port:
        session, view = port.open("create-secret", preferences=PILOT)
        create = action(view, "Create Secret Link")
        port.act(session, create, error="Enter the secret", **{**form, "secret": " "})
        port.act(session, create, error="when the link expires", **{**form, "ttl": "5"})
        assert not asked(port)
        port.act(session, create, **form)
        assert not api.log and len(asked(port)) == 1, "Sent after a no"
        for answer, words in [((402, {"error": {"code": "plan_limit", "message": "10 secrets"}}), "10 secrets"), ((429, {"error": {"code": "rate_limited"}}), "limiting requests"),
                              ((500, "x"), "HTTP 500"), ((201, {}), "did not return"), ((401, {"error": {"code": "unauthorized", "message": "lp_live_1"}}), "rejected your")]:
            api.fail = [answer]
            port.act(session, create, error=words, **form)
        assert not copied(port)
        view = port.act(session, create, **form)
        body, link = api.bodies[-1], copied(port)[0]
        assert (body["enc_version"], body["ttl_seconds"], body["burn_after_read"]) == (1, 86400, True), body
        address, _, key = link.partition("#k=")
        version, nonce, sealed = body["ciphertext"].split(".")
        assert address == "https://shrd.link/s/xyz" and version == "v1" and (len(raw(key)), len(raw(nonce))) == (32, 12)
        # The unit test in linkpilot.rs compares the encryption with the result of another program.
        assert len(raw(sealed)) == len("пароль 🙂".encode()) + 16
        # Neither the secret nor the key goes to the service, into a view or into a file.
        for place in [shown(api.bodies), str(seen), shown(view), shown(asked(port))]:
            assert "пароль" not in place and key not in place, place
        assert not [f for f in data.rglob("*") if f.is_file() and key.encode() in f.read_bytes()]
        port.act(session, action(view, "Copy Secret Link"))
        assert copied(port) == [link, link]
        view = port.act(session, action(view, "Create Another Secret Link"))
        port.act(session, action(view, "Create Secret Link"), **{**form, "burn": False})
        assert api.bodies[-1]["burn_after_read"] is False and copied(port)[-1].partition("#k=")[2] != key, "The key was used twice"
        needs_key(port, api, "create-secret", {"apiKey": "sk-1"})


def test_linkpilot_shorten(data):
    api = pilot_service()
    with web(api) as (origin, _), Port(BINS, LANE, "linkpilot", data, host(effects={READ: "https://example.com/long"}), origin) as port:
        session, view = port.open("shorten-link", preferences=PILOT)
        assert fields(view)["url"]["value"] == "https://example.com/long"
        shorten = action(view, "Shorten Link")
        port.act(session, shorten, url="nonsense", error="address")
        assert not api.log
        for answer, words in [*BAD, ((400, {"error": {"code": "invalid_request", "message": "a private host"}}), "a private host"), ((201, {}), "did not return")]:
            api.fail = [answer]
            port.act(session, shorten, url="https://example.com/long", error=words)
        view = port.act(session, shorten, url="https://example.com/long")
        assert copied(port) == ["https://shrd.link/abc"] and "shrd\\.link/abc" in markdown(view) and api.bodies[-1] == {"url": "https://example.com/long"}
        port.effects[READ] = TEXT
        view = port.act(session, action(view, "Shorten Another Address"))
        assert not fields(view)["url"].get("value"), view
        needs_key(port, api, "shorten-link", {"apiKey": ""})
    with Port(BINS, LANE, "linkpilot", data, host(), DEAD) as port:
        session, view = port.open("shorten-link", preferences=PILOT)
        port.act(session, action(view, "Shorten Link"), url="https://example.com", error="Could not reach")


if __name__ == "__main__":
    run(globals())
