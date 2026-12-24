"""Protocol tests for the web-links lane. Run through tools/verify.py."""
import hashlib
import json
from pathlib import Path
import sys
import time
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import FakeTools, Port, action, items, mac_only, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
KEY = "test-secret-key-123"
OK = {"ok": True}
NONE = RuntimeError("No text is selected in the focused application")
YES, NO = {"response": 1}, {"response": 0}


def text_of(view):
    return json.dumps(view["root"], ensure_ascii=False)


def item(view, title):
    return next(i for i in items(view) if i["title"] == title)


def called(port, method):
    return [params for name, params in port.calls if name == method]


def no_secret(port, data, *views):
    """The key must not reach a view, a host call or a file."""
    assert KEY not in json.dumps([views, port.calls, port.events], ensure_ascii=False)
    for path in Path(data).rglob("*"):
        assert not path.is_file() or KEY.encode() not in path.read_bytes(), path


# --- Wayback Machine ------------------------------------------------------------------------

def wayback(data, effects, origin=None, env=None):
    return Port(BINS, LANE, "wayback-machine", data, {"host.shell.open": OK, "host.window.visibility": None, **effects},
                origin, env)


def test_wayback_open_uses_the_argument_and_the_chosen_view(data):
    with wayback(data, {}) as port:
        for view, expected in [("snapshot", "/web/https://example.com/a?b=1"), ("web/*", "/web/*/https://example.com/a?b=1"),
                               ("web/urls", "/web/*/https://example.com/a?b=1*"),
                               ("details", "/details/https://example.com/a?b=1")]:
            _, reply = port.open("open", arguments={"url": "example.com/a?b=1"}, preferences={"defaultView": view})
            assert reply["mode"] == "no-view", reply
            assert port.calls[-1] == ("host.shell.open", {"target": "https://web.archive.org" + expected}), port.calls
        assert not called(port, "host.window.visibility")
        port.open("open", arguments={"url": "not an address 😀"}, error="not a web address")
        assert len(called(port, "host.shell.open")) == 4


def test_wayback_open_reads_the_selection(data):
    selected = ["Смотри (https://example.com/страница), там", "nothing here", NONE]
    with wayback(data, {"host.selection.read": lambda _: selected.pop(0)}) as port:
        port.open("open")
        target = called(port, "host.shell.open")[0]["target"]
        assert unquote(target) == "https://web.archive.org/web/https://example.com/страница", target
        assert port.calls[0] == ("host.window.visibility", {"visible": False}), port.calls
        port.open("open", error="contains no web address")
        port.open("open", error="Type a web address")
        assert len(called(port, "host.shell.open")) == 1


def test_wayback_open_checks_for_a_snapshot_and_recovers(data):
    found = {"archived_snapshots": {"closest": {"available": True, "url": "http://web.archive.org/web/2020/https://example.com/"}}}
    answers = [(503, "down"), (200, {"archived_snapshots": {}}), (200, found), (200, found)]
    options = {"arguments": {"url": "https://example.com/?a=1&b=2"}}
    with web(lambda *_: answers.pop(0)) as (origin, seen), wayback(data, {}, origin) as port:
        check = {"checkForSnapshots": True}
        port.open("open", **options, preferences=check, error="having problems")
        port.open("open", **options, preferences=check, error="no copy of this page")
        assert not port.calls
        port.open("open", **options, preferences=check)
        assert port.calls[-1][1]["target"] == "https://web.archive.org/web/2020/https://example.com/"
        port.open("open", **options, preferences={**check, "defaultView": "web/changes"})
        assert port.calls[-1][1]["target"] == "https://web.archive.org/web/changes/https://example.com/?a=1&b=2"
        assert parse_qs(seen[0][3]) == {"url": ["https://example.com/?a=1&b=2"]}, seen[0]


def test_wayback_browser_opens_the_current_tab(data):
    with wayback(data, {}, env={"TEZBAR_PORT_FIXTURE_TAB": "https://example.com/tab"}) as port:
        port.open("browser")
        assert port.calls == [("host.shell.open", {"target": "https://web.archive.org/web/https://example.com/tab"})]
    with wayback(data, {}, env={"TEZBAR_PORT_FIXTURE_TAB": "chrome://settings"}) as port:
        port.open("browser", error="does not show a web page")
    with wayback(data, {}) as port:
        port.open("browser", error="No open web page")
        assert not port.calls


@mac_only
def test_mac_wayback_asks_the_running_browsers(data):
    tools = FakeTools(data, osascript="print('https://example.com/tab')")
    with wayback(data / "store", {}, env={**tools.env, "TEZBAR_PORT_FIXTURE_TAB": "live"}) as port:
        port.open("browser")
        assert port.calls == [("host.shell.open", {"target": "https://web.archive.org/web/https://example.com/tab"})]
        tools.put("osascript", "")
        port.open("browser", error="No open web page")
        tools.put("osascript", "sys.exit('Not authorized to send Apple events')")
        port.open("browser", error="Privacy & Security")
        assert len(port.calls) == 1


