"""Protocol tests for the language-lookup lane. Run through tools/verify.py.

Every page and answer below is invented; none is a copy of real dictionary content."""
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
YES, NO = {"response": 1}, {"response": 0}


class ServicePort(Port):
    """The app offers optional services when it starts an extension; the plain harness does not."""

    def request(self, method, **params):
        if method == "initialize":
            params["hostFeatures"] = ["audio.local.v1", "navigation.session.v1"]
        return super().request(method, **params)


def named(view, title):
    return next(p for p in items(view) if p["title"] == title)


def empty(view):
    return items(view, "List.EmptyView")[0]


def fields(view):
    return {n["props"]["id"]: n["props"] for n in nodes(view["root"]) if n["props"].get("id")}


def described(view):
    return {p["title"]: p["text"] for p in items(view, "Form.Description")}


def toast(reply):
    return reply["effects"][0]["title"]


def notices(calls, method):
    return [params for name, params in calls if name == method]


# ---- Simple Dictionary -------------------------------------------------------------------

def entry(word="glim", language="English"):
    return {"word": word, "source": {"url": f"https://en.example.org/wiki/{word} page"}, "entries": [
        {"language": {"code": "en", "name": language}, "partOfSpeech": "noun",
         "pronunciations": [{"type": "ipa", "text": "/glim/", "tags": ["North"]}],
         "forms": [{"word": "glims", "tags": ["plural"]}],
         "senses": [{"definition": "A small lamp.", "examples": ["She lit the glim."], "quotes": [],
                     "synonyms": ["lamp"], "antonyms": [], "subsenses": [{"definition": "Its light."}]},
                    {"definition": "A hint of *something*."}]},
        {"language": {"code": "en", "name": language}, "partOfSpeech": "verb", "senses": [{"definition": "To shine."}]}]}


def test_dictionary_search_shows_filters_copies_and_stars(data):
    effects = {"host.shell.open": True, "host.clipboard.write": {"ok": True}, "host.dialog.confirm": YES}
    with web(lambda *_: (200, entry())) as (origin, seen):
        with Port(BINS, LANE, "simple-dictionary", data, effects, origin) as port:
            session, view = port.open("search", arguments={"word": " glim ", "language": "en"})
            assert seen[0][1:3] == ("freedictionaryapi.com", "/api/v1/entries/en/glim"), seen
            assert titles(view) == ["A small lamp.", "A hint of *something*.", "To shine."], view
            assert titles(view, "List.Section") == ["Noun (2)", "Verb (1)"], view
            detail = items(view, "List.Item.Detail")[0]["markdown"]
            for part in ("She lit the glim", "**Synonyms:** lamp", "Its light", "/glim/ IPA: North", "glims (plural)"):
                assert part in detail, detail
            view = port.search(session, "HINT")
            assert titles(view) == ["A hint of *something*."], view
            row = items(view)[0]
            port.act(session, action(view, "Copy to Clipboard", row))
            port.act(session, action(view, "Open in Browser", row))
            view = port.act(session, action(view, "Add to Favorites", row))
            assert items(view)[0]["accessories"] == [{"text": "Favorite"}] and toast(view) == "Added to favorites", view
            assert notices(port.calls, "host.clipboard.write") == [{"text": "A hint of *something*."}], port.calls
            assert notices(port.calls, "host.shell.open") == [{"target": "https://en.example.org/wiki/glim%20page"}]
            view = port.act(session, action(view, "Remove from Favorites"))
            assert "accessories" not in items(view)[0], view


def test_dictionary_history_opens_words_and_can_be_cleared(data):
    answer = {"host.dialog.confirm": NO}
    with web(lambda m, h, path, *_: (200, entry(unquote(path.split("/")[-1])))) as (origin, seen):
        with Port(BINS, LANE, "simple-dictionary", data, answer, origin) as port:
            session, view = port.open("history")
            assert empty(view)["title"] == "No history yet", view
            for word in ("дом", "glim", "дом"):
                port.open("search", arguments={"word": word}, preferences={"default_language": "ru"})
            session, view = port.open("history")
            assert titles(view) == ["дом", "glim"] and items(view)[0]["accessories"][0]["date"], view
            entry_view = port.act(session, action(view, "Search Word", named(view, "glim")))
            assert titles(entry_view)[0] == "A small lamp.", entry_view
            view = port.act(session, entry_view["root"]["props"]["backActionId"])
            assert titles(view) == ["glim", "дом"], view
            kept = port.act(session, action(view, "Remove from History", named(view, "glim")))
            assert kept["mode"] == "unchanged", kept
            answer["host.dialog.confirm"] = YES
            view = port.act(session, action(view, "Remove from History", named(view, "glim")))
            assert titles(view) == ["дом"], view
            view = port.act(session, action(view, "Clear History"))
            assert empty(view)["title"] == "No history yet", view
            assert len(notices(port.calls, "host.dialog.confirm")) == 3, port.calls


