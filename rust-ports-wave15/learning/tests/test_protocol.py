"""Protocol tests for the learning lane. Run through tools/verify.py."""
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
import time
from urllib.parse import unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, run, titles, web  # noqa: E402

BINS = sys.argv[1]
DAY = 86_400_000


def port(slug, data, origin=None, *, yes=True, env=None, **effects):
    """A port with a synthetic clipboard, browser and confirmation dialog."""
    base = {
        "host.clipboard.write": {"ok": True},
        "host.clipboard.pasteText": {"ok": True},
        "host.shell.open": {"ok": True},
        "host.dialog.confirm": {"response": 1 if yes else 0},
    }
    base.update({f"host.{name.replace('__', '.')}": effect for name, effect in effects.items()})
    return Port(BINS, LANE, slug, data, base, origin, env)


def store(data, name, value=None):
    """Reads a stored file, or writes it before a test starts."""
    path = Path(data) / name / "storage.json"
    if value is None:
        return json.loads(path.read_text(encoding="utf-8"))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")
    return value


def text(view):
    return view["root"]["props"].get("markdown", "")


def toast(view):
    effects = view.get("effects") or []
    return " ".join(e.get("title") or "" for e in effects), [e.get("style") for e in effects]


def used(running, method):
    return [json.dumps(params, ensure_ascii=False) for name, params in running.calls if name == method]


def field(view, name):
    return next(n["props"] for n in view["root"]["children"] if n["props"].get("id") == name)


def back(view):
    return view["root"]["props"]["backActionId"]


# Vocabulary Builder

LANGUAGES = [
    {"id": "es", "name": "Spanish", "abbreviation": "es", "color": "Red"},
    {"id": "ru", "name": "Русский", "abbreviation": "", "color": "Blue"},
]


def words(*names, language="es", start=1_700_000_000_000):
    return [{"id": n, "word": n, "translation": f"{n}-t", "timestamp": start + i * 1000, "languageId": language}
            for i, n in enumerate(names)]


def test_vocabulary_manage_languages(data):
    with port("vocabulary-builder", data) as p:
        s, view = p.open("manage-languages")
        assert titles(view, "List.EmptyView") == ["No languages yet"]
        form = p.act(s, action(view, "Add New Language"))
        save = action(form, "Add Language")
        p.act(s, save, name=" ", error="Enter the name")
        view = p.act(s, save, name="Spanish", abbreviation="es", color="Green")
        assert titles(view) == ["Spanish"] and toast(view) == ("Language added", ["success"])
        form = p.act(s, action(view, "Add New Language"))
        p.act(s, action(form, "Add Language"), name="Estonian", abbreviation="ES", color="Red", error="already uses")
        view = p.act(s, back(form))
        form = p.act(s, action(view, "Edit Language"))
        assert field(form, "name")["defaultValue"] == "Spanish" and field(form, "color")["defaultValue"] == "Green"
        view = p.act(s, action(form, "Update Language"), name="Español", abbreviation="es", color="Blue")
        assert titles(view) == ["Español"]
    saved = store(data, "vocabulary")
    assert len(saved["languages"]) == 1 and saved["languages"][0]["color"] == "Blue"


def test_vocabulary_deleting_a_language_asks_first(data):
    store(data, "vocabulary", {"languages": LANGUAGES, "entries": words("a", "b") + words("дом", language="ru")})
    with port("vocabulary-builder", data, yes=False) as p:
        s, view = p.open("manage-languages")
        p.act(s, action(view, "Delete Language", items(view)[0]))
        assert "2 words" in used(p, "host.dialog.confirm")[0]
    assert len(store(data, "vocabulary")["entries"]) == 3
    with port("vocabulary-builder", data) as p:
        s, view = p.open("manage-languages")
        view = p.act(s, action(view, "Delete Language", items(view)[0]))
        assert titles(view) == ["Русский"]
        assert len(used(p, "host.dialog.confirm")) == 1
    assert [e["word"] for e in store(data, "vocabulary")["entries"]] == ["дом"]


def test_vocabulary_search_words(data):
    store(data, "vocabulary", {"languages": LANGUAGES, "entries": words("gato", "perro") + words("дом", language="ru")})
    with port("vocabulary-builder", data) as p:
        s, view = p.open("search-words")
        assert titles(view) == ["perro - perro-t", "gato - gato-t"]
        assert titles(view, "List.Section") == ["2 words"]
        view = p.search(s, "GAT")
        assert titles(view)[0] == "gato - gato-t"
        view = p.search(s, "gato - cat")
        p.act(s, action(view, "Add Word"), error="already in this notebook")
        view = p.search(s, "sol - sun #xx")
        p.act(s, action(view, "Add Word"), error='no language "xx"')
        view = p.search(s, "luz")
        p.act(s, action(view, "Add Word"), error="word - translation")
        view = p.search(s, "sol - sun")
        view = p.act(s, action(view, "Add Word"))
        assert titles(view)[0] == "sol - sun" and toast(view) == ('"sol" added', ["success"])
        view = p.search(s, "мир - peace #русский")
        p.act(s, action(view, "Add Word"))
        view = p.search(s, "")
        assert len(titles(view)) == 3
        p.act(s, action(view, "Copy Word", items(view)[0]))
        assert '"sol"' in used(p, "host.clipboard.write")[0]
        form = p.act(s, action(view, "Edit Word", items(view)[0]))
        p.act(s, action(form, "Save Changes"), word="GATO", translation="x", error="already in this notebook")
        view = p.act(s, action(form, "Save Changes"), word="sol", translation="the sun")
        assert titles(view)[0] == "sol - the sun"
        view = p.act(s, action(view, "Delete Word", items(view)[0]))
        assert titles(view) == ["perro - perro-t", "gato - gato-t"]
        menu = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = p.act(s, menu, value="ru")
        assert titles(view) == ["мир - peace", "дом - дом-t"]
        _, view = p.open("search-words")
        assert titles(view)[0] == "мир - peace", "The language is remembered"


