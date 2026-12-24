"""Protocol tests for the dictionaries lane. Run through tools/verify.py."""
import base64
from hashlib import md5
import json
from pathlib import Path
import sys
from urllib.parse import parse_qs, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
LONG = "ж😀" * 3000


class Host:
    """The app's side of host calls: remembers what was copied, pasted and opened."""

    def __init__(self, selected="", yes=True, **more):
        self.copied, self.pasted, self.opened, self.asked, self.settings = [], [], [], [], 0
        self.selected, self.yes = selected, yes
        self.effects = {
            "host.clipboard.write": lambda p: self.copied.append(p.get("text", p)) or True,
            "host.clipboard.writeText": lambda p: self.copied.append(p.get("text", p)) or True,
            "host.clipboard.pasteText": lambda p: self.pasted.append(p["text"]) or True,
            "host.shell.open": lambda p: self.opened.append(next(iter(p.values()))) or True,
            "host.selection.read": lambda p: self.selected,
            "host.dialog.confirm": lambda p: self.asked.append(p) or {"response": 1 if self.yes else 0},
            "host.settings.open": lambda p: setattr(self, "settings", self.settings + 1) or True,
            **more,
        }


def port(slug, data, host, origin=None):
    return Port(BINS, LANE, slug, data, host.effects, origin)


def form(body):
    return {key: values[0] for key, values in parse_qs(body.decode(), keep_blank_values=True).items()}


def query(text):
    return {key: values[0] for key, values in parse_qs(text, keep_blank_values=True).items()}


def item(view, title):
    return next(i for i in items(view) if i["title"] == title)


def empty(view):
    return items(view, "List.EmptyView")[0]


def toast(reply):
    return " ".join(e["title"] for e in reply.get("effects") or [])


def field(view, name):
    return next(n["props"] for n in nodes(view["root"]) if n["props"].get("id") == name)


def everything(folder):
    """All bytes the extension stored."""
    return b"".join(p.read_bytes() for p in Path(folder).rglob("*") if p.is_file())


# Jisho ------------------------------------------------------------------------------------------

def jisho(state):
    def routes(method, host, path, raw, headers, body):
        assert (host, path) == ("jisho.org", "/api/v1/search/words")
        if state.get("down"):
            return 503, "busy"
        word = query(raw)["keyword"]
        if word == "nothing":
            return 200, {"data": []}
        return 200, {"data": [{"slug": "猫", "japanese": [{"word": "猫", "reading": "ねこ"}],
                               "senses": [{"english_definitions": ["cat"]}]},
                              {"slug": "はい", "japanese": [{"reading": "はい"}], "senses": []}]}
    return routes


def test_jisho_search_and_history(tmp):
    state, host = {}, Host()
    with web(jisho(state)) as (origin, seen), port("jisho", tmp, host, origin) as p:
        s, view = p.open("search")
        assert empty(view)["title"] == "Search Jisho" and not seen
        view = p.search(s, "кот 😀")
        assert titles(view) == ["猫", "はい"] and items(view)[0]["subtitle"] == "ねこ"
        assert items(view)[1]["accessories"] == [{"text": "No definition"}]
        assert query(seen[0][3])["keyword"] == "кот 😀"
        p.act(s, action(view, "Open in Browser", items(view)[0]))
        p.act(s, action(view, "Copy Reading", items(view)[0]))
        p.act(s, action(view, "Copy", items(view)[1]))
        assert host.opened == ["https://jisho.org/word/%E7%8C%AB"] and host.copied == ["ねこ", "はい"]
        assert empty(p.search(s, "nothing"))["title"] == "No words found"
        # Clearing the field remembers the last search.
        p.search(s, "")
        s, view = p.open("history")
        assert titles(view) == ["nothing", "はい", "猫"], titles(view)
        assert titles(p.search(s, "cat")) == ["猫"]
        view = p.search(s, "")
        view = p.act(s, action(view, "Remove from History", item(view, "はい")))
        assert titles(view) == ["nothing", "猫"] and "Removed" in toast(view)
        view = p.act(s, action(view, "Search Again", item(view, "nothing")))
        assert empty(view)["title"] == "No words found"
        view = p.search(s, "cat")
        assert titles(view) == ["猫", "はい"]
        view = p.act(s, view["root"]["props"]["backActionId"])
        assert titles(view) == ["nothing", "猫"]


def test_jisho_failure_and_recovery(tmp):
    state = {"down": True}
    with web(jisho(state)) as (origin, seen), port("jisho", tmp, Host(), origin) as p:
        s, _ = p.open("search", preferences={"save-to-history-on-clear": False})
        view = p.search(s, "cat")
        assert "problems" in empty(view)["description"]
        state.clear()
        assert titles(p.act(s, action(view, "Try Again"))) == ["猫", "はい"]
        assert len(p.search(s, LONG)["root"]["props"]["searchText"].encode()) <= 300
        p.search(s, "")
        assert empty(p.open("history")[1])["title"] == "No history yet"


# Linguee ----------------------------------------------------------------------------------------