def test_dictionary_favorites_list_filters_by_language(data):
    names = {"en": "English", "fr": "French"}
    with web(lambda m, h, path, *_: (200, entry(path[-4:], names[path.split("/")[-2]]))) as (origin, _):
        with Port(BINS, LANE, "simple-dictionary", data, {"host.dialog.confirm": YES, "host.shell.open": True}, origin) as port:
            for word, code in (("glim", "en"), ("lueu", "fr")):
                session, view = port.open("search", arguments={"word": word, "language": code})
                port.act(session, action(view, "Add to Favorites"))
            session, view = port.open("list")
            assert titles(view, "List.Section") == ["English (1)", "French (1)"], view
            assert "She lit the glim" in items(view, "List.Item.Detail")[0]["markdown"], view
            port.act(session, action(view, "Open in Browser", named(view, "lueu")))
            assert port.calls[-1] == ("host.shell.open", {"target": "https://en.example.org/wiki/lueu%20page"}), port.calls
            selector = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
            view = port.act(session, selector, value="french")
            assert titles(view) == ["lueu"], view
            _, reopened = port.open("list")
            assert titles(reopened) == ["lueu"], "the language filter must be remembered"
            selector = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
            view = port.act(session, selector, value="All")
            view = port.act(session, action(view, "Remove from Favorites", named(view, "glim")))
            assert titles(view) == ["lueu"], view
            view = port.act(session, action(view, "Remove All Favorites"))
            assert empty(view)["title"] == "No favorites yet", view


def test_dictionary_explains_missing_language_and_unknown_words(data):
    with web(lambda *_: (200, {"word": "x", "entries": []})) as (origin, seen):
        with Port(BINS, LANE, "simple-dictionary", data, {"host.settings.open": {"ok": True}}, origin) as port:
            session, view = port.open("search", arguments={"word": "glim"})
            assert "Choose a language" in view["root"]["props"]["markdown"] and not seen, view
            port.act(session, action(view, "Open Settings"))
            _, view = port.open("search", arguments={"word": "", "language": "en"})
            assert "Enter a word" in view["root"]["props"]["markdown"], view
            _, view = port.open("search", arguments={"word": "😀" * 3000, "language": "en"})
            assert empty(view)["title"] == "No definitions found" and len(seen) == 1, view
            _, view = port.open("history")
            assert not items(view), "words without a definition stay out of the history"


def test_dictionary_recovers_after_failures(data):
    answers = [(503, "down"), (200, "not json"), (200, {"odd": 1}), (429, ""), (200, entry())]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "simple-dictionary", data, {}, origin) as port:
            session, view = port.open("search", arguments={"word": "glim", "language": "en"})
            for expected in ("503", "invalid JSON", "unknown format", "rate limiting"):
                assert expected in empty(view)["description"], (expected, view)
                view = port.act(session, action(view, "Refresh"))
            assert titles(view)[0] == "A small lamp.", view


# ---- dict.cc -----------------------------------------------------------------------------

def dict_page(rows, left="EN", right="DE"):
    body = "".join(
        f"<tr id='tr{n}'><td class=\"td7cml\"><img></td><td class=\"td7nl\" dir=\"ltr\">{a}</td>"
        f"<td class=\"td7nl\" dir=\"ltr\"><div style=\"float:right\">12</div>{b} </td></tr>"
        for n, (a, b) in enumerate(rows, 1))
    ids = ",".join(["0", *(str(1000 + n) for n in range(1, len(rows) + 1))])
    return (f"<script>var lpp1=\"{right}\";var lpp2=\"{left}\";</script><table>{body}</table>"
            f"<script>var idArr = new Array({ids});</script>")