def test_vocabulary_long_lists_have_pages(data):
    store(data, "vocabulary", {"languages": LANGUAGES, "entries": words(*[f"w{i}" for i in range(150)])})
    with port("vocabulary-builder", data) as p:
        s, view = p.open("search-words")
        assert len(titles(view)) == 100 and view["root"]["props"]["pagination"]["hasMore"]
        view = p.request("session.call", sessionId=s, operation="extension:load-more", payload={})
        assert len(titles(view)) == 150 and not view["root"]["props"]["pagination"]["hasMore"]


def test_vocabulary_statistics_and_overview(data):
    now = int(time.time() * 1000)
    old = words("old", start=now - 40 * DAY)
    store(data, "vocabulary", {"languages": LANGUAGES, "entries": old + words("*new*", start=now)})
    folder = data / "out"
    folder.mkdir()
    source = data / "list.txt"
    source.write_text("2024-01-02T03:04:05Z | casa - house\r\nbroken\r\n2024-01-02 | OLD - again\n", encoding="utf-8")
    with port("vocabulary-builder", data, shell__reveal={"ok": True}) as p:
        s, view = p.open("statistics-and-overview")
        assert "| 2 | 1 | 1 |" in text(view) and "\\*new\\*" in text(view), text(view)
        form = p.act(s, action(view, "Import from File"))
        p.act(s, action(form, "Import"), files=[], error="Choose a file")
        view = p.act(s, action(form, "Import"), files=[str(source)])
        assert toast(view)[0] == "1 word added, 1 already known, 1 not readable"
        assert "casa" in text(view)
        form = p.act(s, action(view, "Export"))
        p.act(s, action(form, "Export"), directory=str(data / "missing"), error="does not exist")
        view = p.act(s, action(form, "Export"), directory=str(folder))
        first = folder / "spanish-vocab.txt"
        lines = first.read_text(encoding="utf-8").splitlines()
        assert len(lines) == 3 and lines[1].endswith("| old - old-t") and "spanish-vocab.txt" in used(p, "host.shell.reveal")[0]
        form = p.act(s, action(view, "Export"))
        view = p.act(s, action(form, "Export"), directory=str(folder))
        assert (folder / "spanish-vocab-2.txt").exists(), "An existing file is not replaced"
        view = p.act(s, action(view, "Show Русский"))
        assert "| 0 | 0 | 0 |" in text(view)


def test_vocabulary_quick_add(data):
    with port("vocabulary-builder", data) as p:
        p.open("quick-add", arguments={"word": "sol", "translation": "sun"}, error="Enter a language")
        p.open("quick-add", arguments={"word": "sol", "translation": "sun", "language": "es"}, error="no language")
    store(data, "vocabulary", {"languages": LANGUAGES, "entries": []})
    with port("vocabulary-builder", data) as p:
        _, reply = p.open("quick-add", arguments={"word": "sol", "translation": "sun", "language": "ES"})
        assert "Word added to Spanish" in json.dumps(reply)
        p.open("quick-add", arguments={"word": "мир", "translation": "peace"}, preferences={"defaultLanguage": "русский"})
        p.open("quick-add", arguments={"word": "SOL", "translation": "x", "language": "es"}, error="already")
    assert [(e["word"], e["languageId"]) for e in store(data, "vocabulary")["entries"]] == [("sol", "es"), ("мир", "ru")]


# Leitner Box

def test_leitner_create_a_question(data):
    with port("leitnerbox", data) as p:
        s, form = p.open("create-a-question")
        p.act(s, action(form, "Save Question"), question="2+2?", answer=" ", error="Enter both")
        view = p.act(s, action(form, "Save Question"), question="2+2?", answer="4")
        assert "Question saved" in text(view)
        form = p.act(s, action(view, "Create Another Question"))
        assert form["root"]["type"] == "Form"
        _, view = p.open("daily-question")
        assert "Nothing is due" in text(view) and "1 question tomorrow" in text(view)
    question = store(data, "leitnerbox")["questions"][0]
    assert (question["question"], question["answer"], question["box"]) == ("2+2?", "4", 0)


def test_leitner_daily_question(data):
    now = int(time.time() * 1000)
    ask = lambda name, box, days: {"id": name, "question": f"Q-{name}", "answer": f"A-{name}", "box": box, "date": now - days * DAY}
    store(data, "leitnerbox", {"questions": [ask("due", 1, 3), ask("last", 4, 12), ask("later", 3, 2), ask("learned", 5, 99)]})
    with port("leitnerbox", data) as p:
        s, view = p.open("daily-question")
        assert "Question 1 of 2" in text(view) and "Q-due" in text(view) and "A-due" not in text(view)
        view = p.act(s, action(view, "Show Answer"))
        assert "A-due" in text(view)
        view = p.act(s, action(view, "I Was Wrong"))
        assert "Question 2 of 2" in text(view) and "A-last" not in text(view)
        view = p.act(s, action(view, "I Was Right"))
        assert "Done for today" in text(view) and "2 questions learned" in text(view), text(view)
    saved = {q["id"]: q for q in store(data, "leitnerbox")["questions"]}
    assert [saved[k]["box"] for k in ("due", "last", "later", "learned")] == [0, 5, 3, 5]
    assert saved["due"]["date"] >= now and saved["later"]["date"] == now - 2 * DAY


def test_leitner_information(data):
    with port("leitnerbox", data) as p:
        _, view = p.open("information")
        assert "Leitner" in text(view) and "| 5 | 10 days |" in text(view)


# Flashcards

def card(name, tags=(), progress="unanswered", **more):
    return {"id": name, "type": "standard", "front": f"Q {name}", "back": f"A {name}", "tags": list(tags),
            "progress": progress, "createdAt": 1_700_000_000_000, **more}


CHOICE = {"type": "multiple-choice", "options": [{"id": 1, "text": "one"}, {"id": 2, "text": "two"}], "correctOption": 2}


