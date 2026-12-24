"""Disposable, loopback-only service contracts used by the JSONL test host."""

import json
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from threading import Thread
from urllib.parse import parse_qs, urlsplit

import wire


@contextmanager
def service(dispatch, port=0):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def reply(self, method):
            try:
                payload = json.loads(self.rfile.read(int(self.headers["Content-Length"]))) if method == "POST" else None
                status, result, headers = dispatch(method, urlsplit(self.path), self.headers, payload)
            except BaseException as error:
                self.server.errors.append(error)
                status, result, headers = 500, "Fixture rejected request", {}
            data = (result if isinstance(result, str) else json.dumps(result)).encode()
            self.send_response(status)
            for key, value in headers.items():
                self.send_header(key, value)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            self.reply("GET")

        def do_POST(self):
            self.reply("POST")

    with ThreadingHTTPServer(("127.0.0.1", port), Handler) as server:
        server.errors = []
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server.server_port
            assert not server.errors, server.errors
        finally:
            server.shutdown()
            thread.join(timeout=5)


def zotero(binary, directory, fixture):
    calls = []
    original = "https://example.test/fixture-paper"
    doi = "10.1234/fixture"
    key = "ABCD1234"
    pdf_key = "PDF01234"
    collection = "COLL1234"
    pdf = directory / "fixture paper.pdf"
    pdf.write_bytes(b"%PDF-1.4\n%%EOF\n")
    bibtex = "@article{foster2026,\n  title = {Alpine Fixture}\n}\n"
    item = {"key": key, "meta": {"creatorSummary": "Foster", "parsedDate": "2026-02-04"},
            "data": {"title": "Alpine Fixture", "DOI": doi, "url": original,
                     "citationKey": "betterKey2026", "itemType": "journalArticle"}}

    def dispatch(method, url, headers, _):
        assert method == "GET" and headers["Zotero-API-Version"] == "3"
        path = url.path
        args = parse_qs(url.query)
        calls.append((path, args))
        if path.endswith("/collections"):
            return 200, [{"key": collection, "data": {"name": "Reading"}}], {}
        if path.endswith("/items/top"):
            if args.get("q") == ["nothing"]:
                return 200, [], {}
            assert args["limit"] == ["30"] and args["qmode"] == ["everything"]
            return 200, [item], {}
        if path.endswith(f"/items/{key}/children"):
            return 200, [{"key": pdf_key, "data": {"title": "Fixture PDF", "contentType": "application/pdf",
                                                 "filename": pdf.name}}], {}
        if path.endswith(f"/items/{pdf_key}/file/view/url"):
            return 200, pdf.as_uri(), {}
        if path.endswith(f"/items/{key}"):
            if args["format"] == ["bib"]:
                assert args["style"] == ["apa"]
                return 200, '<div class="csl-entry">Foster, A. (2026). Alpine &amp; Fixture.</div>', {}
            assert args["format"] == ["bibtex"]
            return 200, bibtex, {}
        raise AssertionError(path)

    effects = {key: lambda _: True for key in ("host.shell.open", "host.clipboard.write")}
    with service(dispatch, 0 if fixture else 23119) as port:
        with wire.Process(binary, directory / "runtime", effects=effects, TEZBAR_ZOTERO_FIXTURE_PORT=str(port if fixture else 1)) as worker:
            view = worker.open("z", "commandSearchZotero", preferences={"groupId":"42","csl_style":"apa","quote_pdf_path":True})
            assert wire.titles(view) == ["Alpine Fixture"], view
            old = wire.action(view, "Copy DOI", "Alpine Fixture")
            assert not wire.titles(worker.search("z", "nothing"))
            worker.act("z", old, error="expired")
            view = worker.search("z", "foster")
            dropdown = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
            view = worker.act("z", dropdown, value=collection)
            assert calls[-1] == (f"/api/groups/42/collections/{collection}/items/top",
                                 {"q":["foster"],"qmode":["everything"],"limit":["30"],"start":["0"]})
            for label, effect, payload in [
                ("Open in Zotero","host.shell.open",{"target":"zotero://select/groups/42/items/"+key}),
                ("Open Original Link","host.shell.open",{"target":original}),
                ("Copy DOI","host.clipboard.write",{"text":doi}),
                ("Copy Reference","host.clipboard.write",{"text":"Foster, A. (2026). Alpine & Fixture."}),
                ("Copy BibTeX Entry","host.clipboard.write",{"text":bibtex}),
                ("Copy Citation Key","host.clipboard.write",{"text":"betterKey2026"}),
            ]:
                worker.act("z", wire.action(view, label, "Alpine Fixture"))
                assert worker.calls[-1] == (effect,payload)
            pdfs = worker.act("z", wire.action(view,"PDF Attachments","Alpine Fixture"))
            worker.act("z", wire.action(pdfs,"Open PDF in Zotero","Fixture PDF"))
            assert worker.calls[-1] == ("host.shell.open",{"target":"zotero://open-pdf/groups/42/items/"+pdf_key})
            worker.act("z", wire.action(pdfs,"Copy PDF Path","Fixture PDF"))
            assert worker.calls[-1] == ("host.clipboard.write",{"text":f'"{pdf}"'})
            assert all(path.startswith("/api/groups/42/") for path, _ in calls)
            user = worker.open("user","commandSearchZotero")
            worker.act("user", wire.action(user,"Open in Zotero","Alpine Fixture"))
            assert worker.calls[-1][1]["target"] == "zotero://select/library/items/"+key
    return ["read-only Zotero v3 loopback", "personal and group selectors, search and collection scope",
            "reference, DOI, BibTeX and key clipboard", "PDF URI and local PDF path", "stale action rejection"]