ROWS = [("<dfn title=\"Law\">law</dfn> <a href=\"/?s=glim\">glim</a> <var>{noun}</var> <kbd>[old]</kbd>", "<b>Glimm</b> &lt;Gl.&gt;"),
        ("small light", "<b>Glimm</b>licht")]


def test_dict_cc_translates_copies_and_plays(data):
    def site(method, host, path, query, *_):
        if host == "audio.dict.cc":
            return 200, b"\xff\xfb\x50\xc4" + bytes(400)
        return 200, dict_page(ROWS)

    played = []

    def play(params):
        played.append(Path(params["path"]).read_bytes()[:2])
        return {"status": "accepted"}

    effects = {"host.clipboard.write": {"ok": True}, "host.shell.open": True, "host.audio.play": play}
    with web(site) as (origin, seen):
        with ServicePort(BINS, LANE, "dict-cc", data, effects, origin) as port:
            session, view = port.open("translate")
            assert empty(view)["title"] == "Type a word to translate" and not seen, view
            view = port.search(session, "Glimm")
            assert seen[0][1:4] == ("deen.dict.cc", "/", "s=Glimm"), seen
            assert titles(view) == ["glim", "small light"], view
            first = items(view)[0]
            assert first["subtitle"] == "Glimm" and first["accessories"] == [{"text": "old"}, {"text": "noun"}], first
            assert titles(view, "List.Section") == ["German to English: 2 results"], view
            port.act(session, action(view, "Copy Text", first))
            port.act(session, action(view, "Open in Browser", first))
            port.act(session, action(view, "Play Audio", items(view)[1]))
            assert port.calls[:2] == [("host.clipboard.write", {"text": "glim"}),
                                      ("host.shell.open", {"target": "https://deen.dict.cc/?s=Glimm"})], port.calls
            assert played == [b"\xff\xfb"] and not list(data.glob("*.mp3")), played
            assert seen[-1][3] == "type=mp3&id=1002&lang=en_rec_ip&lp=DEEN", seen[-1]
            view = port.search(session, "en de glim")
            assert seen[-1][1:4] == ("ende.dict.cc", "/", "s=glim"), seen[-1]
            assert port.search(session, "small light")["root"], "a phrase is searched as it is"
            assert parse_qs(seen[-1][3]) == {"s": ["small light"]}, seen[-1]


def test_dict_cc_turns_around_for_words_of_the_target_language(data):
    with web(lambda *_: (200, dict_page(ROWS))) as (origin, _):
        older = Port(BINS, LANE, "dict-cc", data, {}, origin)
        older.features = []
        with older as port:
            session, view = port.open("translate")
            view = port.search(session, "small light")
            assert titles(view) == ["Glimm", "Glimmlicht"], view
            assert titles(view, "List.Section") == ["English to German: 2 results"], view
            port.act(session, action(view, "Play Audio"), error="cannot play audio")


def test_dict_cc_reads_clipboard_and_selection(data):
    effects = {"host.clipboard.read": "Glimm\r\n", "host.selection.read": "Glimmlicht"}
    with web(lambda *_: (200, dict_page(ROWS))) as (origin, seen):
        with Port(BINS, LANE, "dict-cc", data, effects, origin) as port:
            _, view = port.open("translate-from-clipboard")
            assert view["root"]["props"]["searchText"] == "Glimm" and titles(view)[0] == "glim", view
            _, view = port.open("translate-from-selection")
            assert view["root"]["props"]["searchText"] == "Glimmlicht" and seen[-1][3] == "s=Glimmlicht", view
            effects["host.selection.read"] = RuntimeError("No text is selected")
            effects["host.clipboard.read"] = ""
            _, view = port.open("translate-from-selection")
            assert "No text is selected" in empty(view)["description"], view
            _, view = port.open("translate-from-clipboard")
            assert "clipboard holds no text" in empty(view)["description"] and len(seen) == 2, view


def test_dict_cc_recovers_after_failures(data):
    answers = [(500, ""), (403, ""), (404, ""), (200, "<html>Are you human?</html>"), (200, dict_page([])), (200, dict_page(ROWS))]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "dict-cc", data, {"host.shell.open": True}, origin) as port:
            session, view = port.open("translate")
            view = port.search(session, "Glimm")
            for expected in ("500", "refused", "no dictionary", "cannot read"):
                assert expected in empty(view)["description"], (expected, view)
                port.act(session, action(view, "Open in Browser"))
                view = port.act(session, action(view, "Refresh"))
            assert empty(view)["title"] == "No translations found", view
            view = port.search(session, "Glimm")
            assert titles(view)[0] == "glim", view
            _, view = port.open("translate", preferences={"targetLanguage": "de"})
            same, _ = port.open("translate", preferences={"targetLanguage": "de"})
            assert "two different languages" in empty(port.search(same, "Haus"))["description"]