def test_flashcards_create_card(data):
    with port("flashcards", data) as p:
        s, form = p.open("create-card")
        p.act(s, action(form, "Create Flashcard"), markdown="only a question", error="==")
        view = p.act(s, action(form, "Create Flashcard"), markdown="**Q?**\n==\nA\n#Bio #one")
        assert "Flashcard saved" in text(view)
        assert p.act(s, action(view, "Create Another Flashcard"))["root"]["type"] == "Form"
    saved = store(data, "flashcards")["cards"]
    assert len(saved) == 1 and saved[0]["tags"] == ["bio", "one"] and saved[0]["progress"] == "unanswered"


def test_flashcards_list_cards(data):
    store(data, "flashcards", {"cards": [card("a", ["x"], "wrong"), card("b"), card("c")]})
    with port("flashcards", data) as p:
        s, view = p.open("list-cards")
        assert titles(view) == ["Q a", "Q b", "Q c"] and items(view)[0]["accessories"] == [{"text": "Wrong"}]
        assert "A a" in items(view, "List.Item.Detail")[0]["markdown"]
        assert titles(p.search(s, "#x")) == ["Q a"]
        view = p.search(s, "")
        form = p.act(s, action(view, "Edit Flashcard", items(view)[0]))
        assert field(form, "markdown")["defaultValue"] == "Q a\n==\nA a\n#x"
        view = p.act(s, action(form, "Save Flashcard"), markdown="New\n==<\n1: q\n2: w\n--\ncorrect: 1\n-")
        assert titles(view)[0] == "New"
        form = p.act(s, action(view, "Edit Tags", items(view)[1]))
        p.act(s, action(form, "Save Tags"), tags="c++", error="is not a tag")
        view = p.act(s, action(form, "Save Tags"), tags="one, #Two")
        view = p.act(s, action(view, "Delete", items(view)[2]))
        assert titles(view) == ["New", "Q b"]
        saved = store(data, "flashcards")["cards"]
        assert (saved[0]["id"], saved[0]["progress"], saved[0]["correctOption"]) == ("a", "wrong", 1) and "back" not in saved[0]
        assert saved[1]["tags"] == ["one", "two"]
        view = p.act(s, action(view, "Delete All", items(view)[0]))
        assert titles(view, "List.EmptyView") == ["No flashcards"] and store(data, "flashcards")["cards"] == []


def test_flashcards_nothing_is_deleted_without_consent(data):
    store(data, "flashcards", {"cards": [card("a")]})
    with port("flashcards", data, yes=False) as p:
        s, view = p.open("list-cards")
        p.act(s, action(view, "Delete"))
        p.act(s, action(view, "Delete All"))
        assert len(used(p, "host.dialog.confirm")) == 2
    assert len(store(data, "flashcards")["cards"]) == 1


def test_flashcards_tags(data):
    store(data, "flashcards", {"cards": [card("a", ["x", "y"]), card("b", ["x"]), card("c")]})
    with port("flashcards", data) as p:
        s, view = p.open("tags")
        assert titles(view) == ["#x", "#y", "Cards without tags"]
        assert items(view)[0]["accessories"] == [{"text": "2 cards"}]
        inner = p.act(s, action(view, "Show Cards", items(view)[0]))
        assert titles(inner) == ["Q a", "Q b"] and inner["title"] == "#x"
        view = p.act(s, back(inner))
        inner = p.act(s, action(view, "Show Cards", items(view)[2]))
        assert titles(inner) == ["Q c"]


def test_flashcards_quiz(data):
    store(data, "flashcards", {"cards": [card("a", ["x"], "wrong"), card("b", ["y"], **CHOICE)]})
    with port("flashcards", data) as p:
        s, menu = p.open("quiz")
        assert titles(menu) == ["Wrong cards", "New cards", "All cards", "By tag"]
        view = p.act(s, action(menu, "Start Quiz", items(menu)[0]))
        assert "Card 1 of 1" in text(view) and "A a" not in text(view)
        view = p.act(s, action(view, "Show Answer"))
        assert "A a" in text(view)
        view = p.act(s, action(view, "I Knew It"))
        assert "1 of 1 correct (100%)" in text(view)
        menu = p.act(s, action(view, "Choose Another Quiz"))
        form = p.act(s, action(menu, "Choose Tags"))
        p.act(s, action(form, "Start Quiz"), tags=[], error="at least one tag")
        view = p.act(s, action(form, "Start Quiz"), tags=["y"])
        assert "Q b" in text(view) and "✓" not in text(view)
        view = p.act(s, action(view, "1: one"))
        assert "Wrong. You chose 1." in text(view) and "two ✓" in text(view)
        view = p.act(s, action(view, "Next Card"))
        assert "0 of 1 correct (0%)" in text(view)
        view = p.act(s, action(view, "Quiz Wrong Cards"))
        view = p.act(s, action(view, "2: two"))
        assert "**Correct**" in text(view)
    assert [c["progress"] for c in store(data, "flashcards")["cards"]] == ["correct", "correct"]


def test_flashcards_import_cards(data):
    deck = data / "deck.md"
    deck.write_bytes("\ufeffQ1\r\n==\r\nA1\r\n#t\r\n---\r\nQ2\r\n==\r\n---\r\n- **дом** — house\r\n".encode())
    with port("flashcards", data) as p:
        s, form = p.open("import-cards")
        p.act(s, action(form, "Import Flashcards"), markdown="just prose", error="No flashcards")
        view = p.act(s, action(form, "Import Flashcards"), markdown="Q\n==\nA\n-")
        assert "1 card imported" in text(view).replace("\\", "")
        form = p.act(s, action(view, "Import More"))
        form = p.act(s, field(form, "mode")["actionId"], value="file")
        p.act(s, action(form, "Import Flashcards"), filePath=[], error="Choose a Markdown file")
        view = p.act(s, action(form, "Import Flashcards"), filePath=[str(deck)])
        assert "2 cards imported. 1 card could not be read" in text(view).replace("\\", ""), text(view)
    assert [c["front"] for c in store(data, "flashcards")["cards"]] == ["Q", "Q1", "дом"]


