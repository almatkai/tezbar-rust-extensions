"""Protocol tests for the culture lane. Run through tools/verify.py.

Every request goes to a local server. The texts of verses below are placeholders, not scripture.
"""
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
import gzip
import json
from pathlib import Path
import re
import sys
from urllib.parse import parse_qsl, unquote

LANE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(LANE.parent / "tools"))
from harness import Port, action, items, nodes, run, titles, web  # noqa: E402

BINS = sys.argv[1]
SECRET = "secret-key-0451"


# --- helpers --------------------------------------------------------------------------------

class Site:
    """Canned answers by "host/path": a body, a finished (status, body), or a function of the
    query and the sent JSON. `down` answers everything instead."""

    def __init__(self, table):
        self.table, self.down, self.asked, self.sent, self.headers = table, None, [], [], []

    def __call__(self, method, host, path, query, headers, body):
        key, query = host + unquote(path), dict(parse_qsl(query, keep_blank_values=True))
        data = json.loads(body) if body else None
        self.asked.append((key, query))
        self.headers.append({name.lower(): value for name, value in headers.items()})
        if method != "GET":
            self.sent.append((key, data))
        if self.down is not None:
            return self.down if isinstance(self.down, tuple) else (self.down, "down")
        answer = self.table.get(key)
        if callable(answer):
            answer = answer(query, data)
        if answer is None:
            return 404, {"message": f"no {method} {key}"}
        return answer if isinstance(answer, tuple) else (200, answer)


@contextmanager
def drive(data, slug, site=None, effects=None):
    """A running extension. Afterwards the key may not be in a view, a host call or a file."""
    host = {"host.shell.open": True, "host.clipboard.write": True, "host.clipboard.pasteText": True,
            "host.settings.open": True, **(effects or {})}
    with web(site or Site({})) as (origin, _), Port(BINS, LANE, slug, data, host, origin) as port:
        replies, inner = [], port.request

        def request(*args, **params):
            replies.append(inner(*args, **params))
            return replies[-1]

        port.request = request
        yield port
        assert SECRET not in json.dumps([replies, port.calls, port.events]), "The key is visible"
        for file in Path(data).rglob("*"):
            assert not file.is_file() or SECRET.encode() not in file.read_bytes(), "The key is stored"


def props(view):
    return view["root"]["props"]


def shown(view):
    return json.dumps(view["root"], ensure_ascii=False).replace("\\\\", "")


def markdown(view):
    return props(view)["markdown"].replace("\\", "")


def labels(root):
    return {n["props"]["title"]: n["props"]["text"] for n in nodes(root) if n["type"].endswith("Metadata.Label")}


def node(view, title):
    kinds = ("List.Item", "Grid.Item")
    for n in nodes(view["root"]):
        if n["type"] in kinds and n["props"]["title"] == title:
            return n
    raise AssertionError(f"No {title!r} in {titles(view) or titles(view, 'Grid.Item')}")


def panel(view, title):
    """The text beside a list row."""
    return node(view, title)["children"][0]["props"]["markdown"].replace("\\", "")


def fields(view):
    return {n["props"]["id"]: n["props"] for n in view["root"]["children"] if "id" in n["props"]}


def press(port, session, view, title, item=None, /, **values):
    return port.act(session, action(view, title, node(view, item)["props"] if item else None), **values)


def choose(port, session, view, value):
    dropdown = props(view)["searchBarAccessory"]
    assert value in [n["props"]["value"] for n in nodes(dropdown) if n["type"] == "List.Dropdown.Item"], dropdown
    return port.act(session, dropdown["props"]["actionId"], value=value)


def back(port, session, view):
    return port.act(session, props(view)["backActionId"])


def more(port, session, error=None):
    return port.request("session.call", sessionId=session, operation="extension:load-more", payload={}, error=error)


def copied(port):
    assert port.calls[-1][0] == "host.clipboard.write", port.calls[-1]
    return port.calls[-1][1]["text"]


def pasted(port):
    assert port.calls[-1][0] == "host.clipboard.pasteText", port.calls[-1]
    return port.calls[-1][1]["text"]


def opened(port):
    assert port.calls[-1][0] == "host.shell.open", port.calls[-1]
    return next(iter(port.calls[-1][1].values()))


def fails_and_recovers(port, site, command, good, *, preferences=None):
    """Server trouble, a refused request and nonsense are shown; "Refresh" recovers."""
    site.down = 503
    session, view = port.open(command, preferences=preferences)
    assert "503" in shown(view), shown(view)
    for trouble in [429, (200, "<html>"), (200, "[]"), (200, "null"), (200, b"\x1f\x8b\x08broken")]:
        site.down = trouble
        view = press(port, session, view, "Refresh")
        assert good not in shown(view) and "could not be loaded" in shown(view), shown(view)
    site.down = None
    view = press(port, session, view, "Refresh")
    assert good in shown(view), shown(view)
    port.dispose(session)


class Assistant:
    """Tezbar AI: `answer` is what it says, or an exception."""

    def __init__(self):
        self.answer, self.prompts = "First answer ![x](https://tracker.example/1.png)", []

    def __call__(self, params):
        self.prompts.append(params["prompt"])
        return self.answer