# ---- WordReference -----------------------------------------------------------------------

def test_wordreference_suggests_and_opens_translations_in_the_browser(data):
    body = "glimmer\ten\t9\t0\nglim\ten\t2\t0\nglimeur\tfr\t1\t0\n"
    effects = {"host.shell.open": True, "host.clipboard.write": {"ok": True}, "host.dialog.confirm": YES}
    with web(lambda *_: (200, body)) as (origin, seen):
        with Port(BINS, LANE, "wordreference", data, effects, origin) as port:
            session, view = port.open("searchTranslations")
            assert empty(view)["title"] == "Type a word" and not seen, view
            view = port.search(session, "glim")
            assert seen[0][1:4] == ("www.wordreference.com", "/autocomplete", "dict=enfr&query=glim"), seen
            assert "cookie" not in {name.lower() for name in seen[0][4]}, "the browser check must not be answered"
            assert titles(view) == ["glim", "glimmer", "glimeur"], view
            row = items(view)[2]
            assert row["actionIds"][0] == action(view, "Open Translation in Browser", row), row
            port.act(session, action(view, "Open Translation in Browser", row))
            port.act(session, action(view, "Open Translation in Browser", items(view)[0]))
            assert port.calls == [("host.shell.open", {"target": "https://www.wordreference.com/fren/glimeur"}),
                                  ("host.shell.open", {"target": "https://www.wordreference.com/enfr/glim"})], port.calls
            assert len(seen) == 1, "translation pages are never requested"
            view = port.search(session, "")
            assert [(p["title"], p["subtitle"]) for p in items(view)] == [("glim", "en -> fr"), ("glimeur", "fr -> en")], view
            view = port.act(session, action(view, "Delete", items(view)[0]))
            assert titles(view) == ["glimeur"], view
            view = port.act(session, action(view, "Clear Recent Searches"))
            assert not items(view), view


def test_wordreference_uses_arguments_selection_and_the_saved_dictionary(data):
    effects = {"host.selection.read": "étoile\nfilante"}
    with web(lambda *_: (200, "")) as (origin, seen):
        with Port(BINS, LANE, "wordreference", data, effects, origin) as port:
            _, view = port.open("searchTranslations", arguments={"word": "maison", "language": "fren"})
            assert seen[-1][3] == "dict=fren&query=maison" and view["root"]["props"]["searchText"] == "maison", seen
            assert empty(view)["title"] == "No suggestions" and action(view, "Open Translation in Browser"), view
            session, view = port.open("searchTranslations", arguments={"word": "dom", "language": "xxyy"})
            assert "Unknown dictionary" in toast(view) and seen[-1][3] == "dict=fren&query=dom", view
            _, view = port.open("searchTranslations", preferences={"useSelectedText": True})
            assert parse_qs(seen[-1][3])["query"] == ["étoile filante"], seen[-1]
            selector = port.act(session, "stale")["root"]["props"]["searchBarAccessory"]
            assert selector["props"]["value"] == "fren" and len([n for n in nodes(selector) if n["type"] == "List.Dropdown.Item"]) == 43
            port.act(session, selector["props"]["actionId"], value="enru")
            assert seen[-1][3] == "dict=enru&query=dom", seen[-1]
            _, view = port.open("searchTranslations")
            assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "enru", view


def test_wordreference_respects_refusals_and_recovers(data):
    answers = [(418, "<script>check</script>"), (500, ""), (200, "<html>blocked</html>"), (200, "glim\ten\t1\t0")]
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with Port(BINS, LANE, "wordreference", data, {"host.shell.open": True, "host.settings.open": {"ok": True}}, origin) as port:
            session, view = port.open("searchTranslations", arguments={"word": "glim"})
            port.act(session, action(view, "Open Translation in Browser"))
            port.act(session, action(view, "Open Settings"))
            assert port.calls[0] == ("host.shell.open", {"target": "https://www.wordreference.com/enfr/glim"}), port.calls
            for expected in ("refused", "500", "web page"):
                assert expected in empty(view)["description"], (expected, view)
                view = port.act(session, action(view, "Refresh"))
            assert titles(view) == ["glim"] and len(seen) == 4, view