def test_wayback_save_asks_first_and_reports_failures(data):
    replies = [NO, YES, YES, YES, YES]
    answers = [(302, "", {"Location": "/web/2026/x"}), (429, ""), (523, ""), (200, "<html>working</html>")]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with wayback(data, {"host.dialog.confirm": lambda _: replies.pop(0)}, origin) as port:
            url = {"url": "https://example.com/page?x=1"}
            _, reply = port.open("save", arguments=url)
            assert not seen and "Nothing was saved" in reply["message"], reply
            _, reply = port.open("save", arguments=url)
            assert reply["message"] == "Saved to the Wayback Machine", reply
            assert seen[0][:4] == ("GET", "web.archive.org", "/save/https://example.com/page", "x=1"), seen
            asked = called(port, "host.dialog.confirm")[0]
            assert "Anyone will be able to see" in asked["detail"] and "example.com/page" in asked["detail"], asked
            port.open("save", arguments=url, error="only a few saves")
            port.open("save", arguments=url, error="could not reach that page")
            _, reply = port.open("save", arguments=url)
            assert "is saving" in reply["message"], reply
            assert len(seen) == 4, seen


def test_wayback_save_multiple_saves_each_page_once_and_retries_failures(data):
    broken = [True]

    def routes(_method, _host, path, *_):
        if "bad.example" in path and broken:
            broken.clear()
            return 503, "down"
        return 302, "", {"Location": "/web/1/x"}

    replies = [NO, YES]
    with web(routes) as (origin, seen):
        with wayback(data, {"host.dialog.confirm": lambda _: replies.pop(0), "host.clipboard.write": OK}, origin) as port:
            session, view = port.open("saveMultiple")
            save = action(view, "Save Pages")
            view = port.act(session, save, urls="no addresses 😀")
            assert "no web address" in text_of(view), view
            save = action(view, "Save Pages")
            many = "\n".join(f"site{i}.com" for i in range(51))
            view = port.act(session, save, urls=many)
            assert "at most 50" in text_of(view), view
            save = action(view, "Save Pages")
            urls = "https://good.example/1\nbad.example, https://good.example/1 good.example/2"
            assert port.act(session, save, urls=urls)["mode"] == "unchanged"
            assert not seen, seen
            view = port.act(session, save, urls=urls)
            assert len(items(view)) == 3, view
            view = settle(port, session, view)
            assert "Finished: 1 of 3 pages failed" in text_of(view), text_of(view)
            assert sorted(call[2] for call in seen) == ["/save/https://bad.example/", "/save/https://good.example/1",
                                                        "/save/https://good.example/2"], seen
            assert any(e.get("event") == "session.invalidated" for e in port.events), port.events
            view = settle(port, session, port.act(session, action(view, "Retry Failed Pages")))
            assert "Finished: 1 page" in text_of(view) and len(seen) == 4, (text_of(view), seen)
            port.act(session, action(view, "Copy Archive Link", items(view)[0]))
            assert port.calls[-1] == ("host.clipboard.write", {"text": "https://web.archive.org/web/https://bad.example/"})
            port.dispose(session)


def settle(port, session, view):
    for _ in range(100):
        if not view["root"]["props"].get("isLoading"):
            return view
        time.sleep(0.05)
        view = port.refresh(session)
    raise AssertionError("Still saving")


def test_wayback_search_pages_and_recovers(data):
    head = ["original", "mimetype", "timestamp", "endtimestamp", "groupcount", "uniqcount"]
    one = ["http://example.com/a", "text/html", "20200102030405", "20210304050607", "5", "2"]
    two = ["http://example.com/b", "text/html", "20200102030405", "20200102030405", "1", "1"]
    answers = [(503, "down"), (200, "not json"), (200, [head, one, [], ["NEXT KEY"]]), (429, ""), (200, [head, two]), (200, [])]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with wayback(data, {"host.clipboard.write": OK}, origin) as port:
            session, view = port.open("search-pages")
            assert "Type a web address" in text_of(view) and not seen
            view = port.search(session, "exam")
            assert "Type a web address" in text_of(view) and not seen
            view = port.search(session, "example.com")
            assert "having problems" in text_of(view), view
            view = port.act(session, action(view, "Refresh"))
            assert "invalid JSON" in text_of(view), view
            view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["http://example.com/a"], view
            query = parse_qs(seen[-1][3])
            assert query["url"] == ["example.com"] and query["matchType"] == ["prefix"] and query["limit"] == ["20"], query
            row = items(view)[0]
            port.act(session, action(view, "Open Snapshot", row))
            port.act(session, action(view, "Open Calendar", row))
            assert [c["target"] for c in called(port, "host.shell.open")] == [
                "https://web.archive.org/web/20200102030405/http://example.com/a",
                "https://web.archive.org/web/20200102030405*/http://example.com/a"], port.calls
            port.act(session, action(view, "Copy Original Address", row))
            assert port.calls[-1] == ("host.clipboard.write", {"text": "http://example.com/a"})
            more = lambda: port.request("session.call", sessionId=session, operation="extension:load-more", payload={})  # noqa: E731
            assert more()["effects"][0]["style"] == "failure"
            view = more()
            assert parse_qs(seen[-1][3])["resumeKey"] == ["NEXT KEY"], seen[-1]
            assert titles(view) == ["http://example.com/a", "http://example.com/b"], view
            assert view["root"]["props"]["pagination"]["hasMore"] is False
            assert "Open Calendar" not in [a["title"] for a in view["actions"] if a["id"] in items(view)[1]["actionIds"]]
            view = port.search(session, "empty.example")
            assert "No archived pages" in text_of(view), view