def ask_ai(port, assistant, session, view, title, item=None):
    """The answer is shown, can be copied, asked again, and its absence is explained."""
    view = press(port, session, view, title, item)
    assert "First answer" in markdown(view) and "![" not in props(view)["markdown"], markdown(view)
    press(port, session, view, "Copy Answer")
    assert copied(port).startswith("First answer")
    count = len(assistant.prompts)
    assistant.answer = RuntimeError("no provider")
    view = press(port, session, view, "Ask Again")
    assert "did not answer" in markdown(view) and len(assistant.prompts) == count + 1
    press(port, session, view, "Open Settings")
    assert port.calls[-1] == ("host.settings.open", {"section": "extensions"}), port.calls[-1]
    assistant.answer = "Second answer"
    view = press(port, session, view, "Try Again")
    assert "Second answer" in markdown(view)
    assistant.answer = "First answer ![x](https://tracker.example/1.png)"
    return back(port, session, view)


# --- Quran ----------------------------------------------------------------------------------

COUNTS = [int(n) for n in """7 286 200 176 120 165 206 75 129 109 123 111 43 52 99 128 111 110 98 135 112 78 118 64 77 227
93 88 69 60 34 30 73 54 45 83 182 88 75 85 54 53 89 59 37 35 38 29 18 45 60 49 62 55 78 96 29 22 24 13 14 11 11 18 12 12 30 52
52 44 28 28 20 56 40 31 50 40 46 42 29 19 36 25 22 17 19 26 30 20 15 21 11 8 8 19 5 8 8 11 11 8 3 9 5 4 7 3 6 3 5 4 5 6""".split()]
assert (len(COUNTS), sum(COUNTS)) == (114, 6236)


def quran():
    names = {1: ("الفاتحة", "Al-Fatihah"), 2: ("البقرة", "Al-Baqarah")}
    chapters = []
    for number, count in enumerate(COUNTS, 1):
        arabic, latin = names.get(number, (f"سورة {number}", f"Surah {number}"))
        chapters.append({"id": number, "verses_count": count, "name_arabic": arabic, "name_simple": latin})
    keys = [(s, a) for s, count in enumerate(COUNTS, 1) for a in range(1, count + 1)]
    verses = lambda field, word: {"verses": [{"verse_key": f"{s}:{a}", field: f"{word} {s}/{a}"} for s, a in keys]}
    return Site({
        "api.quran.com/api/v4/chapters": {"chapters": chapters},
        "api.quran.com/api/v4/quran/verses/uthmani": verses("text_uthmani", "ٱلنَّصُّ"),
        "api.quran.com/api/v4/quran/verses/imlaei": verses("text_imlaei", "النَّصُّ"),
    })


def test_quran_search_and_copy(data):
    site = quran()
    with drive(data, "quran-quick-insert", site) as port:
        fails_and_recovers(port, site, "search-quran", "Search the Quran")
        session, view = port.open("search-quran")
        # Without marks and with another alif the text is still found.
        view = port.search(session, "ألنص 2/25")
        assert [i["id"] for i in items(view)][:2] == ["2:25", "2:250"], items(view)[:2]
        view = port.search(session, "2:255")
        assert [i["id"] for i in items(view)] == ["2:255"], items(view)
        press(port, session, view, "Copy Plain Text")
        assert copied(port) == "﴿ٱلنَّصُّ 2/255﴾\n\n[البقرة: 255]"
        press(port, session, view, "Paste Plain Text")
        assert pasted(port) == "﴿ٱلنَّصُّ 2/255﴾\n\n[البقرة: 255]"
        press(port, session, view, "Copy Imlai Text")
        assert "النَّصُّ 2/255" in copied(port)
        press(port, session, view, "Copy Markdown")
        assert copied(port) == "> ﴿ٱلنَّصُّ 2/255﴾\n\n**[البقرة: 255]**"
        press(port, session, view, "Copy HTML")
        assert copied(port).startswith('<div dir="rtl"><p>﴿')
        press(port, session, view, "Open on Quran.com")
        assert opened(port) == "https://quran.com/2/255"
        view = port.search(session, "2:300")
        assert "No such ayah" in shown(view)
        view = port.search(session, "Al-Baqarah 285-286")
        assert [i["id"] for i in items(view)] == ["2:285", "2:286"]