# ---- Naver -------------------------------------------------------------------------------

BROWSE = {"host.shell.open": True, "host.window.visibility": True, "host.clipboard.write": {"ok": True}}


def test_naver_search_suggests_opens_and_remembers(data):
    effects = {**BROWSE, "host.dialog.confirm": YES}
    with web(lambda *_: (200, {"items": [[["빛나", "0"], ["빛나는", "0"]]]})) as (origin, seen):
        with Port(BINS, LANE, "naver-search", data, effects, origin) as port:
            session, view = port.open("naver-search")
            assert not items(view) and not seen, view
            view = port.search(session, " 빛나 ")
            assert seen[0][1] == "ac.search.naver.com" and parse_qs(seen[0][3])["q"] == ["빛나"], seen
            assert titles(view) == ["빛나", "빛나는"], view
            port.act(session, action(view, "Open in Browser", items(view)[1]))
            assert [name for name, _ in port.calls] == ["host.shell.open", "host.window.visibility"], port.calls
            assert unquote(port.calls[0][1]["target"]) == "https://search.naver.com/search.naver?query=빛나는", port.calls
            view = port.search(session, "")
            assert titles(view) == ["빛나는"] and titles(view, "List.Section") == ["History (1)"], view
            _, hidden = port.open("naver-search", preferences={"rememberSearchHistory": False})
            assert not items(hidden), hidden
            view = port.act(session, action(view, "Remove from History", items(view)[0]))
            assert not items(view), view


def test_naver_search_selected_opens_once(data):
    effects = {**BROWSE, "host.selection.read": "빛 & 1", "host.clipboard.read": "copied"}
    with Port(BINS, LANE, "naver-search", data, effects) as port:
        _, reply = port.open("naver-search-selected")
        assert reply["mode"] == "no-view", reply
        effects["host.selection.read"] = RuntimeError("nothing")
        port.open("naver-search-selected")
        targets = [p["target"] for p in notices(port.calls, "host.shell.open")]
        assert targets == ["https://search.naver.com/search.naver?query=%EB%B9%9B%20%26%201",
                           "https://search.naver.com/search.naver?query=copied"], targets
        port.open("naver-search-selected", preferences={"useClipboardFallback": False}, error="No text is selected")
        effects["host.clipboard.read"] = ""
        port.open("naver-search-selected", error="clipboard holds no text")
        assert len(notices(port.calls, "host.shell.open")) == 2, port.calls


def test_naver_shopping_opens_the_typed_product(data):
    effects = {**BROWSE, "host.dialog.confirm": YES}
    with web(lambda *_: (500, "")) as (origin, seen):
        with Port(BINS, LANE, "naver-search", data, effects, origin) as port:
            session, view = port.open("naver-shopping-search")
            view = port.search(session, "램프")
            assert titles(view) == ["램프"] and not seen, view
            port.act(session, action(view, "Copy URL"))
            port.act(session, action(view, "Open in Browser"))
            assert unquote(port.calls[1][1]["target"]) == "https://search.shopping.naver.com/search/all?query=램프", port.calls
            view = port.search(session, "")
            view = port.act(session, action(view, "Clear All History"))
            assert not items(view), view