# --- URL Unshortener ------------------------------------------------------------------------

def unshorten(data, effects, origin, dns=None):
    env = {"TEZBAR_PORT_FIXTURE_DNS": json.dumps(dns or {})}
    return Port(BINS, LANE, "url-unshortener", data, effects, origin, env)


def redirects(table):
    """`table` maps host + path to a target, a status, or a function of the method."""
    def routes(method, host, path, *_):
        answer = table.get(host + path, 404)
        answer = answer(method) if callable(answer) else answer
        # Servers send the header as raw UTF-8; Python's server encodes header text as Latin-1.
        return (302, "", {"Location": answer.encode().decode("latin-1")}) if isinstance(answer, str) else (answer, "")
    return routes


def test_unshorten_quick_pastes_the_final_address(data):
    table = {"sho.rt/a": "http://mid.example/b", "mid.example/b": "../final?q=1", "mid.example/final": 200}
    selected = [NONE, "sho.rt/a"]
    effects = {"host.window.visibility": None, "host.selection.read": lambda _: selected.pop(0),
               "host.clipboard.read": "https://sho.rt/a#part", "host.clipboard.pasteText": OK}
    with web(redirects(table)) as (origin, seen), unshorten(data, effects, origin) as port:
        _, reply = port.open("unshorten-url-quick")
        assert reply["mode"] == "no-view", reply
        assert called(port, "host.clipboard.pasteText") == [{"text": "http://mid.example/final?q=1#part"}], port.calls
        assert [(c[0], c[1] + c[2]) for c in seen] == [("HEAD", k) for k in table], seen
        port.open("unshorten-url-quick")
        assert called(port, "host.clipboard.pasteText")[-1] == {"text": "http://mid.example/final?q=1"}


def test_unshorten_quick_reports_problems_without_pasting(data):
    table = {"loop.example/a": "/b", "loop.example/b": "/a", "app.example/": "market://details?id=1"}
    table.update({f"deep.example/{i}": f"/{i + 1}" for i in range(50)})
    clip = ["no address", "loop.example/a", "deep.example/0", "app.example"]
    effects = {"host.window.visibility": None, "host.selection.read": NONE, "host.clipboard.read": lambda _: clip.pop(0)}
    with web(redirects(table)) as (origin, seen), unshorten(data, effects, origin) as port:
        for message in ["Select or copy", "in a circle", "after 20 redirects", "opens an app (market:)"]:
            port.open("unshorten-url-quick", error=message)
        assert len([c for c in seen if c[1] == "deep.example"]) == 20, len(seen)


def test_unshorten_never_contacts_private_addresses(data):
    table = {f"sho.rt/{i}": to for i, to in enumerate([
        "http://127.0.0.1/admin", "http://0x7f.1/admin", "http://[::1]/admin", "http://router.example/", "http://mixed.example/"])}
    dns = {"router.example": "192.168.0.1", "mixed.example": "93.184.215.14,10.0.0.1", "start.example": "100.77.1.1"}
    with web(redirects(table)) as (origin, seen):
        with unshorten(data, {"host.selection.read": NONE, "host.clipboard.read": ""}, origin, dns) as port:
            session, _ = port.open("unshorten-url-interactive")
            for i in range(5):
                view = port.search(session, f"sho.rt/{i}")
                assert "private network" in items(view)[1]["subtitle"], view
            view = port.search(session, "start.example")
            assert "private network" in items(view)[0]["subtitle"], view
        assert {c[1] for c in seen} == {"sho.rt"}, seen


