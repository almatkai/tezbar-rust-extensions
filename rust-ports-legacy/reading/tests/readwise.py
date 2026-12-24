from http_fixture import http_fixture, TOKEN


def verify(wire, work):
    opened = []
    copied = []

    def route(method, path, query, _):
        assert method == "GET"
        if path == "/api/v2/books/":
            if query.get("category") == ["articles"]:
                return 429, {"Retry-After": "12"}, {"token":TOKEN}
            if query["page"] == ["2"]:
                return 200, {}, {"previous":"https://readwise.io/api/v2/books/?page=1", "results":[book(43,"Second book")]}
            return 200, {}, {"next":"https://readwise.io/api/v2/books/?page=2", "results":[book(42,"Fixture book")]}
        if path == "/api/v2/highlights/":
            return 200, {}, {"results":[{"id":1,"book_id":42,"text":"Synthetic highlight","note":"Fixture note",
                                          "tags":[{"name":"fixture"}]}]}
        if path == "/api/v2/all_highlight_tags/":
            return 200, {}, {"next":"https://example.org/api/v2/all_highlight_tags/?page=2","results":[{"name":"& fixture"}]}
        raise AssertionError(path)

    def book(id, title):
        return {"id":id, "title":title, "author":"Fixture Author", "highlights_url":f"https://readwise.io/bookreview/{id}",
                "num_highlights":1, "tags":[{"name":"fixture"}]}

    effects = {
        "host.shell.open": lambda p: opened.append(p["target"]) or {"ok":True},
        "host.clipboard.write": lambda p: copied.append(p["text"]) or {"ok":True},
    }
    prefs = {"token":TOKEN,"pageSize":"10"}
    with http_fixture(route) as (origin, calls):
        with wire.Process("readwise",work,"",effects=effects,TEZBAR_READING_FIXTURE_ORIGIN=origin) as worker:
            for command, path in [("dailyreview","dailyreview"),("library","everything")]:
                assert worker.open(command,command)["mode"] == "no-view"
                assert opened[-1] == "https://readwise.io/" + path
            invalid = worker.open("invalid","books",preferences={"token":TOKEN,"pageSize":"1001"})
            assert "Page Size" in invalid["effects"][0]["title"] and not calls
            missing = worker.open("missing","tags")
            assert "access token" in missing["effects"][0]["title"] and not calls
            view = worker.open("books","books",preferences=prefs)
            assert wire.titles(view) == ["Fixture book"]
            assert calls[-1][2] == {"page_size":["10"],"page":["1"]}
            stale = wire.action(view,"Open in Browser","Fixture book")
            page2 = worker.act("books",wire.action(view,"Next Page"))
            assert wire.titles(page2) == ["Second book"]
            worker.act("books",stale,error="expired")
            view = worker.act("books",wire.action(page2,"Previous Page"))
            assert wire.titles(view) == ["Fixture book"]
            err = worker.act("books",wire.dropdown(view),value="articles")
            assert err["effects"][0]["kind"] == "toast"
            assert "12 seconds" in err["effects"][0]["title"] and TOKEN not in str(err)
            assert wire.titles(err) == ["Fixture book"]
            drop = worker.act("books",wire.action(view,"Browse Source Highlights","Fixture book"))
            assert calls[-1][2]["book_id"] == ["42"]
            worker.act("books",wire.action(drop,"Copy Highlight","Synthetic highlight"))
            assert copied.pop() == "Synthetic highlight"
            worker.act("books",wire.action(drop,"Open in Browser","Synthetic highlight"))
            assert opened[-1] == "https://readwise.io/bookreview/42?highlight=1"
            worker.act("books",wire.action(drop,"Back to Library"))
            highlights = worker.open("highlight","highlights",preferences=prefs)
            assert not calls[-1][2].get("book_id") and "Fixture note" in str(highlights)
            filtered = worker.search("highlight","fixture note")
            assert wire.titles(filtered) == ["Synthetic highlight"]
            tags = worker.open("tags","tags",preferences=prefs)
            assert all(action["title"] != "Next Page" for action in tags["actions"])
            worker.act("tags",wire.action(tags,"Open in Browser","& fixture"))
            assert opened[-1] == "https://readwise.io/tags/%26%20fixture"
            assert all(call[0] == "GET" for call in calls)
    return ["five ordinary commands", "GET-only V2 endpoints", "masked token and page size preflight",
            "safe pagination and stale action rejection", "rate limit without state loss", "source drilldown, copy and open"]