def test_flashcards_export_cards(data):
    folder = data / "downloads"
    folder.mkdir()
    env = {"TEZBAR_W15_DOWNLOADS": str(folder)}
    with port("flashcards", data, env=env) as p:
        _, view = p.open("export-cards")
        assert "Nothing to export" in text(view) and not view["actions"]
    store(data, "flashcards", {"cards": [card("a", ["x"]), card("b", **CHOICE)]})
    expected = "Q a\n==\nA a\n#x\n---\nQ b\n==<\n1: one\n2: two\n--\ncorrect: 2\n-\n"
    with port("flashcards", data, env=env) as p:
        s, view = p.open("export-cards")
        assert "2 cards to export" in text(view)
        p.act(s, action(view, "Copy to Clipboard"))
        assert json.dumps(expected) in used(p, "host.clipboard.write")[0]
        p.act(s, action(view, "Save to Downloads"))
        p.act(s, action(view, "Save to Downloads"))
    files = sorted(folder.iterdir())
    assert len(files) == 2 and all(f.read_bytes().decode() == expected for f in files)


# Word4You

HOUSE = "## house\n\n*/haʊs/*\n\n> a building\n\n**房子**\n\n- My house.\n- 我的房子。\n\n*Home.*"
KEY = "synthetic-test-key"


def note(name, day=1):
    return f"## {name}\n\n> about {name}\n\n<!-- timestamp=2025-01-{day:02}T00:00:00.000+00:00 -->\n\n---\n"


def notebook(data, content=None):
    path = data / "base" / "word4you" / "vocabulary_notebook.md"
    if content is not None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8", newline="\n")
    return path


def settings(data, **more):
    (data / "base").mkdir(exist_ok=True)
    return {"vocabularyBaseDir": str(data / "base"), "geminiApiKey": KEY, **more}


def gemini(answers):
    """A Gemini service that gives one prepared (status, text) after another."""
    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("POST", "generativelanguage.googleapis.com") and not query
        assert path == "/v1beta/models/gemini-3.5-flash-lite:generateContent"
        assert {k.lower(): v for k, v in headers.items()}["x-goog-api-key"] == KEY
        status, answer = answers.pop(0)
        return status, {"candidates": [{"content": {"parts": [{"text": answer}]}}]}
    return routes


def test_word4you_learn_word(data):
    prefs = settings(data)
    answers = [(200, HOUSE), (500, ""), (200, "I cannot help."), (200, HOUSE.replace("a building", "a home"))]
    with web(gemini(answers)) as (origin, seen), port("word4you", data, origin) as p:
        s, view = p.open("learn-word", preferences=prefs, arguments={"text": "house"})
        assert "haʊs" in text(view) and not notebook(data).exists(), "A draft is not saved"
        assert "house" in json.loads(seen[0][5])["contents"][0]["parts"][0]["text"]
        view = p.act(s, action(view, "Save to Notebook"))
        assert titles(view) == ["house"] and "> a building" in notebook(data).read_text(encoding="utf-8")
        view = p.act(s, action(view, "Update Definition"))
        assert toast(view)[1] == ["failure"] and titles(view) == ["house"], "A failed request keeps the list"
        view = p.act(s, action(view, "Update Definition"))
        assert "not understood" in toast(view)[0]
        view = p.act(s, action(view, "Update Definition"))
        view = p.act(s, action(view, "Replace Saved Definition"))
        saved = notebook(data).read_text(encoding="utf-8")
        assert "> a home" in saved and "a building" not in saved and saved.count("## house") == 1
        _, again = p.open("learn-word", preferences=prefs, arguments={"text": "HOUSE"})
        assert titles(again) == ["house"] and len(seen) == 4, "A saved word is not asked again"
        view = p.act(s, action(view, "Delete"))
        assert titles(view) == ['Explain "house"']
        assert KEY not in json.dumps(view) and notebook(data).read_text(encoding="utf-8") == ""


def test_word4you_search_and_missing_key(data):
    notebook(data, note("big house", 2) + note("cat"))
    prefs = settings(data, geminiApiKey="")
    with port("word4you", data, settings__open={"ok": True}) as p:
        s, view = p.open("learn-word", preferences=prefs)
        assert titles(view) == ["big house", "cat"]
        view = p.search(s, "house")
        assert titles(view) == ["big house", 'Explain "house"']
        view = p.act(s, action(view, "Ask AI"))
        assert "Add an API key" in text(view)
        p.act(s, action(view, "Open Settings"))
        assert len(used(p, "host.settings.open")) == 1
        view = p.act(s, back(view))
        assert titles(view)[0] == "big house"


def test_word4you_qwen_and_errors(data):
    def routes(method, host, path, query, headers, body):
        assert (host, path) == ("dashscope.aliyuncs.com", "/compatible-mode/v1/chat/completions")
        assert {k.lower(): v for k, v in headers.items()}["authorization"] == "Bearer " + KEY
        asked = json.loads(body)
        assert (asked["model"], asked["enable_thinking"]) == ("qwen3.8-flash", False)
        return (401, {"error": KEY}) if first.pop() else (200, {"choices": [{"message": {"content": HOUSE}}]})
    first = [False, True]
    prefs = settings(data, aiProvider="qwen", qwenApiKey=KEY)
    with web(routes) as (origin, _), port("word4you", data, origin) as p:
        _, view = p.open("learn-word", preferences=prefs, arguments={"text": "house"})
        assert "credentials" in toast(view)[0] and KEY not in json.dumps(view)
        _, view = p.open("learn-word", preferences=prefs, arguments={"text": "house"})
        assert "房子" in text(view)
        p.open("learn-word", preferences={**prefs, "vocabularyBaseDir": str(data / "gone")}, error="does not exist")