def test_linguee_every_language(tmp):
    down = [True]

    def routes(method, host, path, raw, headers, body):
        assert host == "www.linguee.com" and query(raw)["source"] == "auto"
        if down[0]:
            return 429, "slow down"
        if query(raw)["qe"] == "none":
            return 200, "<div class='autocompletion'></div>"
        pair = path.split("/")[1]
        page = (f"<div class='autocompletion'><div class='autocompletion_item'><div class='main_row'>"
                f"<div class='main_item' href='/{pair}/translation/house.html'>house</div><div class='main_wordtype'>n</div></div>"
                f"<div class='translation_item'>Gebäude <div class='wordtype'>nt</div></div></div></div>")
        if pair == "english-chinese":
            return 200, page.encode(), {"Content-Type": "text/html; charset=utf-8"}
        return 200, page.encode("iso-8859-15"), {"Content-Type": "text/html; charset=iso-8859-15"}

    host = Host()
    with web(routes) as (origin, seen), port("linguee", tmp, host, origin) as p:
        s, _ = p.open("english-german")
        view = p.search(s, "house")
        assert "rate limiting" in empty(view)["description"]
        down[0] = False
        assert titles(p.act(s, action(view, "Try Again"))) == ["house (n)"]
        for command in ["english-chinese", "english-german", "english-italian", "english-spanish", "english-french"]:
            s, view = p.open(command)
            assert empty(view)["title"] == "Search Linguee"
            view = p.search(s, "дом 😀")
            assert items(view)[0]["subtitle"] == "Gebäude (nt)" and seen[-1][2] == f"/{command}/search"
            p.act(s, action(view, "Open in Browser"))
            assert host.opened[-1] == f"https://www.linguee.com/{command}/translation/house.html"
        p.act(s, action(view, "Copy Translations"))
        assert host.copied == ["Gebäude"]
        view = p.search(s, "none")
        p.act(s, action(view, "Search on linguee.com"))
        assert host.opened[-1].endswith("query=none")
        assert titles(p.search(s, LONG))


# Oxford Collocation Dictionary ------------------------------------------------------------------

COLLOCATIONS = ("<div class=item><p class=word><b>tree </b><i>noun </i></p><p><tt> a tall plant </tt></p>"
                "<p><u> ADJ. </u><b>big, tall | old</b></p><p><u>PREP.</u><b>in a ~</b></p></div>")


def test_oxford_groups_and_words(tmp):
    down = [True]

    def routes(method, host, path, raw, headers, body):
        assert host == "m.freecollocation.com"
        if down[0]:
            return 500, ""
        return 200, COLLOCATIONS if unquote(path) == "/browse/tree" else "<p>no such word</p>"

    host = Host(selected=" Tree\n")
    with web(routes) as (origin, seen), port("oxford-collocation-dictionary", tmp, host, origin) as p:
        s, _ = p.open("search")
        view = p.search(s, "tree")
        assert "HTTP 500" in empty(view)["description"]
        down[0] = False
        view = p.act(s, action(view, "Try Again"))
        assert titles(view) == ["Adjective", "Preposition"] and titles(view, "List.Section") == ["Noun"]
        assert [n["props"]["text"] for n in nodes(view["root"]) if n["type"].endswith("TagList.Item")] == ["big", "tall", "old", "in a ~"]
        p.act(s, action(view, "Open in Browser"))
        assert host.opened == ["https://m.freecollocation.com/browse/tree"]
        words = p.act(s, action(view, "View Collocations as List", items(view)[0]))
        assert titles(words) == ["Big", "Tall", "Old"]
        words = p.search(s, "tree al")
        assert titles(words) == ["Tall"]
        p.act(s, action(words, "Copy to Clipboard"))
        p.act(s, action(words, "Paste"))
        assert (host.copied, host.pasted) == (["tall"], ["tall"])
        view = p.act(s, words["root"]["props"]["backActionId"])
        assert titles(view) == ["Adjective", "Preposition"]
        for text in ["дом 😀", LONG]:
            assert empty(p.search(s, text))["title"] == "No collocations found"
        # The command without a view opens the same list for the selected word.
        _, view = p.open("search-selected-word")
        assert titles(view) == ["Adjective", "Preposition"] and view["root"]["props"]["searchText"] == "tree"
        host.selected = ""
        p.open("search-selected-word", error="No text is selected")


# French Verb Conjugation ------------------------------------------------------------------------

def six(*forms):
    return [{"i": form} for form in forms]


VERBS = {"parler": {"t": "aim:er", "aux": "avoir"}, "évader": {"t": "aim:er", "aux": "être"},
         "avoir": {"t": ":avoir", "aux": "avoir"}, "être": {"t": ":être", "aux": "avoir"}}
ENDINGS = {"aim:er": {"infinitive": {"infinitive-present": {"i": "er"}},
                      "indicative": {"present": six("e", "es", "e", "ons", "ez", "ent"), "future": six("erai", "eras", "era", "erons", "erez", "eront")},
                      "participle": {"present-participle": {"i": "ant"}, "past-participle": six("é", "és", "ée", "ées")}},
           ":avoir": {"indicative": {"present": six("ai", "as", "a", "avons", "avez", "ont")}},
           ":être": {"indicative": {"present": six("suis", "es", "est", "sommes", "êtes", "sont")}}}


def test_french_verbs(tmp):
    down = [True]

    def routes(method, host, path, raw, headers, body):
        if down[0]:
            return 502, ""
        return 200, VERBS if path.endswith("/verbs-fr.json") else ENDINGS

    host = Host()
    with web(routes) as (origin, seen):
        with port("french-verb-conjugation", tmp, host, origin) as p:
            s, view = p.open("index", arguments={"verb": "Parler"})
            assert "HTTP 502" in empty(view)["description"]
            down[0] = False
            view = p.act(s, action(view, "Try Again"))
            assert titles(view)[:7] == ["je parle", "tu parles", "il parle", "nous parlons", "vous parlez", "ils parlent", "j'ai parlé"]
            p.act(s, action(view, "Copy with Pronoun", item(view, "j'ai parlé")))
            p.act(s, action(view, "Copy Form", item(view, "j'ai parlé")))
            assert host.copied == ["j'ai parlé", "ai parlé"]
            p.act(s, action(view, 'Open "parler" in Wiktionnaire'))
            assert host.opened == ["https://fr.wiktionary.org/wiki/parler"]
            _, view = p.open("index", arguments={"verb": "S’evader"})
            assert "je me suis évadé" in titles(view)
            s, view = p.open("index", arguments={"verb": "parlerr"})
            assert titles(view) == ["parler"]
            assert "je parle" in titles(p.act(s, action(view, "Conjugate")))
            for verb in ["", "дом 😀", LONG]:
                assert empty(p.open("index", arguments={"verb": verb})[1])["title"] == "Verb not found"
        down[0], asked = True, len(seen)
        with port("french-verb-conjugation", tmp, host, origin) as p:
            assert titles(p.open("index", arguments={"verb": "parler"})[1])
        assert len(seen) == asked, "the lists are downloaded once"


