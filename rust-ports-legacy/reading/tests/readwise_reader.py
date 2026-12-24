from threading import Event
from uuid import uuid4

from http_fixture import http_fixture, TOKEN


def verify(wire, work):
    opened = []
    selection = {"text": "https://example.org/selection"}
    clipboard = {"text": "https://example.org/clipboard"}
    accepted = Event()
    reply = Event()

    def route(method, path, query, body):
        if method == "POST" and path == "/api/v3/save/":
            if body["url"].endswith("/cancel-in-flight"):
                accepted.set()
                assert reply.wait(10), "Timed out waiting for the cancel test"
            if body["url"].endswith("/slow"):
                return 429, {"Retry-After": "9"}, {"error": TOKEN}
            if body["url"].endswith("/redirect"):
                return 307, {"Location": "/unsafe"}, {}
            if body["url"].endswith("/bad-reply"):
                return 200, {}, {}
            return 201, {}, {"id": "doc1"}
        assert path == "/api/v3/list/"
        if query.get("category") == ["email"]:
            return 401, {}, {"error": TOKEN}
        if query.get("pageCursor") == ["next+/"]:
            return 200, {}, {"results":[doc("doc1","Duplicate"),doc("doc3","Alpha")], "nextPageCursor": "next+/"}
        return 200, {}, {"results":[doc("doc1","Zulu"),doc("doc2","Beta")], "nextPageCursor": "next+/"}

    def doc(id, title):
        return dict(id=id, title=title, author="Fixture Author", summary="Synthetic article",
                    url=f"https://read.readwise.io/read/{id}", source_url=f"https://example.org/{id}",
                    category="article", tags={"topic": {"name":"fixture"}})

    effects = {
        "host.shell.open": lambda params: opened.append(params["target"]) or {"ok":True},
        "host.clipboard.read": lambda _: clipboard,
        "host.selection.read": lambda _: selection,
    }
    prefs = {"token": TOKEN, "defaultSortBy":"title"}

    def submit_id(form):
        action, = form["actions"]
        assert action["kind"] == "submit-form", action
        assert form["root"]["props"]["actionIds"] == [action["id"]]
        return action["id"]

    def submit(worker, session, action_id, urls, **kwargs):
        return worker.act(session, action_id, **kwargs, **{f"{action_id}-urls": urls})

    with http_fixture(route) as (origin, calls):
        with wire.Process("readwise-reader", work, "", effects=effects, TEZBAR_READING_FIXTURE_ORIGIN=origin,
                          TEZBAR_READING_FIXTURE_TAB="https://example.org/tab") as worker:
            for command, path in [("open-inbox","new"),("open-later","later"),("open-archive","archive"),
                                  ("open-home","home"),("open-shortlist","shortlist"),("search","search")]:
                assert worker.open(command,command)["mode"] == "no-view"
                assert opened[-1] == f"https://read.readwise.io/{path}"
            worker.open("desktop","open-home",preferences={"openInDesktopApp":True})
            assert opened[-1] == "wiseread://home"
            worker.open("missing","save-link",arguments={"url":"https://example.org/no-token"})
            assert not calls
            worker.open("single","save-link",preferences=prefs,arguments={"url":"https://example.org/input",
                        "author":"Example Author","tags":"fixture, fixture, other"})
            assert calls[-1][3] == dict(url="https://example.org/input", saved_using="tezbar",
                                         author="Example Author", tags=["fixture","other"])
            for command, suffix in [("save-link","tab"),("save-selection","selection"),("save-clipboard","clipboard")]:
                assert worker.open(suffix,command,preferences=prefs)["effects"][0]["style"] == "success"
                assert calls[-1][3]["url"] == "https://example.org/" + suffix
            selection["text"] = "https://reader:secret@example.org/private"
            count = len(calls)
            assert worker.open("invalid","save-selection",preferences=prefs)["effects"][0]["style"] == "failure"
            assert len(calls) == count
            form = worker.open("batch","save-links",preferences=prefs)
            invalid_submit = submit_id(form)
            form = submit(worker, "batch", invalid_submit, "https://example.org/valid\nfile:///private")
            submit(worker, "batch", invalid_submit, "https://example.org/replay", error="expired")
            assert len(calls) == count
            action_id = submit_id(form)
            result = submit(worker, "batch", action_id, "https://example.org/one\nhttps://example.org/one\nhttps://example.org/slow\nhttps://example.org/never")
            assert result["effects"][0]["kind"] == "toast"
            assert "1/3 confirmed" in result["effects"][0]["title"]
            assert "9 seconds" in result["effects"][0]["title"]
            assert TOKEN not in str(result)
            assert submit_id(result) != action_id
            assert wire.fields(result)[f"{submit_id(result)}-urls"]["value"] == "https://example.org/slow\nhttps://example.org/never"
            assert [call[3]["url"] for call in calls[count:]] == ["https://example.org/one","https://example.org/slow"]
            submit(worker, "batch", action_id, "https://example.org/replay", error="expired")
            assert len(calls) == count + 2

            cancel_form = worker.open("cancel-batch","save-links",preferences=prefs)
            other_form = worker.open("other-batch","save-links",preferences=prefs)
            cancel_id = submit_id(cancel_form)
            other_id = submit_id(other_form)
            urls = "\n".join(f"https://example.org/{part}" for part in
                             ("cancel-confirmed", "cancel-in-flight", "cancel-never"))
            submit(worker, "other-batch", cancel_id, urls, error="expired")
            submit(worker, "cancel-batch", other_id, urls, error="expired")
            before = len(calls)
            request_id = f"h:{uuid4()}"
            try:
                worker.send(dict(type="request", id=request_id, method="session.call", params=dict(
                    sessionId="cancel-batch", operation="extension:invoke-action",
                    payload=dict(actionId=cancel_id, formValues={f"{cancel_id}-urls": urls}),
                )))
                assert accepted.wait(5), "Provider did not accept the second POST"
                worker.send(dict(type="cancel", requestId=request_id))
                cancelled = worker.frame()
                assert cancelled["id"] == request_id and "cancelled" in cancelled["error"]["message"]
                submit(worker, "cancel-batch", cancel_id, urls, error="expired")
                assert [call[3]["url"] for call in calls[before:]] == urls.splitlines()[:2]
            finally:
                reply.set()
            worker.dispose("cancel-batch")
            reopened = worker.open("cancel-batch","save-links",preferences=prefs)
            submit(worker, "cancel-batch", cancel_id, urls, error="expired")
            edited = "https://example.org/new-form"
            saved = submit(worker, "cancel-batch", submit_id(reopened), edited)
            assert saved["effects"][0]["kind"] == "toast" and saved["effects"][0]["style"] == "success"
            assert set(wire.fields(reopened)).isdisjoint(wire.fields(saved))
            # Beta.24 retains local edits only when the next view keeps the same field ID
            # and server value. The changed IDs must make the cleared server values win.
            assert wire.fields(saved)[f"{submit_id(saved)}-urls"]["value"] == ""
            worker.act("cancel-batch", submit_id(saved), **{f"{submit_id(reopened)}-urls": edited})
            assert [call[3]["url"] for call in calls[before:]] == urls.splitlines()[:2] + [edited]

            for suffix in ("redirect","bad-reply"):
                before = len(calls)
                failure = worker.open(suffix,"save-link",preferences=prefs,arguments={"url":"https://example.org/" + suffix})
                assert failure["effects"][0]["style"] == "failure"
                assert len(calls) == before + 1
            view = worker.open("docs","list-documents",preferences=prefs)
            assert calls[-1][2] == {"location":["shortlist"]}
            assert wire.titles(view) == ["Beta","Zulu"]
            view = worker.act("docs",wire.action(view,"Load More"))
            assert calls[-1][2]["pageCursor"] == ["next+/"]
            assert wire.titles(view) == ["Alpha","Beta","Zulu"]
            assert all(action["title"] != "Load More" for action in view["actions"])
            view = worker.search("docs","Alpha")
            worker.act("docs",wire.action(view,"Open Article in Source Website","Alpha"))
            assert opened[-1] == "https://example.org/doc3"
            view = worker.act("docs",wire.dropdown(view),value="archive")
            assert calls[-1][2] == {"location":["archive"]}
            view = worker.act("docs",wire.action(view,"Filter by email"))
            assert "rejected" in view["effects"][0]["title"]
            assert TOKEN not in str(view)
    return ["11 ordinary commands", "token and URL validation", "deduplicated batch and stale submit",
            "beta.24 submit-form and toast wire metadata", "cancelled batch cannot replay confirmed or accepted POSTs",
            "submit IDs scoped to their form session and submitted fields reset after success",
            "rate limit and partial failure", "redirect refusal and unconfirmed response", "cursor and result deduplication",
            "location, category, sorting, filtering, and open actions"]