def test_word4you_replaces_a_saved_model_that_is_gone(data):
    def routes(method, host, path, query, headers, body):
        model = json.loads(body).get("model") or path.split("/")[-1].split(":")[0]
        asked.append(model)
        if model not in there:
            return 404, {"error": KEY}
        return 200, {"choices": [{"message": {"content": HOUSE}}], "candidates": [{"content": {"parts": [{"text": HOUSE}]}}]}
    gemini, qwen = settings(data), settings(data, aiProvider="qwen", qwenApiKey=KEY)
    with web(routes) as (origin, _), port("word4you", data, origin) as p:
        for prefs, there, expected in [
            (gemini | {"geminiModelName": "gemini-2.5-flash-lite"}, ["gemini-3.5-flash-lite"], ["gemini-2.5-flash-lite", "gemini-3.5-flash-lite"]),
            (gemini | {"geminiModelName": "gemini-2.5-flash-lite"}, ["gemini-2.5-flash-lite"], ["gemini-2.5-flash-lite"]),
            (qwen | {"qwenModelName": "qwen-flash"}, ["qwen3.8-flash"], ["qwen-flash", "qwen3.8-flash"]),
        ]:
            asked = []
            _, view = p.open("learn-word", preferences=prefs, arguments={"text": "house"})
            assert "房子" in text(view) and asked == expected, asked
        there, asked = [], []
        _, view = p.open("learn-word", preferences=qwen | {"qwenModelName": "qwen-99"}, arguments={"text": "house"})
        assert 'no model "qwen-99". Change "QWEN Model Name"' in toast(view)[0] and asked == ["qwen-99"]


def test_word4you_compose_words(data):
    prefs = settings(data)
    answers = [(503, ""), (200, "- A big cat.\n- 一只大猫。"), (200, "- Another cat.\n- 另一只猫。")]
    with web(gemini(answers)) as (origin, seen), port("word4you", data, origin) as p:
        s, view = p.open("compose-words", preferences=prefs)
        assert "Too few words" in text(view) and not seen
        notebook(data, note("big", 3) + note("cat", 2) + note("big + cat"))
        view = p.act(s, action(view, "Try Again"))
        assert toast(view)[1] == ["failure"] and "no sentence" in text(view)
        view = p.act(s, action(view, "Write Another Sentence"))
        assert "A big cat" in text(view)
        p.act(s, action(view, "Copy Chinese"))
        assert "一只大猫。" in used(p, "host.clipboard.write")[0]
        view = p.act(s, action(view, "Save to Notebook"))
        assert not [a for a in view["actions"] if a["title"] == "Save to Notebook"], "It is saved once"
        saved = notebook(data).read_text(encoding="utf-8")
        assert saved.startswith("## ") and "- A big cat.\n\n- 一只大猫。" in saved and saved.count("\n---\n") == 4
        view = p.act(s, action(view, "New Words"))
        assert "Another cat" in text(view)


def test_word4you_flash_cards(data):
    notebook(data, "".join(note(f"word{i}", i + 1) for i in range(12)))
    prefs = settings(data)
    with port("word4you", data) as p:
        s, view = p.open("flash-cards", preferences=prefs)
        assert "Card 1 of 10" in text(view) and "about" not in text(view)
        view = p.act(s, action(view, "Show Answer"))
        assert "about word" in text(view)
        view = p.act(s, action(view, "Next Card"))
        assert "Card 2 of 10" in text(view) and "about" not in text(view)
        view = p.act(s, action(view, "Previous Card"))
        view = p.act(s, action(view, "Delete Word"))
        assert "Card 1 of 9" in text(view) and notebook(data).read_text(encoding="utf-8").count("## ") == 11
        assert "Card 1 of 10" in text(p.act(s, action(view, "New Round")))


def git(folder, *arguments):
    flags = subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0
    done = subprocess.run(["git", *arguments], cwd=folder, capture_output=True, text=True, encoding="utf-8",
                          creationflags=flags, env=dict(os.environ, **git_env(folder)))
    assert done.returncode == 0, done.stderr
    return done.stdout


def git_env(folder):
    """No settings, keys or hooks of the real user."""
    empty = str(Path(folder) / "no-such-config")
    return {"GIT_CONFIG_GLOBAL": empty, "GIT_CONFIG_NOSYSTEM": "1", "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
            "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com"}


def patient(running):
    """Syncing starts Git a dozen times, which takes long while other builds run on this computer."""
    running._frame = lambda _: Port._frame(running, 240)
    return running


def test_word4you_git(data):
    remote, other = data / "remote.git", data / "other"
    git(data, "init", "-q", "--bare", "remote.git")
    prefs = settings(data, gitEnabled=True, gitRemoteUrl=str(remote))
    notebook(data, note("cat", 2) + note("dog"))
    with patient(port("word4you", data, yes=False, env=git_env(data))) as p:
        s, view = p.open("learn-word", preferences=prefs)
        p.act(s, action(view, "Sync with Git"))
        assert "main" in used(p, "host.dialog.confirm")[0]
    assert git(remote, "for-each-ref") == "", "Nothing is pushed without consent"
    with patient(port("word4you", data, env=git_env(data))) as p:
        s, view = p.open("learn-word", preferences=prefs)
        view = p.act(s, action(view, "Sync with Git"))
        assert toast(view)[0] == "Notebook pushed", toast(view)
        # Another computer adds a word and another file, and deletes one.
        git(data, "clone", "-q", "-b", "main", "remote.git", "other")
        (other / "vocabulary_notebook.md").write_text(note("bird", 9) + note("cat", 2), encoding="utf-8", newline="\n")
        (other / "README.md").write_text("mine", encoding="utf-8")
        git(other, "add", ".")
        git(other, "commit", "-q", "-m", "x")
        git(other, "push", "-q", "origin", "main")
        # Here a word is deleted, which is committed but not pushed.
        view = p.act(s, action(view, "Delete", items(view)[0]))
        assert toast(view)[0] == '"cat" deleted'
        assert git(notebook(data).parent, "log", "-1", "--format=%s").strip() == "Delete cat"
        view = p.act(s, action(view, "Sync with Git"))
        assert toast(view)[0] == "Notebook merged and pushed" and titles(view) == ["bird"]
        assert git(remote, "show", "main:README.md") == "mine"
        assert "## bird" in git(remote, "show", "main:vocabulary_notebook.md")
        assert not git(notebook(data).parent, "status", "--porcelain").strip()
        assert "email = word4you@example.com" in (notebook(data).parent / ".git" / "config").read_text(encoding="utf-8")
        for url, reason in [("https://user:hidden-token@127.0.0.1:1/x.git", "could not read the remote"),
                            ("--upload-pack=x", "not valid"), ("", "Enter the Git remote address")]:
            s, view = p.open("learn-word", preferences={**prefs, "gitRemoteUrl": url})
            p.act(s, action(view, "Sync with Git"), error=reason)