# DeepL API Usage --------------------------------------------------------------------------------

def test_deepl_records(tmp):
    down = [False]

    def routes(method, host, path, raw, headers, body):
        key = headers["authorization"].removeprefix("DeepL-Auth-Key ")
        assert path == "/v2/usage" and host == ("api-free.deepl.com" if key.endswith(":fx") else "api.deepl.com")
        if down[0]:
            return 503, ""
        return (403, "") if "wrong" in key else (200, {"character_count": 1500, "character_limit": 500000})

    host = Host()
    with web(routes) as (origin, seen):
        with port("deepl-api-usage", tmp, host, origin) as p:
            s, view = p.open("index")
            assert empty(view)["title"] == "No keys yet"
            view = p.act(s, action(view, "Add Record"))
            save = action(view, "Save")
            p.act(s, save, title="", apiKey="x", error="title")
            p.act(s, save, title="ж" * 21, apiKey="x", error="title")
            p.act(s, save, title="Ключ 😀", apiKey="synthetic-wrong", error="does not accept")
            view = p.act(s, save, title="Ключ 😀", description="line\n" + LONG, apiKey="synthetic-one:fx")
            assert titles(view) == ["Ключ 😀"] and titles(view, "List.Section") == ["Unused Keys"]
            assert [a["text"] for a in items(view)[0]["accessories"]] == ["used: 1,500", "total: 500,000", "0.30%"]
            form_view = p.act(s, action(view, "Add Record"))
            p.act(s, action(form_view, "Save"), title="B", apiKey="synthetic-one:fx", error="already in the list")
            view = p.act(s, action(form_view, "Save"), title="B", apiKey="synthetic-two")
            view = p.act(s, action(view, "Mark as in Use", item(view, "B")))
            assert titles(view, "List.Section") == ["Keys in Use", "Unused Keys"] and titles(view) == ["B", "Ключ 😀"]
            edit = p.act(s, action(view, "Modify Record", item(view, "B")))
            assert field(edit, "apiKey")["value"] == "" and field(edit, "title")["value"] == "B"
            view = p.act(s, action(edit, "Save"), title="C", description="note", apiKey="")
            details = p.act(s, action(view, "View Details", item(view, "C")))
            assert "synthetic" not in json.dumps([view, edit, details])
            p.act(s, action(details, "Copy API Key"))
            p.act(s, action(details, "Copy Description"))
            assert host.copied == ["synthetic-two", "note"]
            view = p.act(s, details["root"]["props"]["backActionId"])
        assert b"synthetic" not in everything(tmp), "keys are stored encrypted"
        with port("deepl-api-usage", tmp, host, origin) as p:
            down[0] = True
            s, view = p.open("index")
            assert titles(view) == ["C", "Ключ 😀"] and "C: The service is having problems" in toast(view)
            down[0] = False
            view = p.act(s, action(view, "Refresh Usage"))
            assert toast(view) == "Usage is up to date"
            host.yes = False
            p.act(s, action(view, "Delete Record", item(view, "C")))
            host.yes = True
            view = p.act(s, action(view, "Delete Record", item(view, "C")))
            assert titles(view) == ["Ключ 😀"] and len(host.asked) == 2
        saved = next(path for path in Path(tmp).rglob("keys.protected"))
        saved.write_bytes(b"junk")
        with port("deepl-api-usage", tmp, host, origin) as p:
            s, view = p.open("index")
            assert empty(view)["title"] == "The saved keys cannot be read"
            host.yes = False
            p.act(s, action(view, "Start Over"))
            assert saved.read_bytes() == b"junk"
            host.yes = True
            assert empty(p.act(s, action(view, "Start Over")))["title"] == "No keys yet"


# Grammarix --------------------------------------------------------------------------------------