def test_naver_dictionaries_show_words_details_and_related(data):
    answer = {"items": [[[["빛"], ["reading"], ["light"], ["뜻 하나"]]], [[["빛나다"], [""], ["shine"], [""]]]]}
    with web(lambda *_: (200, answer)) as (origin, seen):
        with Port(BINS, LANE, "naver-search", data, dict(BROWSE), origin) as port:
            expected = {"naver-koreng-dict": ("/enko/ac", "light", "en.dict.naver.com"),
                        "naver-korean-dict": ("/koko/ac", "reading", "ko.dict.naver.com"),
                        "naver-sinokor-dict": ("/ccko/ac", "reading: 뜻 하나", "hanja.dict.naver.com")}
            for command, (path, subtitle, host) in expected.items():
                session, _ = port.open(command)
                view = port.search(session, "빛")
                assert seen[-1][1:3] == ("ac-dict.naver.com", path), seen[-1]
                assert items(view)[0]["subtitle"] == subtitle, view
                assert titles(view, "List.Section")[:2] == ["Words (1)", "Related Expressions (1)"], view
                port.act(session, action(view, "Open in Browser", items(view)[1]))
                target = notices(port.calls, "host.shell.open")[-1]["target"]
                assert unquote(target) == f"https://{host}/#/search?range=all&query=빛나다", target
            port.act(session, action(view, "Copy Word and Meaning", items(view)[0]))
            assert port.calls[-1] == ("host.clipboard.write", {"text": "빛 (reading) - 뜻 하나"}), port.calls[-1]
            view = port.act(session, action(view, "Show Details"))
            assert view["root"]["props"]["isShowingDetail"] and "뜻 하나" in items(view, "List.Item.Detail")[0]["markdown"], view
            session, _ = port.open("naver-korean-dict", preferences={"dictionaryPrimaryAction": "copyWord"})
            row = items(port.search(session, "빛"))[0]
            view = port.act(session, "stale")
            assert items(view)[0]["actionIds"][0] == action(view, "Copy Word", items(view)[0]), row


def test_naver_recovers_after_failures(data):
    answers = [(502, ""), (200, "oops"), (200, {"error": "x"}), (200, {"items": [[], []]})]
    with web(lambda *_: answers.pop(0)) as (origin, _):
        with Port(BINS, LANE, "naver-search", data, dict(BROWSE), origin) as port:
            session, _ = port.open("naver-korean-dict")
            view = port.search(session, "빛")
            for expected in ("502", "invalid JSON", "unknown format"):
                assert expected in empty(view)["description"], (expected, view)
                assert action(view, "Search in Browser")
                view = port.act(session, action(view, "Refresh"))
            assert titles(view, "List.Section") == ["Direct Search (1)"], view


# ---- Deepcast ----------------------------------------------------------------------------

COMMANDS = {
    "arabic": "AR", "bulgarian": "BG", "norwegian": "NB", "indonesian": "ID", "korean": "KO", "turkish": "TR",
    "thai": "TH", "chinese": "ZH", "czech": "CS", "danish": "DA", "dutch": "NL", "englishUK": "EN-GB",
    "englishUS": "EN-US", "estonian": "ET", "finnish": "FI", "french": "FR", "german": "DE", "greek": "EL",
    "hungarian": "HU", "italian": "IT", "japanese": "JA", "latvian": "LV", "lithuanian": "LT", "polish": "PL",
    "portuguese": "PT-PT", "portugueseBrazil": "PT-BR", "romanian": "RO", "russian": "RU", "slovak": "SK",
    "slovenian": "SL", "spanish": "ES", "swedish": "SV", "ukrainian": "UK"}
FREE, PRO = {"key": "secret-1:fx"}, {"key": "secret-2"}


def deepl(answer="Привет\n\nмир", source="EN"):
    return lambda *_: (200, {"translations": [{"text": answer, "detected_source_language": source}]})


def test_deepcast_every_language_command_sends_its_code(data):
    text = "One\n\n  two\nthree"
    with web(deepl()) as (origin, seen):
        with Port(BINS, LANE, "deepcast", data, {"host.clipboard.write": {"ok": True}}, origin) as port:
            assert set(COMMANDS) | {"index"} == {c["name"] for c in port.manifest["commands"]}
            for command, code in COMMANDS.items():
                _, reply = port.open(command, preferences=FREE, arguments={"text": text})
                assert reply == {"ok": True, "mode": "no-view", "message": "Translation copied"}, reply
                method, host, path, _, headers, body = seen[-1]
                assert (method, host, path) == ("POST", "api-free.deepl.com", "/v2/translate"), seen[-1]
                assert json.loads(body) == {"text": [text], "target_lang": code}, (command, body)
                assert headers["authorization"] == "DeepL-Auth-Key secret-1:fx", headers
            assert port.calls == [("host.clipboard.write", {"text": "Привет\n\nмир"})] * 33, port.calls