# Word Research

def test_research_discover_word(data):
    replies = [(200, {"is_new": True, "word": "petrichor", "discovered_at": None, "search_count": 1}),
               (429, {"error": "Slow *down*"}),
               (200, {"is_new": False, "word": "rain", "discovered_at": "2025-01-31T12:00:00Z", "search_count": 1234})]

    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("POST", "wordresearch.xyz", "/api/check")
        sent = json.loads(body)
        proof = sha256(f"{sent['word']}|{sent['timestamp']}|{sent['nonce']}".encode()).hexdigest()
        assert proof.startswith("0000") and isinstance(sent["nonce"], str)
        return replies.pop(0)
    with web(routes) as (origin, seen), port("word-research", data, origin) as p:
        s, view = p.open("discover-word", arguments={"word": "two words"})
        assert "Enter one word" in text(view) and not seen
        s, view = p.open("discover-word", arguments={"word": " Petrichor "})
        assert "New word" in text(view) and json.loads(seen[0][5])["word"] == "petrichor"
        p.act(s, action(view, "Open in Wiktionary"))
        assert "https://en.wiktionary.org/wiki/petrichor" in used(p, "host.shell.open")[0]
        form = p.act(s, action(view, "Discover Another Word"))
        view = p.act(s, action(form, "Check Word"), word="rain")
        assert "Slow \\*down\\*" in text(view)
        view = p.act(s, action(view, "Try Again"))
        assert "1,234 times" in text(view).replace("\\", "") and "2025\\-" in text(view)
        p.act(s, action(view, "Copy Word"))
        assert '"rain"' in used(p, "host.clipboard.write")[0]


def test_research_view_stats(data):
    good = {"total_count": 12345, "total_words": 678, "top_words": [
        {"word": "rain", "search_count": 7, "discovered_at": "2025-01-31 12:00:00"},
        {"word": "sun", "search_count": 1, "discovered_at": "bad"}]}
    replies = [(500, {}), (200, {}), (200, good)]
    with web(lambda *_: replies.pop(0)) as (origin, _), port("word-research", data, origin) as p:
        s, view = p.open("view-stats")
        assert "having problems" in text(view)
        view = p.act(s, action(view, "Try Again"))
        assert "not understood" in text(view)
        view = p.act(s, action(view, "Try Again"))
        assert titles(view) == ["1. rain", "2. sun"] and titles(view, "List.Section") == ["678 words found in 12,345 searches"]
        assert items(view)[0]["accessories"] == [{"text": "7 searches"}]
        p.act(s, action(view, "Open Stats Page"))
        assert "https://wordresearch.xyz/stats" in used(p, "host.shell.open")[0]


# Pronounce the Word

HELLO = [{"word": "hello", "phonetics": [
    {"text": "/həˈləʊ/", "audio": "https://api.dictionaryapi.dev/media/pronunciations/en/hello-uk.mp3",
     "sourceUrl": "https://commons.wikimedia.org/w/index.php?curid=9021983"},
    {"text": "/həˈloʊ/", "audio": "https://api.dictionaryapi.dev/media/pronunciations/en/hello-us.mp3"}],
    "meanings": [{"partOfSpeech": "noun", "definitions": [{"definition": "A greeting.", "example": "She said hello."}]}]}]
SOUND = b"ID3\x04" + bytes(100)


def pronounce_routes(state):
    def routes(method, host, path, query, headers, body):
        if host == "api.dictionaryapi.dev" and path.endswith(".mp3"):
            return state.get("own", (404, "<html>"))
        if host == "api.dictionaryapi.dev":
            assert path.startswith("/api/v2/entries/en/")
            word = unquote(path.rsplit("/", 1)[1])
            return state["entry"] if word == "hello" else (404, {"title": "No Definitions Found"})
        if host == "api.datamuse.com":
            return state.get("suggest", (200, [{"word": "hello", "score": 1}]))
        if host == "commons.wikimedia.org":
            assert "pageids=9021983" in query
            src = "https://upload.wikimedia.org/x/En-uk-hello.ogg.mp3"
            return 200, {"query": {"pages": [{"videoinfo": [{"derivatives": [{"type": "audio/mpeg", "src": src}]}]}]}}
        assert (host, path) == ("upload.wikimedia.org", "/x/En-uk-hello.ogg.mp3")
        return 200, state["sound"]
    return routes


def test_pronounce(data):
    played = []

    def play(params):
        played.append(Path(params["path"]).read_bytes())
        return {"ok": True}
    state = {"entry": (503, {}), "sound": "<html>"}
    with web(pronounce_routes(state)) as (origin, _), port("pronounce-the-word", data, origin, audio__play=play) as p:
        s, view = p.open("pronounce")
        assert titles(view, "List.EmptyView") == ["Type an English word"]
        view = p.search(s, "hello")
        p.act(s, action(view, "Look Up"), error="having problems")
        state["entry"] = (200, HELLO)
        view = p.act(s, action(view, "Look Up"))
        assert "British" in text(view) and "A greeting" in text(view)
        p.act(s, action(view, "Play British"), error="not an MP3")
        assert not played
        state["sound"] = SOUND
        p.act(s, action(view, "Play British"))
        assert played == [SOUND]
        p.act(s, action(view, "Play American"), error="could not find")
        state["own"] = (200, SOUND)
        p.act(s, action(view, "Play American"))
        assert len(played) == 2 and not list(data.glob("*.mp3")), "Temporary files are removed"
        p.act(s, action(view, "Copy Pronunciation"))
        assert "həˈləʊ" in used(p, "host.clipboard.write")[0]
        view = p.act(s, back(view))
        assert "Recent" in titles(view, "List.Section")
        view = p.search(s, "helo")
        view = p.act(s, action(view, "Look Up"))
        assert '"helo" was not found. Did you mean' in titles(view, "List.Section") and titles(view)[0] == "hello"
        state["suggest"] = (500, {})
        view = p.search(s, "zzz")
        view = p.act(s, action(view, "Look Up"))
        assert "No similar words" in titles(view)
        view = p.search(s, "")
        view = p.act(s, action(view, "Remove from History"))
        assert titles(view) == []
    assert store(data, "pronounce")["history"] == []