def test_grammarix_with_tezbar_ai(tmp):
    prompts = []

    def ask(p):
        prompts.append(p["prompt"])
        return RuntimeError("no model is set up") if len(prompts) == 1 else '"Ответ 😀"'

    host = Host(selected="two\nlines", **{"host.ai.ask": ask})
    with port("grammari-x", tmp, host) as p:
        s, view = p.open("grammariX", arguments={"text": "i has a cat", "grammarType": "Paraphrase"})
        assert "no model is set up" in items(view)[0]["subtitle"] and not host.copied
        view = p.act(s, action(view, "Try Again"))
        assert titles(view)[0] == "Ответ 😀" and host.copied == ["Ответ 😀"] and "copied" in toast(view)
        assert "in other words" in prompts[1] and prompts[1].endswith("i has a cat")
        p.act(s, action(view, "Paste"))
        assert host.pasted == ["Ответ 😀"]
        assert p.act(s, action(view, "Toggle Full Text"))["root"]["props"]["isShowingDetail"] is True
        view = p.search(s, "new text")
        assert titles(view) == ["Fix Grammar", "Paraphrase", "Change Tone", "Continue Text"]
        view = p.act(s, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="Angry")
        view = p.act(s, action(view, "Change Tone"))
        assert "tone is angry" in prompts[2]
        assert toast(p.act(s, action(view, "Save Answer"))) == "Answer saved"

        s, view = p.open("grammariX-selected")
        assert view["root"]["props"]["searchText"] == "two lines" and len(prompts) == 3
        assert p.search(s, "two lines")["mode"] == "unchanged"
        p.act(s, action(view, "Fix Grammar"))
        assert prompts[3].endswith("two\nlines"), "line breaks of the selection are kept"
        host.selected = ""
        assert "No text is selected" in toast(p.open("grammariX-selected")[1])

        s, view = p.open("history")
        assert titles(view) == ["two lines", "new text", "i has a cat"]
        assert titles(p.search(s, "HAS")) == ["i has a cat"]
        assert empty(p.search(s, "дом"))["title"] == "Nothing matches"
        view = p.search(s, "")
        p.act(s, action(view, "Copy Question", item(view, "two lines")))
        assert host.copied[-1] == "two\nlines"
        view = p.act(s, action(view, "Save Answer", item(view, "two lines")))
        view = p.act(s, action(view, "Remove", item(view, "two lines")))
        assert titles(view) == ["new text", "i has a cat"]
        view = p.act(s, action(view, "Clear History"))
        assert empty(view)["title"] == "No history"

        s, view = p.open("saved")
        assert titles(view) == ["two lines", "new text"]
        p.act(s, action(view, "Open Extension Settings"))
        host.yes = False
        p.act(s, action(view, "Unsave"))
        host.yes = True
        view = p.act(s, action(view, "Unsave", item(view, "two lines")))
        assert titles(view) == ["new text"]
        assert empty(p.act(s, action(view, "Clear All")))["title"] == "No saved answers"
        assert host.settings == 1


def test_grammarix_with_openai(tmp):
    status = [500]

    def routes(method, host, path, raw, headers, body):
        assert (host, path, headers["authorization"]) == ("api.openai.com", "/v1/chat/completions", "Bearer synthetic-key")
        return status[0], {"choices": [{"message": {"content": "Fixed."}}]}

    host = Host()
    with web(routes) as (origin, seen), port("grammari-x", tmp, host, origin) as p:
        settings = {"openaiAccessToken": "synthetic-key", "isHistoryPaused": True}
        s, view = p.open("grammariX", arguments={"text": LONG}, preferences=settings)
        assert "HTTP 500" in items(view)[0]["subtitle"]
        status[0] = 401
        view = p.act(s, action(view, "Try Again"))
        assert "does not accept the key" in items(view)[0]["subtitle"] and "synthetic" not in json.dumps(view)
        p.act(s, action(view, "Open Extension Settings"))
        status[0] = 200
        view = p.act(s, action(view, "Try Again"))
        assert titles(view)[0] == "Fixed." and json.loads(seen[-1][5])["model"]
        assert empty(p.open("history", preferences=settings)[1])["title"] == "No history"
        assert empty(p.open("grammariX", arguments={"text": ""}, preferences=settings)[1])["title"] == "Type some text"


# Korean Spell Checker ---------------------------------------------------------------------------

def test_korean_corrections(tmp):
    answers = [(500, "")]

    def routes(method, host, path, raw, headers, body):
        assert (method, host, path) == ("POST", "nara-speller.co.kr", "/old_speller/results")
        if answers:
            return answers.pop(0)
        text = form(body)["text1"].replace("\r\n", "\r")
        found = [{"orgStr": word, "candWord": better, "help": "도움말<br/>(예)", "start": text.index(word), "end": text.index(word) + len(word)}
                 for word, better in [("외않되요", "왜 안 돼요|왜 안돼요"), ("사람 입니다", "사람입니다")] if word in text]
        if not found:
            return 200, "<td>맞춤법과 문법 오류를 찾지\n 못했습니다.</td>"
        return 200, "<script>data = " + json.dumps([{"str": text, "errInfo": sorted(found, key=lambda e: e["start"]), "idx": 0}], ensure_ascii=False) + ";</script>"

    text = "저는 사람 입니다.\n\n외않되요?"
    host = Host(selected=text)
    with web(routes) as (origin, seen), port("korean-spell-checker", tmp, host, origin) as p:
        s, view = p.open("check-spelling")
        assert field(view, "text")["value"] == text
        check = action(view, "Check Spelling")
        p.act(s, check, text=" ", error="Enter the text")
        p.act(s, check, text="가" * 10001, error="10,000")
        p.act(s, check, text=text, error="HTTP 500")
        view = p.act(s, check, text=text)
        assert form(seen[-1][5])["text1"] == text.replace("\n", "\r\n")
        assert titles(view) == ["사람 입니다", "외않되요"]
        view = p.act(s, action(view, 'Use "왜 안돼요"'))
        p.act(s, action(view, "Copy Corrected Text"))
        view = p.act(s, action(view, "Use First Suggestion Everywhere"))
        p.act(s, action(view, "Copy Corrected Text"))
        view = p.act(s, action(view, 'Keep "사람 입니다"'))
        p.act(s, action(view, "Copy Corrected Text"))
        p.act(s, action(view, "Copy Original Text"))
        assert host.copied == ["저는 사람 입니다.\n\n왜 안돼요?", "저는 사람입니다.\n\n왜 안돼요?", "저는 사람 입니다.\n\n왜 안돼요?", text]
        p.act(s, action(view, "Open in X"))
        assert unquote(host.opened[-1]) == "https://twitter.com/intent/tweet?text=" + host.copied[2]
        view = p.act(s, view["root"]["props"]["backActionId"])
        assert field(view, "text")["value"] == text
        view = p.act(s, action(view, "Check Spelling"), text="좋아요 😀 " * 400)
        assert empty(view)["title"] == "No errors found" and len(seen) > 4
        p.act(s, action(view, "Open in X"), error="too long")
        answers.append((200, "<html>busy</html>"))
        view = p.act(s, view["root"]["props"]["backActionId"])
        p.act(s, action(view, "Check Spelling"), text="좋아요", error="unexpected answer")