def test_quran_ranges_surahs_and_restart(data):
    site = quran()
    with drive(data, "quran-quick-insert", site) as port:
        port.open("search-quran")
    # The text was saved: another start works without the network.
    site.down = 503
    with drive(data, "quran-quick-insert", site) as port:
        session, view = port.open("search-quran", preferences={"reference_style": "quran", "prefix": "qaal", "text_style": "imlai"})
        view = port.search(session, "2:255")
        view = press(port, session, view, "Set as Range Start", "﴿النَّصُّ 2/255﴾")
        view = port.search(session, "2:257")
        view = press(port, session, view, "Set as Range End", "﴿النَّصُّ 2/257﴾")
        press(port, session, view, "Copy Selected Range")
        text = copied(port)
        assert text == "قال تعالى:\n\n﴿النَّصُّ 2/255 (٢٥٥) النَّصُّ 2/256 (٢٥٦) النَّصُّ 2/257 (٢٥٧)﴾ Quran 2:255-257", text
        view = press(port, session, view, "Clear Range")
        assert "Selected Range" not in shown(view)
        view = choose(port, session, view, "surah")
        view = port.search(session, "fatihah")
        assert titles(view) == ["الفاتحة"]
        view = press(port, session, view, "Open Surah")
        assert len(items(view)) == 7 and view["title"] == "الفاتحة"
        view = back(port, session, view)
        assert titles(view) == ["الفاتحة"]


def test_quran_incomplete_text_is_refused(data):
    site = quran()
    site.table["api.quran.com/api/v4/quran/verses/uthmani"]["verses"].pop()
    with drive(data, "quran-quick-insert", site) as port:
        _, view = port.open("search-quran")
        assert "incomplete" in shown(view)


# --- Bhagavad Gita --------------------------------------------------------------------------

GITA = "vedicscriptures.github.io/bhagavad-gita/"
RAPID = "bhagavad-gita3.p.rapidapi.com/v2/chapters/"


def gita():
    table = {GITA: [
        {"chapter_number": 1, "verses_count": 10, "name": "अर्जुनविषादयोग", "translation": "Placeholder One", "meaning": {"en": "Despair"}},
        {"chapter_number": 2, "verses_count": 2, "name": "सांख्ययोग", "translation": "Placeholder Two", "meaning": {"en": "Knowledge"}},
    ]}
    for verse in range(1, 11):
        table[f"{GITA}1/{verse}/"] = {
            "chapter": 1, "verse": verse, "slok": f"श्लोक {verse}\nद्वितीय",
            "siva": {"author": "Swami Example", "et": f"1.{verse} Placeholder text {verse}"}}
    return Site(table)


def test_gita_reads_verses(data):
    site, assistant = gita(), Assistant()
    with drive(data, "bhagavad-gita-quotes", site, {"host.ai.ask": assistant}) as port:
        fails_and_recovers(port, site, "index", "Placeholder One")
        # One verse is missing at first. The others are kept, so a retry asks for that one only.
        lost = site.table.pop(f"{GITA}1/3/")
        session, view = port.open("index")
        assert titles(view) == ["Chapter 1: अर्जुनविषादयोग", "Chapter 2: सांख्ययोग"], titles(view)
        view = press(port, session, view, "View Verses", titles(view)[0])
        assert "could not be loaded" in shown(view)
        site.table[f"{GITA}1/3/"] = lost
        site.asked.clear()
        view = press(port, session, view, "Refresh")
        assert (f"{GITA}1/1/", {}) not in site.asked and (f"{GITA}1/3/", {}) in site.asked, site.asked
        assert len(items(view)) == 10
        title = "Verse 3 - Placeholder text 3"
        text = panel(view, title)
        assert "Chapter 1, Verse 3" in text and "श्लोक 3" in text and "Swami Example" in text, text
        press(port, session, view, "Copy Translation", title)
        assert copied(port) == "1.3 Placeholder text 3 - Bhagavad Gita 1:3"
        press(port, session, view, "Copy Sanskrit", title)
        assert copied(port) == "श्लोक 3\nद्वितीय\n- Bhagavad Gita 1:3"
        view = ask_ai(port, assistant, session, view, "Explain in English", title)
        assert "Placeholder text 3" in assistant.prompts[0]
        view = press(port, session, view, "Comparable Quote in the Quran", title)
        assert "never invent a citation" in assistant.prompts[-1] and "can be wrong" in markdown(view)
        view = back(port, session, view)
        view = back(port, session, view)
        assert len(items(view)) == 2
        press(port, session, view, "Summarize in English", titles(view)[1])
        assert "chapter 2" in assistant.prompts[-1]