def test_pronounce_without_audio_support(data):
    state = {"entry": (200, HELLO), "sound": SOUND}
    with web(pronounce_routes(state)) as (origin, _):
        old = port("pronounce-the-word", data, origin)
        old.features = []
        with old as p:
            s, view = p.open("pronounce")
            view = p.search(s, "hello")
            view = p.act(s, action(view, "Look Up"))
            p.act(s, action(view, "Play British"), error="Update Tezbar")


# Language Detector

RUSSIAN = "Быстрая коричневая лиса прыгает через ленивую собаку, пока все смотрят из сада. " \
          "Это предложение достаточно длинное, чтобы язык был определён без всяких сомнений."


def test_detector_text_to_detect(data):
    answers = ["Russian.", RuntimeError("AI is not set up"), {"text": "Ukrainian"}]
    with port("language-detector", data, ai__ask=lambda _: answers.pop(0)) as p:
        s, form = p.open("textToDetect")
        p.act(s, action(form, "Detect Language"), content=" ", detector="whatlang", error="no text")
        form = p.act(s, action(form, "Detect Language"), content=RUSSIAN, detector="whatlang")
        assert "Russian" in json.dumps(form) and "on this computer" in json.dumps(form) and not p.calls
        p.act(s, action(form, "Copy Language"))
        assert '"Russian"' in used(p, "host.clipboard.write")[0]
        form = p.act(s, action(form, "Detect Language"), content=RUSSIAN, detector="ai")
        assert "Detected by Tezbar AI" in json.dumps(form) and RUSSIAN in used(p, "host.ai.ask")[0]
        form = p.act(s, action(form, "Detect Language"), content=RUSSIAN, detector="ai")
        assert "gave no answer" in json.dumps(form) and "Russian" in json.dumps(form)
        _, form = p.open("textToDetect")
        assert field(form, "detector")["defaultValue"] == "ai"
        _, reply = p.open("typeToDetect", arguments={"content": "привіт"})
        assert "Language: Ukrainian" in json.dumps(reply)


def test_detector_type_to_detect(data):
    with port("language-detector", data) as p:
        _, reply = p.open("typeToDetect", arguments={"content": RUSSIAN})
        assert "Language: Russian" in json.dumps(reply)
        _, reply = p.open("typeToDetect", arguments={"content": "123"})
        assert "Unknown" in json.dumps(reply)


def test_detector_selected_text_to_detect(data):
    selection = [RUSSIAN, "", RuntimeError("No selection")]
    with port("language-detector", data, selection__read=lambda _: selection.pop(0)) as p:
        _, reply = p.open("selectedTextToDetect")
        assert "Language: Russian" in json.dumps(reply)
        p.open("selectedTextToDetect", error="Select some text")
        p.open("selectedTextToDetect", error="No selection")


# Finnish Dictionary

def redfox(state):
    def routes(method, host, path, query, headers, body):
        assert (method, host) == ("GET", "api.redfoxsanakirja.fi")
        if state["down"]:
            return 503, "x"
        parts = unquote(path).removeprefix("/redfox-api/api/basic/").split("/")
        if parts[0] == "autocomplete":
            return 200, [w for w in ("talo", "talous") if w.startswith(parts[2]) and parts[1] == "fin"]
        assert parts[0] == "query"
        known = {"talo": "house", "talous": "economy", "house": "talo", "hus": "house"}.get(parts[3])
        groups = [{"gategory": "null", "entries": [{"text": f"[[x|{known}]]"}]}] if known else []
        return 200, {"translations": {"empty": not known, "entryGroups": groups}, "definitions": {"entryGroups": []},
                     "subtitleResult": {"resultList": []}}
    return routes


def test_dictionary_fe(data):
    state = {"down": True}
    with web(redfox(state)) as (origin, seen), port("finnish-dictionary", data, origin) as p:
        s, view = p.open("fe")
        assert titles(view, "List.EmptyView") == ["Finnish to English"] and not seen
        view = p.search(s, "talo")
        assert titles(view, "List.EmptyView") == ["The dictionary could not be searched"]
        state["down"] = False
        view = p.act(s, action(view, "Try Again"))
        assert titles(view) == ["talo", "talous"]
        assert "house" in items(view, "List.Item.Detail")[0]["markdown"]
        assert "economy" not in items(view, "List.Item.Detail")[1]["markdown"]
        view = p.act(s, action(view, "Show Definition", items(view)[1]))
        assert "economy" in items(view, "List.Item.Detail")[1]["markdown"]
        p.act(s, action(view, "Open in RedFox", items(view)[0]))
        assert "https://redfoxsanakirja.fi/fi/sanakirja/-/s/fin/eng/talo" in used(p, "host.shell.open")[0]
        assert titles(p.search(s, "zzz"), "List.EmptyView") == ["No words found"]
        view = p.search(s, "")
        assert titles(view) == ["talo", "talous"], "Recent words, newest first"
        view = p.act(s, action(view, "Remove from Recent", items(view)[0]))
        assert titles(view) == ["talous"]
        p.act(s, action(view, "Copy Word"))
        assert '"talous"' in used(p, "host.clipboard.write")[0]


def test_dictionary_ef(data):
    with web(redfox({"down": False})) as (origin, seen), port("finnish-dictionary", data, origin) as p:
        s, _ = p.open("ef")
        view = p.search(s, "house")
        assert titles(view) == ["house"], "A word without completions is looked up directly"
        assert "talo" in items(view, "List.Item.Detail")[0]["markdown"]
        assert any("/query/eng/fin/house" in call[2] for call in seen)