# Urban Dictionary -------------------------------------------------------------------------------

def test_urban_dictionary(tmp):
    down = [False]

    def routes(method, host, path, raw, headers, body):
        assert host == "api.urbandictionary.com"
        word = "дом 😀" if path == "/v0/random" else "synthetic word"
        return (500, "") if down[0] else (200, {"list": [{"word": word, "definition": "a [made up] *thing*", "thumbs_up": 5, "date": "May 1"}]})

    host = Host()
    with web(routes) as (origin, seen), port("raycast-urbandictionary-word-of-the-day", tmp, host, origin) as p:
        _, reply = p.open("word-of-the-day")
        assert reply["mode"] == "no-view" and toast(reply) == "Word of the day: synthetic word"
        s, view = p.open("define-word-of-the-day")
        assert "a made up \\*thing\\*" in view["root"]["props"]["markdown"]
        p.act(s, action(view, "Open in Browser"))
        p.act(s, action(view, "Copy Definition"))
        assert host.opened == ["https://www.urbandictionary.com/define.php?term=synthetic%20word"]
        assert host.copied == ["synthetic word: a made up *thing*"]
        down[0] = True
        p.open("word-of-the-day", error="HTTP 500")
        s, view = p.open("random-word")
        assert "HTTP 500" in view["root"]["props"]["markdown"]
        down[0] = False
        view = p.act(s, action(view, "Try Again"))
        assert "# дом 😀" in view["root"]["props"]["markdown"]
        p.act(s, action(view, "Another Word"))
        assert seen[-1][2] == "/v0/random" and len(seen) == 6


# DLmoji -----------------------------------------------------------------------------------------

EMOJIS = [{"unicode": "🐈", "label": "cat", "hexcode": "1F408", "tags": ["pet"]},
          {"unicode": "🐱", "label": "cat face", "hexcode": "1F431", "tags": ["face"]}]


def test_dlmoji_translates_both_ways(tmp):
    state = {"key": "old"}

    def routes(method, host, path, raw, headers, body):
        if host == "emojitranslate.com":
            return 200, f"<input type=hidden id=apiKey value={state['key']}>"
        if host == "cdn.jsdelivr.net":
            return 200, EMOJIS if "/en/" in path else [{"unicode": "🐱", "label": "猫", "hexcode": "1F431"}]
        if host == "api.emojitranslate.com":
            sent = form(body)
            if sent["k"] != "new":
                state["key"] = "new"
                return 200, ""
            return 200, "\u200bcat face" if sent["f"] == "emoji" else "🐱😀"
        if host == "deepmoji.example":
            assert json.loads(body) == {"sentences": ["cat"]}
            return 200, {"emoji": [[{"emoji": "😀", "prob": 0.2}, {"emoji": "😍", "prob": 0.6}]]}
        if host == "fanyi-api.baidu.com":
            sent = form(body)
            assert sent["sign"] == md5(("id" + sent["q"] + sent["salt"] + "synthetic").encode()).hexdigest()
            return 200, {"trans_result": [{"dst": "cat"}]}
        raise AssertionError(host)

    host = Host()
    with web(routes) as (origin, seen), port("dlmoji", tmp, host, origin) as p:
        s, view = p.open("dlmoji", preferences={"deepmojiURL": "deepmoji.example/api", "baiduAppId": "id", "baiduAppSecret": "synthetic"})
        assert empty(view)["title"] == "Type something to translate"
        view = p.search(s, "cat")
        assert titles(view) == ["Emoji Translate", "Emotion Analysis", "Cat", "Cat face"]
        assert [i["subtitle"] for i in items(view)] == ["🐱😀", "😍 😀", "🐈", "🐱"]
        p.act(s, action(view, "Copy 😍"))
        assert host.copied == ["😍"] and host.pasted == ["😍"], "automatic paste is on by default"
        details = p.act(s, action(view, "View Description"))
        links = [n["props"]["target"] for n in nodes(details["root"]) if n["type"] == "Detail.Metadata.Link"]
        assert links == ["https://www.emojiall.com/en/emoji/%F0%9F%90%88", "https://www.emojiall.com/en/code/1f408"]
        p.act(s, action(details, "Open in Browser"))
        assert host.opened == links[:1]
        view = p.act(s, details["root"]["props"]["backActionId"])
        assert len(titles(view)) == 4
        view = p.search(s, "🐱")
        assert [i["subtitle"] for i in items(view)] == ["cat face", "🐱"]
        view = p.search(s, "猫")
        assert titles(view) == ["Emoji Translate", "Emotion Analysis", "猫"]
        p.search(s, "🐱")
        assert form([c for c in seen if c[1] == "api.emojitranslate.com"][-1][5])["t"] == "zh", "the last language is used"
        s, view = p.open("dlmoji", preferences={"isAutomaticPaste": False, "useEmojiTranslate": False})
        view = p.search(s, "cat")
        assert titles(view) == ["Cat", "Cat face"]
        p.act(s, action(view, "Copy 🐱"))
        assert host.copied[-1] == "🐱" and host.pasted == ["😍"]
        assert empty(p.search(s, "дом"))["title"] == "No emojis found"