def test_unshorten_interactive_lists_hops_and_falls_back_to_get(data):
    table = {"sho.rt/x": lambda method: 405 if method == "HEAD" else "https://end.example/страница", "gone.example/": 404}
    effects = {"host.selection.read": "https://sho.rt/x", "host.clipboard.write": OK, "host.clipboard.pasteText": OK,
               "host.shell.open": OK}

    def routes(method, host, path, *rest):
        return (200, "body") if host == "end.example" else redirects(table)(method, host, path, *rest)

    with web(routes) as (origin, seen), unshorten(data, effects, origin) as port:
        session, view = port.open("unshorten-url-interactive")
        assert view["root"]["props"]["searchText"] == "https://sho.rt/x"
        assert [c[0] for c in seen] == ["HEAD", "GET", "HEAD"], seen
        first, last = items(view)
        assert (first["accessories"], last["accessories"], last["subtitle"]) == ([{"text": "302"}], [{"text": "200"}], "Final address")
        assert unquote(last["title"]) == "https://end.example/страница", last
        for title, method in [("Copy Address", "host.clipboard.write"), ("Paste Address", "host.clipboard.pasteText"),
                              ("Open in Browser", "host.shell.open")]:
            port.act(session, action(view, title, last))
            assert port.calls[-1][0] == method and last["title"] in port.calls[-1][1].values(), port.calls[-1]
        view = port.search(session, "gone.example")
        assert items(view)[0]["subtitle"] == "Not Found", view
        table["gone.example/"] = 200
        view = port.act(session, action(view, "Refresh"))
        assert items(view)[0]["subtitle"] == "Final address", view
        view = port.search(session, "привет 😀")
        assert "not a web address" in text_of(view), view


def test_unshorten_recovers_when_the_server_comes_back(data):
    with web(lambda *_: (200, "")) as (origin, _):
        pass
    with unshorten(data, {"host.selection.read": "https://sho.rt/x"}, origin) as port:
        _, view = port.open("unshorten-url-interactive")
        assert "Could not connect to sho.rt" in items(view)[0]["subtitle"], view


# --- Short.io -------------------------------------------------------------------------------

DOMAINS = [{"id": 11, "hostname": "go.example", "title": None, "TeamId": None, "linkType": "random", "setupType": "dns",
            "createdAt": "2026-01-02T03:04:05.000Z", "updatedAt": "2026-01-02T03:04:05.000Z"},
           {"id": 22, "hostname": "два.example", "title": "Second"}]


class ShortIo:
    """A tiny Short.io with links in memory."""

    def __init__(self):
        self.domains = [dict(d) for d in DOMAINS]
        self.links = {11: [self.link("lnk_1", "a", "First"), self.link("lnk_2", "b", None)], 22: []}
        self.fail = []

    @staticmethod
    def link(key, path, title, url="https://example.com/long"):
        return {"idString": key, "shortURL": f"https://go.example/{path}", "originalURL": url, "path": path, "title": title,
                "source": "api", "createdAt": "2026-01-02T03:04:05.000Z", "updatedAt": "2026-01-02T03:04:05.000Z"}

    def __call__(self, method, host, path, query, headers, body):
        assert host == "api.short.io", host
        if headers.get("authorization") != KEY:
            return 401, {"error": "Unauthorized"}
        if self.fail:
            return self.fail.pop(0)
        data = json.loads(body) if body else None
        if (method, path) == ("GET", "/api/domains"):
            return 200, self.domains
        if (method, path) == ("GET", "/api/links"):
            q = parse_qs(query)
            rows = self.links[int(q["domain_id"][0])]
            if "pageToken" in q:
                return 200, {"links": [self.link("lnk_9", "z", "Later")], "count": 1}
            return 200, {"links": rows, "count": len(rows), **({"nextPageToken": "T/1"} if rows else {})}
        if (method, path) == ("POST", "/links"):
            if data.get("path") == "taken":
                return 409, {"error": "Link already exists", "message": f"This path is taken {KEY}"}
            link = self.link("lnk_3", data.get("path") or "new", data.get("title"), data["originalURL"])
            self.links[11].insert(0, link)
            return 200, link
        if (method, path) == ("POST", "/domains"):
            self.domains.append({"id": 33, "hostname": data["hostname"]})
            return 200, self.domains[-1]
        key = path.removeprefix("/links/")
        link = next((x for x in self.links[11] if x["idString"] == key), None)
        if link is None:
            return 404, {"error": "Link not found"}
        if method == "DELETE":
            self.links[11].remove(link)
            return 200, {"success": True}
        link.update(originalURL=data["originalURL"], path=data["path"], title=data["title"])
        return 200, link


def short_io(data, effects, origin):
    return Port(BINS, LANE, "short-io", data, effects, origin)


def posts(seen):
    return [(c[0], c[2], json.loads(c[5]) if c[5] else None) for c in seen if c[0] != "GET"]


def test_short_io_without_a_key_offers_settings(data):
    with short_io(data, {"host.settings.open": OK}, None) as port:
        for command in ["shorten-link", "search-links", "search-links-menu-bar", "shorten-link-with-domain"]:
            session, view = port.open(command)
            port.act(session, action(view, "Open Settings"))
        assert port.calls == [("host.settings.open", {"section": "extensions"})] * 4