def test_gita_rapidapi(data):
    def verses(query, _):
        return [{"chapter_number": 1, "verse_number": 1, "text": "श्लोक", "translations": [{"description": "Placeholder", "author_name": "Example"}]}]

    site = Site({RAPID: [{"chapter_number": 1, "verses_count": 1, "name": "Name", "name_meaning": "Meaning"}], RAPID + "1/verses/": verses})
    with drive(data, "bhagavad-gita-quotes", site) as port:
        session, view = port.open("index", preferences={"apiSource": "gita"})
        assert "needs a key" in shown(view) and not site.asked
        press(port, session, view, "Open Settings")
        assert port.calls[-1][0] == "host.settings.open"
        site.down = 401
        session, view = port.open("index", preferences={"apiSource": "gita", "apiKey": SECRET})
        assert "could not be loaded" in shown(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert site.headers[-1]["x-rapidapi-key"] == SECRET
        view = press(port, session, view, "View Verses")
        assert titles(view) == ["Verse 1 - Placeholder"]


# --- Gamaliel -------------------------------------------------------------------------------

ASK = "api.gamaliel.ai/v1/chat/completions"


def test_gamaliel(data):
    def answer(_, sent):
        parts = ["See [John 3:16](/read/eng-kjv/JHN/3?verse=16)", f" ({len(sent['messages'])})"]
        events = [json.dumps({"choices": [{"delta": {"content": part}}]}) for part in parts]
        return "".join(f"data: {event}\n\n" for event in ["not json", *events, "[DONE]"])

    site = Site({ASK: answer})
    with drive(data, "gamaliel", site) as port:
        session, view = port.open("ask-gamaliel", preferences={"maxWords": "200", "theology": "default"})
        assert not site.asked
        press(port, session, view, "Open Gamaliel")
        assert opened(port).startswith("https://gamaliel.ai")
        port.act(session, action(view, "Ask"), error="Type a question first")
        view = choose(port, session, view, "eng-kjv")
        view = port.search(session, "What is love?")
        site.down = 429
        view = press(port, session, view, "Ask")
        assert "three questions a minute" in markdown(view), markdown(view)
        for trouble in [500, (200, "<html>"), (200, 'data: {"error": {"message": "stopped"}}')]:
            site.down = trouble
            view = press(port, session, view, "Try Again")
            assert "No answer yet" in markdown(view), markdown(view)
        site.down = None
        view = press(port, session, view, "Try Again")
        assert "What is love?" in markdown(view) and "(1)" in markdown(view), markdown(view)
        sent = site.sent[-1][1]
        assert (sent["bible_id"], sent["max_words"], sent["messages"]) == ("eng-kjv", 200, [{"role": "user", "content": "What is love?"}]), sent
        press(port, session, view, "Open John 3:16")
        assert opened(port) == "https://gamaliel.ai/read/eng-kjv/JHN/3?verse=16"
        press(port, session, view, "Copy Answer")
        assert copied(port).startswith("See [John 3:16](https://gamaliel.ai/read/")
        # The next question continues the conversation.
        press(port, session, view, "Ask Another Question")
        view = port.search(session, "And hope?")
        view = press(port, session, view, "Ask")
        assert "(3)" in markdown(view) and [m["role"] for m in site.sent[-1][1]["messages"]] == ["user", "assistant", "user"]
        view = press(port, session, view, "New Conversation")
        assert "Show Last Answer" not in [a["title"] for a in view["actions"]]


# --- Moon -----------------------------------------------------------------------------------

TRAY = {"host.tray.set": True, "host.tray.remove": True, "host.background.release": {"retained": False},
        "host.background.retain": {"retained": True}}


def menus(port):
    return [params for method, params in port.calls if method == "host.tray.set"]


def click(port, title, error=None):
    menu = menus(port)[-1]
    entry = next(i for i in menu["items"] if title in i["title"])
    port.request("background.event", resourceId=menu["resourceId"], actionId=entry["id"], error=error)


def test_moon_info(data):
    with drive(data, "moon-mansions") as port:
        session, view = port.open("info")
        text = markdown(view)
        for part in ["Arab mansion", "Vedic nakshatra", "Chinese lodge", "Planets", "Hijri"]:
            assert part in text, text
        facts = labels(view["root"])
        assert 0 <= float(re.search(r"[\d.]+", facts["Illumination"])[0]) <= 100, facts
        press(port, session, view, "Copy Moon Summary")
        assert "(tropical)" in copied(port) and "Nakshatra" in copied(port)
        assert "Arab mansion" in markdown(press(port, session, view, "Refresh"))


def test_moon_menu(data):
    with drive(data, "moon-mansions", None, TRAY) as port:
        port.open("menu-bar")
        assert port.calls[-1] == ("host.background.retain", {"key": "menu-bar", "durable": True, "data": {}}), port.calls[-1]
        menu = menus(port)[0]
        assert re.fullmatch(r"\S+ \d+%( VOC)?", menu["title"]), menu["title"]
        assert next(i for i in menu["items"] if i["title"] == "Show Moon Info")["commandName"] == "info"
        click(port, "Illumination")
        assert copied(port).endswith("%")
        click(port, "Refresh")
        old = menus(port)[-1]
        click(port, "Remove from Menu Bar")
        assert port.calls[-1] == ("host.tray.remove", {"resourceId": "menu-bar"}), port.calls[-1]
        port.request("background.event", resourceId="menu-bar", actionId=old["items"][1]["id"], error="no longer available")
    # After a restart of the app the item comes back.
    with drive(data, "moon-mansions", None, TRAY) as port:
        port.request("background.activate", key="other", data={}, error="Unknown")
        assert port.request("background.activate", key="menu-bar", data={}) is True
        while not menus(port):
            frame = port._frame(20)
            if frame["type"] == "request":
                port._serve(frame)


# --- I Ching --------------------------------------------------------------------------------

def test_iching(data):
    with drive(data, "iching-divination") as port:
        session, view = port.open("iching-divination")
        assert "Throw 1 of 6" in shown(view)
        for count in range(1, 6):
            view = press(port, session, view, "Throw Coins")
            assert titles(view)[0] == f"Throw {count + 1} of 6" and len(items(view)) == count + 1
        view = press(port, session, view, "Reset")
        assert "Throw 1 of 6" in shown(view)
        for _ in range(6):
            view = press(port, session, view, "Throw Coins")
        text = markdown(view)
        assert re.match(r"# \d+\. ", text) and "Advice:" in text and all(f"\n{n}  ━━━" in text for n in range(1, 7)), text
        press(port, session, view, "Copy Result")
        assert copied(port).startswith("# ")
        press(port, session, view, "Read About the Hexagrams")
        assert opened(port).startswith("https://en.wikipedia.org/")
        view = press(port, session, view, "Throw Again")
        assert "Throw 1 of 6" in shown(view)


# --- Persian calendar -----------------------------------------------------------------------

def test_persian_calendar(data):
    with drive(data, "persian-calendar") as port:
        session, view = port.open("persian-calendar")
        today = (datetime.now(timezone.utc) + timedelta(minutes=210)).date().isoformat()
        month = lambda view: next(n["props"]["title"] for n in nodes(view["root"]) if n["type"] == "Grid.Section")
        first = month(view)
        days = [i for i in items(view, "Grid.Item") if today in (i.get("keywords") or [])]
        assert len(days) == 1, items(view, "Grid.Item")
        detail = port.act(session, action(view, "View Date Details", days[0]))
        assert today in markdown(detail) and "Today in Iran" in markdown(detail)
        press(port, session, detail, "Copy Gregorian Date")
        assert copied(port) == today
        press(port, session, detail, "Copy Jalali Date")
        assert re.fullmatch(r"[۰-۹]{4}/[۰-۹]{2}/[۰-۹]{2}", copied(port)), copied(port)
        view = back(port, session, detail)
        view = press(port, session, view, "Next Month")
        assert month(view) != first
        view = press(port, session, view, "Go to Today")
        assert month(view) == first


def test_persian_today(data):
    with drive(data, "persian-calendar") as port:
        _, reply = port.open("today-date")
        assert re.search(r"امروز \S+، [۰-۹]{1,2} \S+ [۰-۹]{4}", json.dumps(reply, ensure_ascii=False)), reply


# --- United Nations -------------------------------------------------------------------------

LIBRARY = "digitallibrary.un.org/search"
FEED = "news.un.org/feed/subscribe/"


def record(number, symbol, files=("English", "Français")):
    parts = [("191", "a", symbol), ("245", "a", f"Title of {symbol} :"), ("269", "a", "2016-08-01"), ("029", "b", "N1516931 E"),
             ("650", "a", "WATER")]
    body = "".join(f'<datafield tag="{t}"><subfield code="{c}">{v}</subfield></datafield>' for t, c, v in parts)
    for name in files:
        link = f"https://digitallibrary.un.org/record/{number}/files/{name[:2].upper()}.pdf"
        body += f'<datafield tag="856"><subfield code="y">{name}</subfield><subfield code="u">{link}</subfield></datafield>'
    return f'<record><controlfield tag="001">{number}</controlfield>{body}</record>'


def collection(records):
    return f'<?xml version="1.0"?><collection xmlns="http://www.loc.gov/MARC21/slim">{"".join(records)}</collection>'


def test_un_documents(data):
    def search(query, _):
        if "nothing" in query["p"]:
            return collection([])
        first = int(query.get("jrec", 1))
        return collection([record(n, f"A/RES/70/{n}") for n in range(first, min(first + 20, 24))])

    site = Site({LIBRARY: search})
    with drive(data, "united-nations", site, {}) as port:
        session, view = port.open("un-documents")
        form = fields(view)
        assert (form["truncation"]["value"], form["fullTextSearchLanguage"]["value"]) == ("right", "en")
        values = {"truncation": "right", "fullTextSearchType": "Find this phrase", "sortField": "Sort by date - descending"}
        view = port.act(session, action(view, "Search"), **{**values, "agenda": "7"})
        assert "Fill in a symbol" in fields(view)["symbol"]["error"] and not site.asked
        values.update(symbol="A/RES/70/", fullTextSearchText="clean water", fullTextSearchLanguage="fr",
                      publicationDateFrom="2016-01-01", publicationDateTo="2015-01-01")
        view = port.act(session, action(view, "Search"), **values)
        assert "before the first day" in fields(view)["publicationDateTo"]["error"] and not site.asked
        site.down = 503
        view = port.act(session, action(view, "Search"), **{**values, "publicationDateTo": None})
        assert "The search failed" in shown(view) and "503" in shown(view)
        site.down = (200, "<html>busy</html>")
        view = press(port, session, view, "Refresh")
        assert "could not be read" in shown(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        asked = site.asked[-1][1]
        assert asked["p"] == r'191__a:/^A\/RES\/70\// fulltext:"clean water" 269__a:2016-01-01->9999', asked
        assert (asked["of"], asked["sf"], asked["so"]) == ("xm", "year", "d"), asked
        assert len(items(view)) == 20 and props(view)["pagination"]["hasMore"] is True
        view = more(port, session)
        assert len(items(view)) == 23 and props(view)["pagination"]["hasMore"] is False
        title = "A/RES/70/1"
        assert "Title of A/RES/70/1" in panel(view, title) and labels(node(view, title))["Subjects"] == "WATER"
        # The preferred language comes first.
        assert view["actions"][0]["title"] == "Open French PDF", view["actions"][0]
        press(port, session, view, "Open French PDF", title)
        assert opened(port) == "https://digitallibrary.un.org/record/1/files/FR.pdf"
        press(port, session, view, "Open on docs.un.org", title)
        assert opened(port) == "https://docs.un.org/fr/A/RES/70/1"
        press(port, session, view, "Copy Symbol", title)
        assert copied(port) == title
        view = press(port, session, view, "Edit Search", title)
        assert fields(view)["symbol"]["value"] == "A/RES/70/"
        view = port.act(session, action(view, "Search"), title="nothing")
        assert "No documents found" in shown(view)


def feed(entries):
    items = "".join(
        f"<item><title>{title}</title><link>{link}</link><description>{text}</description>"
        f"<pubDate>Wed, 23 Dec 2026 12:00:00 +0000</pubDate><dc:creator>United Nations</dc:creator></item>"
        for title, link, text in entries)
    return f'<?xml version="1.0"?><rss version="2.0"><channel><title>UN</title>{items}</channel></rss>'


def test_un_news(data):
    page = "<nav>Menu</nav><div class='field--type-text-long'><p>The whole story.</p><div class='media type-twitter'>Post</div></div>"
    site, assistant = Site({
        FEED + "en/news/all/rss.xml": feed([("Rain &amp; relief", "https://news.un.org/en/story/1", "Short text.")]),
        FEED + "fr/news/all/rss.xml": feed([("Pluie", "https://news.un.org/fr/story/1", "Court.")]),
        FEED + "en/news/region/africa/feed/rss.xml": feed([]),
        "news.un.org/en/story/1": page,
        "news.un.org/fr/story/1": page,
    }), Assistant()
    with drive(data, "united-nations", site, {"host.ai.ask": assistant}) as port:
        fails_and_recovers(port, site, "un-news", "Rain & relief")
        session, view = port.open("un-news")
        press(port, session, view, "View on Website", "Rain & relief")
        assert opened(port) == "https://news.un.org/en/story/1"
        site.down = 500
        view = press(port, session, view, "View Summary", "Rain & relief")
        assert "Short text." in markdown(view) and "could not be loaded" in markdown(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert "The whole story." in markdown(view) and "Post" not in markdown(view), markdown(view)
        view = ask_ai(port, assistant, session, view, "Summarize with AI")
        assert "in English, in about 100 words" in assistant.prompts[0] and "The whole story." in assistant.prompts[0]
        view = back(port, session, view)
        view = choose(port, session, view, "africa")
        assert "No news here" in shown(view)
        view = choose(port, session, view, "all")
        assert titles(view) == ["Rain & relief"]
        session, view = port.open("un-news", preferences={"newsLanguageCode": "fr", "hideUnsupportedProFeatures": True})
        view = press(port, session, view, "View Summary", "Pluie")
        assert "Summarize with AI" not in [a["title"] for a in view["actions"]]


def test_un_press(data):
    entries = [("Assembly adopts resolution", "https://press.un.org/en/2026/ga1.doc.htm", "  It was adopted today.")]
    site, assistant = Site({"press.un.org/en/rss.xml": gzip.compress(feed(entries).encode())}), Assistant()
    with drive(data, "united-nations", site, {"host.ai.ask": assistant}) as port:
        fails_and_recovers(port, site, "un-press", entries[0][0])
        session, view = port.open("un-press")
        assert props(view)["isShowingDetail"] is False
        view = press(port, session, view, "Toggle Detail")
        assert props(view)["isShowingDetail"] is True and "It was adopted today." in panel(view, entries[0][0])
        press(port, session, view, "View on Website")
        assert opened(port) == entries[0][1]
        view = ask_ai(port, assistant, session, view, "Summarize with AI")
        assert "It was adopted today." in assistant.prompts[0] and titles(view) == [entries[0][0]]


def test_un_photos(data):
    def page(query, _):
        number = int(query["page"])
        if number == 2:
            return 500, "down"
        # The last photo of the first page is also the first one of the second page.
        photos = range(0, 16) if number == 0 else range(15, 20)
        tiles = "".join(
            f"<article class='media-asset'><a class='ajax-popup-link' href='/photo/en/asset/{n}'><img class='card-img' "
            f"src='/styles/{'default-photo.webp' if n == 1 else f'{n}.jpg'}'></a><h3 class='h5'>Photo {n}</h3><time>23 December</time></article>"
            for n in photos)
        return f"<div class='view view--media-asset-v2-solr'>{tiles}</div>"

    site = Site({"media.un.org/photo/en/latest-photos": page})
    with drive(data, "united-nations", site) as port:
        fails_and_recovers(port, site, "un-photos", "Photo 7")
        session, view = port.open("un-photos")
        tiles = items(view, "Grid.Item")
        assert len(tiles) == 16 and tiles[0]["content"] == {"source": "https://media.un.org/styles/0.jpg"}, tiles[0]
        assert isinstance(tiles[1]["content"], str)
        site.down = 500
        more(port, session, error="HTTP 500")
        site.down = None
        view = more(port, session)
        assert titles(view, "Grid.Item") == [f"Photo {n}" for n in range(20)] and props(view)["pagination"]["hasMore"] is False
        press(port, session, view, "Open in Browser", "Photo 19")
        assert opened(port) == "https://media.un.org/photo/en/asset/19"


def test_un_site_index(data):
    links = "".join(f"<li><a href='/en/page-{n}'>Page {n}</a></li>" for n in range(150))
    index = f"<div class='field-type-text-with-summary'><h2>A</h2><ul><li><a href='https://www.un.org/en/about-us'>About Us</a></li></ul><h2>P</h2><ul>{links}</ul></div>"
    site = Site({"www.un.org/en/site-index": index})
    with drive(data, "united-nations", site) as port:
        fails_and_recovers(port, site, "un-site-index", "About Us")
        count = len(site.asked)
        session, view = port.open("un-site-index")
        assert len(site.asked) == count, "The index is kept for a week"
        assert len(items(view)) == 100 and len(items(more(port, session))) == 151
        view = port.search(session, "page 149")
        assert titles(view) == ["Page 149"]
        press(port, session, view, "Open in Browser")
        assert opened(port) == "https://www.un.org/en/page-149"
        site.down = 503
        port.act(session, action(view, "Refresh"), error="503")
        assert "Nothing found" in shown(port.search(session, "zzz"))


# --- Vade Mecum -----------------------------------------------------------------------------

LAW = "www.planalto.gov.br/ccivil_03/leis/l8078compilado.htm"


def test_vade_mecum(data):
    page = ("<html><p>Art. 1o O presente código estabelece normas de proteção.</p>"
            "<p><strike>Art. 2o Redação antiga.</strike></p><p>Art. 2º Consumidor é toda pessoa.</p><p>§ 1o Equipara-se a consumidor.</p>"
            "</html>").encode("cp1252")
    site = Site({LAW: page})
    with drive(data, "vade-mecum", site) as port:
        session, view = port.open("index")
        assert len(items(view)) == 79 and not site.asked
        assert titles(port.search(session, "codigo civil"))[:2] == ["Código Civil", "Código Civil Revogado"]
        view = port.search(session, "defesa consumidor")
        name = "Código de Defesa do Consumidor"
        assert titles(view) == [name], titles(view)
        press(port, session, view, "Copy Law Number", name)
        assert copied(port) == "Lei nº 8.078, de 11 de setembro de 1990"
        press(port, session, view, "Open in Browser", name)
        assert opened(port) == "https://" + LAW
        view = press(port, session, view, "Pin Law", name)
        view = port.search(session, "")
        view = press(port, session, view, "Pin Law", "Código Civil")
        assert titles(view)[:2] == [name, "Código Civil"]
        view = press(port, session, view, "Move Up in Pinned", "Código Civil")
        assert titles(view)[:2] == ["Código Civil", name]
        view = press(port, session, view, "Unpin Law", "Código Civil")
        assert titles(view)[0] == name
        site.down = 503
        view = press(port, session, view, "View Articles", name)
        assert "could not be loaded" in shown(view)
        for trouble in [403, (200, "<html>")]:
            site.down = trouble
            view = press(port, session, view, "Refresh")
            assert "could not be loaded" in shown(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Art. 1º", "Art. 2º"], titles(view)
        assert node(view, "Art. 2º")["props"]["subtitle"] == "Consumidor é toda pessoa. § 1º Equipara-se a consumidor."
        assert "proteção" in panel(view, "Art. 1º") and "antiga" not in shown(view)
        press(port, session, view, "Paste Article", "Art. 2º")
        assert pasted(port) == "Art. 2º Consumidor é toda pessoa.\n\n§ 1º Equipara-se a consumidor."
        view = port.search(session, "protecao")
        assert titles(view) == ["Art. 1º"] and "**proteção.**" in panel(view, "Art. 1º"), panel(view, "Art. 1º")
        press(port, session, view, "Copy Article", "Art. 1º")
        assert copied(port) == "Art. 1º O presente código estabelece normas de proteção."
        assert name in titles(back(port, session, view))
    # Pins outlive the program.
    with drive(data, "vade-mecum", site) as port:
        assert titles(port.open("index")[1])[0] == name


# --- NUSMods --------------------------------------------------------------------------------

DISQUS = "disqus.com/api/3.0/"


def nus():
    year = datetime.now().year - (datetime.now().month < 7)
    api = f"api.nusmods.com/v2/{year}-{year + 1}/"
    detail = {"moduleCode": "CS2030", "title": "Programming Methodology II", "description": "Objects.", "department": "Computer Science",
              "acadYear": f"{year}/{year + 1}", "prereqTree": {"or": ["CS1010:D", "CS1101S:D"]}, "semesterData": [{"semester": 1}]}
    courses = [{"moduleCode": f"AB{n}", "title": f"Course {n}", "semesters": [1]} for n in range(1000, 1149)]
    courses.append({"moduleCode": "CS2030", "title": detail["title"], "semesters": [1, 2]})
    return api, Site({api + "moduleList.json": courses, api + "modules/CS2030.json": detail})


def test_nusmods(data):
    api, site = nus()
    with drive(data, "nusmods", site) as port:
        fails_and_recovers(port, site, "search-nus-courses", "AB1000")
        session, view = port.open("search-nus-courses")
        assert len(items(view)) == 100 and len(items(more(port, session))) == 150
        view = port.search(session, "cs 2030")
        assert titles(view) == ["CS2030"]
        press(port, session, view, "Copy Module Code")
        assert copied(port) == "CS2030"
        site.down = 500
        view = press(port, session, view, "Show Details")
        assert "could not be loaded" in markdown(view)
        site.down = None
        view = press(port, session, view, "Refresh")
        assert "One of:" in markdown(view) and "CS1010 (at least D)" in markdown(view), markdown(view)
        assert labels(view["root"])["Department"] == "Computer Science"
        press(port, session, view, "Open in NUSMods")
        assert opened(port) == "https://nusmods.com/courses/CS2030"
        asked = len(site.asked)
        view = press(port, session, view, "View Reviews")
        assert "need a Disqus API key" in shown(view) and len(site.asked) == asked
        press(port, session, view, "Open Settings")
        assert port.calls[-1] == ("host.settings.open", {"section": "extensions"})
        press(port, session, view, "Get Disqus API Key")
        assert opened(port).startswith("https://disqus.com/api/")
        assert "Programming Methodology II" in markdown(back(port, session, view))


def test_nusmods_reviews_and_last_year(data):
    api, site = nus()
    # A new academic year has no data yet: the one before is used.
    year = int(api.split("/")[-2][:4])
    for path in ["moduleList.json", "modules/CS2030.json"]:
        site.table[f"api.nusmods.com/v2/{year - 1}-{year}/{path}"] = site.table.pop(api + path)
    post = lambda name, likes: {"author": {"name": name, "profileUrl": "https://disqus.com/by/x/"}, "message": f"<p>By <b>{name}</b></p>",
                                "likes": likes, "dislikes": 0, "createdAt": "2024-05-18T14:05:00"}
    site.table[DISQUS + "threads/details.json"] = {"code": 0, "response": {"id": "77"}}
    site.table[DISQUS + "posts/list.json"] = {"code": 0, "response": [post("Ann", 1), post("Bo", 5), {**post("Spam", 9), "isSpam": True}]}
    with drive(data, "nusmods", site) as port:
        session, view = port.open("search-nus-courses", preferences={"disqus_api_key": SECRET})
        view = port.search(session, "CS2030")
        view = press(port, session, view, "Show Details")
        site.down = (401, {"code": 5, "response": "Invalid API key"})
        view = press(port, session, view, "View Reviews")
        assert "did not accept the API key" in shown(view), shown(view)
        action(view, "Open Settings")
        site.down = None
        view = press(port, session, view, "Refresh")
        assert titles(view) == ["Bo", "Ann"] and "**Bo**" in panel(view, "Bo")
        assert ("77", "CS2030") == (site.asked[-1][1]["thread"], site.asked[-2][1]["thread:ident"])
        press(port, session, view, "Copy Comment", "Ann")
        assert copied(port) == "By Ann"
        press(port, session, view, "View Author Profile", "Ann")
        assert opened(port) == "https://disqus.com/by/x/"
        site.table[DISQUS + "threads/details.json"] = (400, {"code": 2, "response": "no thread"})
        view = press(port, session, back(port, session, view), "View Reviews")
        assert "No reviews yet" in shown(view)


# --- Tategaki -------------------------------------------------------------------------------

def test_tategaki(data):
    effects = {"host.selection.read": {"text": "縦書き\nです"}, "host.clipboard.read": {"text": "板"}}
    with drive(data, "tategaki", None, effects) as port:
        session, view = port.open("japanese-vertical-text")
        assert titles(view) == ["No Separator", "Space Separator", "Tab Separator"]
        press(port, session, view, "Copy to Clipboard", "No Separator")
        assert copied(port) == "で縦\nす書\n  き", repr(copied(port))
        press(port, session, view, "Paste in Active App", "Tab Separator")
        assert pasted(port) == "で\t縦\nす\t書\n  \tき", repr(pasted(port))
        # No selection: the clipboard is used. Neither: the command says what to do.
        port.effects["host.selection.read"] = RuntimeError("no selection")
        view = press(port, session, view, "Read Text Again", "No Separator")
        assert "Text from the clipboard" in panel(view, "No Separator")
        port.effects["host.clipboard.read"] = {"text": " \n"}
        view = press(port, session, view, "Read Text Again", "No Separator")
        assert "No text to convert" in shown(view) and not items(view)
        port.effects["host.clipboard.read"] = {"text": "a"}
        view = press(port, session, view, "Read Text Again")
        press(port, session, view, "Copy to Clipboard", "No Separator")
        assert copied(port) == "a "


if __name__ == "__main__":
    run(globals())