def test_dictionary_general_lookup(data):
    with web(redfox({"down": False})) as (origin, seen), port("finnish-dictionary", data, origin) as p:
        s, view = p.open("general-lookup")
        assert len(titles(view)) == 42
        view = p.search(s, "swe")
        assert titles(view) == ["Swedish"]
        view = p.act(s, action(view, "Translate from This Language"))
        assert len(titles(view)) == 41, "Text of the last screen is ignored"
        view = p.search(s, "sweeng")
        assert titles(view) == ["English"]
        view = p.act(s, action(view, "Translate to This Language"))
        assert titles(view, "List.EmptyView") == ["Swedish to English"] and not seen
        view = p.search(s, "hus")
        assert "house" in items(view, "List.Item.Detail")[0]["markdown"] and "/query/swe/eng/hus" in seen[-1][2]
        view = p.act(s, back(view))
        view = p.act(s, back(view))
        assert len(titles(view)) == 42


# Phonetic Typing and Manglish Keyboard

SPELLINGS = {
    "hi": {"mera": ["मेरा", "मीरा"], "naam": ["नाम", "नाम्"], "ghar": ["घर"]},
    "ta": {"mera": ["மேரா"], "naam": ["நாம்"]},
    "ml": {"namaskaram": ["നമസ്കാരം"], "kerala": ["കേരള"]},
}


def input_tools(state):
    def routes(method, host, path, query, headers, body):
        assert (method, host, path) == ("GET", "inputtools.google.com", "/request")
        values = dict(pair.split("=", 1) for pair in query.split("&"))
        if state["down"]:
            return 200, ["FAILED_TO_PARSE_REQUEST_BODY"]
        word = unquote(values["text"])
        return 200, ["SUCCESS", [[word, SPELLINGS[values["itc"].split("-")[0]].get(word, []), [], {}]]]
    return routes


def test_phonetic_typing(data):
    state = {"down": True}
    with web(input_tools(state)) as (origin, seen), port("phonetic-typing", data, origin) as p:
        s, view = p.open("phonetic-typing")
        assert titles(view, "List.EmptyView") == ["Start typing"]
        view = p.search(s, "mera")
        assert titles(view, "List.EmptyView") == ["The words could not be converted"]
        state["down"] = False
        view = p.act(s, action(view, "Try Again"))
        assert titles(view) == ["मेरा", "मीरा", "mera", "मेरा"]
        view = p.search(s, "mera naam,")
        assert titles(view)[:2] == ["नाम,", "नाम्,"] and items(view)[1]["subtitle"] == "मेरा नाम्,"
        assert len([c for c in seen if "text=mera&" in c[3]]) == 2, "A word is asked for once"
        view = p.act(s, action(view, "Commit Word", items(view)[1]))
        assert titles(view)[0] == "मेरा नाम्," and titles(view, "List.Section")[0] == "Sentence"
        p.act(s, action(view, "Paste Sentence"))
        assert "मेरा नाम्," in used(p, "host.clipboard.pasteText")[0]
        p.act(s, action(view, "Copy Sentence"))
        assert "मेरा नाम्," in used(p, "host.clipboard.write")[0]
        view = p.search(s, "mera naam, ghar ")
        assert titles(view)[0] == "मेरा नाम्, घर"
        view = p.act(s, action(view, "Undo Last Word"))
        assert titles(view)[0] == "मेरा नाम्,"
        menu = view["root"]["props"]["searchBarAccessory"]["props"]["actionId"]
        view = p.act(s, menu, value="ta")
        assert "மேரா நாம்," in titles(view)
        view = p.act(s, action(view, "Start Over"))
        assert titles(view) == []
        s, view = p.open("phonetic-typing", preferences={"language": "ta"})
        assert view["root"]["props"]["searchBarAccessory"]["props"]["value"] == "ta"


def test_manglish_type_and_history(data):
    state = {"down": True}
    with web(input_tools(state)) as (origin, _), port("manglish-keyboard", data, origin) as p:
        s, view = p.open("type-in-manglish")
        assert titles(view, "List.EmptyView") == ["Start typing in Manglish"]
        view = p.search(s, "namaskaram, kerala! 2024")
        assert titles(view, "List.EmptyView") == ["Transliteration failed"]
        state["down"] = False
        view = p.act(s, action(view, "Refresh"))
        assert titles(view) == ["നമസ്കാരം, കേരള! 2024"]
        p.act(s, action(view, "Copy Malayalam"))
        p.act(s, action(view, "Copy Both"))
        written = used(p, "host.clipboard.write")
        assert '"നമസ്കാരം, കേരള! 2024"' in written[0] and "2024 = നമസ്കാരം" in written[1]
        view = p.search(s, "kerala")
        p.act(s, action(view, "Paste to Active App"))
        assert "കേരള" in used(p, "host.clipboard.pasteText")[0]
        s, view = p.open("history")
        assert titles(view) == ["കേരള", "നമസ്കാരം, കേരള! 2024"]
        p.act(s, action(view, "Copy Both", items(view)[0]))
        assert "kerala = കേരള" in used(p, "host.clipboard.write")[-1]
        view = p.act(s, action(view, "Clear All History"))
        assert titles(view, "List.EmptyView") == ["No history yet"]
    assert store(data, "manglish")["history"] == []


def test_manglish_history_is_kept_without_consent(data):
    store(data, "manglish", {"history": [{"input": f"w{i}", "output": "ക", "time": 0} for i in range(20)]})
    with web(input_tools({"down": False})) as (origin, _), port("manglish-keyboard", data, origin, yes=False) as p:
        s, view = p.open("history")
        p.act(s, action(view, "Clear All History"))
        s, _ = p.open("type-in-manglish")
        p.act(s, action(p.search(s, "kerala"), "Copy Malayalam"))
    saved = store(data, "manglish")["history"]
    assert len(saved) == 20 and saved[0]["input"] == "kerala"


if __name__ == "__main__":
    run(globals())