def test_short_io_shortens_the_copied_link_once(data):
    effects = {"host.selection.read": NONE, "host.clipboard.read": "https://example.com/я", "host.clipboard.write": OK,
               "host.clipboard.pasteText": OK, "host.shell.open": OK}
    with web(ShortIo()) as (origin, seen), short_io(data, effects, origin) as port:
        session, view = port.open("shorten-link", preferences={"apiKey": KEY})
        fields = {f["id"]: f for f in items(view, "Form.TextField")}
        assert unquote(fields["link"]["value"]) == "https://example.com/я", fields
        assert "go.example" in text_of(view), view
        view = port.act(session, action(view, "Shorten Link"), link="nonsense", slug="", title="")
        assert "Enter a web address" in text_of(view) and not posts(seen), view
        view = port.act(session, action(view, "Shorten Link"), link="https://example.com/x", slug="taken", title="")
        assert "This path is taken" in text_of(view) and "Optional" in text_of(view), view
        view = port.act(session, action(view, "Shorten Link"), link="https://example.com/x", slug="mine", title="Моя 😀")
        assert posts(seen)[-1] == ("POST", "/links", {"domain": "go.example", "originalURL": "https://example.com/x",
                                                      "path": "mine", "title": "Моя 😀"}), posts(seen)
        assert len(posts(seen)) == 2
        assert called(port, "host.clipboard.write") == [{"text": "https://go.example/mine"}], port.calls
        assert view["effects"][0]["style"] == "success"
        port.act(session, action(view, "Paste Short Link"))
        port.act(session, action(view, "Open Short Link"))
        assert port.calls[-2:] == [("host.clipboard.pasteText", {"text": "https://go.example/mine"}),
                                   ("host.shell.open", {"target": "https://go.example/mine"})]
        no_secret(port, data, view)


def test_short_io_does_not_read_the_clipboard_when_told_not_to(data):
    with web(ShortIo()) as (origin, _), short_io(data, {}, origin) as port:
        _, view = port.open("shorten-link", preferences={"apiKey": KEY, "authFetchLink": False})
        assert items(view, "Form.TextField")[0]["value"] == "" and not port.calls


def test_short_io_search_edits_and_deletes(data):
    replies = [NO, YES]
    effects = {"host.clipboard.write": OK, "host.dialog.confirm": lambda _: replies.pop(0)}
    with web(ShortIo()) as (origin, seen), short_io(data, effects, origin) as port:
        session, view = port.open("search-links", preferences={"apiKey": KEY})
        assert titles(view) == ["https://go.example/a", "https://go.example/b"], view
        assert "First" in text_of(view) and view["root"]["props"]["isShowingDetail"] is True
        port.act(session, action(view, "Copy Link", item(view, "https://go.example/a")))
        assert port.calls == [("host.clipboard.write", {"text": "https://go.example/a"})]

        more = port.request("session.call", sessionId=session, operation="extension:load-more", payload={})
        assert titles(more)[-1] == "https://go.example/z" and parse_qs(seen[-1][3])["pageToken"] == ["T/1"], seen[-1]

        view = port.act(session, action(more, "Edit Link", item(more, "https://go.example/a")))
        assert view["root"]["type"] == "Form"
        back = port.act(session, view["root"]["props"]["backActionId"])
        assert back["root"]["type"] == "List" and not posts(seen)
        view = port.act(session, action(back, "Edit Link", item(back, "https://go.example/a")))
        view = port.act(session, action(view, "Update Link"), link="https://example.com/new", slug="", title="T2")
        assert posts(seen) == [("POST", "/links/lnk_1", {"allowDuplicates": False, "originalURL": "https://example.com/new",
                                                        "path": "a", "title": "T2"})], posts(seen)
        assert "T2" in text_of(view) and "https://example.com/new" in text_of(view), view

        delete = action(view, "Delete Link", item(view, "https://go.example/b"))
        assert port.act(session, delete)["mode"] == "unchanged" and len(posts(seen)) == 1
        view = port.act(session, delete)
        assert posts(seen)[1:] == [("DELETE", "/links/lnk_2", None)], posts(seen)
        assert titles(view) == ["https://go.example/a"], view
        assert "https://go.example/b" in called(port, "host.dialog.confirm")[0]["detail"]

        dropdown = items(view, "List.Dropdown")[0]
        assert dropdown["value"] == "11"
        view = port.act(session, dropdown["actionId"], value="22")
        assert "No links yet" in text_of(view), view
        _, view = port.open("search-links", preferences={"apiKey": KEY})
        assert items(view, "List.Dropdown")[0]["value"] == "22"
        no_secret(port, data, view)


def test_short_io_recovers_after_failure(data):
    service = ShortIo()
    service.fail = [(503, "down"), (429, "slow"), (200, "not json"), (200, {"odd": 1})]
    with web(service) as (origin, _), short_io(data, {}, origin) as port:
        session, view = port.open("search-links", preferences={"apiKey": KEY})
        for reason in ["having problems", "rate limiting", "invalid JSON", "unexpected answer"]:
            assert reason in text_of(view), (reason, view)
            view = port.act(session, action(view, "Refresh"))
        assert len(items(view)) == 2, view
        _, view = port.open("search-links", preferences={"apiKey": "wrong"})
        assert "rejected your credentials" in text_of(view), view