def test_deepcast_picks_source_action_and_host_from_the_settings(data):
    effects = {"host.selection.read": "selected", "host.clipboard.read": "copied", "host.clipboard.write": {"ok": True},
               "host.clipboard.pasteText": {"ok": True}, "host.clipboard.paste": {"ok": True}, "host.window.visibility": True}
    with web(deepl("Hallo")) as (origin, seen):
        with Port(BINS, LANE, "deepcast", data, effects, origin) as port:
            sent = lambda: json.loads(seen[-1][5])  # noqa: E731
            port.open("german", preferences={**PRO, "onTranslateAction": "paste", "defaultFormality": "prefer_less"})
            assert seen[-1][1] == "api.deepl.com" and sent()["text"] == ["selected"] and sent()["formality"] == "prefer_less", seen[-1]
            assert port.calls[-1] == ("host.clipboard.pasteText", {"text": "Hallo"}), port.calls
            port.open("german", preferences={**PRO, "source": "clipboard", "closeRaycastAfterTranslation": True})
            assert sent()["text"] == ["copied"] and port.calls[-1] == ("host.window.visibility", {"visible": False}), port.calls
            effects["host.selection.read"] = RuntimeError("nothing selected")
            port.open("german", preferences=PRO)
            assert sent()["text"] == ["copied"], sent()
            effects["host.clipboard.read"] = " \n"
            count = len(seen)
            port.open("german", preferences=PRO, error="Select or copy the text")
            assert len(seen) == count, "nothing to translate, nothing to send"


def test_deepcast_keeps_links_and_pastes_rich_text(data):
    effects = {"host.clipboard.write": {"ok": True}, "host.clipboard.paste": {"ok": True}}
    html = "Siehe <a href=\"https://example.com/a\">Seite</a><br>Ende &amp; aus"
    with web(deepl(html)) as (origin, seen):
        with Port(BINS, LANE, "deepcast", data, effects, origin) as port:
            port.open("german", preferences={**FREE, "onTranslateAction": "paste"},
                      arguments={"text": "See [page](https://example.com/a)\nend & out"})
            body = json.loads(seen[0][5])
            assert body["tag_handling"] == "html", body
            assert body["text"] == ["See <a href=\"https://example.com/a\">page</a><br>end &amp; out"], body
            assert port.calls == [("host.clipboard.write", {"text": "Siehe Seite\nEnde & aus", "html": html}),
                                  ("host.clipboard.paste", {})], port.calls


def launch(port, context):
    session = "launched"
    reply = port.request("session.open", sessionId=session, commandName="index", argumentValues={}, preferences=dict(FREE),
                         launchContext=context)
    return session, reply


def test_deepcast_view_action_shows_long_translations_in_index(data):
    long = "Ж😀 *line*\n" * 6000
    effects = {"host.window.launchCommand": {"status": "accepted"}, "host.clipboard.write": {"ok": True}}
    with web(deepl(long)) as (origin, _):
        with Port(BINS, LANE, "deepcast", data, effects, origin) as port:
            port.open("russian", preferences={**FREE, "onTranslateAction": "view"}, arguments={"text": "x"})
            params = port.calls[0][1]
            assert params["commandName"] == "index" and len(json.dumps(params)) < 1000, params
            session, view = launch(port, params["launchContext"])
            assert view["title"] == "Translated from English", view["title"]
            assert view["root"]["props"]["markdown"].startswith("Ж😀 \\*line\\*\n\nЖ"), view["root"]["props"]["markdown"][:80]
            port.act(session, action(view, "Copy Translation"))
            assert port.calls[-1] == ("host.clipboard.write", {"text": long}), "the copy is exact"