def test_dlmoji_failure_and_recovery(tmp):
    down = [True]

    def routes(method, host, path, raw, headers, body):
        if down[0]:
            return 503, ""
        return 200, {"emojitranslate.com": "<input id=apiKey value=k>", "cdn.jsdelivr.net": EMOJIS}.get(host, "🐱")

    with web(routes) as (origin, seen), port("dlmoji", tmp, Host(), origin) as p:
        s, _ = p.open("dlmoji")
        view = p.search(s, "cat")
        assert empty(view)["title"] == "Nothing could be translated" and "Related Emojis" in empty(view)["description"]
        down[0] = False
        assert titles(p.act(s, action(view, "Try Again"))) == ["Emoji Translate", "Cat", "Cat face"]
        view = p.search(s, "")
        s, _ = p.open("dlmoji", preferences={"deepmojiURL": "http://deepmoji.example"})
        view = p.search(s, "猫 cat")
        assert "Baidu" in toast(view) and "Emoji Translate" in titles(view)
        assert p.search(s, LONG)["mode"] == "view"


# ESV Bible --------------------------------------------------------------------------------------

TOKEN = {"ESVApiToken": "synthetic-token"}


def esv(state):
    def routes(method, host, path, raw, headers, body):
        assert host == "api.esv.org"
        if headers["authorization"] != "Token synthetic-token":
            return 403, {"detail": "Invalid"}
        if state.get("down"):
            return 500, ""
        q = query(raw)
        if path == "/v3/passage/search/":
            return 200, {"results": [] if q["q"] == "nothing" else [{"reference": "Made 1:1", "content": f"about {q['q']}"}, {"reference": "Made 2:2", "content": "more"}]}
        if q["q"] == "nothing":
            return 200, {"canonical": "", "passages": []}
        plain = q.get("include-verse-numbers") == "false"
        return 200, {"canonical": q["q"].title(), "passages": ["Synthetic words" if plain else "    [1] Synthetic *words* 😀"]}
    return routes


def test_esv_lookup(tmp):
    state, host = {}, Host()
    with web(esv(state)) as (origin, seen), port("esv-bible", tmp, host, origin) as p:
        assert "token" in p.open("passage-lookup")[1]["root"]["props"]["markdown"]
        s, view = p.open("passage-lookup", preferences=TOKEN)
        assert empty(view)["title"] == "Type a Bible reference"
        assert empty(p.search(s, "nothing"))["title"] == "No result found"
        view = p.search(s, "made 1:1")
        assert titles(view) == ["Made 1:1"] and titles(view, "List.Section") == ["Current Passage"]
        sent = [query(c[3]) for c in seen if "made" in c[3]]
        assert len(sent) == 2 and any(q.get("include-short-copyright") == "true" for q in sent)
        for title in ["Copy Styled Text", "Copy Plain Text", "Copy Reference", "Paste Styled Text", "Paste Plain Text", "Open at ESV.org"]:
            p.act(s, action(view, title))
        assert host.copied == ["[1] Synthetic *words* 😀", "Synthetic words", "Made 1:1"]
        assert host.pasted == ["[1] Synthetic *words* 😀", "Synthetic words"] and host.opened == ["https://www.esv.org/Made%201%3A1"]
        view = p.act(s, view["root"]["props"]["searchBarAccessory"]["props"]["actionId"], value="none")
        assert "Synthetic words" in json.dumps(view) and "\\\\*" not in json.dumps(view)
        view = p.search(s, "made 2")
        assert titles(view) == ["Made 2", "Made 1:1"]
        s, view = p.open("passage-lookup", preferences={**TOKEN, "searchMode": "manual", "defaultAction": "copyRef"})
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "none", "the style is remembered"
        assert items(view)[0]["actionIds"][0] == action(view, "Copy Reference", items(view)[0])
        asked = len(seen)
        view = p.search(s, "made 3")
        assert titles(view)[0] == "Look up: made 3" and len(seen) == asked
        view = p.act(s, action(view, "Look Up Passage"))
        assert titles(view) == ["Made 3", "Made 2", "Made 1:1"]
        host.yes = False
        p.act(s, action(view, "Clear Previous Passages"))
        host.yes = True
        view = p.search(s, "")
        assert empty(p.act(s, action(view, "Clear Previous Passages")))["title"] == "Type a Bible reference"
        assert "synthetic-token" not in everything(tmp).decode("utf-8", "replace")


def test_esv_search_failure_and_recovery(tmp):
    state, host = {"down": True}, Host()
    with web(esv(state)) as (origin, seen), port("esv-bible", tmp, host, origin) as p:
        s, _ = p.open("passage-search", preferences={"ESVApiToken": "wrong"})
        view = p.search(s, "sea")
        p.act(s, action(view, "Open Extension Settings"))
        assert host.settings == 1 and "does not accept" in empty(view)["description"]
        s, _ = p.open("passage-search", preferences=TOKEN)
        view = p.search(s, "sea 😀")
        assert "HTTP 500" in empty(view)["description"]
        state.clear()
        view = p.act(s, action(view, "Try Again"))
        assert titles(view) == ["sea 😀"]
        for title in ["Open at ESV.org", "Copy Search Results", "Paste Search Results"]:
            p.act(s, action(view, title))
        assert host.opened == ["https://www.esv.org/Made%201%3A1%2CMade%202%3A2"]
        assert host.copied == host.pasted == ["## Made 1:1\nabout sea 😀\n\n## Made 2:2\nmore"]
        state["down"] = True
        view = p.search(s, "дом")
        assert titles(view) == ["The ESV API did not answer", "sea 😀"]
        state.clear()
        assert titles(p.act(s, action(view, "Try Again"))) == ["дом", "sea 😀"]
        assert titles(p.search(s, "nothing"))[0] == "No result found"
        p.search(s, LONG)