def test_short_io_domains_default_and_adding(data):
    with web(ShortIo()) as (origin, seen):
        with short_io(data, {"host.selection.read": NONE, "host.clipboard.read": ""}, origin) as port:
            prefs = {"apiKey": KEY}
            session, view = port.open("shorten-link-with-domain", preferences=prefs)
            assert item(view, "go.example")["accessories"] == [{"text": "Default"}], view
            view = port.act(session, action(view, "Set Default Domain", item(view, "два.example")))
            assert item(view, "два.example")["accessories"] == [{"text": "Default"}], view
            form = port.act(session, action(view, "Shorten Link", item(view, "go.example")))
            assert "go.example" in text_of(form) and form["root"]["type"] == "Form", form
            view = port.act(session, form["root"]["props"]["backActionId"])
            view = port.act(session, action(view, "Add Domain"))
            view = port.act(session, action(view, "Add Domain"), hostname="https://x.example/path", hideReferer=True)
            assert "Enter only a domain name" in text_of(view) and not posts(seen), view
            view = port.act(session, action(view, "Add Domain"), hostname="new.example", hideReferer=False)
            assert posts(seen) == [("POST", "/domains", {"hostname": "new.example", "hideReferer": False})], posts(seen)
            assert "new.example" in titles(view), view
            _, view = port.open("shorten-link", preferences=prefs)
            assert "два.example" in text_of(view), view


def test_short_io_account_without_domains(data):
    service = ShortIo()
    service.domains = []
    with web(service) as (origin, _):
        with short_io(data, {"host.selection.read": NONE, "host.clipboard.read": ""}, origin) as port:
            _, view = port.open("shorten-link", preferences={"apiKey": KEY})
            assert "no domain" in text_of(view) and action(view, "Add Domain"), view
            _, view = port.open("search-links", preferences={"apiKey": KEY})
            assert "no domain" in text_of(view), view
            port.open("search-links-menu-bar", preferences={"apiKey": KEY}, error="no domain yet")


def test_short_io_menu_bar_shows_and_restores_links(data):
    effects = {"host.tray.set": True, "host.background.retain": {"retained": True, "key": "links"}, "host.shell.open": OK,
               "host.clipboard.write": OK, "host.tray.remove": True, "host.background.release": {"retained": False},
               "host.settings.open": OK}
    event = lambda port, key, **kw: port.request("background.event", resourceId="links", actionId=key, **kw)  # noqa: E731
    service = ShortIo()
    with web(service) as (origin, seen):
        with short_io(data, effects, origin) as port:
            service.fail = [(503, "down")]
            port.open("search-links-menu-bar", preferences={"apiKey": KEY}, error="having problems")
            assert not port.calls
            _, reply = port.open("search-links-menu-bar", preferences={"apiKey": KEY})
            assert reply["mode"] == "no-view", reply
            tray = called(port, "host.tray.set")[0]
            assert tray["items"][0]["title"] == "https://go.example/a (First)", tray
            assert (Path(LANE) / "short-io" / tray["icon"]).is_file()
            event(port, "copy:1")
            event(port, "open-original:0")
            assert port.calls[-2:] == [("host.clipboard.write", {"text": "https://go.example/b"}),
                                       ("host.shell.open", {"target": "https://example.com/long"})], port.calls
            event(port, "copy:99", error="no longer in the menu")
            service.links[11].insert(0, service.link("lnk_7", "fresh", None))
            event(port, "refresh")
            assert called(port, "host.tray.set")[-1]["items"][0]["title"] == "https://go.example/fresh"
            no_secret(port, data)
        requests = len(seen)
        with short_io(data, effects, origin) as port:
            port.request("background.activate", key="links", data={})
            menu = called(port, "host.tray.set")[-1]["items"]
            assert menu[0]["title"] == "https://go.example/fresh" and "refresh" not in [m["id"] for m in menu], menu
            assert len(seen) == requests
            port.open("search-links", preferences={"apiKey": KEY})
            assert "refresh" in [m["id"] for m in called(port, "host.tray.set")[-1]["items"]]
            event(port, "remove")
            assert port.calls[-2:] == [("host.tray.remove", {"resourceId": "links"}), ("host.background.release", {"key": "links"})]


# --- Fastly Domain Search -------------------------------------------------------------------

STATUSES = {"tez.com": "active", "tez.dev": "undelegated inactive", "tez.io": "marketed undelegated", "тез.рф": "reserved"}


def domainr(data, effects, origin):
    return Port(BINS, LANE, "domainr", data, effects, origin)