def anki(binary, directory, fixture):
    writes = []
    calls = []
    decks = {"Fixture Deck": 11}
    profile = "Fixture Profile"
    key = "fixture-key"
    fields = {"Front":{"value":"Question","order":0},"Back":{"value":"Answer","order":1}}
    note = {"noteId": 7, "modelName": "Basic", "fields": fields, "tags":["reading"]}
    card = {"cardId": 99, "note": 7, "deckName": "Fixture Deck",
            "question":"<div>Question</div>","answer":"<b>Answer</b><style>ignore</style>"}

    def dispatch(method, url, _, payload):
        assert method == "POST" and url.path == "/" and payload["version"] == 6 and payload["key"] == key
        action, params = payload["action"], payload["params"]
        calls.append((action, params))
        if action == "getActiveProfile":
            result = profile
        elif action == "deckNamesAndIds":
            result = decks
        elif action == "getDeckStats":
            result = {"11":{"total_in_deck":1,"review_count":1,"new_count":0,"learn_count":0}}
        elif action == "findCards":
            result = [] if "absent" in params["query"] else [99]
        elif action == "cardsInfo":
            assert params == {"cards":[99]}
            result = [card]
        elif action == "getCollectionStatsHTML":
            assert params == {"wholeCollection":True}
            result = "<h1>Fixture Collection</h1><div>1 card</div><script>ignore</script>"
        elif action == "modelNames":
            result = ["Basic"]
        elif action == "modelFieldNames":
            assert params == {"modelName":"Basic"}
            result = ["Front","Back"]
        elif action == "deckNames":
            result = list(decks)
        elif action == "notesInfo":
            assert params == {"notes":[7]}
            result = [note]
        elif action == "guiDeckReview":
            assert params == {"name":"Fixture Deck"}
            result = True
        elif action == "guiBrowse":
            assert params == {"query":"cid:99"}
            result = [99]
        elif action in ("addNote", "updateNote", "createDeck", "deleteNotes", "deleteDecks"):
            writes.append((action,params,profile))
            if action == "createDeck":
                decks[params["deck"]] = 13
                result = 13
            elif action == "addNote":
                result = 100
            else:
                result = None
        else:
            raise AssertionError(action)
        return 200, {"result":result,"error":None}, {}

    with service(dispatch) as port:
        prefs = {"port":str(port),"profile":profile,"apiKey":key}
        with wire.Process(binary,directory / "runtime") as worker:
            view = worker.open("decks","decks",preferences=prefs)
            assert wire.titles(view) == ["Fixture Deck"], view
            assert "1 due" in wire.rows(view)[0]["subtitle"]
            worker.act("decks",wire.action(view,"Study in Anki","Fixture Deck"))
            assert calls[-1][0] == "guiDeckReview"
            browser = worker.act("decks",wire.action(view,"Browse Deck","Fixture Deck"))
            assert wire.titles(browser) == ["Question"]
            assert ("findCards",{"query":'deck:"Fixture Deck"'}) in calls
            original = worker.open("browse","browseCards",preferences=prefs)
            assert wire.titles(original) == ["Question"]
            stale = wire.action(original,"Delete Note","Question")
            assert not wire.titles(worker.search("browse","absent"))
            worker.act("browse",stale,error="expired")
            view = worker.search("browse","tag:reading")
            detail = worker.act("browse",wire.action(view,"Show Card","Question"))
            assert "Answer" in detail["root"]["props"]["markdown"] and "ignore" not in detail["root"]["props"]["markdown"]
            worker.act("browse",wire.action(detail,"Open in Anki Browser"))
            assert calls[-1][0] == "guiBrowse"
            stats = worker.open("stats","viewStats",preferences=prefs)
            assert "Fixture Collection" in stats["root"]["props"]["markdown"] and "ignore" not in stats["root"]["props"]["markdown"]

            def add_form(session):
                form = worker.open(session,"addCard",preferences=prefs)
                assert wire.fields(form)["model"]["value"] == "Basic"
                form = worker.act(session,wire.action(form,"Continue"),deck="Fixture Deck",model="Basic")
                return worker.act(session,wire.action(form,"Review Changes"),
                                **{"field-0":"Fixture Question","field-1":"Fixture Answer","tags":"one two"})

            prompt = add_form("add")
            assert writes == [] and profile in prompt["root"]["props"]["markdown"]
            confirm = wire.action(prompt,"Confirm Add Card")
            result = worker.act("add",confirm)
            assert result["effects"][0]["style"] == "success"
            worker.act("add",confirm,error="expired")
            assert writes == [("addNote",{"note":{"deckName":"Fixture Deck","modelName":"Basic",
                              "fields":{"Front":"Fixture Question","Back":"Fixture Answer"},"tags":["one","two"],
                              "options":{"allowDuplicate":False,"duplicateScope":"deck"}}},profile)]

            switched = add_form("switched")
            confirm = wire.action(switched,"Confirm Add Card")
            profile = "Other Fixture Profile"
            denied = worker.act("switched",confirm)
            assert "switched profiles" in denied["root"]["props"]["markdown"]
            profile = prefs["profile"]
            worker.act("switched",confirm,error="expired")
            assert len(writes) == 1

            view = worker.open("edit","browseCards",preferences=prefs)
            form = worker.act("edit",wire.action(view,"Edit Note","Question"))
            assert wire.fields(form)["field-0"]["title"] == "Front" and wire.fields(form)["field-0"]["value"] == "Question"
            values = {"field-0":"Question","field-1":"Updated","tags":"fresh"}
            prompt = worker.act("edit",wire.action(form,"Review Changes"),**values)
            fields["Back"]["value"] = "Changed elsewhere"
            result = worker.act("edit",wire.action(prompt,"Confirm Update Note"))
            assert result["effects"][0]["style"] == "failure" and len(writes) == 1
            view = worker.open("new-edit","browseCards",preferences=prefs)
            form = worker.act("new-edit",wire.action(view,"Edit Note","Question"))
            prompt = worker.act("new-edit",wire.action(form,"Review Changes"),**values)
            result = worker.act("new-edit",wire.action(prompt,"Confirm Update Note"))
            assert result["effects"][0]["style"] == "success"
            assert writes[-1][0:2] == ("updateNote",{"note":{"id":7,"fields":{"Back":"Updated"},"tags":["fresh"]}})
            view = worker.open("delete","browseCards",preferences=prefs)
            prompt = worker.act("delete",wire.action(view,"Delete Note","Question"))
            confirm = wire.action(prompt,"Confirm Delete Note")
            worker.act("delete",wire.action(prompt,"Cancel"))
            worker.act("delete",confirm,error="expired")
            assert len(writes) == 2
            view = worker.open("delete-again","browseCards",preferences=prefs)
            prompt = worker.act("delete-again",wire.action(view,"Delete Note","Question"))
            worker.act("delete-again",wire.action(prompt,"Confirm Delete Note"))
            assert writes[-1][0:2] == ("deleteNotes",{"notes":[7]})
            view = worker.open("manage","decks",preferences=prefs)
            form = worker.act("manage",wire.action(view,"Create Deck"))
            prompt = worker.act("manage",wire.action(form,"Review New Deck"),name="New Fixture Deck")
            worker.act("manage",wire.action(prompt,"Confirm Create Deck"))
            view = worker.open("manage-delete","decks",preferences=prefs)
            prompt = worker.act("manage-delete",wire.action(view,"Delete Deck","New Fixture Deck"))
            worker.act("manage-delete",wire.action(prompt,"Confirm Delete Deck"))
            assert writes[-2][0:2] == ("createDeck",{"deck":"New Fixture Deck"})
            assert writes[-1][0:2] == ("deleteDecks",{"decks":["New Fixture Deck"],"cardsToo":True})
            assert all(write[2] == prefs["profile"] for write in writes)
    return ["four commands, deck statistics, deck-scoped search and native review/browser handoff",
            "custom field form, add and edit, delete notes, create and delete decks",
            "confirmation, cancellation, replay and changed target checks",
            "active-profile switch rejection, synthetic key and configured loopback endpoint"]