# Papago Translate -------------------------------------------------------------------------------

PAPAGO = {"clientId": "synthetic-id", "clientSecret": "synthetic-secret"}


def test_papago_translates_and_remembers(tmp):
    status = [200]

    def routes(method, host, path, raw, headers, body):
        assert host == "papago.apigw.ntruss.com" and headers["x-ncp-apigw-api-key-id"] == "synthetic-id"
        assert headers["x-ncp-apigw-api-key"] == "synthetic-secret"
        if status[0] != 200:
            return status[0], {"error": {}}
        sent = form(body)
        if path == "/langs/v1/dect":
            return 200, {"langCode": "ko" if "가" <= sent["query"][0] <= "힣" else "en"}
        assert path == "/nmt/v1/translation"
        return 200, {"message": {"result": {"translatedText": f"{sent['source']}>{sent['target']} {sent['text']}"}}}

    host = Host()
    with web(routes) as (origin, seen), port("papago-translate", tmp, host, origin) as p:
        assert empty(p.open("index")[1])["title"] == "Set up Papago first"
        s, view = p.open("index", preferences=PAPAGO, arguments={"initializeText": "tree 😀"})
        assert titles(view) == ["tree 😀"]
        p.act(s, action(view, "Copy Translation"))
        p.act(s, action(view, "Open in Browser"))
        assert host.copied == ["en>ko tree 😀"] and host.opened == ["https://papago.naver.com/?st=tree%20%F0%9F%98%80"]
        p.search(s, "")
        p.search(s, "나")
        view = p.search(s, "나무")
        assert titles(view) == ["나무", "tree 😀"], "a sentence that is being typed is one entry"
        p.act(s, action(view, "Copy Translation"))
        assert host.copied[-1] == "ko>en 나무"
        s, _ = p.open("index", preferences={**PAPAGO, "korEngMode": False, "sourceLanguage": "ko", "targetLanguage": "pa"})
        p.act(s, action(p.search(s, "집"), "Copy Translation"))
        assert host.copied[-1] == "ko>ja 집", "Japanese is sent with its right code"
        s, _ = p.open("index", preferences={**PAPAGO, "korEngMode": False, "sourceLanguage": "en", "targetLanguage": "en"})
        asked = len(seen)
        view = p.search(s, LONG)
        assert len(seen) == asked and len(titles(view)) == 4
        status[0] = 401
        s, _ = p.open("index", preferences=PAPAGO)
        view = p.search(s, "new")
        assert titles(view)[0] == "Not translated" and "synthetic" not in json.dumps(view)
        p.act(s, action(view, "Open Extension Settings"))
        status[0] = 200
        view = p.act(s, action(view, "Try Again"))
        assert titles(view)[0] == "new" and host.settings == 1
        view = p.act(s, action(view, "Remove from History", item(view, "new")))
        assert "new" not in titles(view) and len(titles(view)) == 4
        host.yes = False
        p.act(s, action(view, "Clear History"))
        host.yes = True
        assert empty(p.act(s, action(view, "Clear History")))["title"] == "Papago Translate"
        assert "synthetic-secret" not in everything(tmp).decode("utf-8", "replace")


# Youdao Translate -------------------------------------------------------------------------------

YOUDAO = {"app_key": "synthetic-key", "app_secret": "synthetic-secret"}


def test_youdao_translate(tmp):
    code = ["0"]

    def routes(method, host, path, raw, headers, body):
        sent = form(body)
        assert (method, host, path) == ("POST", "openapi.youdao.com", "/api") and "synthetic-secret" not in body.decode()
        assert sent["sign"] == md5((sent["appKey"] + sent["q"] + sent["salt"] + "synthetic-secret").encode()).hexdigest().upper()
        if code[0] == "down":
            return 502, ""
        if code[0] != "0":
            return 200, {"errorCode": code[0]}
        return 200, {"errorCode": "0", "translation": [f"{sent['from']}>{sent['to']} {sent['q']}"],
                     "basic": {"phonetic": "tri", "explains": ["n. 树"]}, "web": [{"key": "Tree", "value": ["树", "木"]}],
                     "webdict": {"url": "https://mobile.youdao.com/dict?q=x"}}

    host = Host(selected="// a wrapped\n// line 😀")
    with web(routes) as (origin, seen), port("youdao-translate", tmp, host, origin) as p:
        _, view = p.open("youdao_translate")
        p.act(_, action(view, "Open Extension Settings"))
        assert host.settings == 1
        s, view = p.open("youdao_translate", preferences={**YOUDAO, "handle_annotation": True})
        assert field(view, "content")["value"] == host.selected
        go = action(view, "Translate")
        languages = dict(from_language="auto", to_language="ru")
        p.act(s, go, content=" ", **languages, error="Enter the text")
        p.act(s, go, content=LONG, **languages, error="5000")
        for code[0], said in [("down", "HTTP 502"), ("202", "app secret"), ("999", "error 999")]:
            p.act(s, go, content="tree", **languages, error=said)
        code[0] = "0"
        result = p.act(s, go, content=host.selected, **languages)
        assert result["root"]["type"] == "Detail"
        p.act(s, action(result, "Copy to Clipboard"))
        assert host.copied == ["auto>ru a wrapped line 😀"]
        view = p.act(s, result["root"]["props"]["backActionId"])
        assert field(view, "content")["value"] == host.selected and field(view, "to_language")["value"] == "ru"
        result = p.act(s, action(view, "Translate"), content="дерево", from_language="ru", to_language="bogus")
        assert titles(result) == ["ru>auto дерево", "n. 树", "树, 木"] and titles(result, "List.Section")[1] == "Dictionary"
        p.act(s, action(result, "Open in Browser"))
        assert host.opened == ["https://mobile.youdao.com/dict?q=x"]