def test_domainr_groups_filters_and_acts(data):
    def routes(_method, host, path, query, headers, _body):
        assert host == "api.fastly.com" and headers["fastly-key"] == KEY
        q = parse_qs(query)
        if path == "/domain-management/v1/tools/suggest":
            return 200, {"results": [{"domain": d} for d in STATUSES] if q["query"] == ["тез & co"] else []}
        assert path == "/domain-management/v1/tools/status" and q["scope"] == ["estimate"], path
        return 200, {"domain": q["domain"][0], "status": STATUSES[q["domain"][0]]}

    effects = {"host.shell.open": OK, "host.clipboard.write": OK, "host.clipboard.pasteText": OK}
    with web(routes) as (origin, seen), domainr(data, effects, origin) as port:
        prefs = {"rapidApiKey": KEY}
        session, view = port.open("domainr", preferences=prefs)
        assert "Type a name" in text_of(view) and not seen
        view = port.search(session, "тез & co")
        assert titles(view, "List.Section") == ["Available", "Maybe", "Unavailable"], view
        assert titles(view) == ["tez.dev", "tez.io", "tez.com", "тез.рф"], view
        assert len(seen) == 5
        view = port.search(session, "тез & co")
        assert len(seen) == 6, "Known statuses must not be requested again"
        view = port.act(session, items(view, "List.Dropdown")[0]["actionId"], value="maybe")
        assert titles(view) == ["tez.io"] and len(seen) == 6, view
        row = items(view)[0]
        for title in ["Register", "Copy URL", "Paste Domain"]:
            port.act(session, action(view, title, row))
        assert port.calls == [("host.shell.open", {"target": "https://domainr.com/tez.io"}),
                              ("host.clipboard.write", {"text": "https://tez.io"}),
                              ("host.clipboard.pasteText", {"text": "tez.io"})], port.calls
        view = port.search(session, "zzz")
        assert "No domains found" in text_of(view), view
        _, view = port.open("domainr", preferences=prefs)
        assert items(view, "List.Dropdown")[0]["value"] == "maybe", view
        no_secret(port, data, view)


def test_domainr_explains_failures_and_recovers(data):
    answers = [(503, "down"), (401, {"msg": KEY}), (404, {}), (200, "not json"), (200, {"results": [{"domain": "a.com"}]}),
               (429, {}), (200, {"results": [{"domain": "a.com"}]}), (200, {"status": "active"})]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with domainr(data, {"host.settings.open": OK}, origin) as port:
            session, _ = port.open("domainr", preferences={"rapidApiKey": KEY})
            view = port.search(session, "a")
            for text in ["having problems", "rejected the API token", "Research API is off", "invalid JSON", "rate limiting"]:
                assert text in text_of(view), (text, view)
                view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["a.com"], view
            session, view = port.open("domainr")
            port.act(session, action(view, "Open Settings"))
            assert port.calls == [("host.settings.open", {"section": "extensions"})]
            no_secret(port, data, view)


# --- VirusTotal -----------------------------------------------------------------------------

STATS = {"malicious": 2, "suspicious": 0, "undetected": 60, "harmless": 0}


def virustotal(data, effects, origin):
    return Port(BINS, LANE, "virustotal", data, effects, origin)


def found(stats, key="x"):
    return 200, {"data": {"id": key, "attributes": {"last_analysis_stats": stats, "last_analysis_date": 1767322800,
                                                    "last_analysis_results": {"Engine": {"category": "malicious", "result": "Bad*Thing"}}}}}


def test_virustotal_check_looks_up_hash_ip_and_address(data):
    digest = "a" * 64
    paths = {f"/api/v3/files/{digest}": found(STATS), "/api/v3/ip_addresses/8.8.8.8": found({"harmless": 70}),
             "/api/v3/urls/Z29vZ2xlLmNvbQ": found({}, "b" * 64)}

    def routes(method, host, path, _query, headers, _body):
        assert (method, host, headers["x-apikey"]) == ("GET", "www.virustotal.com", KEY)
        return paths[path]

    with web(routes) as (origin, _), virustotal(data, {"host.shell.open": OK, "host.clipboard.read": digest,
                                                       "host.selection.read": []}, origin) as port:
        prefs = {"apiKey": KEY}
        for value, text, link in [(digest, "Flagged by 2 of 62 engines (3.2%)", f"file/{digest}"),
                                  ("8.8.8.8", "Not flagged by any of 70 engines", "ip-address/8.8.8.8"),
                                  ("google.com", "No results yet", "url/" + "b" * 64)]:
            session, view = port.open("check", arguments={"input": value}, preferences=prefs)
            assert text in view["root"]["props"]["markdown"], view
            port.act(session, action(view, "View Report"))
            assert port.calls[-1] == ("host.shell.open", {"target": "https://www.virustotal.com/gui/" + link}), port.calls[-1]
        _, view = port.open("check", preferences=prefs)
        assert "Bad\\*Thing" in view["root"]["props"]["markdown"], view
        port.open("check", arguments={"input": "привет"}, preferences=prefs, error="Enter an MD5")
        no_secret(port, data, view)