def test_deepcast_form_translates_switches_and_transliterates(data):
    effects = {"host.selection.read": "Hello", "host.clipboard.write": {"ok": True}, "host.clipboard.pasteText": {"ok": True},
               "host.navigation.popToRoot": {"status": "accepted"}}
    prefs = {**FREE, "onTranslateAction": "view", "showFormalityConfig": True, "returnToRootState": True}
    with web(deepl("Щука")) as (origin, seen):
        with ServicePort(BINS, LANE, "deepcast", data, effects, origin) as port:
            session, view = port.open("index", preferences=prefs)
            form = fields(view)
            assert (form["text"]["value"], form["from"]["value"], form["to"]["value"]) == ("Hello", "", "EN-US"), form
            assert len([n for n in nodes(view["root"]) if n["type"] == "Form.Dropdown.Item"]) == 32 + 33, "31 sources, Detect, 33 targets"
            assert "formality" not in form, form
            view = port.act(session, form["to"]["actionId"], value="RU")
            assert fields(view)["to"]["value"] == "RU" and fields(view)["formality"]["value"] == "default", view
            view = port.act(session, action(view, "Translate"), text="A\nb", to="RU", formality="prefer_more", **{"from": ""})
            assert json.loads(seen[-1][5]) == {"text": ["A\nb"], "target_lang": "RU", "formality": "prefer_more"}, seen[-1]
            assert fields(view)["translation"]["value"] == "Щука", view
            assert described(view) == {"Status": "Translated from English", "Transliteration": "Shchuka"}, view
            assert "host.clipboard.write" not in dict(port.calls), "View only shows"
            port.act(session, action(view, "Copy Transliteration"))
            port.act(session, action(view, "Copy Translation"))
            assert [p["text"] for p in notices(port.calls, "host.clipboard.write")] == ["Shchuka", "Щука"], port.calls
            assert notices(port.calls, "host.navigation.popToRoot")[0]["clearSearch"] is True, port.calls
            port.act(session, action(view, "Paste Translation"))
            formatted = port.act(session, action(view, "View Formatted Translation"))
            assert formatted["root"]["props"]["markdown"] == "Щука", formatted
            view = port.act(session, formatted["root"]["props"]["backActionId"])
            view = port.act(session, action(view, "Switch Languages"), text="A\nb", to="RU")
            form = fields(view)
            assert [form[k]["value"] for k in ("text", "from", "to", "translation")] == ["Щука", "RU", "EN-GB", "A\nb"], form
            _, view = port.open("index", preferences=prefs)
            assert fields(view)["to"]["value"] == "RU", "the last target comes back"
            _, view = port.open("index", preferences={**prefs, "defaultTargetLanguage": "PT-BR"})
            assert fields(view)["to"]["value"] == "PT-BR", "a new default wins"
    stored = (data / "deepcast/storage.json").read_text(encoding="utf-8")
    assert "secret" not in stored and "Hello" not in stored, stored


def test_deepcast_explains_a_missing_key(data):
    effects = {"host.settings.open": {"ok": True}, "host.shell.open": True, "host.window.launchCommand": {"status": "accepted"}}
    with Port(BINS, LANE, "deepcast", data, effects) as port:
        session, view = port.open("index")
        assert "API key" in view["root"]["props"]["markdown"], view
        port.act(session, action(view, "Open Settings"))
        port.act(session, action(view, "Get a Free API Key"))
        _, reply = port.open("french", arguments={"text": "x"})
        assert "API key" in reply["message"], reply
        assert port.calls == [("host.settings.open", {"section": "extensions"}),
                              ("host.shell.open", {"target": "https://www.deepl.com/pro-api"}),
                              ("host.window.launchCommand", {"commandName": "index", "launchContext": {}})], port.calls


def test_deepcast_recovers_after_failures(data):
    good = deepl("Hallo")()
    answers = [(403, "secret-1:fx"), (456, ""), (429, ""), (503, ""), (200, "x"), (200, {"translations": []}), good, (403, "")]
    effects = {"host.selection.read": "", "host.clipboard.write": RuntimeError("busy")}
    with web(lambda *_: answers.pop(0)) as (origin, seen):
        with Port(BINS, LANE, "deepcast", data, effects, origin) as port:
            session, view = port.open("index", preferences=FREE)
            view = port.act(session, action(view, "Translate"), text=" ", to="DE")
            assert "Enter the text" in described(view)["Status"] and not seen, view
            for expected in ("rejected the API key", "used up", "too many requests", "503", "invalid JSON", "unknown format"):
                view = port.act(session, action(view, "Translate"), text="Hi", to="DE")
                assert expected in described(view)["Status"] and fields(view)["text"]["value"] == "Hi", (expected, view)
                assert "secret" not in json.dumps(view), view
            view = port.act(session, action(view, "Translate"), text="Hi", to="DE")
            assert fields(view)["translation"]["value"] == "Hallo", "a busy clipboard must not lose the translation"
            assert view["effects"][0]["style"] == "failure", view
            port.open("german", preferences=FREE, arguments={"text": "x"}, error="rejected the API key")
            port.open("german", preferences=FREE, arguments={"text": "ж" * 70000}, error="too long")
            assert len(seen) == 8, len(seen)


if __name__ == "__main__":
    run(globals())