# YouVersion Suggest -----------------------------------------------------------------------------

def bible(state):
    def routes(method, host, path, raw, headers, body):
        if state.get("down"):
            return 500, ""
        if host == "cdn.jsdelivr.net":
            name = path.rsplit("/", 1)[1]
            return 200, {
                "languages.json": [{"id": "eng", "name": "English"}, {"id": "rus", "name": "Русский"}],
                "book-metadata.json": {"jhn": {"canon": "nt", "chapters": 2, "verses": [51, 25]}},
                "bible-eng.json": {"books": [{"id": "jhn", "name": "John"}], "default_version": 111,
                                   "versions": [{"id": 111, "name": "NIV", "full_name": "New"}, {"id": 59, "name": "ESV", "full_name": "Standard"}]},
                "bible-rus.json": {"books": [{"id": "jhn", "name": "От Иоанна"}], "default_version": 400,
                                   "versions": [{"id": 400, "name": "SYNO", "full_name": "Синод"}]},
            }[name]
        assert host == "www.bible.com"
        if path == "/search/bible":
            q = query(raw)
            assert headers["cookie"] == f"version={q['version_id']}"
            return 200, ("" if q["query"] == "nothing" else
                         f"<li><h2><a href='/bible/{q['version_id']}/JHN.1.2.X'>John 1:2</a></h2><p>Synthetic {q['query']}</p></li>")
        return 200, ("<div class='x_chapter' data-usfm='JHN.1'><div class='x_p'>"
                     "<span class='x_verse' data-usfm='JHN.1.1'><span class='x_label'>1</span><span class='x_content'>First. </span></span>"
                     "<span class='x_verse' data-usfm='JHN.1.2'><span class='x_label'>2</span><span class='x_content'>Второй 😀</span></span></div></div>")
    return routes


def test_youversion_references_and_preferences(tmp):
    state, host = {"down": True}, Host()
    with web(bible(state)) as (origin, seen), port("youversion-suggest", tmp, host, origin) as p:
        s, view = p.open("lookup-reference")
        assert empty(view)["title"] == "Type a Bible reference" and not seen
        view = p.search(s, "jn")
        assert "HTTP 500" in empty(view)["description"]
        state.clear()
        assert empty(p.act(s, action(view, "Try Again")))["title"] == "Nothing found"
        view = p.search(s, "john 1:1-2 es")
        assert titles(view) == ["John 1:1-2 (ESV)"]
        for title in ["View on YouVersion", "Copy Link", "Copy Reference", "Copy Content to Clipboard"]:
            reply = p.act(s, action(view, title))
        assert host.opened == ["https://www.bible.com/bible/59/JHN.1.1-2"] and "Copied John 1:1-2 (ESV)" in toast(reply)
        assert host.copied == [host.opened[0], "John 1:1-2 (ESV)", "John 1:1-2 (ESV)\n\nFirst. Второй 😀"]
        for text in ["", "😀", LONG]:
            assert empty(p.search(s, text))

        s, view = p.open("set-preferences")
        assert (field(view, "language")["value"], field(view, "version")["value"]) == ("eng", "111")
        view = p.act(s, field(view, "language")["actionId"], value="rus")
        assert field(view, "version")["value"] == "400"
        save = action(view, "Save Preferences")
        choice = dict(language="rus", version="400", versenumbers=True, linebreaks=False)
        p.act(s, save, **choice, refformat="{nam}", error="may only contain")
        p.act(s, save, **{**choice, "version": "111"}, refformat="{name}", error="Choose a version")
        assert toast(p.act(s, save, **choice, refformat="{content} – {name}")) == "Preferences saved"
    with web(bible(state)) as (origin, seen), port("youversion-suggest", tmp, host, origin) as p:
        s, _ = p.open("lookup-reference")
        view = p.search(s, "иоанна 1")
        assert titles(view) == ["От Иоанна 1 (SYNO)"]
        p.act(s, action(view, "Copy Content to Clipboard"))
        assert host.copied[-1] == "1 First. 2 Второй 😀 – От Иоанна 1"
        assert len([c for c in seen if c[1] == "cdn.jsdelivr.net"]) == 0, "the lists are downloaded once"
        assert field(p.open("set-preferences")[1], "language")["value"] == "rus"


def test_youversion_search(tmp):
    state, host = {}, Host()
    with web(bible(state)) as (origin, seen), port("youversion-suggest", tmp, host, origin) as p:
        s, _ = p.open("search-bible")
        view = p.search(s, "свет 😀")
        assert titles(view) == ["John 1:2 (NIV)"] and items(view)[0]["subtitle"] == "Synthetic свет 😀"
        p.act(s, action(view, "View on YouVersion"))
        p.act(s, action(view, "Copy Content to Clipboard"))
        assert host.opened == ["https://www.bible.com/bible/111/JHN.1.2"]
        assert host.copied == ["John 1:2 (NIV)\n\nВторой 😀"]
        assert empty(p.search(s, "nothing"))["title"] == "Nothing found"
        state["down"] = True
        p.act(s, action(p.search(s, "nothing"), "Try Again"))
        view = p.search(s, "light")
        assert "HTTP 500" in empty(view)["description"]
        state.clear()
        assert titles(p.act(s, action(view, "Try Again"))) == ["John 1:2 (NIV)"]


if __name__ == "__main__":
    run(globals())