def test_virustotal_uploads_a_file_only_after_confirmation(data):
    content = "synthetic файл".encode() * 200_000
    path = data / "отчёт \"1\".bin"
    path = path.with_name(path.name.replace('"', ""))
    path.write_bytes(content)
    digest = hashlib.sha256(content).hexdigest()
    done = [False]

    def routes(method, _host, path, _query, _headers, body):
        if (method, path) == ("POST", "/api/v3/files"):
            assert content in body and 'name="file"' in body.decode("utf-8", "replace")
            return 200, {"data": {"type": "analysis", "id": "abc=="}}
        if path == "/api/v3/analyses/abc%3D%3D":
            if not done[0]:
                return 200, {"data": {"attributes": {"status": "queued", "stats": {"malicious": 0}}}}
            return 200, {"data": {"attributes": {"status": "completed", "stats": {"undetected": 61}, "results": {}}}}
        assert path == f"/api/v3/files/{digest}", path
        return 404, {"error": {"code": "NotFoundError"}}

    replies = [NO, YES]
    effects = {"host.selection.read": [str(path)], "host.dialog.confirm": lambda _: replies.pop(0)}
    with web(routes) as (origin, seen), virustotal(data / "store", effects, origin) as port:
        session, view = port.open("check", preferences={"apiKey": KEY})
        assert "no report" in view["root"]["props"]["markdown"] and digest in text_of(view), view
        assert [(c[0], c[5]) for c in seen] == [("GET", b"")] and not called(port, "host.dialog.confirm"), seen
        upload = action(view, "Upload File for Analysis")
        assert port.act(session, upload)["mode"] == "unchanged" and len(seen) == 1
        asked = called(port, "host.dialog.confirm")[0]
        assert "becomes visible to others" in asked["detail"] and path.name in asked["detail"], asked
        view = port.act(session, upload)
        assert "is checking" in view["root"]["props"]["markdown"] and len(seen) == 2, view
        assert "is checking" in port.refresh(session)["root"]["props"]["markdown"]
        done[0] = True
        view = port.refresh(session)
        assert "Not flagged by any of 61 engines" in view["root"]["props"]["markdown"], view
        assert len([c for c in seen if c[0] == "POST"]) == 1, seen


def test_virustotal_refuses_changed_large_and_multiple_files(data):
    small, large = data / "a.txt", data / "b.bin"
    small.write_text("one")
    with large.open("wb") as file:
        file.truncate(33 * 1024 * 1024)
    selection = [[str(small)], [str(large)], [str(small), str(large)], [str(data)]]
    effects = {"host.selection.read": lambda _: selection.pop(0), "host.dialog.confirm": YES}
    prefs = {"apiKey": KEY}
    with web(lambda *_: (404, {})) as (origin, seen), virustotal(data / "store", effects, origin) as port:
        session, view = port.open("check", preferences=prefs)
        small.write_text("two")
        view = port.act(session, action(view, "Upload File for Analysis"))
        assert "changed after it was checked" in view["root"]["props"]["markdown"], view
        _, view = port.open("check", preferences=prefs)
        assert "larger than 32 MB" in view["root"]["props"]["markdown"], view
        assert "Upload File for Analysis" not in [a["title"] for a in view["actions"]]
        port.open("check", preferences=prefs, error="Select only one")
        _, view = port.open("check", preferences=prefs)
        assert "not folders" in view["root"]["props"]["markdown"], view
        assert all(c[0] == "GET" for c in seen), seen


def test_virustotal_submits_an_address_only_after_confirmation(data):
    def routes(method, _host, path, _query, _headers, body):
        if method == "POST":
            assert path == "/api/v3/urls" and parse_qs(body.decode()) == {"url": ["https://new.example/?a=1&b=2"]}, body
            return 200, {"data": {"id": "u-1-2"}}
        return 404, {}

    replies = [NO, YES]
    with web(routes) as (origin, seen):
        with virustotal(data, {"host.dialog.confirm": lambda _: replies.pop(0)}, origin) as port:
            session, view = port.open("check", arguments={"input": "https://new.example/?a=1&b=2"}, preferences={"apiKey": KEY})
            send = action(view, "Submit Address for Analysis")
            port.act(session, send)
            assert all(c[0] == "GET" for c in seen), seen
            assert "visible to others" in called(port, "host.dialog.confirm")[0]["detail"]
            view = port.act(session, send)
            assert "is checking" in view["root"]["props"]["markdown"], view
            assert len([c for c in seen if c[0] == "POST"]) == 1


def test_virustotal_recovers_after_failure(data):
    answers = [(503, "down"), (401, {"error": KEY}), (429, {}), (200, "not json"), (200, {}), found({"harmless": 3})]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with virustotal(data, {"host.settings.open": OK}, origin) as port:
            session, view = port.open("check", arguments={"input": "8.8.8.8"}, preferences={"apiKey": KEY})
            for text in ["having problems", "rejected your credentials", "quota is used up", "invalid JSON", "unexpected answer"]:
                assert text in view["root"]["props"]["markdown"].replace("\\", ""), (text, view)
                view = port.act(session, action(view, "Refresh"))
            assert "any of 3 engines" in view["root"]["props"]["markdown"], view
            session, view = port.open("check", arguments={"input": "8.8.8.8"})
            port.act(session, action(view, "Open Settings"))
            assert port.calls == [("host.settings.open", {"section": "extensions"})]
            no_secret(port, data, view)


if __name__ == "__main__":
    run(globals())
